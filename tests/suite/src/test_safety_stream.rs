use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::MathF;
use dotrs_audio::{
    AudioErrorKind, AudioOutputOptions, AudioOutputStream, DeviceFallbackPolicy, OutputTarget,
    StreamState, sanitize_sample_f32, sanitize_samples_f32,
};

// Windows MSVC / WSL Debian glibc / WSL Alpine musl 全 3 環境 0 ULP 固定期待値
const EXPECTED_UP_CRC32: u32 = 0x706e7a55;
const EXPECTED_UP_XXH64: u64 = 0x6fce45e09de8f683;
const EXPECTED_DOWN_CRC32: u32 = 0x02968996;
const EXPECTED_DOWN_XXH64: u64 = 0xe6e918a1575500d8;

fn samples_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        out.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    out
}

pub fn test_resampler_up_and_channel_map() -> Result<(), String> {
    const SRC_RATE: u32 = 44_100;
    const DST_RATE: u32 = 48_000;
    const IN_FRAMES: usize = 441;
    const OUT_FRAMES: usize = 460;

    let mut input: Vec<f32> = Vec::with_capacity(IN_FRAMES);
    let step = MathF::TAU * 440.0f32 / (SRC_RATE as f32);
    for i in 0..IN_FRAMES {
        input.push(0.5f32 * MathF::sin(step * (i as f32)));
    }

    let opts = AudioOutputOptions::new()
        .with_sample_rate(SRC_RATE)
        .with_channels(1)
        .with_buffer_frames(1_024)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(DST_RATE, 2);

    let mut stream = AudioOutputStream::create(&opts)
        .map_err(|_| String::from("Memory アップサンプルストリーム作成に失敗しました"))?;
    let written = stream
        .write_frames_f32(&input)
        .map_err(|_| String::from("入力フレーム書き込みに失敗しました"))?;
    if written != IN_FRAMES {
        return Err(format!("書き込みフレーム数が一致しません: {written}"));
    }
    let rendered = stream
        .pump_device_frames(OUT_FRAMES)
        .map_err(|_| String::from("ポンプ処理に失敗しました"))?;
    if rendered != OUT_FRAMES {
        return Err(format!("出力フレーム数が一致しません: {rendered}"));
    }
    if stream.underrun_frames() != 0 {
        return Err(format!(
            "想定外のアンダーランが発生しました: {}",
            stream.underrun_frames()
        ));
    }

    let captured = stream.captured_device_samples();
    let mut prev_l: Option<f32> = None;
    for pair in captured.chunks_exact(2) {
        let (Some(&l), Some(&r)) = (pair.first(), pair.get(1)) else {
            return Err(String::from("ステレオペア取得に失敗しました"));
        };
        if l.to_bits() != r.to_bits() {
            return Err(String::from("1ch->2ch 複製で L/R ビットが一致しません"));
        }
        if let Some(p) = prev_l {
            let diff = MathF::abs(l - p);
            if diff > 0.08f32 {
                return Err(format!("隣接サンプル差分が過大です: {diff}"));
            }
        }
        prev_l = Some(l);
    }

    // 分割ポンプが単一ポンプとビット単位で完全一致することも検証する
    let mut split_stream = AudioOutputStream::create(&opts)
        .map_err(|_| String::from("分割検証ストリーム作成に失敗しました"))?;
    let _ = split_stream
        .write_frames_f32(&input)
        .map_err(|_| String::from("分割検証書き込みに失敗しました"))?;
    let _ = split_stream
        .pump_device_frames(113)
        .map_err(|_| String::from("分割ポンプ 1 に失敗しました"))?;
    let _ = split_stream
        .pump_device_frames(OUT_FRAMES.saturating_sub(113))
        .map_err(|_| String::from("分割ポンプ 2 に失敗しました"))?;
    let split_captured = split_stream.captured_device_samples();
    if captured.len() != split_captured.len() {
        return Err(String::from("分割ポンプの出力長が一致しません"));
    }
    for (a, b) in captured.iter().zip(split_captured.iter()) {
        if a.to_bits() != b.to_bits() {
            return Err(String::from(
                "分割ポンプと一括ポンプのビット列が一致しません",
            ));
        }
    }

    let raw_bytes = samples_to_le_bytes(captured);
    let crc = Crc32::hash_to_u32(&raw_bytes);
    let xxh = XxHash64::hash_to_u64(&raw_bytes);
    if EXPECTED_UP_CRC32 == 0 || EXPECTED_UP_XXH64 == 0 {
        return Err(format!(
            "DIGEST_INIT_UP crc32={crc:#010x} xxh64={xxh:#018x}"
        ));
    }
    if crc != EXPECTED_UP_CRC32 || xxh != EXPECTED_UP_XXH64 {
        return Err(format!(
            "決定論ダイジェスト不一致: got=(crc32={crc:#010x}, xxh64={xxh:#018x}), expected=(crc32={EXPECTED_UP_CRC32:#010x}, xxh64={EXPECTED_UP_XXH64:#018x})"
        ));
    }
    Ok(())
}

pub fn test_resampler_down_and_mixdown() -> Result<(), String> {
    const SRC_RATE: u32 = 48_000;
    const DST_RATE: u32 = 44_100;
    const IN_FRAMES: usize = 480;
    const OUT_FRAMES: usize = 420;

    let mut input: Vec<f32> = Vec::with_capacity(IN_FRAMES.saturating_mul(2));
    let step_l = MathF::TAU * 440.0f32 / (SRC_RATE as f32);
    let step_r = MathF::TAU * 660.0f32 / (SRC_RATE as f32);
    for i in 0..IN_FRAMES {
        input.push(0.4f32 * MathF::sin(step_l * (i as f32)));
        input.push(0.3f32 * MathF::sin(step_r * (i as f32)));
    }

    let opts = AudioOutputOptions::new()
        .with_sample_rate(SRC_RATE)
        .with_channels(2)
        .with_buffer_frames(1_024)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(DST_RATE, 1);

    let mut stream = AudioOutputStream::create(&opts)
        .map_err(|_| String::from("Memory ダウンサンプルストリーム作成に失敗しました"))?;
    let _ = stream
        .write_frames_f32(&input)
        .map_err(|_| String::from("ダウンサンプル入力書き込みに失敗しました"))?;
    let rendered = stream
        .pump_device_frames(OUT_FRAMES)
        .map_err(|_| String::from("ダウンサンプルポンプに失敗しました"))?;
    if rendered != OUT_FRAMES || stream.underrun_frames() != 0 {
        return Err(String::from(
            "ダウンサンプル出力数またはアンダーランが不正です",
        ));
    }

    let raw_bytes = samples_to_le_bytes(stream.captured_device_samples());
    let crc = Crc32::hash_to_u32(&raw_bytes);
    let xxh = XxHash64::hash_to_u64(&raw_bytes);
    if EXPECTED_DOWN_CRC32 == 0 || EXPECTED_DOWN_XXH64 == 0 {
        return Err(format!(
            "DIGEST_INIT_DOWN crc32={crc:#010x} xxh64={xxh:#018x}"
        ));
    }
    if crc != EXPECTED_DOWN_CRC32 || xxh != EXPECTED_DOWN_XXH64 {
        return Err(format!(
            "逆変換ダイジェスト不一致: got=(crc32={crc:#010x}, xxh64={xxh:#018x}), expected=(crc32={EXPECTED_DOWN_CRC32:#010x}, xxh64={EXPECTED_DOWN_XXH64:#018x})"
        ));
    }
    Ok(())
}

pub fn test_declick_underrun_decay() -> Result<(), String> {
    let opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_buffer_frames(64)
        .with_declick_decay_frames(8)
        .with_target(OutputTarget::Memory);

    let mut stream = AudioOutputStream::create(&opts)
        .map_err(|_| String::from("脱クリック検証ストリーム作成に失敗しました"))?;
    let active = [0.8f32, 0.8f32, 0.8f32, 0.8f32];
    let _ = stream
        .write_frames_f32(&active)
        .map_err(|_| String::from("初期振幅書き込みに失敗しました"))?;
    let _ = stream
        .pump_device_frames(4)
        .map_err(|_| String::from("通常ポンプに失敗しました"))?;
    if stream.buffered_frames() != 0 {
        return Err(String::from(
            "通常ポンプ後にリングバッファが空になっていません",
        ));
    }

    let _ = stream
        .pump_device_frames(12)
        .map_err(|_| String::from("枯渇ポンプに失敗しました"))?;
    if stream.underrun_frames() != 12 {
        return Err(format!(
            "アンダーラン累計数が一致しません: {}",
            stream.underrun_frames()
        ));
    }

    let captured = stream.captured_device_samples();
    let Some(decay_tail) = captured.get(4..) else {
        return Err(String::from("減衰出力スライス取得に失敗しました"));
    };
    let Some(&first_decay) = decay_tail.first() else {
        return Err(String::from("減衰先頭サンプルが取得できません"));
    };
    if first_decay <= 0.0f32 || first_decay >= 0.8f32 {
        return Err(format!(
            "枯渇直後に滑らかな減衰が始まっていません: {first_decay}"
        ));
    }

    let mut prev = 0.8f32;
    for (idx, &val) in decay_tail.iter().enumerate() {
        if val > prev {
            return Err(format!("減衰が単調減少していません: idx={idx}, val={val}"));
        }
        if idx >= 7 && val.to_bits() != 0 {
            return Err(format!(
                "減衰完了後に正確な +0.0 へ到達していません: idx={idx}, bits={:#010x}",
                val.to_bits()
            ));
        }
        prev = val;
    }

    Ok(())
}

pub fn test_sanitize_and_clamp() -> Result<(), String> {
    let inputs = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.0f32,
        2.5f32,
        -4.0f32,
        0.25f32,
    ];
    let expected = [0.0f32, 0.0f32, 0.0f32, 0.0f32, 1.0f32, -1.0f32, 0.25f32];

    for (&inp, &exp) in inputs.iter().zip(expected.iter()) {
        let got = sanitize_sample_f32(inp);
        if got.to_bits() != exp.to_bits() {
            return Err(format!(
                "sanitize_sample_f32 不一致: got={:#010x}, exp={:#010x}",
                got.to_bits(),
                exp.to_bits()
            ));
        }
    }

    let mut buf = inputs;
    sanitize_samples_f32(&mut buf);
    for (&got, &exp) in buf.iter().zip(expected.iter()) {
        if got.to_bits() != exp.to_bits() {
            return Err(String::from(
                "sanitize_samples_f32 の出力ビット列が一致しません",
            ));
        }
    }

    let opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_buffer_frames(16)
        .with_target(OutputTarget::Memory);
    let mut stream = AudioOutputStream::create(&opts)
        .map_err(|_| String::from("サニタイズ検証ストリーム作成に失敗しました"))?;
    let _ = stream
        .write_frames_f32(&inputs)
        .map_err(|_| String::from("異常値入力書き込みに失敗しました"))?;
    let _ = stream
        .pump_device_frames(inputs.len())
        .map_err(|_| String::from("異常値ポンプに失敗しました"))?;
    let captured = stream.captured_device_samples();
    for (&got, &exp) in captured.iter().zip(expected.iter()) {
        if got.to_bits() != exp.to_bits() {
            return Err(format!(
                "ストリーム出力サニタイズ不一致: got={:#010x}, exp={:#010x}",
                got.to_bits(),
                exp.to_bits()
            ));
        }
    }
    Ok(())
}

pub fn test_device_fallback_and_disconnect() -> Result<(), String> {
    let hw_err_opts = AudioOutputOptions::new()
        .with_target(OutputTarget::Hardware)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
    if !dotrs_audio::is_native_output_implemented() {
        if AudioOutputStream::create(&hw_err_opts)
            .err()
            .map(|e| e.kind())
            != Some(AudioErrorKind::BackendUnavailable)
        {
            return Err(String::from(
                "Hardware ReturnError 時に BackendUnavailable が返されません",
            ));
        }

        let hw_fb_opts = AudioOutputOptions::new()
            .with_target(OutputTarget::Hardware)
            .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
        let mut fb_stream = AudioOutputStream::create(&hw_fb_opts)
            .map_err(|_| String::from("FallbackToNull 時の Null 退避作成に失敗しました"))?;
        if fb_stream.active_target() != OutputTarget::Null || !fb_stream.is_fallback_active() {
            return Err(String::from(
                "Null 自動退避フラグが正しく設定されていません",
            ));
        }
        let _ = fb_stream
            .pump_device_frames(16)
            .map_err(|_| String::from("Null 退避後のポンプに失敗しました"))?;
        if fb_stream.rendered_device_frames() != 16 {
            return Err(String::from(
                "Null 退避後のレンダリングフレーム数が一致しません",
            ));
        }
    } else {
        match AudioOutputStream::create(&hw_err_opts) {
            Ok(mut stream) => {
                if stream.active_target() != OutputTarget::Hardware {
                    return Err(String::from(
                        "ネイティブ実装有効時の Hardware ストリーム target が不正です",
                    ));
                }
                let silence = [0.0f32; 64];
                let _ = stream
                    .write_frames_f32(&silence)
                    .map_err(|_| String::from("Hardware 無音書き込みに失敗しました"))?;
                stream.close();
            }
            Err(err) => {
                if err.kind() != AudioErrorKind::DeviceUnavailable {
                    return Err(format!(
                        "ネイティブ実装有効時のデバイス不在エラー種別が不正です: {:?}",
                        err.kind()
                    ));
                }
                let hw_fb_opts = AudioOutputOptions::new()
                    .with_target(OutputTarget::Hardware)
                    .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
                let mut fb_stream = AudioOutputStream::create(&hw_fb_opts).map_err(|_| {
                    String::from("デバイス不在時の FallbackToNull 退避作成に失敗しました")
                })?;
                if fb_stream.active_target() != OutputTarget::Null
                    || !fb_stream.is_fallback_active()
                {
                    return Err(String::from(
                        "Null 自動退避フラグが正しく設定されていません",
                    ));
                }
                fb_stream.close();
            }
        }
    }

    // 再生中切断（ReturnError）
    let mem_err_opts = AudioOutputOptions::new()
        .with_target(OutputTarget::Memory)
        .with_fallback_policy(DeviceFallbackPolicy::ReturnError);
    let mut err_stream = AudioOutputStream::create(&mem_err_opts)
        .map_err(|_| String::from("切断検証ストリーム作成に失敗しました"))?;
    err_stream.pause();
    if err_stream.state() != StreamState::Paused {
        return Err(String::from("pause 後に Paused 状態へ遷移していません"));
    }
    if err_stream
        .pump_device_frames(8)
        .map_err(|_| String::from("Paused ポンプエラー"))?
        != 0
    {
        return Err(String::from("Paused 中にフレームが送出されました"));
    }
    err_stream.resume();
    if err_stream.state() != StreamState::Running {
        return Err(String::from("resume 後に Running 状態へ遷移していません"));
    }
    err_stream.simulate_disconnect();
    if err_stream.state() != StreamState::Disconnected {
        return Err(String::from("切断後に Disconnected 状態へ遷移していません"));
    }
    if err_stream
        .write_frames_f32(&[0.0, 0.0])
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::StreamDisconnected)
    {
        return Err(String::from(
            "切断後の書き込みが StreamDisconnected になりません",
        ));
    }
    if err_stream.pump_device_frames(4).err().map(|e| e.kind())
        != Some(AudioErrorKind::StreamDisconnected)
    {
        return Err(String::from(
            "切断後のポンプが StreamDisconnected になりません",
        ));
    }

    // 再生中切断（FallbackToNull）
    let mem_fb_opts = AudioOutputOptions::new()
        .with_target(OutputTarget::Memory)
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut mem_fb = AudioOutputStream::create(&mem_fb_opts)
        .map_err(|_| String::from("切断退避検証ストリーム作成に失敗しました"))?;
    mem_fb.simulate_disconnect();
    if mem_fb.active_target() != OutputTarget::Null
        || !mem_fb.is_fallback_active()
        || mem_fb.state() != StreamState::Running
    {
        return Err(String::from("切断時の Null 自動退避遷移が不正です"));
    }
    mem_fb.close();
    if mem_fb.state() != StreamState::Closed {
        return Err(String::from("close 後に Closed 状態へ遷移していません"));
    }
    if mem_fb.pump_device_frames(1).err().map(|e| e.kind()) != Some(AudioErrorKind::StreamClosed) {
        return Err(String::from("close 後のポンプが StreamClosed になりません"));
    }

    Ok(())
}
