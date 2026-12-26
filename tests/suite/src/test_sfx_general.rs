use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::{Directory, File, TempDirectory};
use dotrs::System::MathF;
use dotrs_audio::{
    AdsrConfig, AudioErrorKind, AudioOutputOptions, AudioOutputStream, AudioQuota, BiquadMode,
    FilterSweepConfig, GeneralSynth, LfoConfig, LfoWaveform, OutputTarget, PitchEnvelopeConfig,
    SfxArchetype, SfxGenerator, SfxPatchBuilder, SynthPatch, SynthWaveform, encode_sfx_wav_f32,
    encode_sfx_wav_pcm16, render_sfx_interleaved, render_sfx_mono, write_sfx_wav_f32_file,
    write_sfx_wav_pcm16_file,
};

// Windows MSVC / WSL Debian glibc / WSL Alpine musl 全 3 環境 0 ULP 固定期待値
const EXPECTED_GENERAL_F32_CRC32: u32 = 0xb91deeb1;
const EXPECTED_GENERAL_F32_XXH64: u64 = 0x2ab2baa8fa61a817;
const EXPECTED_GENERAL_I16_CRC32: u32 = 0xf6d24642;
const EXPECTED_GENERAL_I16_XXH64: u64 = 0x1aa02e0702636f73;

fn count_rising_zero_crossings(samples: &[f32]) -> usize {
    let mut count = 0usize;
    let mut prev = samples.first().copied().unwrap_or(0.0f32);
    for &s in samples.iter().skip(1) {
        if prev < 0.0f32 && s >= 0.0f32 {
            count = count.saturating_add(1);
        }
        prev = s;
    }
    count
}

fn calc_peak_abs(samples: &[f32]) -> f32 {
    let mut peak = 0.0f32;
    for &s in samples {
        let a = MathF::abs(s);
        if a > peak {
            peak = a;
        }
    }
    peak
}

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

pub fn test_sfx_archetypes_and_generator() -> Result<(), String> {
    const SR: u32 = 44_100;
    const MAX_FRAMES: usize = 44_100;

    let explicit_patches = [
        ("Blip", SfxPatchBuilder::blip(920.0f32, 0.08f32)),
        ("Chime", SfxPatchBuilder::chime(660.0f32, 7.0f32, 0.22f32)),
        (
            "SweepUp",
            SfxPatchBuilder::sweep_up(240.0f32, 960.0f32, 0.20f32),
        ),
        (
            "SweepDown",
            SfxPatchBuilder::sweep_down(960.0f32, 220.0f32, 0.20f32),
        ),
        (
            "Laser",
            SfxPatchBuilder::laser(1_800.0f32, 180.0f32, 0.16f32),
        ),
        (
            "Impact",
            SfxPatchBuilder::impact(150.0f32, 650.0f32, 0.20f32),
        ),
        (
            "NoiseBurst",
            SfxPatchBuilder::noise_burst(true, BiquadMode::LowPass, 4_000.0f32, 350.0f32, 0.18f32),
        ),
        ("Alert", SfxPatchBuilder::alert(580.0f32, 16.0f32, 0.24f32)),
    ];

    for (name, patch) in explicit_patches {
        let pcm = render_sfx_mono(&patch, SR, MAX_FRAMES)
            .map_err(|_| format!("SE パッチ {name} 描画に失敗しました"))?;
        if pcm.is_empty() {
            return Err(format!("SE パッチ {name} 出力が空です"));
        }
        let peak = calc_peak_abs(&pcm);
        if peak < 0.02f32 || peak > 1.0f32 {
            return Err(format!("SE パッチ {name} ピーク異常: {peak}"));
        }
        for &s in &pcm {
            if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
                return Err(format!("SE パッチ {name} 範囲外サンプル: {s}"));
            }
        }
        let tail = pcm.last().copied().unwrap_or(1.0f32);
        if MathF::abs(tail) > 0.05f32 {
            return Err(format!(
                "SE パッチ {name} 終端がフェードアウトしていません: {tail}"
            ));
        }
    }

    // SweepUp / SweepDown の前半 vs 後半ゼロクロス周波数方向検証
    let up_pcm = render_sfx_mono(
        &SfxPatchBuilder::sweep_up(250.0f32, 1_000.0f32, 0.25f32),
        SR,
        MAX_FRAMES,
    )
    .map_err(|_| String::from("SweepUp 方向検証描画失敗"))?;
    let up_mid = up_pcm.len() / 2;
    let up_first = count_rising_zero_crossings(up_pcm.get(..up_mid).unwrap_or(&[]));
    let up_second = count_rising_zero_crossings(up_pcm.get(up_mid..).unwrap_or(&[]));
    if up_second <= up_first {
        return Err(format!(
            "SweepUp で周波数が上昇していません: first={up_first}, second={up_second}"
        ));
    }

    let dn_pcm = render_sfx_mono(
        &SfxPatchBuilder::sweep_down(1_100.0f32, 220.0f32, 0.25f32),
        SR,
        MAX_FRAMES,
    )
    .map_err(|_| String::from("SweepDown 方向検証描画失敗"))?;
    let dn_mid = dn_pcm.len() / 2;
    let dn_first = count_rising_zero_crossings(dn_pcm.get(..dn_mid).unwrap_or(&[]));
    let dn_second = count_rising_zero_crossings(dn_pcm.get(dn_mid..).unwrap_or(&[]));
    if dn_second >= dn_first {
        return Err(format!(
            "SweepDown で周波数が下降していません: first={dn_first}, second={dn_second}"
        ));
    }

    // SfxGenerator 全 8 種生成再現性・変異検証
    for arch in SfxArchetype::ALL {
        let p_a = SfxGenerator::generate(arch, 0xCAFE_BABE_0006);
        let p_b = SfxGenerator::generate(arch, 0xCAFE_BABE_0006);
        if p_a != p_b {
            return Err(format!("SfxGenerator::generate({arch:?}) が非決定論です"));
        }
        let pcm = render_sfx_mono(&p_a, SR, MAX_FRAMES)
            .map_err(|_| format!("生成パッチ {arch:?} 描画失敗"))?;
        if calc_peak_abs(&pcm) < 0.01f32 {
            return Err(format!("生成パッチ {arch:?} が無音です"));
        }
        let unchanged = SfxGenerator::mutate(&p_a, 99, 0.0f32);
        if unchanged != p_a {
            return Err(format!("amount=0.0 変異でパッチ {arch:?} が変化しました"));
        }
        let mutated = SfxGenerator::mutate(&p_a, 99, 0.6f32);
        if mutated == p_a {
            return Err(format!(
                "amount=0.6 変異でパッチ {arch:?} が変化していません"
            ));
        }
    }

    // sustain_hold_secs: None パッチに対する max_frames 自動安全弁検証
    let endless_patch = SynthPatch::new()
        .with_waveform(SynthWaveform::Sine)
        .with_adsr(
            AdsrConfig::new()
                .with_attack_secs(0.005f32)
                .with_decay_secs(0.01f32)
                .with_sustain_level(0.8f32)
                .with_release_secs(0.5f32)
                .with_sustain_hold_secs(None),
        );
    let capped = render_sfx_mono(&endless_patch, SR, 2_000)
        .map_err(|_| String::from("持続パッチ上限安全弁描画失敗"))?;
    if capped.len() != 2_000 {
        return Err(format!("持続パッチ描画長異常: {}", capped.len()));
    }
    if MathF::abs(capped.last().copied().unwrap_or(1.0f32)) > 0.01f32 {
        return Err(String::from(
            "上限到達時の末尾フェードアウトが効いていません",
        ));
    }

    // ステレオインターリーブ長整合確認
    let st = render_sfx_interleaved(&SfxPatchBuilder::blip(880.0f32, 0.05f32), SR, 2, 10_000)
        .map_err(|_| String::from("ステレオ SE 描画失敗"))?;
    if st.is_empty() || st.len() % 2 != 0 {
        return Err(format!("ステレオ SE 出力長異常: {}", st.len()));
    }
    Ok(())
}

pub fn test_general_synth_stream_and_wav() -> Result<(), String> {
    const SR: u32 = 44_100;
    let mut synth =
        GeneralSynth::create(SR, 1).map_err(|_| String::from("GeneralSynth 構築失敗"))?;
    let patch = SfxPatchBuilder::chime(523.25f32, 7.0f32, 0.25f32);
    let _ = synth.trigger_patch_oneshot(&patch);
    if !synth.is_any_voice_active() {
        return Err(String::from("GeneralSynth 発音後にアクティブになりません"));
    }

    // 44.1kHz/1ch -> 48kHz/2ch リサンプラ経由ストリーム直結
    let opts = AudioOutputOptions::new()
        .with_sample_rate(SR)
        .with_channels(1)
        .with_buffer_frames(4_096)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(48_000, 2);
    let mut stream = AudioOutputStream::create(&opts)
        .map_err(|_| String::from("GeneralSynth ストリーム作成失敗"))?;

    let filled = stream
        .fill_from_synth(&mut synth, 1_536)
        .map_err(|_| String::from("GeneralSynth fill_from_synth 失敗"))?;
    if filled != 1_536 {
        return Err(format!(
            "GeneralSynth fill_from_synth フレーム数不一致: {filled}"
        ));
    }
    let sfx_written = stream
        .write_sfx_oneshot(&SfxPatchBuilder::blip(1_200.0f32, 0.05f32), 2_000)
        .map_err(|_| String::from("write_sfx_oneshot 失敗"))?;
    if sfx_written == 0 {
        return Err(String::from("write_sfx_oneshot 書き込みが 0 フレームです"));
    }
    let pumped = stream
        .pump_device_frames(512)
        .map_err(|_| String::from("GeneralSynth ストリームポンプ失敗"))?;
    if pumped != 512 || stream.underrun_frames() != 0 {
        return Err(format!(
            "GeneralSynth ポンプ異常: pumped={pumped}, underrun={}",
            stream.underrun_frames()
        ));
    }
    if calc_peak_abs(stream.captured_device_samples()) < 0.02f32 {
        return Err(String::from("GeneralSynth ストリーム出力が無音です"));
    }
    stream.close();

    // WAV 書き出し・往復・クォータ超過拒否・一時領域削除
    let quota = AudioQuota::new();
    let wav_p16 = encode_sfx_wav_pcm16(&patch, SR, 1, 22_050, &quota)
        .map_err(|_| String::from("encode_sfx_wav_pcm16 失敗"))?;
    let wav_f32 = encode_sfx_wav_f32(&patch, SR, 2, 22_050, &quota)
        .map_err(|_| String::from("encode_sfx_wav_f32 失敗"))?;
    if wav_p16.get(0..4) != Some(b"RIFF") || wav_f32.get(0..4) != Some(b"RIFF") {
        return Err(String::from("SE WAV RIFF ヘッダが不正です"));
    }

    let tiny = AudioQuota::new().with_max_wav_bytes(128);
    if encode_sfx_wav_pcm16(&patch, SR, 1, 22_050, &tiny)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from("SE WAV クォータ超過が拒否されません"));
    }

    let temp_path_buf = {
        let temp = TempDirectory::create().map_err(|_| String::from("一時領域作成失敗"))?;
        let p16 = temp.path().join("sfx_pcm16.wav");
        let p32 = temp.path().join("sfx_f32.wav");
        write_sfx_wav_pcm16_file(&p16, &patch, SR, 1, 22_050, &quota)
            .map_err(|_| String::from("write_sfx_wav_pcm16_file 失敗"))?;
        write_sfx_wav_f32_file(&p32, &patch, SR, 2, 22_050, &quota)
            .map_err(|_| String::from("write_sfx_wav_f32_file 失敗"))?;
        let r16 = File::read_all_bytes(&p16).map_err(|_| String::from("sfx_pcm16.wav 読込失敗"))?;
        let r32 = File::read_all_bytes(&p32).map_err(|_| String::from("sfx_f32.wav 読込失敗"))?;
        if r16 != wav_p16 || r32 != wav_f32 {
            return Err(String::from("SE WAV ファイル往復内容が一致しません"));
        }
        temp.path().to_path_buf()
    };
    if Directory::exists(&temp_path_buf) {
        return Err(String::from(
            "SE WAV テスト後に一時ディレクトリが残存しています",
        ));
    }
    Ok(())
}

fn setup_composite_general_synth(synth: &mut GeneralSynth) {
    let p_sine = SynthPatch::new()
        .with_waveform(SynthWaveform::Sine)
        .with_base_freq_hz(261.63f32)
        .with_gain(0.45f32)
        .with_adsr(
            AdsrConfig::new()
                .with_attack_secs(0.004f32)
                .with_decay_secs(0.020f32)
                .with_sustain_level(0.6f32)
                .with_release_secs(0.040f32)
                .with_sustain_hold_secs(Some(0.030f32)),
        )
        .with_vibrato(6.0f32, 0.4f32);
    let p_saw = SynthPatch::new()
        .with_waveform(SynthWaveform::Saw)
        .with_base_freq_hz(329.63f32)
        .with_gain(0.40f32)
        .with_pitch_envelope(
            PitchEnvelopeConfig::new()
                .with_start_semitones(-2.0f32)
                .with_end_semitones(4.0f32)
                .with_sweep_secs(0.04f32),
        )
        .with_filter(BiquadMode::LowPass, 1_400.0f32, 1.8f32)
        .with_filter_sweep(
            FilterSweepConfig::new()
                .with_sweep(-12.0f32, 18.0f32, 0.05f32)
                .with_lfo(
                    LfoConfig::new()
                        .with_waveform(LfoWaveform::Triangle)
                        .with_rate_hz(9.0f32),
                    6.0f32,
                ),
        );
    let p_pulse = SynthPatch::new()
        .with_waveform(SynthWaveform::VariablePulse)
        .with_pulse_duty(0.32f32)
        .with_base_freq_hz(392.00f32)
        .with_gain(0.35f32)
        .with_pwm(7.5f32, 0.25f32)
        .with_tremolo(11.0f32, 0.45f32);
    let p_tri = SynthPatch::new()
        .with_waveform(SynthWaveform::Triangle)
        .with_base_freq_hz(523.25f32)
        .with_gain(0.35f32);
    let p_white = SynthPatch::new()
        .with_waveform(SynthWaveform::WhiteNoise)
        .with_gain(0.18f32)
        .with_noise_seed(0x0006_2026_1111)
        .with_filter(BiquadMode::BandPass, 2_200.0f32, 2.0f32);
    let p_pink = SynthPatch::new()
        .with_waveform(SynthWaveform::PinkNoise)
        .with_gain(0.22f32)
        .with_noise_seed(0x0006_2026_2222)
        .with_filter(BiquadMode::HighPass, 300.0f32, 0.7071f32);
    let p_sfx = SfxGenerator::generate(SfxArchetype::Chime, 0x0006_ABCD_EF01);

    let _ = synth.trigger_patch_oneshot(&p_sine);
    if let Some(idx) = synth.trigger_patch_oneshot(&p_saw)
        && let Some(v) = synth.voice_mut(idx)
    {
        v.set_pitch_bend_semitones(2.5f32);
    }
    let _ = synth.trigger_patch_oneshot(&p_pulse);
    let _ = synth.trigger_patch_oneshot(&p_tri);
    let _ = synth.trigger_patch_oneshot(&p_white);
    let _ = synth.trigger_patch_oneshot(&p_pink);
    let _ = synth.trigger_patch_oneshot(&p_sfx);
}

pub fn test_general_synth_zero_ulp_digest() -> Result<(), String> {
    const SR: u32 = 44_100;
    const FRAMES: usize = 1_536;

    let mut s_f32 =
        GeneralSynth::create(SR, 2).map_err(|_| String::from("複合検証 f32 GeneralSynth 失敗"))?;
    setup_composite_general_synth(&mut s_f32);
    if s_f32.active_voice_count() != 7 {
        return Err(format!(
            "複合検証アクティブボイス数異常: {}",
            s_f32.active_voice_count()
        ));
    }
    let mut out_f32 = vec![0.0f32; FRAMES * 2];
    let _ = s_f32
        .render_frames_f32(&mut out_f32)
        .map_err(|_| String::from("複合検証 f32 レンダリング失敗"))?;
    for &s in &out_f32 {
        if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
            return Err(format!("複合検証出力範囲外: {s}"));
        }
    }
    let f32_bytes = f32_to_le_bytes(&out_f32);
    let f32_crc = Crc32::hash_to_u32(&f32_bytes);
    let f32_xxh = XxHash64::hash_to_u64(&f32_bytes);

    let mut s_i16 =
        GeneralSynth::create(SR, 2).map_err(|_| String::from("複合検証 i16 GeneralSynth 失敗"))?;
    setup_composite_general_synth(&mut s_i16);
    let mut out_i16 = vec![0i16; FRAMES * 2];
    let _ = s_i16
        .render_frames_i16(&mut out_i16)
        .map_err(|_| String::from("複合検証 i16 レンダリング失敗"))?;
    let i16_bytes = i16_to_le_bytes(&out_i16);
    let i16_crc = Crc32::hash_to_u32(&i16_bytes);
    let i16_xxh = XxHash64::hash_to_u64(&i16_bytes);

    if EXPECTED_GENERAL_F32_CRC32 == 0
        || EXPECTED_GENERAL_F32_XXH64 == 0
        || EXPECTED_GENERAL_I16_CRC32 == 0
        || EXPECTED_GENERAL_I16_XXH64 == 0
    {
        return Err(format!(
            "DIGEST_INIT_GENERAL f32_crc={f32_crc:#010x} f32_xxh={f32_xxh:#018x} i16_crc={i16_crc:#010x} i16_xxh={i16_xxh:#018x}"
        ));
    }
    if f32_crc != EXPECTED_GENERAL_F32_CRC32
        || f32_xxh != EXPECTED_GENERAL_F32_XXH64
        || i16_crc != EXPECTED_GENERAL_I16_CRC32
        || i16_xxh != EXPECTED_GENERAL_I16_XXH64
    {
        return Err(format!(
            "汎用シンセ 0 ULP ダイジェスト不一致: got=({f32_crc:#010x},{f32_xxh:#018x},{i16_crc:#010x},{i16_xxh:#018x})"
        ));
    }
    Ok(())
}
