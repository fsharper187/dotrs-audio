use alloc::format;
use alloc::string::String;
use alloc::vec;
use dotrs::System::Console;
use dotrs::System::Threading::sleep_ms;
use dotrs_audio::{
    ActiveBackend, AudioErrorKind, AudioOutputOptions, AudioOutputStream, DeviceFallbackPolicy,
    DriveMode, LinuxBackendPolicy, LinuxOutputOptions, OutputTarget, StreamState,
    is_alsa_output_implemented, is_native_output_implemented, is_pulse_output_implemented,
    is_wasapi_output_implemented,
};

const SILENCE_FRAMES: usize = 4_410;
const WAIT_STEP_MS: u32 = 10;
const MAX_WAIT_STEPS: usize = 60;

fn wait_for_rendered_progress(stream: &AudioOutputStream, baseline: u64) -> bool {
    let mut step = 0usize;
    while step < MAX_WAIT_STEPS {
        if stream.rendered_device_frames() > baseline {
            return true;
        }
        sleep_ms(WAIT_STEP_MS);
        step = step.saturating_add(1);
    }
    stream.rendered_device_frames() > baseline
}

pub fn test_active_backend_basics_and_flags() -> Result<(), String> {
    let mem_opts = AudioOutputOptions::new().with_target(OutputTarget::Memory);
    let mut mem_stream = AudioOutputStream::create(&mem_opts)
        .map_err(|_| String::from("Memory ストリーム生成に失敗しました"))?;
    if mem_stream.active_backend() != ActiveBackend::Memory {
        mem_stream.close();
        return Err(String::from(
            "Memory ターゲットの active_backend が Memory ではありません",
        ));
    }
    mem_stream.close();

    let null_opts = AudioOutputOptions::new().with_target(OutputTarget::Null);
    let mut null_stream = AudioOutputStream::create(&null_opts)
        .map_err(|_| String::from("Null ストリーム生成に失敗しました"))?;
    if null_stream.active_backend() != ActiveBackend::Null {
        null_stream.close();
        return Err(String::from(
            "Null ターゲットの active_backend が Null ではありません",
        ));
    }
    null_stream.close();

    if is_wasapi_output_implemented() && is_alsa_output_implemented() {
        return Err(String::from(
            "WASAPI と ALSA の実装フラグが同時に true です",
        ));
    }

    if is_pulse_output_implemented() {
        if !is_alsa_output_implemented() || !is_native_output_implemented() {
            return Err(String::from(
                "Linux 環境で ALSA または native 実装フラグが false です",
            ));
        }
    }

    if is_wasapi_output_implemented() {
        let hw_opts = AudioOutputOptions::new()
            .with_sample_rate(44_100)
            .with_channels(1)
            .with_target(OutputTarget::Hardware)
            .with_drive_mode(DriveMode::EventAsync)
            .with_linux(
                LinuxOutputOptions::new()
                    .with_backend(LinuxBackendPolicy::AlsaOnly)
                    .with_drive_mode_override(DriveMode::Polling),
            )
            .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
        let mut hw_stream = AudioOutputStream::create(&hw_opts)
            .map_err(|_| String::from("Windows での AlsaOnly 併記 Hardware 起動失敗"))?;
        let backend = hw_stream.active_backend();
        if backend != ActiveBackend::Wasapi && backend != ActiveBackend::Null {
            hw_stream.close();
            return Err(format!(
                "Windows での AlsaOnly 併記 active_backend が不正です: {:?}",
                backend
            ));
        }
        hw_stream.close();
    }
    Ok(())
}

fn check_alsa_only_mode(drive_mode: DriveMode, label: &str) -> Result<(), String> {
    let opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_buffer_frames(8_192)
        .with_target(OutputTarget::Hardware)
        .with_drive_mode(DriveMode::EventAsync)
        .with_linux(
            LinuxOutputOptions::new()
                .with_backend(LinuxBackendPolicy::AlsaOnly)
                .with_drive_mode_override(drive_mode),
        )
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);

    let mut stream = match AudioOutputStream::create(&opts) {
        Ok(s) => s,
        Err(err) => {
            if err.kind() == AudioErrorKind::BackendUnavailable {
                return Err(format!(
                    "AlsaOnly ({label}) が BackendUnavailable を返しました"
                ));
            }
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "AlsaOnly ({label}) 不在時のエラー種別が不正です: {:?}",
                    err.kind()
                ));
            }
            let fb_opts = opts.with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
            let mut fb = AudioOutputStream::create(&fb_opts)
                .map_err(|_| format!("AlsaOnly ({label}) FallbackToNull 退避に失敗しました"))?;
            if fb.active_target() != OutputTarget::Null
                || fb.active_backend() != ActiveBackend::Null
                || !fb.is_fallback_active()
            {
                fb.close();
                return Err(format!(
                    "AlsaOnly ({label}) FallbackToNull の退避状態が不正です"
                ));
            }
            fb.close();
            Console::write_line(&format!(
                "INFO: ALSA デバイス不在のため AlsaOnly ({label}) の DeviceUnavailable と Null 退避を確認"
            ));
            return Ok(());
        }
    };

    let backend = stream.active_backend();
    if backend != ActiveBackend::AlsaLib && backend != ActiveBackend::AlsaIoctl {
        stream.close();
        return Err(format!(
            "AlsaOnly ({label}) の active_backend が ALSA 系ではありません: {:?}",
            backend
        ));
    }

    let silence = vec![0.0f32; SILENCE_FRAMES];
    let _ = stream
        .write_frames_f32(&silence)
        .map_err(|_| format!("AlsaOnly ({label}) 無音書き込み失敗"))?;
    if !wait_for_rendered_progress(&stream, 0) {
        stream.close();
        return Err(format!(
            "AlsaOnly ({label}) で rendered_device_frames が進行しませんでした"
        ));
    }

    stream.pause();
    if stream.state() != StreamState::Paused {
        stream.close();
        return Err(format!("AlsaOnly ({label}) pause 後に Paused になりません"));
    }
    stream.resume();
    if stream.state() != StreamState::Playing {
        stream.close();
        return Err(format!(
            "AlsaOnly ({label}) resume 後に Playing になりません"
        ));
    }

    stream.simulate_disconnect();
    if stream.state() != StreamState::Disconnected {
        stream.close();
        return Err(format!(
            "AlsaOnly ({label}) simulate_disconnect 後に Disconnected になりません"
        ));
    }
    stream.close();
    Console::write_line(&format!(
        "INFO: AlsaOnly ({label}) 実機確認済み (backend={:?})",
        backend
    ));
    Ok(())
}

pub fn test_alsa_only_event_and_polling() -> Result<(), String> {
    if !is_alsa_output_implemented() {
        Console::write_line("INFO: Linux ALSA 対象外環境のため AlsaOnly 実機検証をスキップ");
        return Ok(());
    }
    check_alsa_only_mode(DriveMode::EventAsync, "EventAsync")?;
    check_alsa_only_mode(DriveMode::Polling, "Polling")?;
    Ok(())
}

fn check_policy_stream(
    policy: LinuxBackendPolicy,
    drive_mode: DriveMode,
    label: &str,
) -> Result<(), String> {
    let opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_buffer_frames(8_192)
        .with_target(OutputTarget::Hardware)
        .with_drive_mode(DriveMode::EventAsync)
        .with_linux(
            LinuxOutputOptions::new()
                .with_backend(policy)
                .with_drive_mode_override(drive_mode),
        )
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);

    let mut stream = match AudioOutputStream::create(&opts) {
        Ok(s) => s,
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "{label} 起動失敗時のエラー種別が不正です: {:?}",
                    err.kind()
                ));
            }
            Console::write_line(&format!(
                "INFO: 利用可能サウンド機構不在のため {label} の DeviceUnavailable を確認"
            ));
            return Ok(());
        }
    };

    let backend = stream.active_backend();
    let valid_backend = match policy {
        LinuxBackendPolicy::PulseSocketOnly => backend == ActiveBackend::PulseSocket,
        LinuxBackendPolicy::AlsaOnly => {
            backend == ActiveBackend::AlsaLib || backend == ActiveBackend::AlsaIoctl
        }
        LinuxBackendPolicy::PulseThenAlsa | LinuxBackendPolicy::AlsaThenPulse => matches!(
            backend,
            ActiveBackend::PulseSocket | ActiveBackend::AlsaLib | ActiveBackend::AlsaIoctl
        ),
    };
    if !valid_backend {
        stream.close();
        return Err(format!(
            "{label} の active_backend が想定外です: {:?}",
            backend
        ));
    }

    let silence = vec![0.0f32; SILENCE_FRAMES];
    let _ = stream
        .write_frames_f32(&silence)
        .map_err(|_| format!("{label} 無音書き込み失敗"))?;
    if !wait_for_rendered_progress(&stream, 0) {
        stream.close();
        return Err(format!(
            "{label} で rendered_device_frames が進行しませんでした"
        ));
    }
    let dev_fmt = stream.device_format();
    stream.close();
    if stream.state() != StreamState::Closed {
        return Err(format!("{label} close 後に Closed になりませんでした"));
    }
    Console::write_line(&format!(
        "INFO: {label} 確認済み (backend={:?}, device={}Hz/{}ch)",
        backend,
        dev_fmt.sample_rate(),
        dev_fmt.channels()
    ));
    Ok(())
}

pub fn test_alsa_then_pulse_and_consistency() -> Result<(), String> {
    if !is_alsa_output_implemented() {
        Console::write_line(
            "INFO: Linux ALSA 対象外環境のため AlsaThenPulse フォールバック検証をスキップ",
        );
        return Ok(());
    }
    check_policy_stream(
        LinuxBackendPolicy::AlsaThenPulse,
        DriveMode::EventAsync,
        "AlsaThenPulse/EventAsync",
    )?;
    check_policy_stream(
        LinuxBackendPolicy::AlsaThenPulse,
        DriveMode::Polling,
        "AlsaThenPulse/Polling",
    )?;
    check_policy_stream(
        LinuxBackendPolicy::PulseThenAlsa,
        DriveMode::EventAsync,
        "PulseThenAlsa/EventAsync",
    )?;
    check_policy_stream(
        LinuxBackendPolicy::PulseThenAlsa,
        DriveMode::Polling,
        "PulseThenAlsa/Polling",
    )?;
    check_policy_stream(
        LinuxBackendPolicy::PulseSocketOnly,
        DriveMode::EventAsync,
        "PulseSocketOnly/EventAsync",
    )?;
    Ok(())
}
