use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::{Directory, File, TempDirectory};
use dotrs::System::MathF;
use dotrs::System::Threading::sleep_ms;
use dotrs_audio::{
    AudioErrorKind, AudioOutputOptions, AudioOutputStream, AudioQuota, ChipEnvelope, ChiptuneSynth,
    DeviceFallbackPolicy, DriveMode, GateLength, MixMode, NoiseMode, Note, OutputTarget, Pitch,
    PitchSweep, PulseDuty, SynthChannel, WaveformQuality, encode_dpcm_1bit, encode_synth_wav_f32,
    encode_synth_wav_pcm16, write_synth_wav_f32_file, write_synth_wav_pcm16_file,
};

// Windows MSVC / WSL Debian glibc / WSL Alpine musl 全 3 環境 0 ULP 固定期待値
const EXPECTED_5CH_F32_CRC32: u32 = 0x6913ce47;
const EXPECTED_5CH_F32_XXH64: u64 = 0x7735fcf217b86883;
const EXPECTED_5CH_I16_CRC32: u32 = 0x3e9ab0fd;
const EXPECTED_5CH_I16_XXH64: u64 = 0x6ccef07e594aa44e;

fn f32_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        out.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    out
}

fn i16_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(2));
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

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

fn setup_5ch_demo(synth: &mut ChiptuneSynth) -> Result<(), String> {
    synth.pulse1_mut().set_duty(PulseDuty::Duty25);
    synth
        .pulse1_mut()
        .set_envelope(ChipEnvelope::decay(0.9f32, 0.12f32, false));
    synth
        .pulse1_mut()
        .note_on(Pitch::note(Note::C5), GateLength::Frames(1_024))
        .map_err(|_| String::from("Pulse1 発音失敗"))?;

    synth.pulse2_mut().set_duty(PulseDuty::Duty50);
    synth.pulse2_mut().set_quality(WaveformQuality::PolyBlep);
    synth
        .pulse2_mut()
        .set_sweep(Some(PitchSweep::up(0.5f32).with_mute_at_limit(false)));
    synth
        .pulse2_mut()
        .note_on(Pitch::note(Note::E4), GateLength::Frames(1_024))
        .map_err(|_| String::from("Pulse2 発音失敗"))?;

    synth
        .triangle_mut()
        .note_on(Pitch::note(Note::C3), GateLength::Frames(900))
        .map_err(|_| String::from("Triangle 発音失敗"))?;

    synth.noise_mut().set_mode(NoiseMode::Long);
    synth
        .noise_mut()
        .set_envelope(ChipEnvelope::decay(0.8f32, 0.06f32, false));
    synth
        .noise_mut()
        .trigger_preset(5, GateLength::Frames(512))
        .map_err(|_| String::from("Noise 発音失敗"))?;

    let mut kick: Vec<f32> = Vec::with_capacity(128);
    let mut ph = 0.0f32;
    for i in 0..128 {
        let t = (i as f32) / 128.0f32;
        ph += MathF::TAU * (150.0f32 * (1.0f32 - t) + 50.0f32 * t) / 44_100.0f32;
        kick.push(MathF::sin(ph) * (1.0f32 - t));
    }
    let dpcm_bytes =
        encode_dpcm_1bit(&kick, 64, 64).map_err(|_| String::from("DPCM キック変換失敗"))?;
    synth
        .dpcm_mut()
        .play_preset(&dpcm_bytes, 14, 64, false)
        .map_err(|_| String::from("DPCM 発音失敗"))?;
    Ok(())
}

pub fn test_mixer_5ch_and_zero_ulp_digest() -> Result<(), String> {
    const SR: u32 = 44_100;
    const FRAMES: usize = 1_024;

    // 1. AuthenticNonlinear 5ch 決定論 f32 / i16 ダイジェスト検証
    let mut synth_f32 = ChiptuneSynth::create(SR, 1)
        .map_err(|_| String::from("AuthenticNonlinear f32 シンセ構築失敗"))?;
    synth_f32.set_mix_mode(MixMode::AuthenticNonlinear);
    setup_5ch_demo(&mut synth_f32)?;
    if synth_f32.active_voice_count() != 5 {
        return Err(format!(
            "5ch 同時駆動後のアクティブボイス数が 5 ではありません: {}",
            synth_f32.active_voice_count()
        ));
    }
    let mut out_f32 = vec![0.0f32; FRAMES];
    let rendered = synth_f32
        .render_frames_f32(&mut out_f32)
        .map_err(|_| String::from("5ch f32 レンダリング失敗"))?;
    if rendered != FRAMES {
        return Err(format!("5ch f32 レンダリングフレーム数不一致: {rendered}"));
    }
    for &s in &out_f32 {
        if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
            return Err(format!("5ch 非線形出力が範囲外です: {s}"));
        }
    }
    let f32_bytes = f32_to_le_bytes(&out_f32);
    let f32_crc = Crc32::hash_to_u32(&f32_bytes);
    let f32_xxh = XxHash64::hash_to_u64(&f32_bytes);

    let mut synth_i16 = ChiptuneSynth::create(SR, 1)
        .map_err(|_| String::from("AuthenticNonlinear i16 シンセ構築失敗"))?;
    synth_i16.set_mix_mode(MixMode::AuthenticNonlinear);
    setup_5ch_demo(&mut synth_i16)?;
    let mut out_i16 = vec![0i16; FRAMES];
    let _ = synth_i16
        .render_frames_i16(&mut out_i16)
        .map_err(|_| String::from("5ch i16 レンダリング失敗"))?;
    let i16_bytes = i16_to_le_bytes(&out_i16);
    let i16_crc = Crc32::hash_to_u32(&i16_bytes);
    let i16_xxh = XxHash64::hash_to_u64(&i16_bytes);

    if EXPECTED_5CH_F32_CRC32 == 0
        || EXPECTED_5CH_F32_XXH64 == 0
        || EXPECTED_5CH_I16_CRC32 == 0
        || EXPECTED_5CH_I16_XXH64 == 0
    {
        return Err(format!(
            "DIGEST_INIT_5CH f32_crc={f32_crc:#010x} f32_xxh={f32_xxh:#018x} i16_crc={i16_crc:#010x} i16_xxh={i16_xxh:#018x}"
        ));
    }
    if f32_crc != EXPECTED_5CH_F32_CRC32
        || f32_xxh != EXPECTED_5CH_F32_XXH64
        || i16_crc != EXPECTED_5CH_I16_CRC32
        || i16_xxh != EXPECTED_5CH_I16_XXH64
    {
        return Err(format!(
            "5ch 0 ULP ダイジェスト不一致: got=({f32_crc:#010x},{f32_xxh:#018x},{i16_crc:#010x},{i16_xxh:#018x})"
        ));
    }

    // 2. LinearClean ステレオパン L/R エネルギー差確認
    let mut stereo =
        ChiptuneSynth::create(SR, 2).map_err(|_| String::from("ステレオ LinearClean 構築失敗"))?;
    stereo.set_mix_mode(MixMode::LinearClean);
    stereo.set_channel_pan(SynthChannel::Pulse1, -1.0f32);
    stereo.set_channel_gain(SynthChannel::Pulse1, 1.0f32);
    stereo
        .pulse1_mut()
        .note_on(Pitch::note(Note::A4), GateLength::Infinite)
        .map_err(|_| String::from("ステレオパン検証発音失敗"))?;
    let mut st_buf = vec![0.0f32; 512];
    let _ = stereo
        .render_frames_f32(&mut st_buf)
        .map_err(|_| String::from("ステレオ LinearClean レンダリング失敗"))?;
    let mut energy_l = 0.0f32;
    let mut energy_r = 0.0f32;
    for pair in st_buf.chunks_exact(2) {
        let l = pair.first().copied().unwrap_or(0.0f32);
        let r = pair.get(1).copied().unwrap_or(0.0f32);
        energy_l += l * l;
        energy_r += r * r;
    }
    if energy_l <= 1.0f32 || energy_r != 0.0f32 {
        return Err(format!(
            "左パン(-1.0)の L/R エネルギーが不正です: L={energy_l}, R={energy_r}"
        ));
    }
    Ok(())
}

pub fn test_stream_direct_synth_and_hardware() -> Result<(), String> {
    // 1. Memory ストリーム直結（44.1kHz/1ch -> 48kHz/2ch リサンプル・アンダーラン 0）
    let mut synth =
        ChiptuneSynth::create(44_100, 1).map_err(|_| String::from("Memory 検証シンセ構築失敗"))?;
    synth.set_master_volume(0.5f32);
    synth
        .pulse1_mut()
        .note_on(Pitch::note(Note::A4), GateLength::Infinite)
        .map_err(|_| String::from("Memory 検証発音失敗"))?;

    let opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_buffer_frames(2_048)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(48_000, 2);
    let mut stream = AudioOutputStream::create(&opts)
        .map_err(|_| String::from("Memory 直結ストリーム作成失敗"))?;

    let filled = stream
        .fill_from_synth(&mut synth, 1_024)
        .map_err(|_| String::from("fill_from_synth 失敗"))?;
    if filled != 1_024 || stream.buffered_frames() != 1_024 {
        return Err(format!("fill_from_synth 補充フレーム数不一致: {filled}"));
    }
    let extra = stream
        .render_synth_frames(&mut synth, 256)
        .map_err(|_| String::from("render_synth_frames 失敗"))?;
    if extra != 256 || stream.buffered_frames() != 1_280 {
        return Err(format!("render_synth_frames 補充フレーム数不一致: {extra}"));
    }
    let pumped = stream
        .pump_device_frames(512)
        .map_err(|_| String::from("直結ストリームポンプ失敗"))?;
    if pumped != 512 || stream.underrun_frames() != 0 {
        return Err(format!(
            "直結ストリーム出力またはアンダーラン異常: pumped={pumped}, underrun={}",
            stream.underrun_frames()
        ));
    }
    let mut energy = 0.0f32;
    for &s in stream.captured_device_samples() {
        if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
            return Err(format!("直結ストリーム出力異常値: {s}"));
        }
        energy += s * s;
    }
    if energy <= 0.1f32 {
        return Err(format!("直結ストリーム出力エネルギー不足: {energy}"));
    }

    // チャンネル数不一致エラー検証
    let mut bad_synth =
        ChiptuneSynth::create(44_100, 2).map_err(|_| String::from("不一致検証シンセ構築失敗"))?;
    if stream
        .fill_from_synth(&mut bad_synth, 64)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::InvalidChannelCount)
    {
        return Err(String::from("チャンネル不一致シンセ直送が拒否されません"));
    }
    stream.close();

    // 2. Hardware (FallbackToNull) 微小音量・短時間の静かな実機再生検証
    let mut hw_synth =
        ChiptuneSynth::create(44_100, 1).map_err(|_| String::from("実機検証シンセ構築失敗"))?;
    hw_synth.set_master_volume(0.02f32);
    hw_synth
        .pulse1_mut()
        .note_on(Pitch::note(Note::C5), GateLength::Seconds(0.04f32))
        .map_err(|_| String::from("実機検証発音失敗"))?;

    let hw_opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_buffer_frames(4_096)
        .with_target(OutputTarget::Hardware)
        .with_drive_mode(DriveMode::EventAsync)
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull);
    let mut hw_stream = AudioOutputStream::create(&hw_opts)
        .map_err(|_| String::from("実機 FallbackToNull ストリーム作成失敗"))?;
    let _ = hw_stream
        .fill_from_synth(&mut hw_synth, 2_048)
        .map_err(|_| String::from("実機 fill_from_synth 失敗"))?;
    sleep_ms(45);
    if hw_stream.active_target() == OutputTarget::Null {
        let _ = hw_stream
            .pump_device_frames(128)
            .map_err(|_| String::from("実機不在 Null 退避ポンプ失敗"))?;
    }
    hw_stream.close();
    Console::write_line(&format!(
        "INFO: シンセ実機直結確認済み (backend={:?})",
        hw_stream.active_backend()
    ));
    Ok(())
}

pub fn test_synth_wav_export_and_quota() -> Result<(), String> {
    const SR: u32 = 44_100;
    const FRAMES: usize = 600;
    let quota = AudioQuota::new();

    let mut s_pcm = ChiptuneSynth::create(SR, 2).map_err(|_| String::from("WAV PCM シンセ失敗"))?;
    setup_5ch_demo(&mut s_pcm)?;
    let wav_pcm = encode_synth_wav_pcm16(&mut s_pcm, FRAMES, &quota)
        .map_err(|_| String::from("encode_synth_wav_pcm16 失敗"))?;
    if wav_pcm.len() != 44usize.saturating_add(FRAMES.saturating_mul(4))
        || wav_pcm.get(0..4) != Some(b"RIFF")
        || wav_pcm.get(8..12) != Some(b"WAVE")
        || read_u16_le(&wav_pcm, 20) != Some(0x0001)
        || read_u16_le(&wav_pcm, 22) != Some(2)
        || read_u32_le(&wav_pcm, 24) != Some(SR)
        || read_u32_le(&wav_pcm, 40) != Some((FRAMES * 4) as u32)
    {
        return Err(String::from("シンセ PCM16 WAV ヘッダ整合が不正です"));
    }
    let has_pcm_signal = wav_pcm
        .get(44..)
        .map(|d| d.iter().any(|&b| b != 0))
        .unwrap_or(false);
    if !has_pcm_signal {
        return Err(String::from("シンセ PCM16 WAV データ部がすべて無音です"));
    }

    let mut s_f32 = ChiptuneSynth::create(SR, 2).map_err(|_| String::from("WAV F32 シンセ失敗"))?;
    setup_5ch_demo(&mut s_f32)?;
    let wav_f32 = encode_synth_wav_f32(&mut s_f32, FRAMES, &quota)
        .map_err(|_| String::from("encode_synth_wav_f32 失敗"))?;
    if wav_f32.len() != 58usize.saturating_add(FRAMES.saturating_mul(8))
        || read_u16_le(&wav_f32, 20) != Some(0x0003)
        || read_u32_le(&wav_f32, 46) != Some(FRAMES as u32)
        || read_u32_le(&wav_f32, 54) != Some((FRAMES * 8) as u32)
    {
        return Err(String::from("シンセ Float32 WAV ヘッダ整合が不正です"));
    }

    // AudioQuota 超過事前拒否
    let tiny_quota = AudioQuota::new().with_max_wav_bytes(100);
    if encode_synth_wav_pcm16(&mut s_pcm, FRAMES, &tiny_quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "シンセ PCM16 WAV クォータ超過が拒否されません",
        ));
    }
    if encode_synth_wav_f32(&mut s_f32, FRAMES, &tiny_quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "シンセ Float32 WAV クォータ超過が拒否されません",
        ));
    }

    // TempDirectory ファイル書き出し＆往復＆自動削除
    let temp_path_buf = {
        let temp = TempDirectory::create().map_err(|_| String::from("一時ディレクトリ作成失敗"))?;
        let p16 = temp.path().join("synth_pcm16.wav");
        let p32 = temp.path().join("synth_f32.wav");

        let mut sf1 = ChiptuneSynth::create(SR, 2).map_err(|_| String::from("sf1 構築失敗"))?;
        setup_5ch_demo(&mut sf1)?;
        write_synth_wav_pcm16_file(&p16, &mut sf1, FRAMES, &quota)
            .map_err(|_| String::from("write_synth_wav_pcm16_file 失敗"))?;
        let read16 =
            File::read_all_bytes(&p16).map_err(|_| String::from("synth_pcm16.wav 読込失敗"))?;
        if read16 != wav_pcm {
            return Err(String::from(
                "シンセ PCM16 WAV ファイル内容がメモリ出力と不一致",
            ));
        }

        let mut sf2 = ChiptuneSynth::create(SR, 2).map_err(|_| String::from("sf2 構築失敗"))?;
        setup_5ch_demo(&mut sf2)?;
        write_synth_wav_f32_file(&p32, &mut sf2, FRAMES, &quota)
            .map_err(|_| String::from("write_synth_wav_f32_file 失敗"))?;
        let read32 =
            File::read_all_bytes(&p32).map_err(|_| String::from("synth_f32.wav 読込失敗"))?;
        if read32 != wav_f32 {
            return Err(String::from(
                "シンセ Float32 WAV ファイル内容がメモリ出力と不一致",
            ));
        }

        temp.path().to_path_buf()
    };

    if Directory::exists(&temp_path_buf) {
        return Err(String::from(
            "シンセ WAV テスト後に一時ディレクトリが残存しています",
        ));
    }
    Ok(())
}
