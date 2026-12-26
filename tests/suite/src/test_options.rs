use alloc::string::String;
use dotrs_audio::{
    AudioErrorKind, AudioOutputOptions, AudioOutputStream, AudioQuota, DeviceFallbackPolicy,
    DriveMode, LinuxBackendPolicy, LinuxOutputOptions, OutputTarget, PcmFormat, PcmRingBuffer,
    SampleFormat, ShareMode, WindowsBackend, WindowsOutputOptions,
};

pub fn test_two_layer_options() -> Result<(), String> {
    let opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2);
    if opts.sample_rate() != 48_000 || opts.channels() != 2 {
        return Err(String::from(
            "基本サンプルレートまたはチャンネル数が一致しません",
        ));
    }
    if opts.buffer_frames() != 2_048 || opts.target() != OutputTarget::Hardware {
        return Err(String::from(
            "既定バッファ長または既定ターゲットが一致しません",
        ));
    }
    if opts.drive_mode() != DriveMode::EventAsync
        || opts.fallback_policy() != DeviceFallbackPolicy::ReturnError
        || opts.declick_decay_frames() != 64
    {
        return Err(String::from(
            "既定駆動モード・退避方針・減衰長が一致しません",
        ));
    }
    if opts.simulated_device_format().is_some() {
        return Err(String::from(
            "既定のシミュレート形式は None である必要があります",
        ));
    }

    let test_opts = AudioOutputOptions::new().with_target(OutputTarget::Memory);
    if test_opts.target() != OutputTarget::Memory {
        return Err(String::from("Memory ターゲット設定が反映されていません"));
    }

    let custom_opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_drive_mode(DriveMode::EventAsync)
        .with_windows(
            WindowsOutputOptions::new()
                .with_backend(WindowsBackend::Wasapi)
                .with_share_mode(ShareMode::Shared),
        )
        .with_linux(
            LinuxOutputOptions::new()
                .with_backend(LinuxBackendPolicy::AlsaOnly)
                .with_drive_mode_override(DriveMode::Polling),
        );

    if custom_opts.windows().backend() != WindowsBackend::Wasapi
        || custom_opts.windows().share_mode() != ShareMode::Shared
        || custom_opts
            .windows()
            .effective_drive_mode(custom_opts.drive_mode())
            != DriveMode::EventAsync
        || custom_opts.effective_windows_drive_mode() != DriveMode::EventAsync
    {
        return Err(String::from("Windows 個別オプションの取得値が一致しません"));
    }
    if custom_opts.linux().backend() != LinuxBackendPolicy::AlsaOnly
        || custom_opts
            .linux()
            .effective_drive_mode(custom_opts.drive_mode())
            != DriveMode::Polling
        || custom_opts.effective_linux_drive_mode() != DriveMode::Polling
    {
        return Err(String::from("Linux 個別オプションの取得値が一致しません"));
    }

    let cleared_linux = custom_opts.linux().clear_drive_mode_override();
    if cleared_linux.effective_drive_mode(DriveMode::EventAsync) != DriveMode::EventAsync {
        return Err(String::from("Linux 駆動モード上書き解除が機能していません"));
    }
    let sim = custom_opts.with_simulated_device_format(44_100, 1);
    if sim.simulated_device_format() != Some((44_100, 1)) {
        return Err(String::from(
            "シミュレートデバイス形式の取得値が一致しません",
        ));
    }
    if sim
        .clear_simulated_device_format()
        .simulated_device_format()
        .is_some()
    {
        return Err(String::from(
            "シミュレートデバイス形式の解除が機能していません",
        ));
    }

    Ok(())
}

pub fn test_quota_and_invalid_inputs() -> Result<(), String> {
    let presets = [
        PcmFormat::stereo_48k_f32(),
        PcmFormat::stereo_44k1_f32(),
        PcmFormat::mono_44k1_f32(),
        PcmFormat::stereo_48k_i16(),
    ];
    for fmt in presets {
        let verified = PcmFormat::create(fmt.sample_rate(), fmt.channels(), fmt.sample_format())
            .map_err(|_| String::from("プリセットフォーマット検証に失敗しました"))?;
        if verified != fmt {
            return Err(String::from("プリセットと create の結果が一致しません"));
        }
    }

    if PcmFormat::create(0, 2, SampleFormat::F32)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::InvalidSampleRate)
    {
        return Err(String::from(
            "サンプルレート 0 が InvalidSampleRate になりません",
        ));
    }
    if PcmFormat::create(48_000, 0, SampleFormat::F32)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::InvalidChannelCount)
    {
        return Err(String::from(
            "チャンネル数 0 が InvalidChannelCount になりません",
        ));
    }

    let tight_quota = AudioQuota::new()
        .with_max_sample_rate(48_000)
        .with_max_channels(2)
        .with_max_ring_buffer_frames(48)
        .with_max_wav_bytes(128);
    if PcmFormat::create_with_quota(96_000, 2, SampleFormat::F32, &tight_quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "サンプルレート超過が QuotaExceeded になりません",
        ));
    }
    if PcmFormat::create_with_quota(48_000, 4, SampleFormat::F32, &tight_quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "チャンネル数超過が QuotaExceeded になりません",
        ));
    }
    if PcmRingBuffer::create_with_quota(2, 0, &tight_quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::InvalidBufferFrames)
    {
        return Err(String::from(
            "バッファ長 0 が InvalidBufferFrames になりません",
        ));
    }
    if PcmRingBuffer::create_with_quota(2, 40, &tight_quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "2の冪乗切り上げ後のクォータ超過が検出されません",
        ));
    }

    let bad_opts = AudioOutputOptions::new()
        .with_target(OutputTarget::Memory)
        .with_buffer_frames(0);
    if AudioOutputStream::create(&bad_opts).err().map(|e| e.kind())
        != Some(AudioErrorKind::InvalidBufferFrames)
    {
        return Err(String::from("ストリームのバッファ長 0 が拒否されません"));
    }

    Ok(())
}
