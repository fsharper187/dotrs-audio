use alloc::format;
use alloc::string::String;
use alloc::vec;
use dotrs::System::Console;
use dotrs::System::Threading::sleep_ms;
use dotrs_audio::{
    AudioErrorKind, AudioOutputOptions, AudioOutputStream, DeviceFallbackPolicy, DriveMode,
    LinuxBackendPolicy, LinuxOutputOptions, OutputTarget, StreamState, is_alsa_output_implemented,
    is_native_output_implemented, is_pulse_output_implemented, is_wasapi_output_implemented,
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

pub fn test_backend_flags_and_cross_os_options() -> Result<(), String> {
    if is_pulse_output_implemented() {
        if !is_native_output_implemented() {
            return Err(String::from(
                "Pulse 実装有効時に is_native_output_implemented が false です",
            ));
        }
        if is_wasapi_output_implemented() {
            return Err(String::from(
                "Pulse 実装有効時に is_wasapi_output_implemented が true です",
            ));
        }
        if !is_alsa_output_implemented() {
            return Err(String::from(
                "v0.0.4 時点で Linux 環境の is_alsa_output_implemented が false です",
            ));
        }
    }

    let linux_opts = LinuxOutputOptions::new()
        .with_backend(LinuxBackendPolicy::AlsaOnly)
        .with_drive_mode_override(DriveMode::Polling);

    for target in [OutputTarget::Memory, OutputTarget::Null] {
        let opts = AudioOutputOptions::new()
            .with_sample_rate(48_000)
            .with_channels(2)
            .with_target(target)
            .with_drive_mode(DriveMode::EventAsync)
            .with_linux(linux_opts);
        if opts.effective_linux_drive_mode() != DriveMode::Polling {
            return Err(String::from(
                "Linux 駆動モード個別上書きが Polling に解決されません",
            ));
        }
        let mut stream = AudioOutputStream::create(&opts)
            .map_err(|_| String::from("他 OS オプション付き Memory/Null 生成に失敗しました"))?;
        let silence = [0.0f32; 8];
        let _ = stream
            .write_frames_f32(&silence)
            .map_err(|_| String::from("他 OS オプション付き書き込みに失敗しました"))?;
        let _ = stream
            .pump_device_frames(4)
            .map_err(|_| String::from("他 OS オプション付きポンプに失敗しました"))?;
        stream.close();
    }

    if is_wasapi_output_implemented() {
        let hw_opts = AudioOutputOptions::new()
            .with_sample_rate(44_100)
            .with_channels(1)
            .with_target(OutputTarget::Hardware)
            .with_drive_mode(DriveMode::EventAsync)
            .with_linux(linux_opts)
            .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
        let mut hw_stream = AudioOutputStream::create(&hw_opts)
            .map_err(|_| String::from("Windows 上での Linux オプション併用 Hardware 起動失敗"))?;
        hw_stream.close();
    }
    Ok(())
}

pub fn test_alsa_only_unimplemented_and_fallback() -> Result<(), String> {
    if !is_pulse_output_implemented() {
        Console::write_line("INFO: Linux ALSA 対象外環境のため AlsaOnly 動作検証をスキップ");
        return Ok(());
    }

    let err_opts = AudioOutputOptions::new()
        .with_target(OutputTarget::Hardware)
        .with_linux(LinuxOutputOptions::new().with_backend(LinuxBackendPolicy::AlsaOnly))
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
    match AudioOutputStream::create(&err_opts) {
        Ok(mut stream) => {
            stream.close();
            return Ok(());
        }
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "v0.0.4 AlsaOnly ReturnError が DeviceUnavailable になりません: {:?}",
                    err.kind()
                ));
            }
        }
    }

    let fb_opts = err_opts.with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut fb_stream = AudioOutputStream::create(&fb_opts)
        .map_err(|_| String::from("AlsaOnly FallbackToNull 退避に失敗しました"))?;
    if fb_stream.active_target() != OutputTarget::Null || !fb_stream.is_fallback_active() {
        fb_stream.close();
        return Err(String::from("AlsaOnly FallbackToNull の退避状態が不正です"));
    }
    let pumped = fb_stream
        .pump_device_frames(16)
        .map_err(|_| String::from("AlsaOnly Null 退避後のポンプに失敗しました"))?;
    if pumped != 16 {
        fb_stream.close();
        return Err(String::from("AlsaOnly Null 退避後のポンプ長が一致しません"));
    }
    fb_stream.close();
    Ok(())
}

fn check_pulse_event_async_policy(policy: LinuxBackendPolicy, label: &str) -> Result<(), String> {
    let opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_buffer_frames(8_192)
        .with_target(OutputTarget::Hardware)
        .with_drive_mode(DriveMode::EventAsync)
        .with_linux(LinuxOutputOptions::new().with_backend(policy))
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);

    let mut stream = match AudioOutputStream::create(&opts) {
        Ok(s) => s,
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "Pulse EventAsync ({label}) 起動失敗時のエラー種別が不正です: {:?}",
                    err.kind()
                ));
            }
            let fb_opts = opts.with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
            let mut fb = AudioOutputStream::create(&fb_opts)
                .map_err(|_| format!("Pulse EventAsync ({label}) サーバ不在時の退避失敗"))?;
            if fb.active_target() != OutputTarget::Null || !fb.is_fallback_active() {
                fb.close();
                return Err(format!(
                    "Pulse EventAsync ({label}) サーバ不在時の退避状態が不正です"
                ));
            }
            fb.close();
            Console::write_line(&format!(
                "INFO: Pulse サーバ不在のため EventAsync ({label}) Null 退避を確認"
            ));
            return Ok(());
        }
    };

    if stream.active_target() != OutputTarget::Hardware {
        stream.close();
        return Err(format!(
            "Pulse EventAsync ({label}) 実機起動後の target が Hardware ではありません"
        ));
    }
    let dev_fmt = stream.device_format();
    if dev_fmt.sample_rate() == 0 || dev_fmt.channels() == 0 {
        stream.close();
        return Err(format!(
            "Pulse EventAsync ({label}) の確定フォーマットが不正です"
        ));
    }

    let silence = vec![0.0f32; SILENCE_FRAMES];
    let written = stream
        .write_frames_f32(&silence)
        .map_err(|_| format!("Pulse EventAsync ({label}) 無音書き込み失敗"))?;
    if written != SILENCE_FRAMES {
        stream.close();
        return Err(format!(
            "Pulse EventAsync ({label}) 書き込みフレーム数不一致: {written}"
        ));
    }
    if !wait_for_rendered_progress(&stream, 0) {
        stream.close();
        return Err(format!(
            "Pulse EventAsync ({label}) 600ms 以内に rendered_device_frames が進行しませんでした"
        ));
    }

    stream.pause();
    if stream.state() != StreamState::Paused {
        stream.close();
        return Err(format!(
            "Pulse EventAsync ({label}) pause 後に Paused へ遷移しませんでした"
        ));
    }
    let rendered_at_pause = stream.rendered_device_frames();
    sleep_ms(60);
    if stream.rendered_device_frames() != rendered_at_pause {
        stream.close();
        return Err(format!(
            "Pulse EventAsync ({label}) Paused 中に rendered_device_frames が進行しました"
        ));
    }

    stream.resume();
    if stream.state() != StreamState::Playing {
        stream.close();
        return Err(format!(
            "Pulse EventAsync ({label}) resume 後に Playing へ復帰しませんでした"
        ));
    }
    if !wait_for_rendered_progress(&stream, rendered_at_pause) {
        stream.close();
        return Err(format!(
            "Pulse EventAsync ({label}) resume 後に rendered_device_frames が進行しませんでした"
        ));
    }

    stream.close();
    if stream.state() != StreamState::Closed {
        return Err(format!(
            "Pulse EventAsync ({label}) close 後に Closed になりませんでした"
        ));
    }
    Console::write_line(&format!(
        "INFO: Pulse EventAsync ({label}) 実機確認済み (device={}Hz/{}ch)",
        dev_fmt.sample_rate(),
        dev_fmt.channels()
    ));
    Ok(())
}

pub fn test_pulse_event_async_and_pause_resume() -> Result<(), String> {
    if !is_pulse_output_implemented() {
        Console::write_line("INFO: Linux Pulse 対象外環境のため EventAsync 実機検証をスキップ");
        return Ok(());
    }
    check_pulse_event_async_policy(LinuxBackendPolicy::PulseSocketOnly, "PulseSocketOnly")?;
    check_pulse_event_async_policy(LinuxBackendPolicy::PulseThenAlsa, "PulseThenAlsa")?;
    Ok(())
}

pub fn test_pulse_polling_alsa_fallback_and_disconnect() -> Result<(), String> {
    if !is_pulse_output_implemented() {
        Console::write_line("INFO: Linux Pulse 対象外環境のため Polling 実機検証をスキップ");
        return Ok(());
    }

    let opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_buffer_frames(8_192)
        .with_target(OutputTarget::Hardware)
        .with_drive_mode(DriveMode::EventAsync)
        .with_linux(
            LinuxOutputOptions::new()
                .with_backend(LinuxBackendPolicy::AlsaThenPulse)
                .with_drive_mode_override(DriveMode::Polling),
        )
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
    if opts.effective_linux_drive_mode() != DriveMode::Polling {
        return Err(String::from(
            "AlsaThenPulse Polling 上書きの実効駆動モードが Polling ではありません",
        ));
    }

    let mut err_stream = match AudioOutputStream::create(&opts) {
        Ok(s) => s,
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "Pulse Polling 起動失敗時のエラー種別が不正です: {:?}",
                    err.kind()
                ));
            }
            Console::write_line("INFO: Pulse サーバ不在のため Polling 切断試験をスキップ");
            return Ok(());
        }
    };

    let silence = vec![0.0f32; SILENCE_FRAMES];
    let _ = err_stream
        .write_frames_f32(&silence)
        .map_err(|_| String::from("Pulse Polling 無音書き込みに失敗しました"))?;
    if !wait_for_rendered_progress(&err_stream, 0) {
        err_stream.close();
        return Err(String::from(
            "Pulse Polling 600ms 以内に rendered_device_frames が進行しませんでした",
        ));
    }
    err_stream.simulate_disconnect();
    if err_stream.state() != StreamState::Disconnected {
        err_stream.close();
        return Err(String::from(
            "Pulse Polling ReturnError 切断後に Disconnected へ遷移しませんでした",
        ));
    }
    if err_stream
        .write_frames_f32(&[0.0f32; 4])
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::StreamDisconnected)
    {
        err_stream.close();
        return Err(String::from(
            "Pulse Polling 切断後の書き込みが StreamDisconnected になりません",
        ));
    }
    err_stream.close();

    let fb_opts = opts.with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut fb_stream = AudioOutputStream::create(&fb_opts)
        .map_err(|_| String::from("Pulse Polling FallbackToNull 起動に失敗しました"))?;
    let _ = fb_stream
        .write_frames_f32(&silence)
        .map_err(|_| String::from("Pulse Polling FallbackToNull 無音書き込み失敗"))?;
    if !wait_for_rendered_progress(&fb_stream, 0) {
        fb_stream.close();
        return Err(String::from(
            "Pulse Polling FallbackToNull で rendered_device_frames が進行しませんでした",
        ));
    }
    let before_dc = fb_stream.rendered_device_frames();
    fb_stream.simulate_disconnect();
    if fb_stream.active_target() != OutputTarget::Null
        || !fb_stream.is_fallback_active()
        || fb_stream.state() != StreamState::Playing
    {
        fb_stream.close();
        return Err(String::from(
            "Pulse Polling 切断時の Null 自動退避遷移が不正です",
        ));
    }
    let pumped = fb_stream
        .pump_device_frames(32)
        .map_err(|_| String::from("Pulse Polling Null 退避後のポンプに失敗しました"))?;
    if pumped != 32 || fb_stream.rendered_device_frames() < before_dc.saturating_add(32) {
        fb_stream.close();
        return Err(String::from(
            "Pulse Polling Null 退避後のレンダリング継続カウントが不正です",
        ));
    }
    let dev_fmt = fb_stream.device_format();
    fb_stream.close();
    Console::write_line(&format!(
        "INFO: Pulse Polling / AlsaThenPulse 実機・切断退避確認済み (device={}Hz/{}ch)",
        dev_fmt.sample_rate(),
        dev_fmt.channels()
    ));
    Ok(())
}
