use alloc::format;
use alloc::string::String;
use alloc::vec;
use dotrs::System::IO::{Directory, File, TempDirectory};
use dotrs::System::MathF;
use dotrs_audio::{
    ActiveBackend, AudioCaptureOptions, AudioCaptureStream, AudioErrorKind, AudioQuota,
    CaptureTarget, ChiptuneSynth, DeviceFallbackPolicy, GateLength, IntoAudioError, Note, Pitch,
    PulseDuty, StreamState, write_wav_pcm16_from_f32_file,
};

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let sub = bytes.get(offset..offset.saturating_add(2))?;
    let arr = <[u8; 2]>::try_from(sub).ok()?;
    Some(u16::from_le_bytes(arr))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let sub = bytes.get(offset..offset.saturating_add(4))?;
    let arr = <[u8; 4]>::try_from(sub).ok()?;
    Some(u32::from_le_bytes(arr))
}

pub fn test_capture_overrun_sanitize_fallback_and_states() -> Result<(), String> {
    // 安全弁 2: オーバーラン保護と復帰境界脱クリック
    let ov_opts = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_buffer_frames(8)
        .with_declick_frames(4)
        .with_target(CaptureTarget::Memory);
    let mut ov = AudioCaptureStream::create(&ov_opts)
        .map_err(|_| String::from("オーバーラン検証ストリーム作成に失敗しました"))?;
    let wave_pos = [0.8f32; 12];
    let _ = ov
        .inject_memory_device_frames_f32(&wave_pos)
        .map_err(|_| String::from("正側波形注入に失敗しました"))?;
    let _ = ov
        .pump_device_frames(12)
        .map_err(|_| String::from("オーバーランポンプに失敗しました"))?;
    if ov.overrun_frames() != 4 || ov.available_read_frames() != 8 {
        return Err(format!(
            "オーバーラン計上が不正: overrun={}, avail={}",
            ov.overrun_frames(),
            ov.available_read_frames()
        ));
    }
    let mut drained = [0.0f32; 8];
    let _ = ov
        .read_frames_f32(&mut drained)
        .map_err(|_| String::from("オーバーラン前読み出しに失敗しました"))?;
    let wave_neg = [-0.8f32; 6];
    let _ = ov
        .inject_memory_device_frames_f32(&wave_neg)
        .map_err(|_| String::from("負側波形注入に失敗しました"))?;
    let _ = ov
        .pump_device_frames(6)
        .map_err(|_| String::from("復帰ポンプに失敗しました"))?;
    let mut recovered = [0.0f32; 6];
    let _ = ov
        .read_frames_f32(&mut recovered)
        .map_err(|_| String::from("復帰波形読み出しに失敗しました"))?;
    let mut prev = 0.8f32;
    for (idx, &val) in recovered.iter().take(5).enumerate() {
        if val >= prev {
            return Err(format!(
                "オーバーラン復帰脱クリックが単調補間されていません: idx={idx}, prev={prev}, val={val}"
            ));
        }
        prev = val;
    }
    if recovered.last().map(|v| v.to_bits()) != Some((-0.8f32).to_bits()) {
        return Err(String::from("脱クリック完了後に目標振幅へ到達していません"));
    }

    // 安全弁 3: 入力ゲイン適用と異常値サニタイズ
    let san_opts = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_buffer_frames(16)
        .with_input_gain(2.0)
        .with_target(CaptureTarget::Memory);
    let mut san = AudioCaptureStream::create(&san_opts)
        .map_err(|_| String::from("サニタイズ検証ストリーム作成に失敗しました"))?;
    let dirty = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.0f32,
        0.8f32,
        -0.8f32,
        0.25f32,
    ];
    let expected = [0.0f32, 0.0f32, 0.0f32, 0.0f32, 1.0f32, -1.0f32, 0.5f32];
    let _ = san
        .inject_memory_device_frames_f32(&dirty)
        .map_err(|_| String::from("異常値注入に失敗しました"))?;
    let _ = san
        .pump_device_frames(dirty.len())
        .map_err(|_| String::from("異常値ポンプに失敗しました"))?;
    let mut clean_out = [0.0f32; 7];
    let _ = san
        .read_frames_f32(&mut clean_out)
        .map_err(|_| String::from("サニタイズ出力読み出しに失敗しました"))?;
    for (&got, &exp) in clean_out.iter().zip(expected.iter()) {
        if got.to_bits() != exp.to_bits() {
            return Err(format!(
                "ゲイン＋サニタイズ不一致: got={:#010x}, exp={:#010x}",
                got.to_bits(),
                exp.to_bits()
            ));
        }
    }

    // 安全弁 4: Hardware 実機起動または不在・未実装時の ReturnError / FallbackToNull
    let hw_err_opts = AudioCaptureOptions::new()
        .with_target(CaptureTarget::Hardware)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
    match AudioCaptureStream::create(&hw_err_opts) {
        Ok(mut hw_stream) => {
            let valid_backend = matches!(
                hw_stream.active_backend(),
                ActiveBackend::Wasapi
                    | ActiveBackend::PulseSocket
                    | ActiveBackend::AlsaLib
                    | ActiveBackend::AlsaIoctl
            );
            if hw_stream.active_target() != CaptureTarget::Hardware || !valid_backend {
                hw_stream.close();
                return Err(String::from("Hardware 録音実機起動後の状態が不正です"));
            }
            hw_stream.close();
        }
        Err(err) => {
            if err.kind() != AudioErrorKind::BackendUnavailable
                && err.kind() != AudioErrorKind::DeviceUnavailable
            {
                return Err(format!(
                    "Hardware ReturnError 時のエラー種別が不正です: {:?}",
                    err.kind()
                ));
            }
            let hw_fb_opts = AudioCaptureOptions::new()
                .with_sample_rate(48_000)
                .with_channels(2)
                .with_target(CaptureTarget::Hardware)
                .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
            let mut fb = AudioCaptureStream::create(&hw_fb_opts)
                .map_err(|_| String::from("Hardware FallbackToNull 退避生成に失敗しました"))?;
            if fb.active_target() != CaptureTarget::Null
                || fb.active_backend() != ActiveBackend::Null
                || !fb.is_fallback_active()
            {
                return Err(String::from("Null 自動退避の状態が一致しません"));
            }
            let _ = fb
                .pump_device_frames(8)
                .map_err(|_| String::from("Null 退避ポンプに失敗しました"))?;
            let mut null_out = [1.0f32; 16];
            let read_null = fb
                .read_frames_f32(&mut null_out)
                .map_err(|_| String::from("Null 退避読み出しに失敗しました"))?;
            if read_null != 8 || null_out.iter().any(|v| v.to_bits() != 0) {
                return Err(String::from("Null 退避後の出力が無音ではありません"));
            }
            fb.close();
        }
    }

    // 録音中切断（ReturnError）：既録音データの回収保護と空後の Disconnected 遷移
    let disc_opts = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_buffer_frames(16)
        .with_target(CaptureTarget::Memory)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
    let mut disc = AudioCaptureStream::create(&disc_opts)
        .map_err(|_| String::from("切断検証ストリーム作成に失敗しました"))?;
    let saved = [0.1f32, 0.2f32, 0.3f32, 0.4f32];
    let _ = disc
        .inject_memory_device_frames_f32(&saved)
        .map_err(|_| String::from("切断前データ注入に失敗しました"))?;
    let _ = disc
        .pump_device_frames(4)
        .map_err(|_| String::from("切断前ポンプに失敗しました"))?;
    disc.pause()
        .map_err(|_| String::from("pause に失敗しました"))?;
    if disc.state() != StreamState::Paused {
        return Err(String::from("pause 後に Paused 状態へ遷移していません"));
    }
    if disc
        .pump_device_frames(4)
        .map_err(|_| String::from("Paused ポンプ失敗"))?
        != 0
    {
        return Err(String::from("Paused 中にデバイスフレームが処理されました"));
    }
    disc.resume()
        .map_err(|_| String::from("resume に失敗しました"))?;
    if disc.state() != StreamState::Running {
        return Err(String::from("resume 後に Running 状態へ遷移していません"));
    }

    disc.simulate_disconnect();
    if disc.state() != StreamState::Disconnected {
        return Err(String::from("切断後に Disconnected 状態へ遷移していません"));
    }
    if disc.pump_device_frames(1).err().map(|e| e.kind())
        != Some(AudioErrorKind::StreamDisconnected)
    {
        return Err(String::from(
            "切断後のポンプが StreamDisconnected になりません",
        ));
    }
    if disc
        .inject_memory_device_frames_f32(&[0.5f32])
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::StreamDisconnected)
    {
        return Err(String::from(
            "切断後の波形注入が StreamDisconnected になりません",
        ));
    }
    let mut rescued = [0.0f32; 4];
    let rescued_n = disc
        .read_frames_f32(&mut rescued)
        .map_err(|_| String::from("切断前の蓄積データ回収に失敗しました"))?;
    if rescued_n != 4 {
        return Err(String::from("切断前の蓄積フレーム数が一致しません"));
    }
    for (&got, &exp) in rescued.iter().zip(saved.iter()) {
        if got.to_bits() != exp.to_bits() {
            return Err(String::from("切断前に回収したサンプルが一致しません"));
        }
    }
    if disc.read_frames_f32(&mut rescued).err().map(|e| e.kind())
        != Some(AudioErrorKind::StreamDisconnected)
    {
        return Err(String::from(
            "空になった後の切断読み出しが StreamDisconnected になりません",
        ));
    }

    // 録音中切断（FallbackToNull）＆ Closed 遷移
    let fb_disc_opts = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_target(CaptureTarget::Memory)
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut fb_disc = AudioCaptureStream::create(&fb_disc_opts)
        .map_err(|_| String::from("切断退避検証ストリーム作成に失敗しました"))?;
    fb_disc.simulate_disconnect();
    if fb_disc.active_target() != CaptureTarget::Null
        || fb_disc.active_backend() != ActiveBackend::Null
        || !fb_disc.is_fallback_active()
        || fb_disc.state() != StreamState::Running
    {
        return Err(String::from("切断時 FallbackToNull 状態が不正です"));
    }
    fb_disc.close();
    if fb_disc.state() != StreamState::Closed
        || fb_disc
            .read_frames_f32(&mut rescued)
            .err()
            .map(|e| e.kind())
            != Some(AudioErrorKind::StreamClosed)
    {
        return Err(String::from("close 後の Closed 状態遷移が不正です"));
    }

    Ok(())
}

pub fn test_capture_to_wav_e2e_tempdir() -> Result<(), String> {
    const RATE: u32 = 44_100;
    const FRAMES: usize = 2_205;

    let mut synth = ChiptuneSynth::create(RATE, 1)
        .map_err(IntoAudioError::into_audio_error)
        .map_err(|_| String::from("ChiptuneSynth 生成に失敗しました"))?;
    synth.pulse1_mut().set_duty(PulseDuty::Duty25);
    synth
        .pulse1_mut()
        .note_on(Pitch::note(Note::A4), GateLength::Frames(FRAMES as u64))
        .map_err(IntoAudioError::into_audio_error)
        .map_err(|_| String::from("Pulse1 発音に失敗しました"))?;

    let mut synth_wave = vec![0.0f32; FRAMES];
    synth
        .render_frames_f32(&mut synth_wave)
        .map_err(IntoAudioError::into_audio_error)
        .map_err(|_| String::from("シンセ波形生成に失敗しました"))?;

    let opts = AudioCaptureOptions::new()
        .with_sample_rate(RATE)
        .with_channels(1)
        .with_buffer_frames(4_096)
        .with_target(CaptureTarget::Memory);
    let mut cap = AudioCaptureStream::create(&opts)
        .map_err(|_| String::from("WAV 連携用録音ストリーム作成に失敗しました"))?;
    let _ = cap
        .inject_memory_device_frames_f32(&synth_wave)
        .map_err(|_| String::from("シンセ波形注入に失敗しました"))?;
    let _ = cap
        .pump_device_frames(FRAMES)
        .map_err(|_| String::from("シンセ波形録音ポンプに失敗しました"))?;

    let mut recorded = vec![0.0f32; FRAMES];
    let got_frames = cap
        .read_frames_f32(&mut recorded)
        .map_err(|_| String::from("録音波形読み出しに失敗しました"))?;
    if got_frames != FRAMES || cap.captured_app_frames() != (FRAMES as u64) {
        return Err(String::from("WAV 連携用の録音フレーム数が一致しません"));
    }

    let has_nonzero = recorded.iter().any(|&v| MathF::abs(v) > 0.01f32);
    if !has_nonzero {
        return Err(String::from("録音波形がすべて無音です"));
    }

    let quota = AudioQuota::new();
    let temp_path_buf = {
        let temp = TempDirectory::create()
            .map_err(|_| String::from("一時ディレクトリ作成に失敗しました"))?;
        let wav_path = temp.path().join("captured_chiptune.wav");
        write_wav_pcm16_from_f32_file(&wav_path, &recorded, RATE, 1, &quota)
            .map_err(|_| String::from("録音 WAV ファイル書き出しに失敗しました"))?;

        let raw = File::read_all_bytes(&wav_path)
            .map_err(|_| String::from("録音 WAV ファイル再読み込みに失敗しました"))?;
        let expected_data_bytes = FRAMES.saturating_mul(2);
        if raw.len() != 44usize.saturating_add(expected_data_bytes)
            || raw.get(0..4) != Some(b"RIFF")
            || raw.get(8..12) != Some(b"WAVE")
            || read_u16_le(&raw, 20) != Some(0x0001)
            || read_u16_le(&raw, 22) != Some(1)
            || read_u32_le(&raw, 24) != Some(RATE)
            || read_u32_le(&raw, 40) != Some(expected_data_bytes as u32)
        {
            return Err(String::from("書き出された録音 WAV ヘッダが不正です"));
        }
        temp.path().to_path_buf()
    };

    if Directory::exists(&temp_path_buf) {
        return Err(String::from(
            "録音 WAV テスト終了後に一時ディレクトリが残存しています",
        ));
    }
    Ok(())
}
