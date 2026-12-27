use alloc::format;
use alloc::string::String;
use alloc::vec;
use dotrs::System::Console;
use dotrs::System::Threading::sleep_ms;
use dotrs_audio::{
    ActiveBackend, AudioCaptureOptions, AudioCaptureStream, AudioErrorKind, AudioOutputOptions,
    AudioOutputStream, AudioQuota, CaptureMode, CaptureTarget, DeviceFallbackPolicy, DriveMode,
    LinuxBackendPolicy, LinuxCaptureOptions, OutputTarget, StreamState, encode_wav_pcm16_from_f32,
    is_alsa_output_implemented, is_pulse_output_implemented, is_wasapi_output_implemented,
};

const WAIT_STEP_MS: u32 = 10;
const MAX_WAIT_STEPS: usize = 35;
const SILENCE_RENDER_FRAMES: usize = 16_384;

fn start_silent_render_driver() -> Option<AudioOutputStream> {
    let out_opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_buffer_frames(SILENCE_RENDER_FRAMES)
        .with_target(OutputTarget::Hardware)
        .with_drive_mode(DriveMode::EventAsync)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
    let mut out_stream = AudioOutputStream::create(&out_opts).ok()?;
    let silence = vec![f32::from_bits(0); SILENCE_RENDER_FRAMES];
    let _ = out_stream.write_frames_f32(&silence);
    Some(out_stream)
}

fn wait_for_capture_frames(stream: &AudioCaptureStream, min_frames: usize) -> bool {
    let mut step = 0usize;
    while step < MAX_WAIT_STEPS {
        if stream.buffered_frames() >= min_frames {
            return true;
        }
        sleep_ms(WAIT_STEP_MS);
        step = step.saturating_add(1);
    }
    stream.buffered_frames() >= min_frames
}

fn verify_samples_sanitized(samples: &[f32]) -> Result<(), String> {
    for (idx, &s) in samples.iter().enumerate() {
        if !s.is_finite() {
            return Err(format!("非有限サンプルを検出しました: idx={idx}"));
        }
        if !(-1.0f32..=1.0f32).contains(&s) {
            return Err(format!(
                "[-1.0, 1.0] 範囲外のサンプルを検出しました: idx={idx}, val={s}"
            ));
        }
        if s.to_bits() == (-0.0f32).to_bits() {
            return Err(format!("-0.0 サンプルを検出しました: idx={idx}"));
        }
    }
    Ok(())
}

fn verify_fallback_to_null(opts: &AudioCaptureOptions, label: &str) -> Result<(), String> {
    let fb_opts = opts
        .clone()
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut fb = AudioCaptureStream::create(&fb_opts)
        .map_err(|_| format!("{label}: FallbackToNull 退避生成に失敗しました"))?;
    if fb.active_target() != CaptureTarget::Null
        || fb.active_backend() != ActiveBackend::Null
        || !fb.is_fallback_active()
    {
        fb.close();
        return Err(format!("{label}: Null 自動退避状態が不正です"));
    }
    let pumped = fb
        .pump_device_frames(16)
        .map_err(|_| format!("{label}: Null 退避ポンプに失敗しました"))?;
    let ch = fb.app_format().channels() as usize;
    let mut out = vec![1.0f32; 16usize.saturating_mul(ch)];
    let read = fb
        .read_frames_f32(&mut out)
        .map_err(|_| format!("{label}: Null 退避読み出しに失敗しました"))?;
    fb.close();
    if pumped != 16 || read != 16 || out.iter().any(|v| v.to_bits() != 0) {
        return Err(format!("{label}: Null 退避出力が無音ではありません"));
    }
    Ok(())
}

fn backend_matches_policy(backend: ActiveBackend, policy: LinuxBackendPolicy) -> bool {
    if is_wasapi_output_implemented() {
        return backend == ActiveBackend::Wasapi;
    }
    match policy {
        LinuxBackendPolicy::PulseSocketOnly => backend == ActiveBackend::PulseSocket,
        LinuxBackendPolicy::AlsaOnly => {
            backend == ActiveBackend::AlsaLib || backend == ActiveBackend::AlsaIoctl
        }
        LinuxBackendPolicy::PulseThenAlsa | LinuxBackendPolicy::AlsaThenPulse => matches!(
            backend,
            ActiveBackend::PulseSocket | ActiveBackend::AlsaLib | ActiveBackend::AlsaIoctl
        ),
    }
}

pub fn test_linux_capture_codecs_framing_and_mock() -> Result<(), String> {
    dotrs_audio_pal::verify_linux_capture_codecs_and_framing()
        .map_err(|msg| format!("PCM デコーダ / Pulse フレーマー自己検証失敗: {msg}"))?;

    if is_pulse_output_implemented() {
        dotrs_audio_pal::verify_linux_pulse_capture_mock_session()
            .map_err(|msg| format!("Linux 模擬 PulseAudio 往復自己検証失敗: {msg}"))?;
        Console::write_line(
            "INFO: Linux 模擬 PulseAudio socketpair 往復自己検証 PASS (シナリオ A/B/C)",
        );
    } else {
        Console::write_line(
            "INFO: Linux 対象外環境のため PCM 6 形式・フレーマー自己検証のみ実行 (模擬ソケットはスキップ)",
        );
    }
    Ok(())
}

fn run_policy_matrix_case(
    policy: LinuxBackendPolicy,
    capture_mode: CaptureMode,
    drive_mode: DriveMode,
    use_override: bool,
) -> Result<(), String> {
    let label = format!("{policy:?}/{capture_mode:?}/{drive_mode:?}/ovr={use_override}");
    let linux_opts = if use_override {
        LinuxCaptureOptions::new()
            .with_backend(policy)
            .with_drive_mode_override(drive_mode)
            .with_capture_mode_override(capture_mode)
    } else {
        LinuxCaptureOptions::new().with_backend(policy)
    };
    let base_drive = if use_override {
        match drive_mode {
            DriveMode::EventAsync => DriveMode::Polling,
            DriveMode::Polling => DriveMode::EventAsync,
        }
    } else {
        drive_mode
    };
    let base_mode = if use_override {
        match capture_mode {
            CaptureMode::Microphone => CaptureMode::Loopback,
            CaptureMode::Loopback => CaptureMode::Microphone,
        }
    } else {
        capture_mode
    };

    let opts = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_buffer_frames(8_192)
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(base_mode)
        .with_drive_mode(base_drive)
        .with_linux(linux_opts)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);

    if opts.effective_linux_drive_mode() != drive_mode
        || opts.effective_linux_capture_mode() != capture_mode
    {
        return Err(format!("{label}: Linux 実効オプション解決が一致しません"));
    }

    let mut cap = match AudioCaptureStream::create(&opts) {
        Ok(s) => s,
        Err(err) => {
            if err.kind() == AudioErrorKind::BackendUnavailable
                && (is_pulse_output_implemented()
                    || is_alsa_output_implemented()
                    || is_wasapi_output_implemented())
            {
                return Err(format!("{label}: BackendUnavailable が返されました"));
            }
            if err.kind() != AudioErrorKind::DeviceUnavailable
                && err.kind() != AudioErrorKind::BackendUnavailable
            {
                return Err(format!(
                    "{label}: 不在時エラー種別が不正です: {:?}",
                    err.kind()
                ));
            }
            verify_fallback_to_null(&opts, &label)?;
            Console::write_line(&format!(
                "INFO: {label} 不在のため DeviceUnavailable と Null 退避を確認"
            ));
            return Ok(());
        }
    };

    let backend = cap.active_backend();
    if cap.active_target() != CaptureTarget::Hardware
        || cap.is_fallback_active()
        || !backend_matches_policy(backend, policy)
    {
        cap.close();
        return Err(format!(
            "{label}: active_backend がポリシーと整合しません: {backend:?}"
        ));
    }

    let _ = wait_for_capture_frames(&cap, 16);
    let read_target = cap.available_read_frames().min(128);
    let sample_len = read_target.saturating_mul(2);
    let mut f32_buf = vec![0.0f32; sample_len];
    let got_f32 = cap
        .read_frames_f32(&mut f32_buf)
        .map_err(|_| format!("{label}: read_frames_f32 に失敗しました"))?;
    if let Some(valid) = f32_buf.get(..got_f32.saturating_mul(2)) {
        verify_samples_sanitized(valid)?;
    }

    let mut i16_buf = vec![0i16; 64];
    let _ = cap
        .read_frames_i16(&mut i16_buf)
        .map_err(|_| format!("{label}: read_frames_i16 に失敗しました"))?;
    let dev_fmt = cap.device_format();
    cap.close();
    if cap.state() != StreamState::Closed {
        return Err(format!("{label}: close 後に Closed になりませんでした"));
    }
    Console::write_line(&format!(
        "INFO: {label} 実機確認済み (backend={backend:?}, device={}Hz/{}ch, read={got_f32})",
        dev_fmt.sample_rate(),
        dev_fmt.channels()
    ));
    Ok(())
}

pub fn test_linux_capture_policy_matrix() -> Result<(), String> {
    let mut render_guard = if is_pulse_output_implemented() {
        start_silent_render_driver()
    } else {
        None
    };

    let policies = [
        LinuxBackendPolicy::PulseThenAlsa,
        LinuxBackendPolicy::AlsaThenPulse,
        LinuxBackendPolicy::PulseSocketOnly,
        LinuxBackendPolicy::AlsaOnly,
    ];
    let modes = [CaptureMode::Microphone, CaptureMode::Loopback];
    let drives = [DriveMode::EventAsync, DriveMode::Polling];

    let mut outcome: Result<(), String> = Ok(());
    'all: for policy in policies {
        for mode in modes {
            for drive in drives {
                let use_override = matches!(policy, LinuxBackendPolicy::AlsaThenPulse);
                if let Err(err) = run_policy_matrix_case(policy, mode, drive, use_override) {
                    outcome = Err(err);
                    break 'all;
                }
            }
        }
    }

    if let Some(mut out) = render_guard.take() {
        out.close();
    }
    outcome
}

fn run_linux_resample_and_lifecycle(app_rate: u32, app_ch: u16) -> Result<(), String> {
    let label = format!("LinuxCapture/{app_rate}Hz/{app_ch}ch");
    let opts = AudioCaptureOptions::new()
        .with_sample_rate(app_rate)
        .with_channels(app_ch)
        .with_buffer_frames(8_192)
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Loopback)
        .with_drive_mode(DriveMode::EventAsync)
        .with_linux(LinuxCaptureOptions::new().with_backend(LinuxBackendPolicy::PulseThenAlsa))
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);

    let mut cap = match AudioCaptureStream::create(&opts) {
        Ok(s) => s,
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable
                && err.kind() != AudioErrorKind::BackendUnavailable
            {
                return Err(format!("{label}: 不在エラー種別不正: {:?}", err.kind()));
            }
            verify_fallback_to_null(&opts, &label)?;
            Console::write_line(&format!("INFO: {label} 不在のため Null 退避を確認"));
            return Ok(());
        }
    };

    if wait_for_capture_frames(&cap, 16) {
        let frames = cap.available_read_frames().min(128);
        let sample_len = frames.saturating_mul(app_ch as usize);
        let mut buf = vec![0.0f32; sample_len];
        let got = cap
            .read_frames_f32(&mut buf)
            .map_err(|_| format!("{label}: read_frames_f32 失敗"))?;
        if got > 0
            && let Some(valid) = buf.get(..got.saturating_mul(app_ch as usize))
        {
            verify_samples_sanitized(valid)?;
            let quota = AudioQuota::new();
            let wav = encode_wav_pcm16_from_f32(valid, app_rate, app_ch, &quota)
                .map_err(|_| format!("{label}: RIFF WAVE 変換失敗"))?;
            if wav.get(0..4) != Some(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
                cap.close();
                return Err(format!("{label}: WAV ヘッダ不正"));
            }
        }
    }

    cap.pause().map_err(|_| format!("{label}: pause 失敗"))?;
    if cap.state() != StreamState::Paused {
        cap.close();
        return Err(format!("{label}: pause 後に Paused になりません"));
    }
    cap.resume().map_err(|_| format!("{label}: resume 失敗"))?;
    if cap.state() != StreamState::Running {
        cap.close();
        return Err(format!("{label}: resume 後に Running になりません"));
    }

    cap.simulate_disconnect();
    if cap.state() != StreamState::Disconnected {
        cap.close();
        return Err(format!("{label}: 切断後に Disconnected になりません"));
    }
    let mut drain = vec![0.0f32; 256usize.saturating_mul(app_ch as usize)];
    for _ in 0..64 {
        match cap.read_frames_f32(&mut drain) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if e.kind() == AudioErrorKind::StreamDisconnected => break,
            Err(_) => {
                cap.close();
                return Err(format!("{label}: 切断後ドレイン失敗"));
            }
        }
    }
    if cap.read_frames_f32(&mut drain).err().map(|e| e.kind())
        != Some(AudioErrorKind::StreamDisconnected)
    {
        cap.close();
        return Err(format!(
            "{label}: 空後の読み出しが StreamDisconnected になりません"
        ));
    }
    let dev_fmt = cap.device_format();
    let backend = cap.active_backend();
    cap.close();

    let fb_opts = opts
        .clone()
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut fb_cap = AudioCaptureStream::create(&fb_opts)
        .map_err(|_| format!("{label}: FallbackToNull 起動失敗"))?;
    fb_cap.simulate_disconnect();
    if fb_cap.active_target() != CaptureTarget::Null
        || fb_cap.active_backend() != ActiveBackend::Null
        || !fb_cap.is_fallback_active()
        || fb_cap.state() != StreamState::Running
    {
        fb_cap.close();
        return Err(format!("{label}: 切断時 FallbackToNull 状態不正"));
    }
    fb_cap.close();

    Console::write_line(&format!(
        "INFO: {label} ライフサイクル確認済み (backend={backend:?}, device={}Hz/{}ch)",
        dev_fmt.sample_rate(),
        dev_fmt.channels()
    ));
    Ok(())
}

pub fn test_linux_capture_resample_and_lifecycle() -> Result<(), String> {
    if !is_pulse_output_implemented() && !is_alsa_output_implemented() {
        Console::write_line("INFO: Linux 対象外環境のため Linux 録音ライフサイクル検証をスキップ");
        return Ok(());
    }
    let mut render_guard = start_silent_render_driver();
    let r1 = run_linux_resample_and_lifecycle(16_000, 1);
    let r2 = run_linux_resample_and_lifecycle(48_000, 2);
    if let Some(mut out) = render_guard.take() {
        out.close();
    }
    r1?;
    r2
}
