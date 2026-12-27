use alloc::format;
use alloc::string::String;
use alloc::vec;
use dotrs::System::Console;
use dotrs::System::Threading::sleep_ms;
use dotrs_audio::{
    AudioErrorKind, AudioOutputOptions, AudioOutputStream, DeviceFallbackPolicy, DriveMode,
    OutputTarget, ShareMode, StreamState, WindowsOutputOptions, is_native_output_implemented,
    is_wasapi_output_implemented,
};

const SILENCE_FRAMES: usize = 4_410;
const WAIT_STEP_MS: u32 = 10;
const MAX_WAIT_STEPS: usize = 50;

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

pub fn test_native_flag_and_exclusive_rejection() -> Result<(), String> {
    if !is_native_output_implemented() {
        let err_opts = AudioOutputOptions::new()
            .with_target(OutputTarget::Hardware)
            .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
        if AudioOutputStream::create(&err_opts).err().map(|e| e.kind())
            != Some(AudioErrorKind::BackendUnavailable)
        {
            return Err(String::from(
                "未実装環境で BackendUnavailable が返されません",
            ));
        }
        let fb_opts = AudioOutputOptions::new()
            .with_target(OutputTarget::Hardware)
            .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
        let mut fb_stream = AudioOutputStream::create(&fb_opts)
            .map_err(|_| String::from("未実装環境の FallbackToNull 退避に失敗しました"))?;
        if fb_stream.active_target() != OutputTarget::Null || !fb_stream.is_fallback_active() {
            return Err(String::from("未実装環境の Null 退避状態が不正です"));
        }
        fb_stream.close();
        return Ok(());
    }

    if !is_wasapi_output_implemented() {
        Console::write_line(
            "INFO: Windows WASAPI 対象外環境のため ShareMode::Exclusive 拒否検証をスキップ",
        );
        return Ok(());
    }

    let exclusive_err = AudioOutputOptions::new()
        .with_target(OutputTarget::Hardware)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError)
        .with_windows(
            WindowsOutputOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_fallback_to_shared(false),
        );
    match AudioOutputStream::create(&exclusive_err) {
        Ok(mut st) => {
            if st.effective_share_mode() != ShareMode::Exclusive {
                st.close();
                return Err(String::from(
                    "排他モード（ReturnError）成功時に effective_share_mode が Exclusive ではありません",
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
                    "排他モード（ReturnError）のエラー種別が想定外です: {:?}",
                    err.kind()
                ));
            }
        }
    }

    let exclusive_fb = AudioOutputOptions::new()
        .with_target(OutputTarget::Hardware)
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull)
        .with_windows(
            WindowsOutputOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_fallback_to_shared(false),
        );
    match AudioOutputStream::create(&exclusive_fb) {
        Ok(mut st) => {
            let valid = st.effective_share_mode() == ShareMode::Exclusive
                || (st.active_target() == OutputTarget::Null && st.is_fallback_active());
            st.close();
            if !valid {
                return Err(String::from(
                    "排他モード（FallbackToNull）成功時の状態が不正です",
                ));
            }
        }
        Err(err) => {
            if !matches!(
                err.kind(),
                AudioErrorKind::DeviceInUse
                    | AudioErrorKind::ExclusiveModeUnavailable
                    | AudioErrorKind::UnsupportedFormat
            ) {
                return Err(format!(
                    "排他モード（FallbackToNull）が想定外のエラーを返しました: {:?}",
                    err.kind()
                ));
            }
        }
    }
    Ok(())
}

pub fn test_wasapi_event_async_and_pause_resume() -> Result<(), String> {
    if !is_wasapi_output_implemented() {
        Console::write_line("INFO: WASAPI 対象外環境のため EventAsync 実機検証をスキップ");
        return Ok(());
    }

    let opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_buffer_frames(8_192)
        .with_target(OutputTarget::Hardware)
        .with_drive_mode(DriveMode::EventAsync)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);

    let mut stream = match AudioOutputStream::create(&opts) {
        Ok(s) => s,
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "EventAsync 起動失敗時のエラー種別が不正です: {:?}",
                    err.kind()
                ));
            }
            let fb_opts = opts.with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
            let mut fb = AudioOutputStream::create(&fb_opts)
                .map_err(|_| String::from("EventAsync デバイス不在時の Null 退避失敗"))?;
            if fb.active_target() != OutputTarget::Null || !fb.is_fallback_active() {
                return Err(String::from("EventAsync デバイス不在時の退避状態不正"));
            }
            fb.close();
            Console::write_line("INFO: 既定再生デバイス不在のため EventAsync Null 退避を確認");
            return Ok(());
        }
    };

    if stream.active_target() != OutputTarget::Hardware {
        return Err(String::from(
            "EventAsync 実機起動後の target が Hardware ではありません",
        ));
    }
    let dev_fmt = stream.device_format();
    if dev_fmt.sample_rate() == 0 || dev_fmt.channels() == 0 {
        return Err(String::from("確定したデバイスフォーマットが不正です"));
    }

    let silence = vec![0.0f32; SILENCE_FRAMES];
    let written = stream
        .write_frames_f32(&silence)
        .map_err(|_| String::from("EventAsync 無音フレーム書き込みに失敗しました"))?;
    if written != SILENCE_FRAMES {
        return Err(format!("EventAsync 書き込みフレーム数不一致: {written}"));
    }
    if !wait_for_rendered_progress(&stream, 0) {
        stream.close();
        return Err(String::from(
            "EventAsync 待機上限 500ms 内に rendered_device_frames が進行しませんでした",
        ));
    }
    if stream.pump_device_frames(64).ok() != Some(0) {
        stream.close();
        return Err(String::from(
            "Hardware 稼働中の pump_device_frames が 0 を返しませんでした",
        ));
    }

    stream.pause();
    if stream.state() != StreamState::Paused {
        stream.close();
        return Err(String::from("pause 後に Paused 状態へ遷移しませんでした"));
    }
    let rendered_at_pause = stream.rendered_device_frames();
    let pause_extra = vec![0.0f32; 512];
    let extra_written = stream
        .write_frames_f32(&pause_extra)
        .map_err(|_| String::from("Paused 中の追加入力に失敗しました"))?;
    let buffered_at_pause = stream.buffered_frames();
    sleep_ms(60);
    if stream.rendered_device_frames() != rendered_at_pause {
        stream.close();
        return Err(String::from(
            "Paused 中に rendered_device_frames が進行しました",
        ));
    }
    if extra_written > 0 && stream.buffered_frames() != buffered_at_pause {
        stream.close();
        return Err(String::from("Paused 中にリングバッファが消費されました"));
    }

    stream.resume();
    if stream.state() != StreamState::Playing {
        stream.close();
        return Err(String::from("resume 後に Playing 状態へ復帰しませんでした"));
    }
    if !wait_for_rendered_progress(&stream, rendered_at_pause) {
        stream.close();
        return Err(String::from(
            "resume 後に rendered_device_frames が再び進行しませんでした",
        ));
    }

    stream.close();
    if stream.state() != StreamState::Closed {
        return Err(String::from("close 後に Closed 状態になりませんでした"));
    }
    Console::write_line(&format!(
        "INFO: WASAPI EventAsync 実機確認済み (device={}Hz/{}ch)",
        dev_fmt.sample_rate(),
        dev_fmt.channels()
    ));
    Ok(())
}

pub fn test_wasapi_polling_and_disconnect_fallback() -> Result<(), String> {
    if !is_wasapi_output_implemented() {
        Console::write_line("INFO: WASAPI 対象外環境のため Polling 実機検証をスキップ");
        return Ok(());
    }

    let opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_buffer_frames(8_192)
        .with_target(OutputTarget::Hardware)
        .with_drive_mode(DriveMode::EventAsync)
        .with_windows(WindowsOutputOptions::new().with_drive_mode_override(DriveMode::Polling))
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);

    let mut err_stream = match AudioOutputStream::create(&opts) {
        Ok(s) => s,
        Err(err) => {
            if err.kind() != AudioErrorKind::DeviceUnavailable {
                return Err(format!(
                    "Polling 起動失敗時のエラー種別が不正です: {:?}",
                    err.kind()
                ));
            }
            Console::write_line("INFO: 既定再生デバイス不在のため Polling 切断試験をスキップ");
            return Ok(());
        }
    };

    let silence = vec![0.0f32; SILENCE_FRAMES];
    let _ = err_stream
        .write_frames_f32(&silence)
        .map_err(|_| String::from("Polling 無音フレーム書き込みに失敗しました"))?;
    if !wait_for_rendered_progress(&err_stream, 0) {
        err_stream.close();
        return Err(String::from(
            "Polling 待機上限 500ms 内に rendered_device_frames が進行しませんでした",
        ));
    }
    err_stream.simulate_disconnect();
    if err_stream.state() != StreamState::Disconnected {
        err_stream.close();
        return Err(String::from(
            "Polling ReturnError 切断後に Disconnected へ遷移しませんでした",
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
            "Polling 切断後の書き込みが StreamDisconnected になりません",
        ));
    }
    err_stream.close();

    let fb_opts = opts.with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut fb_stream = AudioOutputStream::create(&fb_opts)
        .map_err(|_| String::from("Polling FallbackToNull 実機起動に失敗しました"))?;
    let _ = fb_stream
        .write_frames_f32(&silence)
        .map_err(|_| String::from("Polling FallbackToNull 無音書き込みに失敗しました"))?;
    if !wait_for_rendered_progress(&fb_stream, 0) {
        fb_stream.close();
        return Err(String::from(
            "Polling FallbackToNull で rendered_device_frames が進行しませんでした",
        ));
    }
    let before_dc = fb_stream.rendered_device_frames();
    fb_stream.simulate_disconnect();
    if fb_stream.active_target() != OutputTarget::Null
        || !fb_stream.is_fallback_active()
        || fb_stream.state() != StreamState::Playing
    {
        fb_stream.close();
        return Err(String::from("Polling 切断時の Null 自動退避遷移が不正です"));
    }
    let pumped = fb_stream
        .pump_device_frames(32)
        .map_err(|_| String::from("Polling Null 退避後のポンプに失敗しました"))?;
    if pumped != 32 || fb_stream.rendered_device_frames() < before_dc.saturating_add(32) {
        fb_stream.close();
        return Err(String::from(
            "Polling Null 退避後のレンダリング継続カウントが不正です",
        ));
    }
    let dev_fmt = fb_stream.device_format();
    fb_stream.close();
    Console::write_line(&format!(
        "INFO: WASAPI Polling 実機・切断退避確認済み (device={}Hz/{}ch)",
        dev_fmt.sample_rate(),
        dev_fmt.channels()
    ));
    Ok(())
}
