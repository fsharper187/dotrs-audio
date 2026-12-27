use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs_audio::{
    AudioCaptureOptions, AudioCaptureStream, AudioErrorKind, AudioOutputOptions, AudioOutputStream,
    CaptureMode, CaptureTarget, DriveMode, OutputTarget, ShareMode, WindowsCaptureOptions,
    WindowsOutputOptions, is_wasapi_output_implemented,
};
use dotrs_audio_pal::{
    ExclusiveDriverOps, ExclusiveFormatCandidate, ExclusiveRequest, HR_BUFFER_SIZE_NOT_ALIGNED,
    HR_DEVICE_IN_USE, HR_EXCLUSIVE_NOT_ALLOWED, HR_OK, PalDriveMode, PalError, PalShareMode,
    PcmPackFormat, compute_aligned_hns, negotiate_exclusive_client, pack_f32_to_pcm_bytes,
    unpack_pcm_bytes_to_f32,
};

struct MockExclusiveDriver {
    default_period_hns: i64,
    min_period_hns: i64,
    allow_float32: bool,
    allow_48k_only: bool,
    first_init_hr: i32,
    retry_init_hr: i32,
    aligned_frames: u32,
    reactivated_count: usize,
    init_calls: Vec<(bool, i64, i64)>,
    event_bound: bool,
    shared_fallback_called: bool,
    init_step: usize,
}

impl MockExclusiveDriver {
    fn new(first_init_hr: i32) -> Self {
        Self {
            default_period_hns: 100_000,
            min_period_hns: 30_000,
            allow_float32: true,
            allow_48k_only: false,
            first_init_hr,
            retry_init_hr: HR_OK,
            aligned_frames: 192,
            reactivated_count: 0,
            init_calls: Vec::new(),
            event_bound: false,
            shared_fallback_called: false,
            init_step: 0,
        }
    }
}

impl ExclusiveDriverOps for MockExclusiveDriver {
    fn query_device_period(&mut self) -> (i64, i64) {
        (self.default_period_hns, self.min_period_hns)
    }

    fn is_format_supported_exclusive(&mut self, candidate: &ExclusiveFormatCandidate) -> bool {
        if self.allow_48k_only && candidate.sample_rate != 48_000 {
            return false;
        }
        if !self.allow_float32 && candidate.pack == PcmPackFormat::Float32 {
            return false;
        }
        true
    }

    fn initialize_exclusive(
        &mut self,
        _candidate: &ExclusiveFormatCandidate,
        event_async: bool,
        buffer_hns: i64,
        periodicity_hns: i64,
    ) -> i32 {
        self.init_calls
            .push((event_async, buffer_hns, periodicity_hns));
        let hr = if self.init_step == 0 {
            self.first_init_hr
        } else {
            self.retry_init_hr
        };
        self.init_step = self.init_step.saturating_add(1);
        hr
    }

    fn get_buffer_size(&mut self) -> Result<u32, i32> {
        Ok(self.aligned_frames)
    }

    fn reactivate_client(&mut self) -> Result<(), i32> {
        self.reactivated_count = self.reactivated_count.saturating_add(1);
        Ok(())
    }

    fn bind_event_handle(&mut self) -> Result<(), i32> {
        self.event_bound = true;
        Ok(())
    }

    fn open_shared_fallback(&mut self) -> Result<u32, PalError> {
        self.shared_fallback_called = true;
        Ok(1_024)
    }
}

pub fn test_pcm_five_formats_zero_ulp_roundtrip() -> Result<(), String> {
    let inputs = [
        0.0f32,
        -0.0f32,
        1.0f32,
        -1.0f32,
        2.5f32,
        -3.5f32,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.25f32,
        -0.5f32,
        1.0e-4f32,
    ];
    let mut digest_bytes = Vec::new();
    for pack in PcmPackFormat::NEGOTIATION_ORDER {
        let bps = pack.container_bytes();
        let mut raw = vec![0u8; inputs.len().saturating_mul(bps)];
        let packed = pack_f32_to_pcm_bytes(pack, &inputs, &mut raw);
        if packed != inputs.len() {
            return Err(format!("{pack:?} パック件数が一致しません"));
        }
        if pack == PcmPackFormat::Pcm24In32 {
            for chunk in raw.chunks_exact(4) {
                if chunk.first() != Some(&0) {
                    return Err(String::from("Pcm24In32 の下位 8-bit が 0 ではありません"));
                }
            }
        }
        digest_bytes.extend_from_slice(&raw);
        let mut decoded = vec![0.0f32; inputs.len()];
        let unpacked = unpack_pcm_bytes_to_f32(pack, &raw, &mut decoded);
        if unpacked != inputs.len() {
            return Err(format!("{pack:?} アンパック件数が一致しません"));
        }
        for &val in &decoded {
            digest_bytes.extend_from_slice(&val.to_bits().to_le_bytes());
        }
        // 0.0, -0.0, NaN, +Inf, -Inf が厳密に +0.0 (bits=0) になることを確認
        for idx in [0usize, 1, 6, 7, 8] {
            if decoded.get(idx).map(|v| v.to_bits()) != Some(0) {
                return Err(format!(
                    "{pack:?} idx={idx} のサニタイズ結果が +0.0 ではありません"
                ));
            }
        }
        // 0.25, -0.5 が 1 LSB 以内で一致
        let q_val = decoded.get(9).copied().unwrap_or(0.0);
        let h_val = decoded.get(10).copied().unwrap_or(0.0);
        if (q_val - 0.25f32).abs() > 1.0e-3f32 || (h_val + 0.5f32).abs() > 1.0e-3f32 {
            return Err(format!("{pack:?} 往復値ずれ: q={q_val}, h={h_val}"));
        }
    }
    const EXPECTED_CRC32: u32 = 0x3B37_C735;
    const EXPECTED_XXHASH64: u64 = 0xE0D7_231C_6884_B163;
    let crc = Crc32::hash_to_u32(&digest_bytes);
    let xxh = XxHash64::hash_to_u64(&digest_bytes);
    if crc != EXPECTED_CRC32 || xxh != EXPECTED_XXHASH64 {
        return Err(format!(
            "PCM 5形式往復ダイジェスト不一致: crc32=0x{crc:08X} (expected 0x{EXPECTED_CRC32:08X}), xxhash64=0x{xxh:016X} (expected 0x{EXPECTED_XXHASH64:016X})"
        ));
    }
    Console::write_line(&format!(
        "INFO: PCM 5形式往復ダイジェスト一致 crc32=0x{crc:08X} xxhash64=0x{xxh:016X}"
    ));
    Ok(())
}

pub fn test_exclusive_negotiator_state_machine() -> Result<(), String> {
    // 1. aligned_hns 整数丸め計算検証
    if compute_aligned_hns(192, 48_000) != Ok(40_000) {
        return Err(String::from(
            "192f / 48kHz の aligned_hns が 40,000 ではありません",
        ));
    }
    if compute_aligned_hns(128, 44_100) != Ok(29_025) {
        return Err(format!(
            "128f / 44.1kHz の aligned_hns 丸め値が不正: {:?}",
            compute_aligned_hns(128, 44_100)
        ));
    }

    // 2. EventAsync + 0x88890019 再アクティベート整列検証
    let req_ev = ExclusiveRequest {
        sample_rate: 48_000,
        channels: 2,
        max_sample_rate: 192_000,
        max_channels: 8,
        drive_mode: PalDriveMode::EventAsync,
        is_loopback: false,
        period_micros: Some(4_000),
        fallback_to_shared: false,
    };
    let mut drv_align = MockExclusiveDriver::new(HR_BUFFER_SIZE_NOT_ALIGNED);
    let res_align = negotiate_exclusive_client(&req_ev, &mut drv_align)
        .map_err(|_| String::from("0x88890019 再アクティベート交渉に失敗しました"))?;
    if !res_align.aligned_retried
        || drv_align.reactivated_count != 1
        || !drv_align.event_bound
        || res_align.effective_share_mode != PalShareMode::Exclusive
        || res_align.buffer_duration_hns != 40_000
        || res_align.periodicity_hns != 40_000
    {
        return Err(String::from("0x88890019 再試行後のパラメータが不正です"));
    }

    // 3. Polling: periodicity == 0 確認
    let req_poll = ExclusiveRequest {
        drive_mode: PalDriveMode::Polling,
        ..req_ev
    };
    let mut drv_poll = MockExclusiveDriver::new(HR_OK);
    let res_poll = negotiate_exclusive_client(&req_poll, &mut drv_poll)
        .map_err(|_| String::from("Polling 排他交渉に失敗しました"))?;
    if res_poll.periodicity_hns != 0 || drv_poll.event_bound {
        return Err(String::from(
            "Polling 排他時に periodicity が 0 ではありません",
        ));
    }

    // 4. Float32 非対応 + 48kHz 限定ハードウェアでの自動交渉
    let req_44k = ExclusiveRequest {
        sample_rate: 44_100,
        channels: 2,
        ..req_ev
    };
    let mut drv_fb_fmt = MockExclusiveDriver::new(HR_OK);
    drv_fb_fmt.allow_float32 = false;
    drv_fb_fmt.allow_48k_only = true;
    let res_fmt = negotiate_exclusive_client(&req_44k, &mut drv_fb_fmt)
        .map_err(|_| String::from("フォーマット自動交渉に失敗しました"))?;
    let chosen = res_fmt.format.ok_or_else(|| String::from("format None"))?;
    if chosen.sample_rate != 48_000 || chosen.pack != PcmPackFormat::Pcm32 {
        return Err(format!(
            "自動交渉結果が期待外: rate={}, pack={:?}",
            chosen.sample_rate, chosen.pack
        ));
    }

    // 5. Loopback + Exclusive 拒否 & 共有自動退避
    let req_lb_err = ExclusiveRequest {
        is_loopback: true,
        fallback_to_shared: false,
        ..req_ev
    };
    let mut drv_lb = MockExclusiveDriver::new(HR_OK);
    if negotiate_exclusive_client(&req_lb_err, &mut drv_lb) != Err(PalError::UnsupportedFormat) {
        return Err(String::from(
            "Loopback + Exclusive (fallback=false) が拒否されません",
        ));
    }
    let req_lb_fb = ExclusiveRequest {
        is_loopback: true,
        fallback_to_shared: true,
        ..req_ev
    };
    let res_lb_fb = negotiate_exclusive_client(&req_lb_fb, &mut drv_lb)
        .map_err(|_| String::from("Loopback + Exclusive 共有退避失敗"))?;
    if res_lb_fb.effective_share_mode != PalShareMode::Shared || !drv_lb.shared_fallback_called {
        return Err(String::from(
            "Loopback 排他退避時に Shared に切り替わりません",
        ));
    }

    // 6. DEVICE_IN_USE / EXCLUSIVE_NOT_ALLOWED -> エラー / Shared 退避
    let mut drv_busy = MockExclusiveDriver::new(HR_DEVICE_IN_USE);
    if negotiate_exclusive_client(&req_ev, &mut drv_busy) != Err(PalError::DeviceInUse) {
        return Err(String::from("0x8889000A が DeviceInUse になりません"));
    }
    let mut drv_denied = MockExclusiveDriver::new(HR_EXCLUSIVE_NOT_ALLOWED);
    if negotiate_exclusive_client(&req_ev, &mut drv_denied)
        != Err(PalError::ExclusiveModeUnavailable)
    {
        return Err(String::from(
            "0x8889000E が ExclusiveModeUnavailable になりません",
        ));
    }
    let req_busy_fb = ExclusiveRequest {
        fallback_to_shared: true,
        ..req_ev
    };
    let mut drv_busy_fb = MockExclusiveDriver::new(HR_DEVICE_IN_USE);
    let res_busy_fb = negotiate_exclusive_client(&req_busy_fb, &mut drv_busy_fb)
        .map_err(|_| String::from("DEVICE_IN_USE 共有退避失敗"))?;
    if res_busy_fb.effective_share_mode != PalShareMode::Shared
        || !drv_busy_fb.shared_fallback_called
    {
        return Err(String::from("DEVICE_IN_USE 退避時に Shared になりません"));
    }
    Ok(())
}

pub fn test_windows_exclusive_live_probe() -> Result<(), String> {
    if !is_wasapi_output_implemented() {
        Console::write_line("INFO: Windows 以外のため WASAPI 排他実機プローブをスキップ");
        return Ok(());
    }

    // 1. 排他再生プローブ（許可時は Exclusive、競合・不在時は決定論エラー）
    let out_ex_opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_target(OutputTarget::Hardware)
        .with_drive_mode(DriveMode::EventAsync)
        .with_windows(
            WindowsOutputOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_period_micros(10_000)
                .with_exclusive_fallback_to_shared(false),
        );
    match AudioOutputStream::create(&out_ex_opts) {
        Ok(mut st) => {
            if st.effective_share_mode() != ShareMode::Exclusive {
                st.close();
                return Err(String::from(
                    "排他再生成功時に effective_share_mode が Exclusive ではありません",
                ));
            }
            let _ = st.write_frames_f32(&[0.0f32; 128]);
            let buf_frames = st.hardware_buffer_frames();
            st.close();
            Console::write_line(&format!(
                "INFO: WASAPI 排他再生ライブ確認済み (buffer_frames={buf_frames:?})"
            ));
        }
        Err(err) => {
            if !matches!(
                err.kind(),
                AudioErrorKind::DeviceInUse
                    | AudioErrorKind::ExclusiveModeUnavailable
                    | AudioErrorKind::UnsupportedFormat
                    | AudioErrorKind::DeviceUnavailable
            ) {
                return Err(format!("排他再生エラー種別が想定外: {:?}", err.kind()));
            }
            Console::write_line(&format!(
                "INFO: WASAPI 排他再生不可（想定内）: {:?}",
                err.kind()
            ));
        }
    }

    // 2. 共有自動退避付き排他再生プローブ
    let out_fb_opts = out_ex_opts.with_windows(
        WindowsOutputOptions::new()
            .with_share_mode(ShareMode::Exclusive)
            .with_exclusive_fallback_to_shared(true),
    );
    match AudioOutputStream::create(&out_fb_opts) {
        Ok(mut st) => {
            let mode = st.effective_share_mode();
            st.close();
            Console::write_line(&format!(
                "INFO: WASAPI 排他+共有退避オープン成功 (mode={mode:?})"
            ));
        }
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "排他+共有退避失敗エラー種別が想定外: {:?}",
                    err.kind()
                ));
            }
            Console::write_line("INFO: 既定再生デバイス不在のため共有退避プローブ完了");
        }
    }

    // 3. 録音側 Loopback + Exclusive (fallback=false -> UnsupportedFormat, fallback=true -> Shared)
    let lb_err_opts = AudioCaptureOptions::new()
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Loopback)
        .with_windows(
            WindowsCaptureOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_fallback_to_shared(false),
        );
    let lb_res = AudioCaptureStream::create(&lb_err_opts);
    if !matches!(
        lb_res.err().map(|e| e.kind()),
        Some(AudioErrorKind::UnsupportedFormat | AudioErrorKind::DeviceUnavailable)
    ) {
        return Err(String::from("Loopback + Exclusive が拒否されませんでした"));
    }

    let lb_fb_opts = AudioCaptureOptions::new()
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Loopback)
        .with_windows(
            WindowsCaptureOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_fallback_to_shared(true),
        );
    match AudioCaptureStream::create(&lb_fb_opts) {
        Ok(mut cap) => {
            if cap.effective_share_mode() != ShareMode::Shared {
                cap.close();
                return Err(String::from(
                    "Loopback + Exclusive 共有退避成功時に effective_share_mode が Shared ではありません",
                ));
            }
            cap.close();
            Console::write_line("INFO: WASAPI Loopback 排他+共有退避オープン成功 (mode=Shared)");
        }
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "Loopback 排他+共有退避失敗エラー種別が想定外: {:?}",
                    err.kind()
                ));
            }
            Console::write_line("INFO: 既定ループバックデバイス不在のため共有退避プローブ完了");
        }
    }

    // 4. 録音側 Microphone + Exclusive ライブプローブ ＆ 共有退避確認
    let mic_ex_opts = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Microphone)
        .with_drive_mode(DriveMode::EventAsync)
        .with_windows(
            WindowsCaptureOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_period_micros(10_000)
                .with_exclusive_fallback_to_shared(false),
        );
    match AudioCaptureStream::create(&mic_ex_opts) {
        Ok(mut cap) => {
            if cap.effective_share_mode() != ShareMode::Exclusive {
                cap.close();
                return Err(String::from(
                    "排他マイク録音成功時に effective_share_mode が Exclusive ではありません",
                ));
            }
            let mut buf = [0.0f32; 64];
            let _ = cap.read_frames_f32(&mut buf);
            let buf_frames = cap.hardware_buffer_frames();
            cap.close();
            Console::write_line(&format!(
                "INFO: WASAPI 排他マイク録音ライブ確認済み (buffer_frames={buf_frames:?})"
            ));
        }
        Err(err) => {
            if !matches!(
                err.kind(),
                AudioErrorKind::DeviceInUse
                    | AudioErrorKind::ExclusiveModeUnavailable
                    | AudioErrorKind::UnsupportedFormat
                    | AudioErrorKind::DeviceUnavailable
            ) {
                return Err(format!(
                    "排他マイク録音エラー種別が想定外: {:?}",
                    err.kind()
                ));
            }
            Console::write_line(&format!(
                "INFO: WASAPI 排他マイク録音不可（想定内）: {:?}",
                err.kind()
            ));
        }
    }

    let mic_fb_opts = mic_ex_opts.with_windows(
        WindowsCaptureOptions::new()
            .with_share_mode(ShareMode::Exclusive)
            .with_exclusive_fallback_to_shared(true),
    );
    match AudioCaptureStream::create(&mic_fb_opts) {
        Ok(mut cap) => {
            let mode = cap.effective_share_mode();
            cap.close();
            Console::write_line(&format!(
                "INFO: WASAPI マイク排他+共有退避オープン成功 (mode={mode:?})"
            ));
        }
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "マイク排他+共有退避失敗エラー種別が想定外: {:?}",
                    err.kind()
                ));
            }
            Console::write_line("INFO: 既定マイク不在のため共有退避プローブ完了");
        }
    }
    Ok(())
}
