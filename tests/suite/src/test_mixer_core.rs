use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::{
    AdsrConfig, AudioErrorKind, AudioMixer, AudioMixerOptions, AudioQuota, ChiptuneChannelMask,
    GateLength, LoopMode, LoopRange, MixerBus, Note, PanLaw, PcmClip, Pitch, SynthPatch,
    SynthWaveform, VoicePlayParams, VoiceStealPolicy, stereo_pan_gains,
};

fn calc_energy(samples: &[f32]) -> f32 {
    let mut sum = 0.0f32;
    for &s in samples {
        sum += s * s;
    }
    sum
}

fn max_adjacent_diff(samples: &[f32]) -> f32 {
    let mut max_diff = 0.0f32;
    let mut prev = samples.first().copied().unwrap_or(0.0f32);
    for &s in samples.iter().skip(1) {
        let d = MathF::abs(s - prev);
        if d > max_diff {
            max_diff = d;
        }
        prev = s;
    }
    max_diff
}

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
                .with_release_secs(0.05f32)
                .with_sustain_hold_secs(None),
        )
}

pub fn test_mixer_buses_pan_and_smoothing() -> Result<(), String> {
    // 1. stereo_pan_gains 定電力パン／線形パン検証
    let (cl, cr) = stereo_pan_gains(-1.0f32, PanLaw::ConstantPower);
    if cl != 1.0f32 || cr != 0.0f32 {
        return Err(format!("定電力パン左端不正: ({cl}, {cr})"));
    }
    let (cl_r, cr_r) = stereo_pan_gains(1.0f32, PanLaw::ConstantPower);
    if cl_r != 0.0f32 || cr_r != 1.0f32 {
        return Err(format!("定電力パン右端不正: ({cl_r}, {cr_r})"));
    }
    let (cc_l, cc_r) = stereo_pan_gains(0.0f32, PanLaw::ConstantPower);
    if cc_l.to_bits() != cc_r.to_bits() {
        return Err(format!("定電力パン中央非対称: ({cc_l}, {cc_r})"));
    }
    for step in -20..=20 {
        let pan = (step as f32) / 20.0f32;
        let (l, r) = stereo_pan_gains(pan, PanLaw::ConstantPower);
        let power = l * l + r * r;
        if MathF::abs(power - 1.0f32) > 1.0e-5f32 {
            return Err(format!(
                "定電力パンパワー不変性違反: pan={pan}, power={power}"
            ));
        }
    }
    let (ll_l, ll_r) = stereo_pan_gains(-1.0f32, PanLaw::Linear);
    let (lc_l, lc_r) = stereo_pan_gains(0.0f32, PanLaw::Linear);
    let (lr_l, lr_r) = stereo_pan_gains(1.0f32, PanLaw::Linear);
    if ll_l != 1.0f32
        || ll_r != 0.0f32
        || lc_l != 0.5f32
        || lc_r != 0.5f32
        || lr_l != 0.0f32
        || lr_r != 1.0f32
    {
        return Err(String::from("線形パンの端値・中央値が不正です"));
    }
    let mut prev_l = 2.0f32;
    let mut prev_r = -1.0f32;
    for step in -10..=10 {
        let (l, r) = stereo_pan_gains((step as f32) / 10.0f32, PanLaw::Linear);
        if l > prev_l || r < prev_r {
            return Err(String::from("線形パンの単調性が崩れています"));
        }
        prev_l = l;
        prev_r = r;
    }

    // 2. 4 バス独立ミュート・ゲイン制御・Master ミュート無音化
    let opts = AudioMixerOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_parameter_smoothing_frames(0);
    let mut mixer = AudioMixer::create(&opts).map_err(|_| String::from("ミキサー構築失敗"))?;
    let patch = constant_sine_patch(440.0f32, 0.4f32);
    let _ = mixer.play_patch_direct(&patch, VoicePlayParams::new().with_bus(MixerBus::Sfx));
    let _ = mixer.play_patch_direct(&patch, VoicePlayParams::new().with_bus(MixerBus::Ui));
    mixer
        .chiptune_synth_mut()
        .pulse1_mut()
        .note_on(Pitch::note(Note::C4), GateLength::Infinite)
        .map_err(|_| String::from("BGM 発音失敗"))?;

    mixer.set_bus_mute(MixerBus::Bgm, true);
    mixer.set_bus_mute(MixerBus::Ui, true);
    mixer.set_bus_gain(MixerBus::Sfx, 0.5f32);
    let mut buf = vec![0.0f32; 256];
    let _ = mixer
        .render_interleaved(&mut buf)
        .map_err(|_| String::from("バス独立制御レンダリング失敗"))?;
    if calc_energy(&buf) <= 0.1f32 {
        return Err(String::from("Sfx バスのみ有効時に無音になりました"));
    }

    mixer.set_bus_mute(MixerBus::Sfx, true);
    let _ = mixer
        .render_interleaved(&mut buf)
        .map_err(|_| String::from("全サブバスミュート描画失敗"))?;
    if buf.iter().any(|&s| s.to_bits() != 0) {
        return Err(String::from("全サブバスミュート時に非ゼロ残留があります"));
    }

    mixer.set_bus_mute(MixerBus::Bgm, false);
    mixer.set_bus_mute(MixerBus::Master, true);
    let _ = mixer
        .render_interleaved(&mut buf)
        .map_err(|_| String::from("Master ミュート描画失敗"))?;
    if buf.iter().any(|&s| s.to_bits() != 0) {
        return Err(String::from("Master ミュート時に非ゼロ出力が発生しました"));
    }

    // 3. パラメータ平滑化による急変時ステップ不連続抑制検証
    let patch_tone = constant_sine_patch(1_000.0f32, 0.8f32);
    let mut abrupt = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_sample_rate(48_000)
            .with_channels(1)
            .with_parameter_smoothing_frames(0),
    )
    .map_err(|_| String::from("非平滑ミキサー構築失敗"))?;
    let mut smooth = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_sample_rate(48_000)
            .with_channels(1)
            .with_parameter_smoothing_frames(64),
    )
    .map_err(|_| String::from("平滑ミキサー構築失敗"))?;
    let _ = abrupt.play_patch_direct(&patch_tone, VoicePlayParams::new().with_bus(MixerBus::Sfx));
    let _ = smooth.play_patch_direct(&patch_tone, VoicePlayParams::new().with_bus(MixerBus::Sfx));

    // 正弦波ピーク付近まで進める（48kHz / 1kHz = 48 サンプル周期 → 12 サンプルでピーク）
    let mut warm_a = [0.0f32; 12];
    let mut warm_s = [0.0f32; 12];
    let _ = abrupt.render_mono(&mut warm_a);
    let _ = smooth.render_mono(&mut warm_s);

    abrupt.set_bus_gain(MixerBus::Sfx, 0.0f32);
    smooth.set_bus_gain(MixerBus::Sfx, 0.0f32);
    let mut tail_a = [0.0f32; 96];
    let mut tail_s = [0.0f32; 96];
    let _ = abrupt.render_mono(&mut tail_a);
    let _ = smooth.render_mono(&mut tail_s);

    let step_a = MathF::abs(
        tail_a.first().copied().unwrap_or(0.0f32) - warm_a.last().copied().unwrap_or(0.0f32),
    );
    let step_s = MathF::abs(
        tail_s.first().copied().unwrap_or(0.0f32) - warm_s.last().copied().unwrap_or(0.0f32),
    );
    if step_s >= step_a * 0.5f32 {
        return Err(format!(
            "パラメータ平滑化で急変段差が抑制されていません: abrupt={step_a}, smooth={step_s}"
        ));
    }
    Ok(())
}

pub fn test_mixer_voice_handle_and_steal_policies() -> Result<(), String> {
    let base_patch = constant_sine_patch(440.0f32, 0.6f32);
    let quiet_patch = constant_sine_patch(660.0f32, 0.6f32).with_adsr(
        AdsrConfig::new()
            .with_attack_secs(0.0f32)
            .with_decay_secs(0.0f32)
            .with_sustain_level(0.15f32)
            .with_release_secs(0.05f32)
            .with_sustain_hold_secs(None),
    );

    // 1. RejectNew 検証
    let mut reject = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_max_synth_voices(2)
            .with_max_clip_voices(0)
            .with_steal_policy(VoiceStealPolicy::RejectNew),
    )
    .map_err(|_| String::from("RejectNew ミキサー構築失敗"))?;
    let h1 = reject
        .play_patch_direct(&base_patch, VoicePlayParams::new().with_priority(100))
        .ok_or_else(|| String::from("RejectNew 1 発目失敗"))?;
    let h2 = reject
        .play_patch_direct(&base_patch, VoicePlayParams::new().with_priority(100))
        .ok_or_else(|| String::from("RejectNew 2 発目失敗"))?;
    if reject
        .play_patch_direct(&base_patch, VoicePlayParams::new().with_priority(255))
        .is_some()
    {
        return Err(String::from("RejectNew 満杯時に新規発音されてしまいました"));
    }
    if !reject.is_voice_active(h1) || !reject.is_voice_active(h2) {
        return Err(String::from("RejectNew で既存ボイスが無効化されました"));
    }

    // 2. StealOldest + 高優先度保護 + 世代番号保護検証
    let mut oldest = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_max_synth_voices(2)
            .with_max_clip_voices(0)
            .with_steal_policy(VoiceStealPolicy::StealOldest),
    )
    .map_err(|_| String::from("StealOldest ミキサー構築失敗"))?;
    let o1 = oldest
        .play_patch_direct(&base_patch, VoicePlayParams::new().with_priority(100))
        .ok_or_else(|| String::from("StealOldest o1 失敗"))?;
    let mut tick = [0.0f32; 64];
    let _ = oldest.render_interleaved(&mut tick);
    let o2 = oldest
        .play_patch_direct(&base_patch, VoicePlayParams::new().with_priority(100))
        .ok_or_else(|| String::from("StealOldest o2 失敗"))?;
    let _ = oldest.render_interleaved(&mut tick);
    // 低優先度要求は既存高優先度ボイスを奪わず None を返す
    if oldest
        .play_patch_direct(&base_patch, VoicePlayParams::new().with_priority(50))
        .is_some()
    {
        return Err(String::from("低優先度要求が高優先度ボイスを奪いました"));
    }
    // 同優先度要求は最古 o1 のスロットを奪う
    let o3 = oldest
        .play_patch_direct(&base_patch, VoicePlayParams::new().with_priority(100))
        .ok_or_else(|| String::from("StealOldest o3 失敗"))?;
    if o3.slot() != o1.slot() || o3.generation() == o1.generation() {
        return Err(String::from(
            "StealOldest のスロット選択または世代更新が不正です",
        ));
    }
    if oldest.is_voice_active(o1) || !oldest.is_voice_active(o2) || !oldest.is_voice_active(o3) {
        return Err(String::from("StealOldest のアクティブ判定が不正です"));
    }
    // 旧ハンドル操作は安全に無視され新ボイスを壊さない
    if oldest.stop_voice(o1, 0) || oldest.set_voice_gain(o1, 0.0f32) {
        return Err(String::from("旧世代ハンドルに対する操作が受理されました"));
    }
    if !oldest.is_voice_active(o3) {
        return Err(String::from("旧ハンドル操作で新世代ボイスが停止しました"));
    }

    // 3. StealQuietest 検証
    let mut quietest = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_max_synth_voices(2)
            .with_max_clip_voices(0)
            .with_steal_policy(VoiceStealPolicy::StealQuietest),
    )
    .map_err(|_| String::from("StealQuietest ミキサー構築失敗"))?;
    let q_loud = quietest
        .play_patch_direct(&base_patch, VoicePlayParams::new().with_priority(100))
        .ok_or_else(|| String::from("StealQuietest loud 失敗"))?;
    let q_quiet = quietest
        .play_patch_direct(&quiet_patch, VoicePlayParams::new().with_priority(100))
        .ok_or_else(|| String::from("StealQuietest quiet 失敗"))?;
    let _ = quietest.render_interleaved(&mut tick);
    let q_new = quietest
        .play_patch_direct(&base_patch, VoicePlayParams::new().with_priority(100))
        .ok_or_else(|| String::from("StealQuietest new 失敗"))?;
    if q_new.slot() != q_quiet.slot()
        || !quietest.is_voice_active(q_loud)
        || quietest.is_voice_active(q_quiet)
    {
        return Err(String::from(
            "StealQuietest が最小振幅ボイスを選択していません",
        ));
    }
    if !quietest.stop_voice(q_new, 16) {
        return Err(String::from("フェードアウト停止要求に失敗しました"));
    }
    let mut fade_buf = [0.0f32; 64];
    let _ = quietest.render_interleaved(&mut fade_buf);
    if quietest.is_voice_active(q_new) {
        return Err(String::from(
            "フェードアウト完了後にボイスが停止していません",
        ));
    }
    Ok(())
}

pub fn test_mixer_pcm_clip_pitch_and_seamless_loop() -> Result<(), String> {
    const SR: u32 = 48_000;
    const PERIOD: usize = 48; // 1,000 Hz 周期正弦波
    let quota = AudioQuota::new();

    // クォータ・ループ範囲バリデーション
    if LoopRange::create(10, 10).is_ok() {
        return Err(String::from("不正ループ範囲 start==end が許可されました"));
    }
    let tiny_quota = AudioQuota::new().with_max_clip_samples(4);
    if PcmClip::create_from_f32(&[0.0f32; 8], SR, 1, &tiny_quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "PCM クリップサンプル数クォータ超過が拒否されません",
        ));
    }

    // 4ch 入力ダウンミックス + i16 / sfx_patch 構築確認
    let clip_4ch = PcmClip::create_from_f32(&[0.5f32, -0.5f32, 0.25f32, -0.25f32], SR, 4, &quota)
        .map_err(|_| String::from("4ch ダウンミックスクリップ作成失敗"))?;
    if clip_4ch.channels() != 2 || clip_4ch.frames() != 1 {
        return Err(String::from(
            "4ch クリップがステレオ 2ch に正規化されていません",
        ));
    }
    let clip_i16 = PcmClip::create_from_i16(&[0i16, 16_384i16, 0i16, -16_384i16], SR, 1, &quota)
        .map_err(|_| String::from("i16 クリップ作成失敗"))?;
    if clip_i16.frames() != 4 {
        return Err(String::from("i16 クリップフレーム数が不正です"));
    }
    let sfx_patch = SynthPatch::new().with_waveform(SynthWaveform::Triangle);
    let _clip_sfx = PcmClip::create_from_sfx_patch(&sfx_patch, SR, 512, &quota)
        .map_err(|_| String::from("SFX パッチ事前描画クリップ作成失敗"))?;

    // 周期 48 サンプルの正弦波（先頭と終端の接続が厳密周期）
    let mut wave = Vec::with_capacity(PERIOD);
    for i in 0..PERIOD {
        let phase = MathF::TAU * (i as f32) / (PERIOD as f32);
        wave.push(MathF::sin(phase) * 0.6f32);
    }
    let clip = PcmClip::create_from_f32(&wave, SR, 1, &quota)
        .map_err(|_| String::from("周期正弦波クリップ作成失敗"))?;

    let mut mixer = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_sample_rate(SR)
            .with_channels(1)
            .with_chiptune_enabled(false)
            .with_general_synth_enabled(false)
            .with_soft_clip_mode(dotrs_audio::SoftClipMode::Bypass),
    )
    .map_err(|_| String::from("クリップ検証ミキサー構築失敗"))?;
    mixer.set_limiter_enabled(false);
    let cid = mixer
        .register_clip(clip)
        .map_err(|_| String::from("クリップ登録失敗"))?;

    // OneShot 終了確認
    let h_one = mixer
        .play_clip(
            cid,
            VoicePlayParams::new().with_loop_mode(LoopMode::OneShot),
        )
        .ok_or_else(|| String::from("OneShot 再生失敗"))?;
    let mut one_buf = [0.0f32; 64];
    let _ = mixer.render_mono(&mut one_buf);
    if mixer.is_voice_active(h_one) {
        return Err(String::from(
            "OneShot クリップが終端到達後に停止していません",
        ));
    }

    // LoopRange + 多数回周回シームレス境界確認
    let range = LoopRange::create(0, PERIOD).map_err(|_| String::from("LoopRange 作成失敗"))?;
    let h_loop = mixer
        .play_clip(
            cid,
            VoicePlayParams::new().with_loop_mode(LoopMode::LoopRange(range)),
        )
        .ok_or_else(|| String::from("LoopRange 再生失敗"))?;
    let mut loop_buf = vec![0.0f32; PERIOD * 120];
    let _ = mixer.render_mono(&mut loop_buf);
    if !mixer.is_voice_active(h_loop) {
        return Err(String::from("LoopRange クリップが途中で停止しました"));
    }
    let max_step = max_adjacent_diff(&loop_buf);
    if max_step > 0.12f32 {
        return Err(format!(
            "シームレスループ境界にクリック不連続があります: max_step={max_step}"
        ));
    }
    let _ = mixer.stop_voice(h_loop, 0);

    // pitch_scale = 2.0 vs 0.5 のゼロクロス周波数比確認
    let _ = mixer.play_clip(
        cid,
        VoicePlayParams::new()
            .with_loop_mode(LoopMode::LoopAll)
            .with_pitch_scale(2.0f32),
    );
    let mut hi_buf = vec![0.0f32; 960];
    let _ = mixer.render_mono(&mut hi_buf);
    let hi_zc = count_rising_zero_crossings(&hi_buf);
    mixer.stop_all(0);

    let _ = mixer.play_clip(
        cid,
        VoicePlayParams::new()
            .with_loop_mode(LoopMode::LoopAll)
            .with_pitch_scale(0.5f32),
    );
    let mut lo_buf = vec![0.0f32; 960];
    let _ = mixer.render_mono(&mut lo_buf);
    let lo_zc = count_rising_zero_crossings(&lo_buf);

    if hi_zc < 36 || hi_zc > 44 || lo_zc < 8 || lo_zc > 12 {
        return Err(format!(
            "ピッチ可変ゼロクロス数が期待範囲外です: 2.0x={hi_zc}, 0.5x={lo_zc}"
        ));
    }
    Ok(())
}

pub fn test_mixer_chiptune_duck_and_chunk_invariance() -> Result<(), String> {
    const SR: u32 = 48_000;
    const FRAMES: usize = 256;

    // 1. ChiptuneChannelMask::PULSE2 ダッキング中に Pulse2 が無音になり終了後位相保持復帰する検証
    let mut ref_mixer = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_sample_rate(SR)
            .with_channels(1)
            .with_parameter_smoothing_frames(0),
    )
    .map_err(|_| String::from("基準ミキサー構築失敗"))?;
    ref_mixer.set_limiter_enabled(false);
    ref_mixer.set_soft_clip_mode(dotrs_audio::SoftClipMode::Bypass);
    ref_mixer
        .chiptune_synth_mut()
        .set_mix_mode(dotrs_audio::MixMode::LinearClean);
    ref_mixer
        .chiptune_synth_mut()
        .pulse2_mut()
        .note_on(Pitch::note(Note::E4), GateLength::Infinite)
        .map_err(|_| String::from("基準 Pulse2 発音失敗"))?;

    let mut duck_mixer = AudioMixer::create(
        &AudioMixerOptions::new()
            .with_sample_rate(SR)
            .with_channels(1)
            .with_parameter_smoothing_frames(0),
    )
    .map_err(|_| String::from("ダックミキサー構築失敗"))?;
    duck_mixer.set_limiter_enabled(false);
    duck_mixer.set_soft_clip_mode(dotrs_audio::SoftClipMode::Bypass);
    duck_mixer
        .chiptune_synth_mut()
        .set_mix_mode(dotrs_audio::MixMode::LinearClean);
    duck_mixer
        .chiptune_synth_mut()
        .pulse2_mut()
        .note_on(Pitch::note(Note::E4), GateLength::Infinite)
        .map_err(|_| String::from("ダック Pulse2 発音失敗"))?;

    let duck_patch = constant_sine_patch(880.0f32, 0.0f32).with_adsr(
        AdsrConfig::new()
            .with_attack_secs(0.0f32)
            .with_decay_secs(0.0f32)
            .with_sustain_level(1.0f32)
            .with_release_secs(0.0f32)
            .with_sustain_hold_secs(Some(0.002f32)),
    );
    let _ = duck_mixer.play_patch_direct(
        &duck_patch,
        VoicePlayParams::new()
            .with_bus(MixerBus::Sfx)
            .with_chiptune_duck(ChiptuneChannelMask::PULSE2),
    );

    let mut ref_during = [0.0f32; 80];
    let mut duck_during = [0.0f32; 80];
    let _ = ref_mixer.render_mono(&mut ref_during);
    let _ = duck_mixer.render_mono(&mut duck_during);
    if calc_energy(&ref_during) <= 0.1f32 {
        return Err(String::from("基準 Pulse2 が無音です"));
    }
    if duck_during.iter().any(|&s| s.to_bits() != 0) {
        return Err(String::from("PULSE2 ダッキング中に出力が漏れています"));
    }

    // SE 完了まで進めて自動復帰と位相完全一致を検証
    let mut skip_r = [0.0f32; 120];
    let mut skip_d = [0.0f32; 120];
    let _ = ref_mixer.render_mono(&mut skip_r);
    let _ = duck_mixer.render_mono(&mut skip_d);

    let mut ref_after = [0.0f32; 64];
    let mut duck_after = [0.0f32; 64];
    let _ = ref_mixer.render_mono(&mut ref_after);
    let _ = duck_mixer.render_mono(&mut duck_after);
    for (idx, (a, b)) in ref_after.iter().zip(duck_after.iter()).enumerate() {
        if a.to_bits() != b.to_bits() {
            return Err(format!(
                "ダッキング解除後の Pulse2 位相が基準と不一致: idx={idx}, ref={a}, duck={b}"
            ));
        }
    }

    // 2. 256 フレーム一括描画 vs 素数 17 フレーム刻み分割描画の 0 ULP 完全一致検証
    let opts = AudioMixerOptions::new()
        .with_sample_rate(SR)
        .with_channels(2)
        .with_parameter_smoothing_frames(32);
    let mut m_bulk = AudioMixer::create(&opts).map_err(|_| String::from("一括ミキサー構築失敗"))?;
    let mut m_chunk =
        AudioMixer::create(&opts).map_err(|_| String::from("分割ミキサー構築失敗"))?;
    let p_a = constant_sine_patch(330.0f32, 0.5f32);
    let p_b = constant_sine_patch(554.37f32, 0.4f32);
    for m in [&mut m_bulk, &mut m_chunk] {
        let _ = m
            .chiptune_synth_mut()
            .pulse1_mut()
            .note_on(Pitch::note(Note::A4), GateLength::Infinite);
        let _ = m.play_patch_direct(
            &p_a,
            VoicePlayParams::new()
                .with_bus(MixerBus::Sfx)
                .with_pan(-0.4f32),
        );
        let _ = m.play_patch_direct(
            &p_b,
            VoicePlayParams::new()
                .with_bus(MixerBus::Ui)
                .with_pan(0.6f32),
        );
        m.set_bus_gain(MixerBus::Sfx, 0.4f32);
    }

    let mut out_bulk = vec![0.0f32; FRAMES * 2];
    let _ = m_bulk
        .render_interleaved(&mut out_bulk)
        .map_err(|_| String::from("一括描画失敗"))?;

    let mut out_chunk = vec![0.0f32; FRAMES * 2];
    let mut pos = 0usize;
    while pos < FRAMES {
        let step = (FRAMES - pos).min(17);
        let start = pos.saturating_mul(2);
        let end = pos.saturating_add(step).saturating_mul(2);
        if let Some(sub) = out_chunk.get_mut(start..end) {
            let _ = m_chunk
                .render_interleaved(sub)
                .map_err(|_| String::from("分割描画失敗"))?;
        }
        pos = pos.saturating_add(step);
    }

    for (idx, (a, b)) in out_bulk.iter().zip(out_chunk.iter()).enumerate() {
        if a.to_bits() != b.to_bits() {
            return Err(format!(
                "分割描画不変性違反: idx={idx}, bulk={a:#?}, chunk={b:#?}"
            ));
        }
    }
    Ok(())
}
