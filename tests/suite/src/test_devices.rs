use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::MathF;
use dotrs_audio::{
    ActiveBackend, AudioCaptureOptions, AudioCaptureStream, AudioDeviceId, AudioDeviceInfo,
    AudioErrorKind, AudioMixer, AudioMixerOptions, AudioOutputOptions, AudioOutputStream,
    AudioQuota, CaptureTarget, DeviceDirection, DeviceFallbackPolicy, DeviceSelector,
    LinuxBackendPolicy, LinuxOutputOptions, OutputTarget, VirtualDeviceBus, default_capture_device,
    default_output_device, enumerate_capture_devices, enumerate_capture_devices_with_options,
    enumerate_output_devices, enumerate_output_devices_with_options, is_pulse_output_implemented,
    is_wasapi_output_implemented,
};

fn f32_slice_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        out.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    out
}

pub fn test_device_id_selector_validation_and_matching() -> Result<(), String> {
    if AudioDeviceId::create("").err().map(|e| e.kind()) != Some(AudioErrorKind::InvalidParameter) {
        return Err(String::from("空文字列デバイス ID が拒否されません"));
    }
    if AudioDeviceId::create("bad\0id").err().map(|e| e.kind())
        != Some(AudioErrorKind::InvalidParameter)
    {
        return Err(String::from("NUL 含むデバイス ID が拒否されません"));
    }
    if AudioDeviceId::create("bad\nid").err().map(|e| e.kind())
        != Some(AudioErrorKind::InvalidParameter)
    {
        return Err(String::from("制御文字含むデバイス ID が拒否されません"));
    }
    let tiny_quota = AudioQuota::new().with_max_device_id_bytes(8);
    if AudioDeviceId::create_with_quota("123456789", &tiny_quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from("クォータ超過デバイス ID が拒否されません"));
    }
    if DeviceSelector::create_by_id("").is_ok()
        || DeviceSelector::create_by_name("").is_ok()
        || DeviceSelector::create_by_name("a\x07b").is_ok()
        || DeviceSelector::create_by_name_with_quota("123456789", &tiny_quota).is_ok()
    {
        return Err(String::from("不正な DeviceSelector が受理されました"));
    }

    let info = AudioDeviceInfo::create(
        "pulse:usb_dac_0",
        "  USB\tAudio\nDAC  ",
        DeviceDirection::Output,
        ActiveBackend::PulseSocket,
    )
    .map_err(|_| String::from("AudioDeviceInfo 作成失敗"))?
    .with_default(false)
    .with_preferred_format(44_100, 2)
    .with_supports_exclusive(false);

    if info.name() != "USB Audio DAC" {
        return Err(format!("表示名正規化が不正です: {}", info.name()));
    }
    let fallback_name_info = AudioDeviceInfo::create(
        "dev_raw_01",
        "\t\r\n\x01",
        DeviceDirection::Output,
        ActiveBackend::Memory,
    )
    .map_err(|_| String::from("表示名フォールバック構築失敗"))?;
    if fallback_name_info.name() != "dev_raw_01" {
        return Err(String::from("空表示名の ID フォールバックが機能しません"));
    }

    let sel_def = DeviceSelector::new();
    let sel_id_full =
        DeviceSelector::create_by_id("pulse:usb_dac_0").map_err(|_| String::from("ById full"))?;
    let sel_id_raw =
        DeviceSelector::create_by_id("usb_dac_0").map_err(|_| String::from("ById raw"))?;
    let sel_name = DeviceSelector::create_by_name("usb").map_err(|_| String::from("ByName"))?;
    let sel_miss =
        DeviceSelector::create_by_name("hdmi").map_err(|_| String::from("ByName miss"))?;

    if sel_def.matches(&info)
        || !sel_id_full.matches(&info)
        || !sel_id_raw.matches(&info)
        || !sel_name.matches(&info)
        || sel_miss.matches(&info)
    {
        return Err(String::from("DeviceSelector::matches の判定結果が不正です"));
    }
    Ok(())
}

pub fn test_virtual_bus_enumeration_selection_and_resample() -> Result<(), String> {
    let bus = VirtualDeviceBus::new();
    let spk_id = bus
        .register_output_device("out:speaker", "Built-in Speaker", 48_000, 2, true)
        .map_err(|_| String::from("スピーカー登録失敗"))?;
    let usb_hp_id = bus
        .register_output_device("out:usb_hp", "USB Headphones", 44_100, 2, false)
        .map_err(|_| String::from("USB ヘッドホン登録失敗"))?;
    let hdmi_id = bus
        .register_output_device("out:hdmi", "HDMI Display Audio", 96_000, 2, false)
        .map_err(|_| String::from("HDMI 登録失敗"))?;
    let mic_id = bus
        .register_capture_device("in:mic", "Internal Mic", 48_000, 1, true)
        .map_err(|_| String::from("内蔵マイク登録失敗"))?;
    let usb_mic_id = bus
        .register_capture_device("in:usb_mic", "USB Condenser Mic", 44_100, 2, false)
        .map_err(|_| String::from("USB マイク登録失敗"))?;

    let base_out = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_buffer_frames(1_024)
        .with_virtual_bus(bus.clone());
    let listed_out = enumerate_output_devices_with_options(&base_out)
        .map_err(|_| String::from("仮想出力デバイス列挙失敗"))?;
    if listed_out.len() != 3 {
        return Err(format!(
            "仮想出力デバイス数が 3 ではありません: {}",
            listed_out.len()
        ));
    }

    let base_cap = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_buffer_frames(1_024)
        .with_virtual_bus(bus.clone());
    let listed_cap = enumerate_capture_devices_with_options(&base_cap)
        .map_err(|_| String::from("仮想録音デバイス列挙失敗"))?;
    if listed_cap.len() != 2 {
        return Err(format!(
            "仮想録音デバイス数が 2 ではありません: {}",
            listed_cap.len()
        ));
    }

    // SystemDefault -> Built-in Speaker (48kHz/2ch)
    let mut def_stream = AudioOutputStream::create(&base_out)
        .map_err(|_| String::from("既定出力ストリーム作成失敗"))?;
    if def_stream.active_device_id() != Some(&spk_id)
        || def_stream.device_format().sample_rate() != 48_000
    {
        return Err(String::from("SystemDefault 出力選択結果が不正です"));
    }
    def_stream.close();

    // ById -> HDMI (96kHz/2ch)
    let hdmi_opts = base_out.clone().with_device_id(hdmi_id.clone());
    let mut hdmi_stream = AudioOutputStream::create(&hdmi_opts)
        .map_err(|_| String::from("HDMI 出力ストリーム作成失敗"))?;
    if hdmi_stream.active_device_id() != Some(&hdmi_id)
        || hdmi_stream.device_format().sample_rate() != 96_000
    {
        return Err(String::from("ById HDMI 選択結果が不正です"));
    }
    hdmi_stream.close();

    // ByNameSubstring("usb") -> USB Headphones (44.1kHz/2ch) ＆ 0 ULP リサンプル再現性
    let usb_sel =
        DeviceSelector::create_by_name("usb").map_err(|_| String::from("usb セレクタ作成失敗"))?;
    let usb_opts = base_out.clone().with_device(usb_sel.clone());
    let mut usb_stream_a = AudioOutputStream::create(&usb_opts)
        .map_err(|_| String::from("USB 出力ストリーム A 作成失敗"))?;
    if usb_stream_a.active_device_id() != Some(&usb_hp_id)
        || usb_stream_a.device_format().sample_rate() != 44_100
    {
        return Err(String::from("ByNameSubstring usb 選択結果が不正です"));
    }
    let mut tone = Vec::with_capacity(256);
    for i in 0..128usize {
        let v = 0.4f32 * MathF::sin(MathF::TAU * 440.0f32 * (i as f32) / 48_000.0f32);
        tone.push(v);
        tone.push(v);
    }
    let _ = usb_stream_a.write_frames_f32(&tone);
    let _ = usb_stream_a.pump_device_frames(120);
    let out_a = bus.take_captured_output_samples(&usb_hp_id);
    usb_stream_a.close();

    let mut usb_stream_b = AudioOutputStream::create(&usb_opts)
        .map_err(|_| String::from("USB 出力ストリーム B 作成失敗"))?;
    let _ = usb_stream_b.write_frames_f32(&tone);
    let _ = usb_stream_b.pump_device_frames(120);
    let out_b = bus.take_captured_output_samples(&usb_hp_id);
    usb_stream_b.close();

    let ba = f32_slice_to_le_bytes(&out_a);
    let bb = f32_slice_to_le_bytes(&out_b);
    if out_a.is_empty()
        || Crc32::hash_to_u32(&ba) != Crc32::hash_to_u32(&bb)
        || XxHash64::hash_to_u64(&ba) != XxHash64::hash_to_u64(&bb)
    {
        return Err(String::from(
            "仮想 USB 出力のリサンプル結果が決定論一致しません",
        ));
    }

    // AudioMixer::create_with_output での明示デバイス選択
    let mix_opts = AudioMixerOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_device(usb_sel.clone());
    let mut mixer = AudioMixer::create_with_output(&mix_opts, &base_out)
        .map_err(|_| String::from("AudioMixer::create_with_output 失敗"))?;
    if mixer.active_device_id() != Some(&usb_hp_id) {
        return Err(String::from(
            "AudioMixer の active_device_id が USB と一致しません",
        ));
    }
    mixer.close_output();

    // 録音側 SystemDefault & ByNameSubstring("usb")
    let mut cap_def = AudioCaptureStream::create(&base_cap)
        .map_err(|_| String::from("既定録音ストリーム作成失敗"))?;
    if cap_def.active_device_id() != Some(&mic_id) || cap_def.device_format().channels() != 1 {
        return Err(String::from("SystemDefault 録音選択結果が不正です"));
    }
    cap_def.close();

    let cap_usb_opts = base_cap.clone().with_device(usb_sel);
    let mut cap_usb = AudioCaptureStream::create(&cap_usb_opts)
        .map_err(|_| String::from("USB 録音ストリーム作成失敗"))?;
    if cap_usb.active_device_id() != Some(&usb_mic_id)
        || cap_usb.device_format().sample_rate() != 44_100
        || cap_usb.device_format().channels() != 2
    {
        return Err(String::from("ByNameSubstring usb 録音選択結果が不正です"));
    }
    let mut cap_in = Vec::with_capacity(200);
    for i in 0..100usize {
        let s = 0.5f32 * MathF::sin(MathF::TAU * 440.0f32 * (i as f32) / 44_100.0f32);
        cap_in.push(s);
        cap_in.push(s);
    }
    let _ = bus
        .inject_capture_frames_f32(&usb_mic_id, &cap_in)
        .map_err(|_| String::from("仮想 USB マイク波形注入失敗"))?;
    let pumped = cap_usb
        .pump_device_frames(100)
        .map_err(|_| String::from("仮想 USB マイクポンプ失敗"))?;
    if pumped != 100 || cap_usb.available_read_frames() == 0 {
        return Err(String::from(
            "仮想 USB マイクから録音フレームが取得できません",
        ));
    }
    cap_usb.close();

    // 不在デバイス ID 指定時の ReturnError (DeviceNotFound) / FallbackToNull
    let missing_sel =
        DeviceSelector::create_by_id("out:does_not_exist").map_err(|_| String::from("missing"))?;
    let miss_err = base_out
        .clone()
        .with_device(missing_sel.clone())
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
    if AudioOutputStream::create(&miss_err).err().map(|e| e.kind())
        != Some(AudioErrorKind::DeviceNotFound)
    {
        return Err(String::from(
            "不在デバイス ID 指定が DeviceNotFound になりません",
        ));
    }
    let miss_fb = base_out
        .with_device(missing_sel)
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut fb_stream = AudioOutputStream::create(&miss_fb)
        .map_err(|_| String::from("不在デバイス FallbackToNull 退避失敗"))?;
    if fb_stream.active_target() != OutputTarget::Null
        || fb_stream.active_backend() != ActiveBackend::Null
        || !fb_stream.is_fallback_active()
    {
        return Err(String::from("不在デバイス退避状態が不正です"));
    }
    fb_stream.close();

    // 仮想 Null / Memory 列挙確認
    let mem_list = enumerate_output_devices_with_options(
        &AudioOutputOptions::new().with_target(OutputTarget::Memory),
    )
    .map_err(|_| String::from("Memory 列挙失敗"))?;
    let null_list = enumerate_capture_devices_with_options(
        &AudioCaptureOptions::new().with_target(CaptureTarget::Null),
    )
    .map_err(|_| String::from("Null 列挙失敗"))?;
    if mem_list.len() != 1 || null_list.len() != 1 {
        return Err(String::from(
            "Memory / Null 仮想列挙件数が 1 ではありません",
        ));
    }
    Ok(())
}

pub fn test_os_device_enumeration_and_mocks() -> Result<(), String> {
    let out_devices =
        enumerate_output_devices().map_err(|_| String::from("実 OS 再生デバイス列挙失敗"))?;
    let cap_devices =
        enumerate_capture_devices().map_err(|_| String::from("実 OS 録音デバイス列挙失敗"))?;
    let def_out =
        default_output_device().map_err(|_| String::from("実 OS 既定再生デバイス取得失敗"))?;
    let def_cap =
        default_capture_device().map_err(|_| String::from("実 OS 既定録音デバイス取得失敗"))?;

    Console::write_line(&format!(
        "INFO: デバイス列挙結果 output={} 件 (default={}), capture={} 件 (default={})",
        out_devices.len(),
        def_out.is_some(),
        cap_devices.len(),
        def_cap.is_some(),
    ));

    if is_wasapi_output_implemented() {
        if let Some(first_out) = out_devices.first() {
            let opts = AudioOutputOptions::new()
                .with_target(OutputTarget::Hardware)
                .with_device_id(first_out.id().clone())
                .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
            let mut st = AudioOutputStream::create(&opts)
                .map_err(|_| String::from("WASAPI 明示 ID オープン失敗"))?;
            let _ = st.write_frames_f32(&[0.0f32; 8]);
            st.close();
        }
        if let Some(first_cap) = cap_devices.first() {
            let opts = AudioCaptureOptions::new()
                .with_target(CaptureTarget::Hardware)
                .with_device_id(first_cap.id().clone())
                .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
            let mut cap = AudioCaptureStream::create(&opts)
                .map_err(|_| String::from("WASAPI 録音明示 ID オープン失敗"))?;
            cap.close();
        }
    }

    if is_pulse_output_implemented() {
        dotrs_audio_pal::verify_linux_pulse_device_enum_and_reconnect()
            .map_err(|msg| format!("PulseAudio 列挙・明示選択・再接続模擬検証失敗: {msg}"))?;
        let alsa_opts = AudioOutputOptions::new()
            .with_target(OutputTarget::Hardware)
            .with_linux(LinuxOutputOptions::new().with_backend(LinuxBackendPolicy::AlsaOnly));
        let _alsa_list = enumerate_output_devices_with_options(&alsa_opts)
            .map_err(|_| String::from("ALSA 列挙フォールバック失敗"))?;
        Console::write_line("INFO: Linux PulseAudio 列挙・再接続模擬検証 PASS");
    }

    Ok(())
}
