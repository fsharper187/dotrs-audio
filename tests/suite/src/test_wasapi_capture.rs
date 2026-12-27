use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::Threading::sleep_ms;
use dotrs_audio::{
    ActiveBackend, AudioCaptureOptions, AudioCaptureStream, AudioErrorKind, AudioOutputOptions,
    AudioOutputStream, AudioQuota, CaptureMode, CaptureTarget, DeviceFallbackPolicy, DriveMode,
    OutputTarget, ShareMode, StreamState, WindowsCaptureOptions, encode_wav_pcm16_from_f32,
    is_native_output_implemented, is_wasapi_output_implemented,
};

const WAIT_STEP_MS: u32 = 10;
const MAX_WAIT_STEPS: usize = 30;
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

fn check_open_err_kind(
    err_kind: AudioErrorKind,
    opts: &AudioCaptureOptions,
    label: &str,
) -> Result<(), String> {
    let expected = if is_wasapi_output_implemented() {
        AudioErrorKind::DeviceUnavailable
    } else {
        AudioErrorKind::BackendUnavailable
    };
    if err_kind != expected {
        return Err(format!(
            "{label}: エラー種別不一致 (got={err_kind:?}, expected={expected:?})"
        ));
    }
    verify_fallback_to_null(opts, label)
}

pub fn test_wasapi_capture_exclusive_rejection() -> Result<(), String> {
    if !is_native_output_implemented() {
        let opts = AudioCaptureOptions::new()
            .with_target(CaptureTarget::Hardware)
            .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
        if AudioCaptureStream::create(&opts).err().map(|e| e.kind())
            != Some(AudioErrorKind::BackendUnavailable)
        {
            return Err(String::from(
                "未実装環境で BackendUnavailable が返されません",
            ));
        }
        return Ok(());
    }
    if !is_wasapi_output_implemented() {
        Console::write_line(
            "INFO: Windows WASAPI 対象外環境のため ShareMode::Exclusive 録音拒否検証をスキップ",
        );
        return Ok(());
    }
    // Loopback + Exclusive は常に非対応（fallback_to_shared = false 時）
    let lb_err = AudioCaptureOptions::new()
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Loopback)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError)
        .with_windows(
            WindowsCaptureOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_fallback_to_shared(false),
        );
    if !matches!(
        AudioCaptureStream::create(&lb_err).err().map(|e| e.kind()),
        Some(AudioErrorKind::UnsupportedFormat | AudioErrorKind::DeviceUnavailable)
    ) {
        return Err(String::from(
            "Loopback + Exclusive（ReturnError）の拒否種別が不正です",
        ));
    }
    let lb_fb = lb_err.with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    match AudioCaptureStream::create(&lb_fb) {
        Ok(mut st) => {
            let is_null = st.active_target() == CaptureTarget::Null && st.is_fallback_active();
            st.close();
            if !is_null {
                return Err(String::from(
                    "Loopback + Exclusive（FallbackToNull）で不正な実機オープンが成功しました",
                ));
            }
        }
        Err(err) => {
            if err.kind() != AudioErrorKind::UnsupportedFormat {
                return Err(format!(
                    "Loopback + Exclusive（FallbackToNull）が UnsupportedFormat を返しません: {:?}",
                    err.kind()
                ));
            }
        }
    }
    // Microphone + Exclusive は成功時は Exclusive、不可時は決定論エラー
    let mic_ex = AudioCaptureOptions::new()
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Microphone)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError)
        .with_windows(
            WindowsCaptureOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_fallback_to_shared(false),
        );
    match AudioCaptureStream::create(&mic_ex) {
        Ok(mut st) => {
            if st.effective_share_mode() != ShareMode::Exclusive {
                st.close();
                return Err(String::from(
                    "Microphone + Exclusive 成功時に effective_share_mode が Exclusive ではありません",
                ));
            }
            st.close();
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
                    "Microphone + Exclusive エラー種別が想定外です: {:?}",
                    err.kind()
                ));
            }
        }
    }
    Ok(())
}

fn run_loopback_event_case(app_rate: u32, app_ch: u16) -> Result<(), String> {
    let label = format!("Loopback/EventAsync({app_rate}Hz/{app_ch}ch)");
    let opts = AudioCaptureOptions::new()
        .with_sample_rate(app_rate)
        .with_channels(app_ch)
        .with_buffer_frames(8_192)
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Loopback)
        .with_drive_mode(DriveMode::EventAsync)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);

    let mut cap = match AudioCaptureStream::create(&opts) {
        Ok(s) => s,
        Err(err) => {
            check_open_err_kind(err.kind(), &opts, &label)?;
            Console::write_line(&format!("INFO: {label} 不在/未実装のため Null 退避を確認"));
            return Ok(());
        }
    };

    if cap.active_backend() != ActiveBackend::Wasapi
        || cap.active_target() != CaptureTarget::Hardware
        || cap.is_fallback_active()
        || cap.device_format().sample_rate() == 0
        || cap.device_format().channels() == 0
    {
        cap.close();
        return Err(format!("{label}: 実機起動後の状態・フォーマットが不正です"));
    }

    if !wait_for_capture_frames(&cap, 32) {
        cap.close();
        return Err(format!(
            "{label}: 待機上限内に実機フレームが到着しませんでした"
        ));
    }

    let read_target = cap.available_read_frames().min(256);
    let sample_len = read_target.saturating_mul(app_ch as usize);
    let mut f32_buf = vec![0.0f32; sample_len];
    let got_f32 = cap
        .read_frames_f32(&mut f32_buf)
        .map_err(|_| format!("{label}: read_frames_f32 に失敗しました"))?;
    if got_f32 == 0 {
        cap.close();
        return Err(format!("{label}: f32 読み出しフレーム数が 0 です"));
    }
    let valid_f32_len = got_f32.saturating_mul(app_ch as usize);
    let Some(valid_f32) = f32_buf.get(..valid_f32_len) else {
        cap.close();
        return Err(format!("{label}: 有効サンプルスライス取得に失敗しました"));
    };
    verify_samples_sanitized(valid_f32)?;

    let quota = AudioQuota::new();
    let wav = encode_wav_pcm16_from_f32(valid_f32, app_rate, app_ch, &quota)
        .map_err(|_| format!("{label}: RIFF WAVE 変換に失敗しました"))?;
    if wav.get(0..4) != Some(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
        cap.close();
        return Err(format!("{label}: 変換後 WAV ヘッダが不正です"));
    }

    let mut i16_buf = vec![0i16; 64usize.saturating_mul(app_ch as usize)];
    let _ = cap
        .read_frames_i16(&mut i16_buf)
        .map_err(|_| format!("{label}: read_frames_i16 に失敗しました"))?;

    let _ = cap
        .pump_device_frames(16)
        .map_err(|_| format!("{label}: pump_device_frames が失敗しました"))?;

    cap.pause()
        .map_err(|_| format!("{label}: pause に失敗しました"))?;
    if cap.state() != StreamState::Paused {
        cap.close();
        return Err(format!("{label}: pause 後に Paused へ遷移しませんでした"));
    }
    cap.resume()
        .map_err(|_| format!("{label}: resume に失敗しました"))?;
    if cap.state() != StreamState::Running {
        cap.close();
        return Err(format!("{label}: resume 後に Running へ復帰しませんでした"));
    }
    let _ = wait_for_capture_frames(&cap, 16);

    cap.simulate_disconnect();
    if cap.state() != StreamState::Disconnected {
        cap.close();
        return Err(format!(
            "{label}: 切断後に Disconnected へ遷移しませんでした"
        ));
    }
    // 切断前に蓄積済みのフレームは最後まで回収できること
    let mut drain_buf = vec![0.0f32; 512usize.saturating_mul(app_ch as usize)];
    let mut drained_total = 0usize;
    let mut guard = 0usize;
    while guard < 128 {
        match cap.read_frames_f32(&mut drain_buf) {
            Ok(0) => break,
            Ok(n) => {
                drained_total = drained_total.saturating_add(n);
            }
            Err(e) if e.kind() == AudioErrorKind::StreamDisconnected => break,
            Err(_) => {
                cap.close();
                return Err(format!("{label}: 切断後の蓄積フレーム回収に失敗しました"));
            }
        }
        guard = guard.saturating_add(1);
    }
    if cap.read_frames_f32(&mut drain_buf).err().map(|e| e.kind())
        != Some(AudioErrorKind::StreamDisconnected)
    {
        cap.close();
        return Err(format!(
            "{label}: 空後の読み出しが StreamDisconnected になりません"
        ));
    }
    let dev_fmt = cap.device_format();
    cap.close();

    // FallbackToNull での切断安全退避も検証する
    let fb_opts = opts.with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut fb_cap = AudioCaptureStream::create(&fb_opts)
        .map_err(|_| format!("{label}: FallbackToNull 実機起動に失敗しました"))?;
    fb_cap.simulate_disconnect();
    if fb_cap.active_target() != CaptureTarget::Null
        || fb_cap.active_backend() != ActiveBackend::Null
        || !fb_cap.is_fallback_active()
        || fb_cap.state() != StreamState::Running
    {
        fb_cap.close();
        return Err(format!("{label}: 切断時 FallbackToNull 退避状態が不正です"));
    }
    fb_cap.close();

    Console::write_line(&format!(
        "INFO: WASAPI {label} 実機確認済み (device={}Hz/{}ch, drained={drained_total})",
        dev_fmt.sample_rate(),
        dev_fmt.channels()
    ));
    Ok(())
}

pub fn test_wasapi_loopback_event_async_and_safety() -> Result<(), String> {
    if !is_wasapi_output_implemented() {
        Console::write_line(
            "INFO: Windows WASAPI 対象外環境のため WASAPI Loopback EventAsync 検証をスキップ",
        );
        return Ok(());
    }
    let mut render_guard = start_silent_render_driver();
    let res1 = run_loopback_event_case(16_000, 1);
    let res2 = run_loopback_event_case(48_000, 2);
    if let Some(mut out) = render_guard.take() {
        out.close();
    }
    res1?;
    res2
}

pub fn test_wasapi_loopback_polling_and_idle_shutdown() -> Result<(), String> {
    if !is_wasapi_output_implemented() {
        Console::write_line(
            "INFO: Windows WASAPI 対象外環境のため WASAPI Loopback Polling 検証をスキップ",
        );
        return Ok(());
    }
    // 出力ストリーム未起動（アイドル）状態での非ブロッキング読み出し＆高速クローズ
    let idle_opts = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_buffer_frames(4_096)
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Loopback)
        .with_drive_mode(DriveMode::EventAsync)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
    match AudioCaptureStream::create(&idle_opts) {
        Ok(mut idle_cap) => {
            let mut buf = [0.0f32; 128];
            let _ = idle_cap
                .read_frames_f32(&mut buf)
                .map_err(|_| String::from("Loopback アイドル読み出しに失敗しました"))?;
            idle_cap
                .pause()
                .map_err(|_| String::from("Loopback アイドル pause に失敗しました"))?;
            idle_cap.close();
        }
        Err(err) => {
            check_open_err_kind(err.kind(), &idle_opts, "Loopback/Idle")?;
        }
    }

    // 無音レンダー駆動下での Polling（共通設定 + Windows 個別上書き）
    let mut render_guard = start_silent_render_driver();
    let poll_cases = [
        (
            "Loopback/Polling(common)",
            AudioCaptureOptions::new()
                .with_sample_rate(16_000)
                .with_channels(1)
                .with_buffer_frames(8_192)
                .with_target(CaptureTarget::Hardware)
                .with_capture_mode(CaptureMode::Loopback)
                .with_drive_mode(DriveMode::Polling)
                .with_fallback_policy(DeviceFallbackPolicy::ReturnError),
        ),
        (
            "Loopback/Polling(override)",
            AudioCaptureOptions::new()
                .with_sample_rate(48_000)
                .with_channels(2)
                .with_buffer_frames(8_192)
                .with_target(CaptureTarget::Hardware)
                .with_capture_mode(CaptureMode::Loopback)
                .with_drive_mode(DriveMode::EventAsync)
                .with_windows(
                    WindowsCaptureOptions::new().with_drive_mode_override(DriveMode::Polling),
                )
                .with_fallback_policy(DeviceFallbackPolicy::ReturnError),
        ),
    ];

    let mut outcome: Result<(), String> = Ok(());
    for (label, opts) in poll_cases {
        let mut cap = match AudioCaptureStream::create(&opts) {
            Ok(s) => s,
            Err(err) => {
                if let Err(e) = check_open_err_kind(err.kind(), &opts, label) {
                    outcome = Err(e);
                    break;
                }
                Console::write_line(&format!("INFO: {label} 不在/未実装のため Null 退避を確認"));
                continue;
            }
        };
        if cap.active_backend() != ActiveBackend::Wasapi || !wait_for_capture_frames(&cap, 32) {
            cap.close();
            outcome = Err(format!("{label}: 実機 Polling フレーム回収に失敗しました"));
            break;
        }
        let ch = opts.channels() as usize;
        let frames = cap.available_read_frames().min(256);
        let mut samples = vec![0.0f32; frames.saturating_mul(ch)];
        let got = match cap.read_frames_f32(&mut samples) {
            Ok(n) => n,
            Err(_) => {
                cap.close();
                outcome = Err(format!("{label}: read_frames_f32 に失敗しました"));
                break;
            }
        };
        let valid_len = got.saturating_mul(ch);
        if let Some(valid) = samples.get(..valid_len) {
            if let Err(e) = verify_samples_sanitized(valid) {
                cap.close();
                outcome = Err(format!("{label}: {e}"));
                break;
            }
        }
        let dev_fmt = cap.device_format();
        cap.close();
        Console::write_line(&format!(
            "INFO: WASAPI {label} 実機確認済み (device={}Hz/{}ch, read={got})",
            dev_fmt.sample_rate(),
            dev_fmt.channels()
        ));
    }

    if let Some(mut out) = render_guard.take() {
        out.close();
    }
    outcome
}

pub fn test_wasapi_microphone_event_and_polling() -> Result<(), String> {
    if !is_wasapi_output_implemented() {
        Console::write_line(
            "INFO: Windows WASAPI 対象外環境のため WASAPI Microphone 検証をスキップ",
        );
        return Ok(());
    }
    let modes = [
        ("Microphone/EventAsync", DriveMode::EventAsync),
        ("Microphone/Polling", DriveMode::Polling),
    ];
    for (label, drive_mode) in modes {
        let opts = AudioCaptureOptions::new()
            .with_sample_rate(48_000)
            .with_channels(1)
            .with_buffer_frames(8_192)
            .with_target(CaptureTarget::Hardware)
            .with_capture_mode(CaptureMode::Microphone)
            .with_drive_mode(drive_mode)
            .with_fallback_policy(DeviceFallbackPolicy::ReturnError);

        let mut cap = match AudioCaptureStream::create(&opts) {
            Ok(s) => s,
            Err(err) => {
                check_open_err_kind(err.kind(), &opts, label)?;
                Console::write_line(&format!(
                    "INFO: {label} マイク不在/拒否/未実装のため Null 退避を確認"
                ));
                continue;
            }
        };

        if cap.active_backend() != ActiveBackend::Wasapi
            || cap.active_target() != CaptureTarget::Hardware
            || cap.is_fallback_active()
        {
            cap.close();
            return Err(format!("{label}: 実機起動状態が不正です"));
        }
        let _ = wait_for_capture_frames(&cap, 16);
        let mut buf: Vec<f32> = vec![0.0f32; 256];
        let got = cap
            .read_frames_f32(&mut buf)
            .map_err(|_| format!("{label}: read_frames_f32 に失敗しました"))?;
        if let Some(valid) = buf.get(..got) {
            verify_samples_sanitized(valid)?;
        }
        cap.pause()
            .map_err(|_| format!("{label}: pause に失敗しました"))?;
        cap.resume()
            .map_err(|_| format!("{label}: resume に失敗しました"))?;
        let dev_fmt = cap.device_format();
        cap.close();
        Console::write_line(&format!(
            "INFO: WASAPI {label} 実機確認済み (device={}Hz/{}ch, read={got})",
            dev_fmt.sample_rate(),
            dev_fmt.channels()
        ));
    }
    Ok(())
}
