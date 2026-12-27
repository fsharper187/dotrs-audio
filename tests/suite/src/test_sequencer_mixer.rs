use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::{Directory, File, TempDirectory};
use dotrs::System::Threading::{sleep_ms, spawn_thread};
use dotrs_audio::{
    AdsrConfig, AudioErrorKind, AudioMixer, AudioMixerOptions, AudioOutputOptions,
    AudioOutputStream, AudioQuota, ChiptuneChannelMask, ChiptuneSequencer, MasterLimiterConfig,
    MixerBus, OutputTarget, SequencerLoopMode, SequencerQuota, SequencerState, SfxArchetype,
    SfxPatchBuilder, SoftClipMode, SynthPatch, SynthSequencer, SynthWaveform, VoicePlayParams,
    encode_mml_wav_f32, encode_mml_wav_pcm16, fill_stream_from_chiptune_sequencer,
    fill_stream_from_synth_sequencer, write_mml_wav_f32_file, write_mml_wav_pcm16_file,
};

// Windows MSVC / WSL Debian glibc / WSL Alpine musl 全 3 環境 0 ULP 固定期待値
const EXPECTED_MIXER_BGM_CRC32: u32 = 0x9e1dd53b;
const EXPECTED_MIXER_BGM_XXH64: u64 = 0x5e2a56f509dbdb4f;

fn f32_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        out.extend_from_slice(&s.to_bits().to_le_bytes());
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

fn calc_energy(samples: &[f32]) -> f32 {
    let mut sum = 0.0f32;
    for &s in samples {
        sum += s * s;
    }
    sum
}

pub fn test_mixer_bgm_sequencer_and_se_ducking() -> Result<(), String> {
    const SR: u32 = 48_000;
    let mml = r#"
        @tempo 150
        P1: @d1 v12 o5 l8 c $ d e f g
        P2: @d2 v12 o4 l8 e $ g b > c
        NOISE: @nm0 v10 l8 n5 $ n6 n4 n5
    "#;
    let mut mixer = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_sample_rate(SR)
            .with_channels(2)
            .with_parameter_smoothing_frames(0),
    )
    .map_err(|_| String::from("BGM ダック検証ミキサー構築失敗"))?;
    mixer
        .play_bgm_mml(mml, SequencerLoopMode::Infinite)
        .map_err(|_| String::from("play_bgm_mml 失敗"))?;
    if mixer.bgm_sequencer_state() != Some(SequencerState::Playing) {
        return Err(String::from("play_bgm_mml 後に Playing になりません"));
    }

    let duck_patch = SynthPatch::new()
        .with_waveform(SynthWaveform::Sine)
        .with_base_freq_hz(880.0f32)
        .with_gain(0.0f32)
        .with_adsr(
            AdsrConfig::new()
                .with_attack_secs(0.0f32)
                .with_decay_secs(0.0f32)
                .with_sustain_level(1.0f32)
                .with_release_secs(0.0f32)
                .with_sustain_hold_secs(Some(0.005f32)),
        );
    let _ = mixer.play_patch_direct(
        &duck_patch,
        VoicePlayParams::new()
            .with_bus(MixerBus::Sfx)
            .with_chiptune_duck(ChiptuneChannelMask::PULSE2 | ChiptuneChannelMask::NOISE),
    );

    let tick_before = mixer.bgm_sequencer_tick();
    let mut buf = vec![0.0f32; 600];
    let _ = mixer
        .render_interleaved(&mut buf)
        .map_err(|_| String::from("ダッキング中レンダリング失敗"))?;
    let tick_during = mixer.bgm_sequencer_tick();
    if tick_during <= tick_before {
        return Err(String::from("SE ダッキング中に BGM の tick が停止しました"));
    }

    // SE 終了後まで進めて自動復帰と連続進行を確認
    let mut after = vec![0.0f32; 1_024];
    let _ = mixer
        .render_interleaved(&mut after)
        .map_err(|_| String::from("ダッキング復帰後レンダリング失敗"))?;
    if mixer.bgm_sequencer_tick() <= tick_during || calc_energy(&after) <= 0.1f32 {
        return Err(String::from("SE 終了後に BGM が正常復帰していません"));
    }
    Ok(())
}

pub fn test_mixer_bgm_spsc_commands_multithread() -> Result<(), String> {
    let opts = AudioMixerOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_command_queue_capacity(128);
    let (mut mixer, mut tx) = AudioMixer::create_with_sender(&opts)
        .map_err(|_| String::from("並行 BGM ミキサー構築失敗"))?;
    mixer
        .play_bgm_mml(
            "P1: t160 @d2 v12 o4 l8 c $ e g > c\nP2: @d1 v10 o3 l4 c $ g",
            SequencerLoopMode::Infinite,
        )
        .map_err(|_| String::from("並行 BGM 開始失敗"))?;

    let producer = spawn_thread(move || {
        for i in 0..200u32 {
            let _ = match i % 6 {
                0 => tx.send_set_bgm_tempo_scale(1.0f32 + ((i % 4) as f32) * 0.15f32),
                1 => tx.send_set_bgm_track_muted(1, (i % 2) == 0),
                2 => tx.send_pause_bgm_sequencer(),
                3 => tx.send_resume_bgm_sequencer(),
                4 => tx.send_restart_bgm_sequencer(),
                _ => tx.send_set_bgm_tempo_scale(1.0f32),
            };
            sleep_ms(0);
        }
        for _ in 0..1_000 {
            if tx.send_stop_bgm_sequencer().is_ok() {
                break;
            }
            sleep_ms(0);
        }
    })
    .ok_or_else(|| String::from("BGM SPSC スレッド起動失敗"))?;

    let mut frame_buf = [0.0f32; 256];
    for _ in 0..100 {
        let _ = mixer
            .render_interleaved(&mut frame_buf)
            .map_err(|_| String::from("並行 BGM レンダリング失敗"))?;
        for &s in &frame_buf {
            if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
                return Err(format!("並行 BGM 異常サンプル: {s}"));
            }
        }
        sleep_ms(0);
    }
    producer.join();
    let _ = mixer.drain_commands();
    if mixer.bgm_sequencer_state() != Some(SequencerState::Stopped) {
        return Err(format!(
            "最終 StopBgmSequencer が反映されていません: {:?}",
            mixer.bgm_sequencer_state()
        ));
    }
    Ok(())
}

pub fn test_sequencer_stream_resample_and_mml_wav() -> Result<(), String> {
    let seq_quota = SequencerQuota::new();
    let mml_chip = "P1: t140 @d1 v12 o4 l8 c e g > c\nTRI: o3 l4 c g";
    let mml_synth =
        "S1: t140 @w4 @adsr 2,30,70,40 @pan -50 v12 o4 c4 e4\nS2: @w3 @pan 50 v11 o5 g4";

    // 1. 44.1kHz -> 48kHz リサンプル Memory ストリーム直送
    let stream_opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(2)
        .with_buffer_frames(1_024)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(48_000, 2);
    let mut stream = AudioOutputStream::create(&stream_opts)
        .map_err(|_| String::from("シーケンサストリーム作成失敗"))?;
    let mut cseq = ChiptuneSequencer::create_from_mml(
        mml_chip,
        44_100,
        SequencerLoopMode::Infinite,
        &seq_quota,
    )
    .map_err(|_| String::from("ChiptuneSequencer 構築失敗"))?;
    let filled = fill_stream_from_chiptune_sequencer(&mut cseq, &mut stream)
        .map_err(|_| String::from("fill_stream_from_chiptune_sequencer 失敗"))?;
    if filled != 1_024 {
        return Err(format!("シーケンサ直送フレーム数不正: {filled}"));
    }
    let pumped = stream
        .pump_device_frames(512)
        .map_err(|_| String::from("シーケンサストリームポンプ失敗"))?;
    if pumped != 512
        || stream.underrun_frames() != 0
        || calc_energy(stream.captured_device_samples()) <= 0.1f32
    {
        return Err(String::from("シーケンサストリーム出力が不正です"));
    }
    let mut sseq =
        SynthSequencer::create_from_mml(mml_synth, 44_100, SequencerLoopMode::Infinite, &seq_quota)
            .map_err(|_| String::from("SynthSequencer 構築失敗"))?;
    let s_filled = fill_stream_from_synth_sequencer(&mut sseq, &mut stream)
        .map_err(|_| String::from("fill_stream_from_synth_sequencer 失敗"))?;
    if s_filled == 0 {
        return Err(String::from("SynthSequencer ストリーム補充が 0 です"));
    }
    stream.close();

    // 2. MML WAV 書き出し・クォータ・TempDirectory 往復
    let quota = AudioQuota::new();
    const FRAMES: usize = 320;
    let wav_p16 = encode_mml_wav_pcm16(mml_chip, 44_100, 2, FRAMES, &quota)
        .map_err(|_| String::from("encode_mml_wav_pcm16 失敗"))?;
    let wav_f32 = encode_mml_wav_f32(mml_synth, 44_100, 2, FRAMES, &quota)
        .map_err(|_| String::from("encode_mml_wav_f32 失敗"))?;
    if wav_p16.get(0..4) != Some(b"RIFF")
        || read_u16_le(&wav_p16, 20) != Some(0x0001)
        || read_u32_le(&wav_p16, 40) != Some((FRAMES * 4) as u32)
    {
        return Err(String::from("MML PCM16 WAV ヘッダ不正"));
    }
    if wav_f32.get(0..4) != Some(b"RIFF")
        || read_u16_le(&wav_f32, 20) != Some(0x0003)
        || read_u32_le(&wav_f32, 46) != Some(FRAMES as u32)
    {
        return Err(String::from("MML Float32 WAV ヘッダ不正"));
    }

    let tiny = AudioQuota::new().with_max_wav_bytes(100);
    if encode_mml_wav_pcm16(mml_chip, 44_100, 2, FRAMES, &tiny)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from("MML WAV クォータ超過が拒否されません"));
    }

    let temp_path_buf = {
        let temp = TempDirectory::create().map_err(|_| String::from("一時ディレクトリ作成失敗"))?;
        let p16 = temp.path().join("mml_pcm16.wav");
        let p32 = temp.path().join("mml_f32.wav");
        write_mml_wav_pcm16_file(&p16, mml_chip, 44_100, 2, FRAMES, &quota)
            .map_err(|_| String::from("write_mml_wav_pcm16_file 失敗"))?;
        write_mml_wav_f32_file(&p32, mml_synth, 44_100, 2, FRAMES, &quota)
            .map_err(|_| String::from("write_mml_wav_f32_file 失敗"))?;
        let b16 = File::read_all_bytes(&p16).map_err(|_| String::from("mml_pcm16 読込失敗"))?;
        let b32 = File::read_all_bytes(&p32).map_err(|_| String::from("mml_f32 読込失敗"))?;
        if b16 != wav_p16 || b32 != wav_f32 {
            return Err(String::from("MML WAV ファイル内容がメモリ出力と不一致"));
        }
        temp.path().to_path_buf()
    };
    if Directory::exists(&temp_path_buf) {
        return Err(String::from(
            "MML WAV テスト後に一時ディレクトリが残存しています",
        ));
    }
    Ok(())
}

pub fn test_mixer_bgm_sequencer_zero_ulp_digest() -> Result<(), String> {
    const SR: u32 = 48_000;
    let opts = AudioMixerOptions::new()
        .with_sample_rate(SR)
        .with_channels(2)
        .with_max_synth_voices(8)
        .with_limiter(
            MasterLimiterConfig::new()
                .with_threshold(0.75f32)
                .with_ceiling(0.95f32),
        )
        .with_soft_clip_mode(SoftClipMode::PolynomialCubic);
    let (mut mixer, mut tx) = AudioMixer::create_with_sender(&opts)
        .map_err(|_| String::from("BGM 0 ULP ミキサー構築失敗"))?;
    let bgm = r#"
        @tempo 165
        P1: @d1 @arp 4,7,8 v12 o5 l8 c $ e g > c < g
        P2: @d2 @vib 6,12,25 v10 o4 l8 c $ g c g
        TRI: o3 l4 c $ g c
        NOISE: @nm0 v9 l8 n5 $ n6 n4 n5
    "#;
    mixer
        .play_bgm_mml(bgm, SequencerLoopMode::Infinite)
        .map_err(|_| String::from("BGM 0 ULP play_bgm_mml 失敗"))?;
    let _ = mixer.play_patch_direct(
        &SfxPatchBuilder::laser(1_500.0f32, 240.0f32, 0.1f32),
        VoicePlayParams::new()
            .with_bus(MixerBus::Sfx)
            .with_pan(-0.45f32)
            .with_chiptune_duck(ChiptuneChannelMask::PULSE2),
    );
    let _ = tx.play_archetype_sfx(
        SfxArchetype::Chime,
        0x0008_1234_5678,
        VoicePlayParams::new()
            .with_bus(MixerBus::Ui)
            .with_pan(0.50f32)
            .with_gain(0.75f32),
    );
    let _ = tx.send_set_bgm_tempo_scale(1.15f32);

    let mut out = vec![0.0f32; 2_048];
    let _ = mixer
        .render_interleaved(&mut out)
        .map_err(|_| String::from("BGM 0 ULP レンダリング失敗"))?;
    let bytes = f32_to_le_bytes(&out);
    let crc = Crc32::hash_to_u32(&bytes);
    let xxh = XxHash64::hash_to_u64(&bytes);
    if EXPECTED_MIXER_BGM_CRC32 == 0 || EXPECTED_MIXER_BGM_XXH64 == 0 {
        return Err(format!(
            "DIGEST_INIT_MIXER_BGM crc={crc:#010x} xxh={xxh:#018x}"
        ));
    }
    if crc != EXPECTED_MIXER_BGM_CRC32 || xxh != EXPECTED_MIXER_BGM_XXH64 {
        return Err(format!(
            "AudioMixer BGM 0 ULP ダイジェスト不一致: got=({crc:#010x},{xxh:#018x})"
        ));
    }
    Ok(())
}
