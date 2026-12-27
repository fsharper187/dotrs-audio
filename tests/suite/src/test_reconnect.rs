use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::MathF;
use dotrs_audio::{
    ActiveBackend, AudioCaptureOptions, AudioCaptureStream, AudioErrorKind, AudioOutputOptions,
    AudioOutputStream, DeviceFallbackPolicy, DeviceSelector, OutputTarget, ReconnectMode,
    ReconnectPolicy, StreamState, VirtualDeviceBus, is_pulse_output_implemented,
};

pub fn test_reconnect_disabled_backward_compat() -> Result<(), String> {
    let pol = ReconnectPolicy::new();
    if pol.mode() != ReconnectMode::Disabled || pol.is_enabled() {
        return Err(String::from(
            "既定 ReconnectPolicy が Disabled ではありません",
        ));
    }
    let err_opts = AudioOutputOptions::new()
        .with_target(OutputTarget::Memory)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError)
        .with_reconnect_policy(pol);
    let mut err_stream =
        AudioOutputStream::create(&err_opts).map_err(|_| String::from("stream create 失敗"))?;
    err_stream.simulate_disconnect();
    if err_stream.state() != StreamState::Disconnected || err_stream.is_reconnecting() {
        return Err(String::from(
            "Disabled 時の ReturnError 挙動が変化しています",
        ));
    }
    err_stream.close();

    let fb_opts = AudioOutputOptions::new()
        .with_target(OutputTarget::Memory)
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull)
        .with_reconnect_policy(pol);
    let mut fb_stream =
        AudioOutputStream::create(&fb_opts).map_err(|_| String::from("fb stream create 失敗"))?;
    fb_stream.simulate_disconnect();
    if fb_stream.active_target() != OutputTarget::Null || !fb_stream.is_fallback_active() {
        return Err(String::from(
            "Disabled 時の FallbackToNull 挙動が変化しています",
        ));
    }
    fb_stream.close();
    Ok(())
}

pub fn test_headset_unplug_failover_and_dynamic_reconfigure() -> Result<(), String> {
    let bus = VirtualDeviceBus::new();
    let spk_id = bus
        .register_output_device("out:builtin", "Built-in Speaker", 44_100, 1, true)
        .map_err(|_| String::from("既定スピーカー登録失敗"))?;
    let hp_id = bus
        .register_output_device("out:usb_hp", "USB Headset", 48_000, 2, false)
        .map_err(|_| String::from("USB ヘッドホン登録失敗"))?;

    let opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_buffer_frames(1_024)
        .with_device(DeviceSelector::from_id(hp_id.clone()))
        .with_reconnect_policy(
            ReconnectPolicy::same_or_default()
                .with_max_attempts(4)
                .with_retry_interval_ms(0),
        )
        .with_virtual_bus(bus.clone());

    let mut stream = AudioOutputStream::create(&opts)
        .map_err(|_| String::from("ヘッドホン再生ストリーム作成失敗"))?;
    if stream.active_device_id() != Some(&hp_id)
        || stream.device_format().sample_rate() != 48_000
        || stream.device_format().channels() != 2
    {
        return Err(String::from("初期接続デバイス情報が不正です"));
    }

    let mut wave = Vec::with_capacity(512);
    for i in 0..256usize {
        let s = 0.5f32 * MathF::sin(MathF::TAU * 440.0f32 * (i as f32) / 48_000.0f32);
        wave.push(s);
        wave.push(s);
    }
    let _ = stream.write_frames_f32(&wave);
    let _ = stream.pump_device_frames(64);

    // 稼働中に USB ヘッドホンを抜去 -> 既定スピーカー (44.1kHz/1ch) へ自動再接続＆動的再構成
    if !bus.unplug_device(&hp_id) {
        return Err(String::from("USB ヘッドホン抜去に失敗しました"));
    }
    let first_after = stream
        .pump_device_frames(64)
        .map_err(|_| String::from("再接続時のポンプに失敗しました"))?;

    if stream.reconnect_count() != 1
        || stream.is_reconnecting()
        || stream.state() != StreamState::Running
        || stream.active_device_id() != Some(&spk_id)
        || stream.device_format().sample_rate() != 44_100
        || stream.device_format().channels() != 1
        || stream.app_format().sample_rate() != 48_000
        || stream.app_format().channels() != 2
    {
        return Err(format!(
            "自動切替後の状態が不正: count={}, dev={:?}, dev_fmt={}Hz/{}ch",
            stream.reconnect_count(),
            stream.active_device_id(),
            stream.device_format().sample_rate(),
            stream.device_format().channels(),
        ));
    }

    let second_after = stream
        .pump_device_frames(128)
        .map_err(|_| String::from("切替後の追加ポンプに失敗しました"))?;
    let spk_samples = bus.captured_output_samples(&spk_id);
    if spk_samples.len() != first_after.saturating_add(second_after) || second_after != 128 {
        return Err(format!(
            "既定スピーカー出力長が不正: got={}, first={first_after}, second={second_after}",
            spk_samples.len()
        ));
    }
    for &s in &spk_samples {
        if !s.is_finite() || !(-1.0f32..=1.0f32).contains(&s) {
            return Err(format!("切替後出力に異常値が含まれます: {s}"));
        }
    }
    stream.close();
    Ok(())
}

pub fn test_same_device_transient_reconnect_and_exhaustion() -> Result<(), String> {
    // 1. USB 一時瞬断 -> 1 回目失敗、再接続後 2 回目で同一デバイス復帰
    let bus = VirtualDeviceBus::new();
    let usb_id = bus
        .register_output_device("out:usb_dac", "USB DAC", 48_000, 2, true)
        .map_err(|_| String::from("USB DAC 登録失敗"))?;
    let opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_device_id(usb_id.clone())
        .with_reconnect_policy(
            ReconnectPolicy::same_device()
                .with_max_attempts(3)
                .with_retry_interval_ms(10_000),
        )
        .with_virtual_bus(bus.clone());

    let mut stream =
        AudioOutputStream::create(&opts).map_err(|_| String::from("USB DAC ストリーム作成失敗"))?;
    let _ = bus.unplug_device(&usb_id);
    stream.simulate_disconnect();
    if !stream.is_reconnecting() {
        return Err(String::from("切断後に Reconnecting 状態へ入りませんでした"));
    }

    let first_try = stream
        .try_reconnect_now()
        .map_err(|_| String::from("1 回目再接続試行が予期せず Err を返しました"))?;
    if first_try || !stream.is_reconnecting() || stream.reconnect_attempts() != 1 {
        return Err(String::from("未接続時の 1 回目再試行状態が不正です"));
    }

    let _ = bus.replug_device(&usb_id);
    let second_try = stream
        .try_reconnect_now()
        .map_err(|_| String::from("2 回目再接続試行が失敗しました"))?;
    if !second_try
        || stream.is_reconnecting()
        || stream.reconnect_count() != 1
        || stream.active_device_id() != Some(&usb_id)
    {
        return Err(String::from("再挿入後の同一デバイス復帰状態が不正です"));
    }
    stream.close();

    // 2. 試行上限枯渇 (ReturnError)
    let _ = bus.unplug_device(&usb_id);
    let exh_err_opts = opts
        .clone()
        .with_device(DeviceSelector::SystemDefault)
        .with_reconnect_policy(
            ReconnectPolicy::system_default()
                .with_max_attempts(3)
                .with_retry_interval_ms(10_000)
                .with_exhausted_fallback(DeviceFallbackPolicy::ReturnError),
        );
    let _ = bus.replug_device(&usb_id);
    let mut exh_err = AudioOutputStream::create(&exh_err_opts)
        .map_err(|_| String::from("枯渇 Err 検証ストリーム作成失敗"))?;
    let _ = bus.unplug_device(&usb_id);
    exh_err.simulate_disconnect();
    if exh_err.try_reconnect_now() != Ok(false) || exh_err.try_reconnect_now() != Ok(false) {
        return Err(String::from(
            "枯渇前の再試行が Ok(false) を返しませんでした",
        ));
    }
    if exh_err.try_reconnect_now().err().map(|e| e.kind())
        != Some(AudioErrorKind::StreamDisconnected)
        || exh_err.state() != StreamState::Disconnected
    {
        return Err(String::from(
            "枯渇時 ReturnError が StreamDisconnected になりません",
        ));
    }
    exh_err.close();

    // 3. 試行上限枯渇 (FallbackToNull)
    let _ = bus.replug_device(&usb_id);
    let exh_fb_opts = exh_err_opts.with_reconnect_policy(
        ReconnectPolicy::system_default()
            .with_max_attempts(3)
            .with_retry_interval_ms(10_000)
            .with_exhausted_fallback(DeviceFallbackPolicy::FallbackToNull),
    );
    let mut exh_fb = AudioOutputStream::create(&exh_fb_opts)
        .map_err(|_| String::from("枯渇 Null 検証ストリーム作成失敗"))?;
    let _ = bus.unplug_device(&usb_id);
    exh_fb.simulate_disconnect();
    let _ = exh_fb.try_reconnect_now();
    let _ = exh_fb.try_reconnect_now();
    let final_res = exh_fb
        .try_reconnect_now()
        .map_err(|_| String::from("枯渇時 FallbackToNull が Err を返しました"))?;
    if !final_res
        || exh_fb.active_target() != OutputTarget::Null
        || exh_fb.active_backend() != ActiveBackend::Null
        || !exh_fb.is_fallback_active()
        || exh_fb.state() != StreamState::Running
    {
        return Err(String::from("枯渇時 FallbackToNull 退避状態が不正です"));
    }
    exh_fb.close();
    Ok(())
}

pub fn test_capture_reconnect_and_linux_socket_mock() -> Result<(), String> {
    let bus = VirtualDeviceBus::new();
    let builtin_mic = bus
        .register_capture_device("in:builtin", "Built-in Mic", 48_000, 1, true)
        .map_err(|_| String::from("内蔵マイク登録失敗"))?;
    let usb_mic = bus
        .register_capture_device("in:usb", "USB Mic", 44_100, 2, false)
        .map_err(|_| String::from("USB マイク登録失敗"))?;

    let opts = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_buffer_frames(1_024)
        .with_device_id(usb_mic.clone())
        .with_reconnect_policy(
            ReconnectPolicy::same_or_default()
                .with_max_attempts(4)
                .with_retry_interval_ms(0),
        )
        .with_virtual_bus(bus.clone());

    let mut cap = AudioCaptureStream::create(&opts)
        .map_err(|_| String::from("録音自動再接続ストリーム作成失敗"))?;
    let _ = bus.inject_capture_frames_f32(&usb_mic, &vec![0.25f32; 64]);
    let _ = cap.pump_device_frames(32);

    // USB マイク抜去 -> 内蔵マイク (48kHz/1ch) へ切替・録音継続
    let _ = bus.unplug_device(&usb_mic);
    let _ = cap.pump_device_frames(16);
    if cap.reconnect_count() != 1
        || cap.active_device_id() != Some(&builtin_mic)
        || cap.device_format().sample_rate() != 48_000
        || cap.device_format().channels() != 1
    {
        return Err(String::from(
            "録音ストリームの既定マイク自動切替状態が不正です",
        ));
    }

    let _ = bus.inject_capture_frames_f32(&builtin_mic, &vec![0.5f32; 64]);
    let pumped = cap
        .pump_device_frames(64)
        .map_err(|_| String::from("再接続後の録音ポンプ失敗"))?;
    let mut read_buf = vec![0.0f32; 128];
    let got = cap
        .read_frames_f32(&mut read_buf)
        .map_err(|_| String::from("再接続後の録音読み出し失敗"))?;
    if pumped != 64 || got == 0 {
        return Err(String::from("再接続後の録音フレームが継続取得できません"));
    }
    cap.close();

    if is_pulse_output_implemented() {
        dotrs_audio_pal::verify_linux_pulse_device_enum_and_reconnect()
            .map_err(|msg| format!("Linux PulseAudio ソケット再接続模擬検証失敗: {msg}"))?;
        Console::write_line("INFO: Linux PulseAudio 切断→別レート再接続模擬検証 PASS");
    }
    Ok(())
}
