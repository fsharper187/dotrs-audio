use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use crate::backend::{
    PalBackendStatus, PalDriveMode, PalError, PalLinuxBackendPolicy, PalSampleFormat, PalShareMode,
    PalStreamFormat,
};
use crate::capture::{PalCaptureConfig, PalCaptureMode, PalCaptureSink};
use crate::linux_pulse_capture::{
    OP_CREATE_RECORD_STREAM, OP_DELETE_RECORD_STREAM, negotiate_record_stream,
    run_pulse_capture_worker_session,
};
use crate::linux_pulse_proto::{
    OP_AUTH, OP_ERROR, OP_GET_SERVER_INFO, OP_REPLY, OP_SET_CLIENT_NAME, PSTREAM_HEADER_BYTES,
    TagReader, TagWriter, recv_exact_deadline, send_all_deadline, write_pstream_header,
};
use crate::linux_pulse_worker::{CMD_STOP, LinuxSharedState};
use crate::linux_sys::{
    COOKIE_LEN, FdGuard, HANDSHAKE_TIMEOUT_MS, PthreadGuard, create_unix_socketpair,
    now_monotonic_ms,
};

struct SampleCaptureBuf {
    bits: Vec<AtomicU32>,
    len: AtomicUsize,
}

impl SampleCaptureBuf {
    fn new(capacity: usize) -> Self {
        let mut bits = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            bits.push(AtomicU32::new(0));
        }
        Self {
            bits,
            len: AtomicUsize::new(0),
        }
    }

    fn push_slice(&self, samples: &[f32]) {
        let mut idx = self.len.load(Ordering::Acquire);
        for &s in samples {
            if let Some(slot) = self.bits.get(idx) {
                slot.store(s.to_bits(), Ordering::Release);
                idx = idx.saturating_add(1);
            } else {
                break;
            }
        }
        self.len.store(idx, Ordering::Release);
    }

    fn len(&self) -> usize {
        self.len.load(Ordering::Acquire)
    }

    fn get_bits(&self, idx: usize) -> Option<u32> {
        self.bits.get(idx).map(|slot| slot.load(Ordering::Acquire))
    }
}

struct RecordingSink {
    samples: Arc<SampleCaptureBuf>,
}

impl PalCaptureSink for RecordingSink {
    fn push_frames_f32(&mut self, device_interleaved: &[f32]) {
        self.samples.push_slice(device_interleaved);
    }
}

struct MockServerArgs {
    sock: FdGuard,
    scenario: u8,
    passed: Arc<AtomicBool>,
    saw_delete: Arc<AtomicBool>,
    saw_mic_fallback: Arc<AtomicBool>,
}

fn recv_packet(sock: &FdGuard, deadline_ms: u64) -> Result<(u32, Vec<u8>), PalError> {
    let mut hdr = [0u8; PSTREAM_HEADER_BYTES];
    recv_exact_deadline(sock, &mut hdr, deadline_ms)?;
    let len_bytes = hdr.get(0..4).ok_or(PalError::DeviceUnavailable)?;
    let ch_bytes = hdr.get(4..8).ok_or(PalError::DeviceUnavailable)?;
    let payload_len = u32::from_be_bytes(
        <[u8; 4]>::try_from(len_bytes).map_err(|_| PalError::DeviceUnavailable)?,
    ) as usize;
    let channel =
        u32::from_be_bytes(<[u8; 4]>::try_from(ch_bytes).map_err(|_| PalError::DeviceUnavailable)?);
    if payload_len > 65_536 {
        return Err(PalError::DeviceUnavailable);
    }
    let mut payload = vec![0u8; payload_len];
    recv_exact_deadline(sock, &mut payload, deadline_ms)?;
    Ok((channel, payload))
}

fn send_pcm_packet(
    sock: &FdGuard,
    channel: u32,
    payload: &[u8],
    deadline_ms: u64,
) -> Result<(), PalError> {
    let mut pkt = vec![0u8; PSTREAM_HEADER_BYTES.saturating_add(payload.len())];
    if !write_pstream_header(&mut pkt, payload.len() as u32, channel) {
        return Err(PalError::DeviceUnavailable);
    }
    if let Some(dst) = pkt.get_mut(PSTREAM_HEADER_BYTES..) {
        dst.copy_from_slice(payload);
    }
    send_all_deadline(sock, &pkt, deadline_ms, false)
}

fn send_error_reply(
    sock: &FdGuard,
    tag_id: u32,
    err_code: u32,
    deadline_ms: u64,
) -> Result<(), PalError> {
    let mut w = TagWriter::create_packet(OP_ERROR, tag_id);
    w.put_u32(err_code);
    let pkt = w.finish()?;
    send_all_deadline(sock, &pkt, deadline_ms, false)
}

fn parse_create_record_payload(
    payload: &[u8],
) -> Option<(u32, u8, u8, u32, Option<String>, u32, bool, bool)> {
    let mut pos = 0usize;
    let take_u32 = |data: &[u8], p: &mut usize| -> Option<u32> {
        if *data.get(*p)? != b'L' {
            return None;
        }
        let end = p.checked_add(5)?;
        let raw = data.get(p.checked_add(1)?..end)?;
        *p = end;
        Some(u32::from_be_bytes(<[u8; 4]>::try_from(raw).ok()?))
    };
    let take_bool = |data: &[u8], p: &mut usize| -> Option<bool> {
        let b = *data.get(*p)?;
        *p = p.checked_add(1)?;
        match b {
            b'1' => Some(true),
            b'0' => Some(false),
            _ => None,
        }
    };
    let take_opt_str = |data: &[u8], p: &mut usize| -> Option<Option<String>> {
        let tag = *data.get(*p)?;
        *p = p.checked_add(1)?;
        match tag {
            b'N' => Some(None),
            b't' => {
                let start = *p;
                while let Some(&b) = data.get(*p) {
                    if b == 0 {
                        let raw = data.get(start..*p)?;
                        let s = core::str::from_utf8(raw).ok()?;
                        *p = p.checked_add(1)?;
                        return Some(Some(String::from(s)));
                    }
                    *p = p.checked_add(1)?;
                }
                None
            }
            _ => None,
        }
    };

    let op = take_u32(payload, &mut pos)?;
    if op != OP_CREATE_RECORD_STREAM {
        return None;
    }
    let tag_id = take_u32(payload, &mut pos)?;
    if *payload.get(pos)? != b'a' {
        return None;
    }
    let fmt_code = *payload.get(pos.checked_add(1)?)?;
    let ch = *payload.get(pos.checked_add(2)?)?;
    let rate_raw = payload.get(pos.checked_add(3)?..pos.checked_add(7)?)?;
    let rate = u32::from_be_bytes(<[u8; 4]>::try_from(rate_raw).ok()?);
    pos = pos.checked_add(7)?;

    if *payload.get(pos)? != b'm' {
        return None;
    }
    let map_ch = *payload.get(pos.checked_add(1)?)? as usize;
    pos = pos.checked_add(2)?.checked_add(map_ch)?;

    let _src_idx = take_u32(payload, &mut pos)?;
    let source_name = take_opt_str(payload, &mut pos)?;
    let maxlength = take_u32(payload, &mut pos)?;
    let corked = take_bool(payload, &mut pos)?;
    let fragsize = take_u32(payload, &mut pos)?;
    if maxlength == 0 || corked || fragsize == 0 || fragsize == 0xFFFF_FFFF {
        return None;
    }
    // ver >= 12 bool 7 個
    for _ in 0..7 {
        let _ = take_bool(payload, &mut pos)?;
    }
    let peak_detect = take_bool(payload, &mut pos)?;
    let adjust_latency = take_bool(payload, &mut pos)?;
    Some((
        tag_id,
        fmt_code,
        ch,
        rate,
        source_name,
        fragsize,
        peak_detect,
        adjust_latency,
    ))
}

fn run_mock_server_handshake(sock: &FdGuard, deadline_ms: u64) -> Result<(), PalError> {
    // 1. OP_AUTH: SHM/MEMFD フラグビットが 0 であることを検証
    let (_ch, auth_pkt) = recv_packet(sock, deadline_ms)?;
    let mut r = TagReader::new(&auth_pkt);
    let op = r.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let tag = r.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let client_ver = r.read_u32().ok_or(PalError::DeviceUnavailable)?;
    if op != OP_AUTH || (client_ver & 0xFFFF_0000) != 0 {
        return Err(PalError::DeviceUnavailable);
    }
    let mut auth_reply = TagWriter::create_packet(OP_REPLY, tag);
    auth_reply.put_u32(16);
    send_all_deadline(sock, &auth_reply.finish()?, deadline_ms, false)?;

    // 2. OP_SET_CLIENT_NAME
    let (_ch, name_pkt) = recv_packet(sock, deadline_ms)?;
    let mut r = TagReader::new(&name_pkt);
    let op = r.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let tag = r.read_u32().ok_or(PalError::DeviceUnavailable)?;
    if op != OP_SET_CLIENT_NAME {
        return Err(PalError::DeviceUnavailable);
    }
    let mut name_reply = TagWriter::create_packet(OP_REPLY, tag);
    name_reply.put_u32(1);
    send_all_deadline(sock, &name_reply.finish()?, deadline_ms, false)?;

    // 3. OP_GET_SERVER_INFO
    let (_ch, info_pkt) = recv_packet(sock, deadline_ms)?;
    let mut r = TagReader::new(&info_pkt);
    let op = r.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let tag = r.read_u32().ok_or(PalError::DeviceUnavailable)?;
    if op != OP_GET_SERVER_INFO {
        return Err(PalError::DeviceUnavailable);
    }
    let mut info_reply = TagWriter::create_packet(OP_REPLY, tag);
    info_reply.put_string("pulseaudio");
    info_reply.put_string("16.1");
    info_reply.put_string("user");
    info_reply.put_string("host");
    info_reply.put_sample_spec(5, 2, 48_000);
    info_reply.put_string("MockAudioSink");
    info_reply.put_string("MockAudioMic");
    info_reply.put_u32(0x1234_5678);
    info_reply.put_channel_map(2);
    send_all_deadline(sock, &info_reply.finish()?, deadline_ms, false)?;
    Ok(())
}

fn send_create_record_reply(
    sock: &FdGuard,
    tag_id: u32,
    stream_idx: u32,
    fmt_code: u8,
    ch: u8,
    rate: u32,
    fragsize: u32,
    deadline_ms: u64,
) -> Result<(), PalError> {
    let mut reply = TagWriter::create_packet(OP_REPLY, tag_id);
    reply.put_u32(stream_idx);
    reply.put_u32(10);
    reply.put_u32(fragsize.saturating_mul(4));
    reply.put_u32(fragsize);
    reply.put_sample_spec(fmt_code, ch, rate);
    reply.put_channel_map(ch);
    reply.put_u32(1);
    reply.put_string("MockAudioSink.monitor");
    reply.put_bool(false);
    reply.put_u32(0);
    send_all_deadline(sock, &reply.finish()?, deadline_ms, false)
}

fn run_mock_server_body(args: &MockServerArgs) -> Result<(), PalError> {
    let sock = &args.sock;
    sock.set_nonblocking(true)?;
    let deadline_ms = now_monotonic_ms().saturating_add(HANDSHAKE_TIMEOUT_MS);
    run_mock_server_handshake(sock, deadline_ms)?;

    if args.scenario == 0 {
        // シナリオ A: Loopback (.monitor 解決 + Float32Le 分割送信 + DELETE_RECORD_STREAM)
        let (_ch, cr_pkt) = recv_packet(sock, deadline_ms)?;
        let Some((tag_id, fmt_code, ch, rate, source_name, fragsize, peak_detect, adjust_latency)) =
            parse_create_record_payload(&cr_pkt)
        else {
            return Err(PalError::DeviceUnavailable);
        };
        if fmt_code != 5
            || ch != 2
            || rate != 48_000
            || source_name.as_deref() != Some("MockAudioSink.monitor")
            || peak_detect
            || !adjust_latency
        {
            return Err(PalError::DeviceUnavailable);
        }
        send_create_record_reply(sock, tag_id, 7, 5, 2, 48_000, fragsize, deadline_ms)?;

        let mut wave = Vec::with_capacity(64usize.saturating_mul(2).saturating_mul(4));
        for i in 0..64usize {
            let l = ((i as f32) - 32.0f32) / 64.0f32;
            let r = -l * 0.5f32;
            wave.extend_from_slice(&l.to_bits().to_le_bytes());
            wave.extend_from_slice(&r.to_bits().to_le_bytes());
        }
        let Some(p1) = wave.get(..19) else {
            return Err(PalError::DeviceUnavailable);
        };
        let Some(p2) = wave.get(19..) else {
            return Err(PalError::DeviceUnavailable);
        };
        send_pcm_packet(sock, 7, p1, deadline_ms)?;
        // 途中に制御パケットを挟んでもフレーミングが崩れないことを確認
        let mut dummy_ctrl = TagWriter::create_packet(62, 99);
        dummy_ctrl.put_u32(7);
        send_all_deadline(sock, &dummy_ctrl.finish()?, deadline_ms, false)?;
        send_pcm_packet(sock, 7, p2, deadline_ms)?;

        let (_ch, del_pkt) = recv_packet(sock, deadline_ms)?;
        let mut dr = TagReader::new(&del_pkt);
        if dr.read_u32() == Some(OP_DELETE_RECORD_STREAM)
            && dr.read_u32().is_some()
            && dr.read_u32() == Some(7)
        {
            args.saw_delete.store(true, Ordering::Release);
            args.passed.store(true, Ordering::Release);
        }
        return Ok(());
    }

    if args.scenario == 1 {
        // シナリオ B: Microphone (source=None) + Float32 拒否→S16Le フォールバック + 切断検知
        let (_ch, cr1) = recv_packet(sock, deadline_ms)?;
        let Some((tag1, fmt1, _ch1, _r1, src1, _frag1, _pk1, _adj1)) =
            parse_create_record_payload(&cr1)
        else {
            return Err(PalError::DeviceUnavailable);
        };
        if fmt1 != 5 || src1.is_some() {
            return Err(PalError::DeviceUnavailable);
        }
        send_error_reply(sock, tag1, 15, deadline_ms)?;

        let (_ch, cr2) = recv_packet(sock, deadline_ms)?;
        let Some((tag2, fmt2, ch2, rate2, src2, frag2, _pk2, _adj2)) =
            parse_create_record_payload(&cr2)
        else {
            return Err(PalError::DeviceUnavailable);
        };
        if fmt2 != 3 || src2.is_some() {
            return Err(PalError::DeviceUnavailable);
        }
        send_create_record_reply(sock, tag2, 9, 3, ch2, rate2, frag2, deadline_ms)?;

        let mut s16_wave = Vec::with_capacity(32usize.saturating_mul(2).saturating_mul(2));
        for i in 0..32usize {
            let l = ((i as i16).saturating_sub(16)).saturating_mul(512);
            let r = -l;
            s16_wave.extend_from_slice(&l.to_le_bytes());
            s16_wave.extend_from_slice(&r.to_le_bytes());
        }
        send_pcm_packet(sock, 9, &s16_wave, deadline_ms)?;
        args.passed.store(true, Ordering::Release);
        // サーバー側で即閉じず、クライアント受信完了後にメイン側から閉じてもらうため短く待機
        let wait_until = now_monotonic_ms().saturating_add(40);
        while now_monotonic_ms() < wait_until {}
        return Ok(());
    }

    // シナリオ C: Loopback モニター全拒否時に物理マイク (source=None) を試行しないこと
    for _ in 0..4 {
        let Ok((_ch, pkt)) = recv_packet(sock, deadline_ms) else {
            break;
        };
        let Some((tag_id, _fmt, _ch, _rate, src_name, _frag, _pk, _adj)) =
            parse_create_record_payload(&pkt)
        else {
            break;
        };
        if src_name.is_none() {
            args.saw_mic_fallback.store(true, Ordering::Release);
            return Err(PalError::DeviceUnavailable);
        }
        let _ = send_error_reply(sock, tag_id, 5, deadline_ms);
    }
    args.passed.store(true, Ordering::Release);
    Ok(())
}

unsafe extern "C" fn mock_server_entry(param: *mut c_void) -> *mut c_void {
    if param.is_null() {
        return core::ptr::null_mut();
    }
    let args = unsafe { Box::from_raw(param.cast::<MockServerArgs>()) };
    let _ = run_mock_server_body(&args);
    core::ptr::null_mut()
}

struct CaptureWorkerArgs {
    shared: Arc<LinuxSharedState>,
    config: PalCaptureConfig,
    sock: FdGuard,
    stream: crate::linux_pulse_capture::NegotiatedPulseCapture,
    sink: Box<dyn PalCaptureSink>,
}

unsafe extern "C" fn capture_worker_entry(param: *mut c_void) -> *mut c_void {
    if param.is_null() {
        return core::ptr::null_mut();
    }
    let args = unsafe { Box::from_raw(param.cast::<CaptureWorkerArgs>()) };
    run_pulse_capture_worker_session(
        &args.shared,
        &args.config,
        args.sock,
        args.stream,
        args.sink,
    );
    core::ptr::null_mut()
}

fn make_cfg(mode: PalCaptureMode, drive: PalDriveMode) -> PalCaptureConfig {
    PalCaptureConfig::new(
        PalStreamFormat::new(48_000, 2, PalSampleFormat::F32),
        1_024,
        drive,
        PalShareMode::Shared,
        mode,
        drive,
        PalLinuxBackendPolicy::PulseSocketOnly,
        mode,
    )
}

fn run_scenario_a() -> Result<(), &'static str> {
    let (client_sock, server_sock) =
        create_unix_socketpair().map_err(|_| "socketpair 作成に失敗しました")?;
    let passed = Arc::new(AtomicBool::new(false));
    let saw_delete = Arc::new(AtomicBool::new(false));
    let srv_args = Box::new(MockServerArgs {
        sock: server_sock,
        scenario: 0,
        passed: Arc::clone(&passed),
        saw_delete: Arc::clone(&saw_delete),
        saw_mic_fallback: Arc::new(AtomicBool::new(false)),
    });
    let Some(mut srv_thread) =
        PthreadGuard::spawn(mock_server_entry, Box::into_raw(srv_args).cast::<c_void>())
    else {
        return Err("模擬サーバースレッド起動に失敗しました");
    };

    let cfg = make_cfg(PalCaptureMode::Loopback, PalDriveMode::EventAsync);
    let cookie = [0u8; COOKIE_LEN];
    let stream = negotiate_record_stream(&client_sock, &cookie, &cfg)
        .map_err(|_| "模擬 Loopback ハンドシェイクに失敗しました")?;
    let shared = Arc::new(LinuxSharedState::create().map_err(|_| "共有状態生成に失敗しました")?);
    let samples = Arc::new(SampleCaptureBuf::new(256));
    let w_args = Box::new(CaptureWorkerArgs {
        shared: Arc::clone(&shared),
        config: cfg,
        sock: client_sock,
        stream,
        sink: Box::new(RecordingSink {
            samples: Arc::clone(&samples),
        }),
    });
    let Some(mut worker) =
        PthreadGuard::spawn(capture_worker_entry, Box::into_raw(w_args).cast::<c_void>())
    else {
        srv_thread.join();
        return Err("録音ワーカースレッド起動に失敗しました");
    };
    let _ = shared
        .wait_init_result()
        .map_err(|_| "模擬 Loopback ワーカー初期化に失敗しました")?;

    let deadline = now_monotonic_ms().saturating_add(500);
    while shared.rendered_frames.load(Ordering::Acquire) < 64 && now_monotonic_ms() < deadline {}

    shared.desired_command.store(CMD_STOP, Ordering::Release);
    shared.control_efd.signal();
    worker.join();
    srv_thread.join();

    if !passed.load(Ordering::Acquire) || !saw_delete.load(Ordering::Acquire) {
        return Err("模擬 Loopback の .monitor 解決または DELETE_RECORD_STREAM 検証に失敗しました");
    }
    if samples.len() != 128 {
        return Err("模擬 Loopback の受信サンプル数が一致しません");
    }
    for i in 0..64usize {
        let exp_l = ((i as f32) - 32.0f32) / 64.0f32;
        let exp_r = -exp_l * 0.5f32;
        let exp_l_bits = if exp_l == 0.0 { 0u32 } else { exp_l.to_bits() };
        let exp_r_bits = if exp_r == 0.0 { 0u32 } else { exp_r.to_bits() };
        let got_l = samples.get_bits(i.saturating_mul(2)).unwrap_or(1);
        let got_r = samples
            .get_bits(i.saturating_mul(2).saturating_add(1))
            .unwrap_or(1);
        if got_l != exp_l_bits || got_r != exp_r_bits {
            return Err("模擬 Loopback の受信波形が 0 ULP 一致しません");
        }
    }
    Ok(())
}

fn run_scenario_b() -> Result<(), &'static str> {
    let (client_sock, server_sock) =
        create_unix_socketpair().map_err(|_| "socketpair B 作成に失敗しました")?;
    let passed = Arc::new(AtomicBool::new(false));
    let srv_args = Box::new(MockServerArgs {
        sock: server_sock,
        scenario: 1,
        passed: Arc::clone(&passed),
        saw_delete: Arc::new(AtomicBool::new(false)),
        saw_mic_fallback: Arc::new(AtomicBool::new(false)),
    });
    let Some(mut srv_thread) =
        PthreadGuard::spawn(mock_server_entry, Box::into_raw(srv_args).cast::<c_void>())
    else {
        return Err("模擬サーバー B 起動に失敗しました");
    };

    let cfg = make_cfg(PalCaptureMode::Microphone, PalDriveMode::Polling);
    let cookie = [0u8; COOKIE_LEN];
    let stream = negotiate_record_stream(&client_sock, &cookie, &cfg)
        .map_err(|_| "模擬 Microphone ハンドシェイクに失敗しました")?;
    if stream.stream_format.sample_format() != PalSampleFormat::I16 {
        srv_thread.join();
        return Err("Float32Le 拒否時に S16Le へフォールバックしませんでした");
    }
    let shared = Arc::new(LinuxSharedState::create().map_err(|_| "共有状態 B 生成失敗")?);
    let samples = Arc::new(SampleCaptureBuf::new(128));
    let w_args = Box::new(CaptureWorkerArgs {
        shared: Arc::clone(&shared),
        config: cfg,
        sock: client_sock,
        stream,
        sink: Box::new(RecordingSink {
            samples: Arc::clone(&samples),
        }),
    });
    let Some(mut worker) =
        PthreadGuard::spawn(capture_worker_entry, Box::into_raw(w_args).cast::<c_void>())
    else {
        srv_thread.join();
        return Err("録音ワーカー B 起動に失敗しました");
    };
    let _ = shared
        .wait_init_result()
        .map_err(|_| "録音ワーカー B 初期化に失敗しました")?;

    let deadline = now_monotonic_ms().saturating_add(500);
    while shared.status() != PalBackendStatus::Disconnected && now_monotonic_ms() < deadline {}
    let saw_disconnect = shared.status() == PalBackendStatus::Disconnected;

    shared.desired_command.store(CMD_STOP, Ordering::Release);
    shared.control_efd.signal();
    worker.join();
    srv_thread.join();

    if !passed.load(Ordering::Acquire) {
        return Err("模擬 Microphone の S16Le 交渉検証に失敗しました");
    }
    if !saw_disconnect {
        return Err("サーバー切断後に Disconnected 状態へ遷移しませんでした");
    }
    if samples.len() != 64 {
        return Err("模擬 Microphone の S16Le 受信サンプル数が一致しません");
    }
    Ok(())
}

fn run_scenario_c() -> Result<(), &'static str> {
    let (client_sock, server_sock) =
        create_unix_socketpair().map_err(|_| "socketpair C 作成に失敗しました")?;
    let passed = Arc::new(AtomicBool::new(false));
    let saw_mic = Arc::new(AtomicBool::new(false));
    let srv_args = Box::new(MockServerArgs {
        sock: server_sock,
        scenario: 2,
        passed: Arc::clone(&passed),
        saw_delete: Arc::new(AtomicBool::new(false)),
        saw_mic_fallback: Arc::clone(&saw_mic),
    });
    let Some(mut srv_thread) =
        PthreadGuard::spawn(mock_server_entry, Box::into_raw(srv_args).cast::<c_void>())
    else {
        return Err("模擬サーバー C 起動に失敗しました");
    };

    let cfg = make_cfg(PalCaptureMode::Loopback, PalDriveMode::EventAsync);
    let cookie = [0u8; COOKIE_LEN];
    let res = negotiate_record_stream(&client_sock, &cookie, &cfg);
    drop(client_sock);
    srv_thread.join();

    if res.is_ok() || saw_mic.load(Ordering::Acquire) || !passed.load(Ordering::Acquire) {
        return Err("モニター不在時に物理マイクへの誤フォールバックまたは不当成功が発生しました");
    }
    Ok(())
}

/// `socketpair` を用いたインプロセス模擬 PulseAudio 録音サーバー自己検証を実行します。
pub fn run_pulse_capture_mock_self_test() -> Result<(), &'static str> {
    run_scenario_a()?;
    run_scenario_b()?;
    run_scenario_c()?;
    Ok(())
}
