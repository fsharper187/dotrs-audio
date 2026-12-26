use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::{Directory, File, TempDirectory};
use dotrs::System::MathF;
use dotrs::System::Threading::{sleep_ms, spawn_thread};
use dotrs_audio::{
    AdsrConfig, AudioErrorKind, AudioMixer, AudioMixerOptions, AudioOutputOptions,
    AudioOutputStream, AudioQuota, ChiptuneChannelMask, GateLength, LoopMode, LoopRange,
    MasterLimiterConfig, MixerBus, Note, OutputTarget, PcmClip, Pitch, SfxArchetype,
    SfxPatchBuilder, SoftClipMode, SynthPatch, SynthWaveform, VoicePlayParams,
    encode_mixer_wav_f32, encode_mixer_wav_pcm16, write_mixer_wav_f32_file,
    write_mixer_wav_pcm16_file,
};

// Windows MSVC / WSL Debian glibc / WSL Alpine musl 全 3 環境 0 ULP 固定期待値
const EXPECTED_MIXER_CUBIC_CRC32: u32 = 0x941e9e0b;
const EXPECTED_MIXER_CUBIC_XXH64: u64 = 0xc270c1f00d4b2ecc;
const EXPECTED_MIXER_TANH_CRC32: u32 = 0x59a840b2;
const EXPECTED_MIXER_TANH_XXH64: u64 = 0x955f1129bb4dbcab;

fn f32_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        out.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    out
}

fn peak_abs(samples: &[f32]) -> f32 {
    let mut p = 0.0f32;
    for &s in samples {
        let a = MathF::abs(s);
        if a > p {
            p = a;
        }
    }
    p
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

fn constant_sine_patch(freq_hz: f32, gain: f32) -> SynthPatch {
    SynthPatch::new()
        .with_waveform(SynthWaveform::Sine)
        .with_base_freq_hz(freq_hz)
        .with_gain(gain)
        .with_adsr(
            AdsrConfig::new()
                .with_attack_secs(0.0f32)
                .with_decay_secs(0.0f32)
                .with_sustain_level(1.0f32)
                .with_release_secs(0.04f32)
                .with_sustain_hold_secs(None),
        )
}

pub fn test_mixer_spsc_command_multithread_and_overflow() -> Result<(), String> {
    // 1. キュー満杯時のノンブロッキング BufferFull ＆ dropped_commands 検証
    let small_opts = AudioMixerOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_command_queue_capacity(4);
    let (mut small_mixer, mut small_tx) = AudioMixer::create_with_sender(&small_opts)
        .map_err(|_| String::from("小キュー構築失敗"))?;
    if small_mixer.take_command_sender().is_some() {
        return Err(String::from("送信端が 2 回取得できてしまいました"));
    }
    for _ in 0..4 {
        small_tx
            .set_bus_gain(MixerBus::Sfx, 0.7f32)
            .map_err(|_| String::from("空きキュー送信失敗"))?;
    }
    if small_tx
        .set_bus_gain(MixerBus::Sfx, 0.2f32)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::BufferFull)
    {
        return Err(String::from("満杯キューが BufferFull を返しませんでした"));
    }
    if small_tx.dropped_commands() != 1 {
        return Err(format!(
            "dropped_commands 不正: {}",
            small_tx.dropped_commands()
        ));
    }
    if small_mixer.drain_commands() != 4 {
        return Err(String::from("drain_commands 消費件数が不正です"));
    }

    // 2. マルチスレッド SPSC 並行ストレステスト（2,400 コマンド送出＋同時描画）
    let opts = AudioMixerOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_command_queue_capacity(256)
        .with_max_synth_voices(16);
    let (mut mixer, mut sender) =
        AudioMixer::create_with_sender(&opts).map_err(|_| String::from("並行ミキサー構築失敗"))?;
    let patch_id = mixer
        .register_patch(SfxPatchBuilder::blip(720.0f32, 0.04f32))
        .map_err(|_| String::from("パッチ登録失敗"))?;

    let producer = spawn_thread(move || {
        for i in 0..2_400u64 {
            let res = match i % 4 {
                0 => sender.play_patch(
                    patch_id,
                    VoicePlayParams::new()
                        .with_bus(MixerBus::Sfx)
                        .with_pan(((i % 11) as f32 - 5.0f32) / 5.0f32)
                        .with_gain(0.4f32),
                ),
                1 => sender.play_archetype_sfx(
                    SfxArchetype::Blip,
                    i,
                    VoicePlayParams::new()
                        .with_bus(MixerBus::Ui)
                        .with_gain(0.3f32),
                ),
                2 => sender.set_bus_gain(MixerBus::Sfx, 0.5f32 + ((i % 5) as f32) * 0.1f32),
                _ => sender.set_bus_pan(MixerBus::Ui, ((i % 7) as f32 - 3.0f32) / 3.0f32),
            };
            if res.is_err() {
                sleep_ms(0);
            }
        }
    })
    .ok_or_else(|| String::from("SPSC プロデューサスレッド起動失敗"))?;

    let mut frame_buf = [0.0f32; 128];
    for _ in 0..160 {
        let _ = mixer
            .render_interleaved(&mut frame_buf)
            .map_err(|_| String::from("並行描画失敗"))?;
        for &s in &frame_buf {
            if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
                return Err(format!("並行レンダリング異常サンプル: {s}"));
            }
        }
        sleep_ms(0);
    }
    producer.join();
    let _ = mixer.drain_commands();
    Ok(())
}

pub fn test_mixer_master_limiter_and_soft_clip() -> Result<(), String> {
    const SR: u32 = 48_000;
    let ceiling = 0.90f32;
    let loud_patch = constant_sine_patch(440.0f32, 1.0f32);

    for mode in [SoftClipMode::PolynomialCubic, SoftClipMode::Tanh] {
        let mut mixer = AudioMixer::create(
            &AudioMixerOptions::new()
                .with_sample_rate(SR)
                .with_channels(2)
                .with_max_synth_voices(8)
                .with_chiptune_enabled(false)
                .with_general_synth_enabled(false)
                .with_limiter(
                    MasterLimiterConfig::new()
                        .with_enabled(true)
                        .with_threshold(0.75f32)
                        .with_ceiling(ceiling)
                        .with_attack_secs(0.0002f32)
                        .with_release_secs(0.050f32),
                )
                .with_soft_clip_mode(mode),
        )
        .map_err(|_| String::from("リミッタ検証ミキサー構築失敗"))?;

        // 過大振幅重畳（ピーク > 3.5 相当）
        for _ in 0..6 {
            let _ = mixer.play_patch_direct(
                &loud_patch,
                VoicePlayParams::new()
                    .with_bus(MixerBus::Sfx)
                    .with_gain(1.0f32)
                    .with_pan(-0.6f32),
            );
        }

        let mut out = vec![0.0f32; 512];
        let _ = mixer
            .render_interleaved(&mut out)
            .map_err(|_| String::from("リミッタ検証描画失敗"))?;
        let peak = peak_abs(&out);
        if peak > ceiling + 1.0e-5f32 {
            return Err(format!(
                "モード {mode:?} で ceiling({ceiling}) を超過しました: peak={peak}"
            ));
        }
        if mixer.limiter().current_gain_reduction() >= 1.0f32 {
            return Err(format!("モード {mode:?} でリミッタ減衰が作動していません"));
        }

        // ステレオリンク減衰により L/R 振幅比がパン設定と一致することを検証
        let mut sum_abs_l = 0.0f32;
        let mut sum_abs_r = 0.0f32;
        for pair in out.chunks_exact(2) {
            sum_abs_l += MathF::abs(pair.first().copied().unwrap_or(0.0f32));
            sum_abs_r += MathF::abs(pair.get(1).copied().unwrap_or(0.0f32));
        }
        if sum_abs_l <= sum_abs_r * 1.5f32 {
            return Err(format!(
                "ステレオリンク定位比が崩れました: sum_l={sum_abs_l}, sum_r={sum_abs_r}"
            ));
        }
    }
    Ok(())
}

pub fn test_mixer_stream_direct_and_wav_export() -> Result<(), String> {
    let mut mixer = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_sample_rate(44_100)
            .with_channels(2),
    )
    .map_err(|_| String::from("ストリーム直結ミキサー構築失敗"))?;
    mixer
        .chiptune_synth_mut()
        .pulse1_mut()
        .note_on(Pitch::note(Note::A4), GateLength::Infinite)
        .map_err(|_| String::from("BGM 発音失敗"))?;
    let _ = mixer.play_archetype_sfx(
        SfxArchetype::Chime,
        0x0007_1234,
        VoicePlayParams::new().with_bus(MixerBus::Sfx),
    );

    // 44.1kHz/2ch -> 48kHz/2ch リサンプラ経由 Memory ストリーム直結
    let stream_opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(2)
        .with_buffer_frames(2_048)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(48_000, 2);
    let mut stream = AudioOutputStream::create(&stream_opts)
        .map_err(|_| String::from("Memory ストリーム作成失敗"))?;
    let fed = mixer
        .fill_stream_up_to(&mut stream, 1_024)
        .map_err(|_| String::from("fill_stream_up_to 失敗"))?;
    if fed != 1_024 || stream.buffered_frames() != 1_024 {
        return Err(format!("fill_stream_up_to 供給数不正: {fed}"));
    }
    let pumped = stream
        .pump_device_frames(512)
        .map_err(|_| String::from("ストリームポンプ失敗"))?;
    if pumped != 512 || stream.underrun_frames() != 0 {
        return Err(String::from("ストリームポンプ出力またはアンダーラン異常"));
    }
    if peak_abs(stream.captured_device_samples()) < 0.02f32 {
        return Err(String::from("ストリームキャプチャ波形が無音です"));
    }
    stream.close();

    // WAV 書き出し・往復・クォータ拒否・一時ディレクトリ削除
    let quota = AudioQuota::new();
    const FRAMES: usize = 320;
    let wav_p16 = encode_mixer_wav_pcm16(&mut mixer, FRAMES, &quota)
        .map_err(|_| String::from("encode_mixer_wav_pcm16 失敗"))?;
    let wav_f32 = encode_mixer_wav_f32(&mut mixer, FRAMES, &quota)
        .map_err(|_| String::from("encode_mixer_wav_f32 失敗"))?;
    if wav_p16.get(0..4) != Some(b"RIFF")
        || read_u16_le(&wav_p16, 20) != Some(0x0001)
        || read_u32_le(&wav_p16, 40) != Some((FRAMES * 4) as u32)
    {
        return Err(String::from("ミキサー PCM16 WAV ヘッダ不正"));
    }
    if wav_f32.get(0..4) != Some(b"RIFF")
        || read_u16_le(&wav_f32, 20) != Some(0x0003)
        || read_u32_le(&wav_f32, 46) != Some(FRAMES as u32)
    {
        return Err(String::from("ミキサー Float32 WAV ヘッダ不正"));
    }

    let tiny = AudioQuota::new().with_max_wav_bytes(128);
    if encode_mixer_wav_pcm16(&mut mixer, FRAMES, &tiny)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from("ミキサー WAV クォータ超過が拒否されません"));
    }

    let temp_path_buf = {
        let temp = TempDirectory::create().map_err(|_| String::from("一時領域作成失敗"))?;
        let p16 = temp.path().join("mixer_pcm16.wav");
        let p32 = temp.path().join("mixer_f32.wav");
        write_mixer_wav_pcm16_file(&p16, &mut mixer, FRAMES, &quota)
            .map_err(|_| String::from("write_mixer_wav_pcm16_file 失敗"))?;
        write_mixer_wav_f32_file(&p32, &mut mixer, FRAMES, &quota)
            .map_err(|_| String::from("write_mixer_wav_f32_file 失敗"))?;
        let b16 = File::read_all_bytes(&p16).map_err(|_| String::from("mixer_pcm16 読込失敗"))?;
        let b32 = File::read_all_bytes(&p32).map_err(|_| String::from("mixer_f32 読込失敗"))?;
        if b16.get(0..4) != Some(b"RIFF") || b32.get(0..4) != Some(b"RIFF") {
            return Err(String::from("書き出したミキサー WAV ヘッダ不正"));
        }
        temp.path().to_path_buf()
    };
    if Directory::exists(&temp_path_buf) {
        return Err(String::from("テスト後に一時ディレクトリが残存しています"));
    }
    Ok(())
}

fn render_composite_mixer(mode: SoftClipMode) -> Result<Vec<f32>, String> {
    const SR: u32 = 48_000;
    const FRAMES: usize = 1_024;
    let quota = AudioQuota::new();
    let opts = AudioMixerOptions::new()
        .with_sample_rate(SR)
        .with_channels(2)
        .with_max_synth_voices(8)
        .with_max_clip_voices(4)
        .with_pan_law(dotrs_audio::PanLaw::ConstantPower)
        .with_parameter_smoothing_frames(32)
        .with_limiter(
            MasterLimiterConfig::new()
                .with_threshold(0.70f32)
                .with_ceiling(0.95f32),
        )
        .with_soft_clip_mode(mode);
    let (mut mixer, mut tx) =
        AudioMixer::create_with_sender(&opts).map_err(|_| String::from("複合ミキサー構築失敗"))?;

    mixer
        .chiptune_synth_mut()
        .pulse1_mut()
        .note_on(Pitch::note(Note::C4), GateLength::Infinite)
        .map_err(|_| String::from("複合 Pulse1 発音失敗"))?;
    mixer
        .chiptune_synth_mut()
        .pulse2_mut()
        .note_on(Pitch::note(Note::G4), GateLength::Infinite)
        .map_err(|_| String::from("複合 Pulse2 発音失敗"))?;
    let _ = mixer
        .general_synth_mut()
        .trigger_patch_oneshot(&SfxPatchBuilder::chime(523.25f32, 7.0f32, 0.25f32));

    let pid = mixer
        .register_patch(SfxPatchBuilder::laser(1_600.0f32, 220.0f32, 0.12f32))
        .map_err(|_| String::from("複合パッチ登録失敗"))?;
    let mut wave = Vec::with_capacity(64);
    for i in 0..64 {
        wave.push(MathF::sin(MathF::TAU * (i as f32) / 64.0f32) * 0.5f32);
    }
    let clip = PcmClip::create_from_f32(&wave, 44_100, 1, &quota)
        .map_err(|_| String::from("複合クリップ作成失敗"))?;
    let cid = mixer
        .register_clip(clip)
        .map_err(|_| String::from("複合クリップ登録失敗"))?;
    let range = LoopRange::create(4, 60).map_err(|_| String::from("複合 LoopRange 作成失敗"))?;

    tx.play_patch(
        pid,
        VoicePlayParams::new()
            .with_bus(MixerBus::Sfx)
            .with_pan(-0.55f32)
            .with_chiptune_duck(ChiptuneChannelMask::PULSE2),
    )
    .map_err(|_| String::from("複合 play_patch 失敗"))?;
    tx.play_archetype_sfx(
        SfxArchetype::Impact,
        0x0007_CAFE_BABE,
        VoicePlayParams::new()
            .with_bus(MixerBus::Ui)
            .with_pan(0.45f32)
            .with_gain(0.8f32),
    )
    .map_err(|_| String::from("複合 play_archetype_sfx 失敗"))?;
    tx.play_clip(
        cid,
        VoicePlayParams::new()
            .with_bus(MixerBus::Sfx)
            .with_pan(0.25f32)
            .with_pitch_scale(1.25f32)
            .with_loop_mode(LoopMode::LoopRange(range)),
    )
    .map_err(|_| String::from("複合 play_clip 失敗"))?;
    tx.set_bus_gain(MixerBus::Sfx, 1.15f32)
        .map_err(|_| String::from("複合 set_bus_gain 失敗"))?;

    let mut out = vec![0.0f32; FRAMES * 2];
    let _ = mixer
        .render_interleaved(&mut out)
        .map_err(|_| String::from("複合レンダリング失敗"))?;
    Ok(out)
}

pub fn test_mixer_composite_zero_ulp_digest() -> Result<(), String> {
    let cubic = render_composite_mixer(SoftClipMode::PolynomialCubic)?;
    let tanh = render_composite_mixer(SoftClipMode::Tanh)?;
    let cb = f32_to_le_bytes(&cubic);
    let tb = f32_to_le_bytes(&tanh);
    let c_crc = Crc32::hash_to_u32(&cb);
    let c_xxh = XxHash64::hash_to_u64(&cb);
    let t_crc = Crc32::hash_to_u32(&tb);
    let t_xxh = XxHash64::hash_to_u64(&tb);

    if EXPECTED_MIXER_CUBIC_CRC32 == 0
        || EXPECTED_MIXER_CUBIC_XXH64 == 0
        || EXPECTED_MIXER_TANH_CRC32 == 0
        || EXPECTED_MIXER_TANH_XXH64 == 0
    {
        return Err(format!(
            "DIGEST_INIT_MIXER c_crc={c_crc:#010x} c_xxh={c_xxh:#018x} t_crc={t_crc:#010x} t_xxh={t_xxh:#018x}"
        ));
    }
    if c_crc != EXPECTED_MIXER_CUBIC_CRC32
        || c_xxh != EXPECTED_MIXER_CUBIC_XXH64
        || t_crc != EXPECTED_MIXER_TANH_CRC32
        || t_xxh != EXPECTED_MIXER_TANH_XXH64
    {
        return Err(format!(
            "AudioMixer 0 ULP ダイジェスト不一致: got=({c_crc:#010x},{c_xxh:#018x},{t_crc:#010x},{t_xxh:#018x})"
        ));
    }
    Ok(())
}
