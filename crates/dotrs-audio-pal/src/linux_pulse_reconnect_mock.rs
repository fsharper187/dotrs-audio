use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::backend::{
    PalDriveMode, PalError, PalHardwareConfig, PalLinuxBackendPolicy, PalSampleFormat,
    PalShareMode, PalStreamFormat,
};
use crate::device::{PalDeviceDirection, PalDeviceSelector};
use crate::linux_pulse_devices::query_pulse_devices_on_socket;
use crate::linux_pulse_proto::{
    OP_AUTH, OP_GET_SERVER_INFO, OP_REPLY, OP_SET_CLIENT_NAME, PSTREAM_HEADER_BYTES, TagReader,
    TagWriter, negotiate_playback_stream, recv_exact_deadline, send_all_deadline,
};
use crate::linux_sys::{
    COOKIE_LEN, FdGuard, HANDSHAKE_TIMEOUT_MS, PthreadGuard, create_unix_socketpair,
    now_monotonic_ms,
};

const OP_GET_SINK_INFO_LIST: u32 = 22;
const OP_GET_SOURCE_INFO_LIST: u32 = 24;
const OP_CREATE_PLAYBACK_STREAM: u32 = 3;

struct MockEnumServerArgs {
    sock: FdGuard,
    rate: u32,
    expected_sink: Option<&'static str>,
    close_immediately_after_create: bool,
    saw_expected_sink: Arc<AtomicBool>,
}

fn recv_pkt(sock: &FdGuard, deadline_ms: u64) -> Result<(u32, Vec<u8>), PalError> {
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

fn write_sink_entry(w: &mut TagWriter, idx: u32, name: &str, desc: &str, rate: u32, ch: u8) {
    w.put_u32(idx);
    w.put_string(name);
    w.put_string(desc);
    w.put_sample_spec(5, ch, rate);
    w.put_channel_map(ch);
    w.put_u32(1); // owner_module
    w.put_cvolume(ch, 0x1_0000);
    w.put_bool(false); // muted
    w.put_u32(idx); // monitor_source
    w.put_string("monitor");
    w.put_u32(0); // latency (placeholder U32 for tail skip)
    w.put_string("module-null");
    w.put_u32(0); // flags
    w.put_proplist_single("device.description", desc);
}

fn run_mock_enum_and_playback(args: &MockEnumServerArgs) -> Result<(), PalError> {
    let sock = &args.sock;
    sock.set_nonblocking(true)?;
    let deadline = now_monotonic_ms().saturating_add(HANDSHAKE_TIMEOUT_MS);

    for _ in 0..8 {
        let Ok((_ch, pkt)) = recv_pkt(sock, deadline) else {
            break;
        };
        let mut r = TagReader::new(&pkt);
        let Some(op) = r.read_u32() else { break };
        let Some(tag) = r.read_u32() else { break };
        match op {
            OP_AUTH => {
                let mut reply = TagWriter::create_packet(OP_REPLY, tag);
                reply.put_u32(16);
                send_all_deadline(sock, &reply.finish()?, deadline, false)?;
            }
            OP_SET_CLIENT_NAME => {
                let mut reply = TagWriter::create_packet(OP_REPLY, tag);
                reply.put_u32(1);
                send_all_deadline(sock, &reply.finish()?, deadline, false)?;
            }
            OP_GET_SERVER_INFO => {
                let mut reply = TagWriter::create_packet(OP_REPLY, tag);
                reply.put_string("pulseaudio");
                reply.put_string("16.1");
                reply.put_string("user");
                reply.put_string("host");
                reply.put_sample_spec(5, 2, args.rate);
                reply.put_string("builtin_sink");
                reply.put_string("builtin_mic");
                reply.put_u32(0x1111);
                reply.put_channel_map(2);
                send_all_deadline(sock, &reply.finish()?, deadline, false)?;
            }
            OP_GET_SINK_INFO_LIST => {
                let mut reply = TagWriter::create_packet(OP_REPLY, tag);
                write_sink_entry(&mut reply, 0, "builtin_sink", "Built-in Speaker", 48_000, 2);
                write_sink_entry(&mut reply, 1, "usb_dac", "USB DAC Headphones", 44_100, 2);
                send_all_deadline(sock, &reply.finish()?, deadline, false)?;
            }
            OP_GET_SOURCE_INFO_LIST => {
                let mut reply = TagWriter::create_packet(OP_REPLY, tag);
                write_sink_entry(&mut reply, 0, "builtin_mic", "Built-in Mic", 48_000, 1);
                write_sink_entry(&mut reply, 1, "usb_mic", "USB Studio Mic", 44_100, 2);
                send_all_deadline(sock, &reply.finish()?, deadline, false)?;
            }
            OP_CREATE_PLAYBACK_STREAM => {
                if let Some(expected) = args.expected_sink {
                    let needle = expected.as_bytes();
                    let found = pkt.windows(needle.len()).any(|w| w == needle);
                    if found {
                        args.saw_expected_sink.store(true, Ordering::Release);
                    }
                }
                let mut reply = TagWriter::create_packet(OP_REPLY, tag);
                reply.put_u32(5); // stream_index
                reply.put_u32(1); // sink_input_index
                reply.put_u32(4_096); // missing
                reply.put_u32(16_384); // maxlength
                reply.put_u32(8_192); // tlength
                reply.put_u32(2_048); // prebuf
                reply.put_u32(2_048); // minreq
                reply.put_sample_spec(5, 2, args.rate);
                send_all_deadline(sock, &reply.finish()?, deadline, false)?;
                if args.close_immediately_after_create {
                    return Ok(());
                }
            }
            _ => break,
        }
    }
    Ok(())
}

unsafe extern "C" fn mock_enum_server_entry(param: *mut c_void) -> *mut c_void {
    if param.is_null() {
        return core::ptr::null_mut();
    }
    let args = unsafe { Box::from_raw(param.cast::<MockEnumServerArgs>()) };
    let _ = run_mock_enum_and_playback(&args);
    core::ptr::null_mut()
}

/// Linux `socketpair` 上で Sink/Source 列挙・明示 Sink 選択・切断後別レート再接続を検証します。
pub fn run_pulse_device_enum_and_reconnect_self_test() -> Result<(), &'static str> {
    let cookie = [0u8; COOKIE_LEN];

    // 1. 複数 Sink 列挙
    {
        let (c, s) = create_unix_socketpair().map_err(|_| "enum sink socketpair 作成失敗")?;
        let srv = Box::new(MockEnumServerArgs {
            sock: s,
            rate: 48_000,
            expected_sink: None,
            close_immediately_after_create: false,
            saw_expected_sink: Arc::new(AtomicBool::new(false)),
        });
        let Some(mut th) =
            PthreadGuard::spawn(mock_enum_server_entry, Box::into_raw(srv).cast::<c_void>())
        else {
            return Err("enum sink サーバースレッド起動失敗");
        };
        let list = query_pulse_devices_on_socket(&c, &cookie, PalDeviceDirection::Output)
            .map_err(|_| "Pulse Sink 一覧取得失敗")?;
        drop(c);
        th.join();
        if list.len() != 2 {
            return Err("Pulse Sink 一覧件数が 2 件ではありません");
        }
        let first = list.first().ok_or("Sink 0 欠落")?;
        let second = list.get(1).ok_or("Sink 1 欠落")?;
        if first.id != "pulse:builtin_sink" || !first.is_default {
            return Err("既定 Sink のパース結果が不正です");
        }
        if second.id != "pulse:usb_dac" || second.is_default {
            return Err("USB DAC Sink のパース結果が不正です");
        }
    }

    // 2. 複数 Source 列挙
    {
        let (c, s) = create_unix_socketpair().map_err(|_| "enum source socketpair 作成失敗")?;
        let srv = Box::new(MockEnumServerArgs {
            sock: s,
            rate: 48_000,
            expected_sink: None,
            close_immediately_after_create: false,
            saw_expected_sink: Arc::new(AtomicBool::new(false)),
        });
        let Some(mut th) =
            PthreadGuard::spawn(mock_enum_server_entry, Box::into_raw(srv).cast::<c_void>())
        else {
            return Err("enum source サーバースレッド起動失敗");
        };
        let list = query_pulse_devices_on_socket(&c, &cookie, PalDeviceDirection::Capture)
            .map_err(|_| "Pulse Source 一覧取得失敗")?;
        drop(c);
        th.join();
        if list.len() != 2 {
            return Err("Pulse Source 一覧件数が 2 件ではありません");
        }
        let first = list.first().ok_or("Source 0 欠落")?;
        if first.id != "pulse:builtin_mic" || !first.is_default {
            return Err("既定 Source のパース結果が不正です");
        }
    }

    // 3. 明示 Sink 指定オープン → ソケット切断 → 第 2 ソケット（44.1kHz）への自動再接続
    let saw_sink = Arc::new(AtomicBool::new(false));
    let (c1, s1) = create_unix_socketpair().map_err(|_| "reconnect 1 socketpair 作成失敗")?;
    let srv1 = Box::new(MockEnumServerArgs {
        sock: s1,
        rate: 48_000,
        expected_sink: Some("usb_dac"),
        close_immediately_after_create: true,
        saw_expected_sink: Arc::clone(&saw_sink),
    });
    let Some(mut th1) =
        PthreadGuard::spawn(mock_enum_server_entry, Box::into_raw(srv1).cast::<c_void>())
    else {
        return Err("reconnect 1 サーバー起動失敗");
    };
    let cfg = PalHardwareConfig::new(
        PalStreamFormat::new(48_000, 2, PalSampleFormat::F32),
        1_024,
        PalDriveMode::EventAsync,
        PalShareMode::Shared,
        PalDriveMode::EventAsync,
        PalLinuxBackendPolicy::PulseSocketOnly,
    )
    .with_device_selector(PalDeviceSelector::ById(String::from("pulse:usb_dac")));

    let stream1 = negotiate_playback_stream(&c1, &cookie, &cfg)
        .map_err(|_| "明示 Sink 指定再生ストリーム交渉に失敗しました")?;
    if stream1.stream_format.sample_rate() != 48_000 {
        drop(c1);
        th1.join();
        return Err("初回ソケットのサンプルレートが 48kHz ではありません");
    }
    th1.join();
    if !saw_sink.load(Ordering::Acquire) {
        return Err("CREATE_PLAYBACK_STREAM に明示 Sink 名が含まれていませんでした");
    }
    // サーバー切断を EOF として検知する
    let mut eof_buf = [0u8; 8];
    let n = c1.recv_nonblocking(&mut eof_buf);
    if n > 0 {
        return Err("切断済みソケットから想定外データを受信しました");
    }
    drop(c1);

    // 第 2 ソケット（別レート 44,100Hz）へ再接続
    let (c2, s2) = create_unix_socketpair().map_err(|_| "reconnect 2 socketpair 作成失敗")?;
    let srv2 = Box::new(MockEnumServerArgs {
        sock: s2,
        rate: 44_100,
        expected_sink: None,
        close_immediately_after_create: true,
        saw_expected_sink: Arc::new(AtomicBool::new(false)),
    });
    let Some(mut th2) =
        PthreadGuard::spawn(mock_enum_server_entry, Box::into_raw(srv2).cast::<c_void>())
    else {
        return Err("reconnect 2 サーバー起動失敗");
    };
    let rec_cfg = cfg.with_device_selector(PalDeviceSelector::SystemDefault);
    let stream2 = negotiate_playback_stream(&c2, &cookie, &rec_cfg)
        .map_err(|_| "第 2 ソケット再接続交渉に失敗しました")?;
    drop(c2);
    th2.join();
    if stream2.stream_format.sample_rate() != 44_100 {
        return Err("再接続先ソケットのサンプルレートが 44.1kHz に切り替わりませんでした");
    }

    Ok(())
}
