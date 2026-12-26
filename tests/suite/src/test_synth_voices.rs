use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::{
    ChipEnvelope, ChiptuneSynth, DpcmVoice, GateLength, MAX_DPCM_BYTES, NoiseMode, NoiseVoice,
    Note, NoteName, Pitch, PitchSweep, PulseDuty, PulseVoice, SweepDirection, SynthErrorKind,
    TriangleVoice, WaveformQuality, encode_dpcm_1bit, midi_cents_to_hz, midi_to_hz,
};

fn approx_eq(a: f32, b: f32, tol: f32) -> bool {
    MathF::abs(a - b) <= tol
}

pub fn test_pitch_and_invalid_params() -> Result<(), String> {
    let a4 = Note::A4.to_hz();
    let a3 = Note::A3.to_hz();
    let a5 = Note::A5.to_hz();
    if a4.to_bits() != 440.0f32.to_bits()
        || a3.to_bits() != 220.0f32.to_bits()
        || a5.to_bits() != 880.0f32.to_bits()
    {
        return Err(format!(
            "基準 A 音周波数が不正です: A3={a3}, A4={a4}, A5={a5}"
        ));
    }

    let midi_a4 = midi_to_hz(69).map_err(|_| String::from("MIDI 69 変換に失敗しました"))?;
    if midi_a4.to_bits() != 440.0f32.to_bits() {
        return Err(format!("MIDI 69 が 440.0 Hz ではありません: {midi_a4}"));
    }
    let pitch_a4 = Pitch::midi(69)
        .to_hz()
        .map_err(|_| String::from("Pitch::midi(69) 変換に失敗しました"))?;
    if pitch_a4.to_bits() != 440.0f32.to_bits() {
        return Err(String::from("Pitch::midi(69) の値が一致しません"));
    }

    let scale = [
        Note::C4,
        Note::CS4,
        Note::D4,
        Note::DS4,
        Note::E4,
        Note::F4,
        Note::FS4,
        Note::G4,
        Note::GS4,
        Note::A4,
        Note::AS4,
        Note::B4,
    ];
    let mut prev_hz = 0.0f32;
    for note in scale {
        let hz = note.to_hz();
        if hz <= prev_hz {
            return Err(format!(
                "C4..=B4 が単調増加していません: prev={prev_hz}, cur={hz}"
            ));
        }
        prev_hz = hz;
    }

    let df4 =
        Note::create(NoteName::DF, 4).map_err(|_| String::from("Note::create(DF, 4) 失敗"))?;
    if df4 != Note::CS4 {
        return Err(String::from("フラット別名 DF4 が CS4 と一致しません"));
    }
    let a4_up_1200 =
        midi_cents_to_hz(69, 1200).map_err(|_| String::from("cents=+1200 変換失敗"))?;
    if !approx_eq(a4_up_1200, 880.0f32, 0.01f32) {
        return Err(format!(
            "+1200 cents が 880Hz 付近になりません: {a4_up_1200}"
        ));
    }

    if midi_to_hz(128).err().map(|e| e.kind()) != Some(SynthErrorKind::InvalidNote) {
        return Err(String::from("不正 MIDI 番号 128 が拒否されません"));
    }
    if Note::create(NoteName::C, 12).err().map(|e| e.kind()) != Some(SynthErrorKind::InvalidNote) {
        return Err(String::from("範囲外オクターブ 12 が拒否されません"));
    }
    if midi_cents_to_hz(69, 1500).err().map(|e| e.kind()) != Some(SynthErrorKind::InvalidParameter)
    {
        return Err(String::from("範囲外セント偏差が拒否されません"));
    }
    if Pitch::hz(f32::NAN).to_hz().err().map(|e| e.kind()) != Some(SynthErrorKind::InvalidFrequency)
    {
        return Err(String::from("NaN 周波数が拒否されません"));
    }
    if Pitch::hz(-100.0f32).to_hz().err().map(|e| e.kind())
        != Some(SynthErrorKind::InvalidFrequency)
    {
        return Err(String::from("負の周波数が拒否されません"));
    }
    if ChiptuneSynth::create(4_000, 1).err().map(|e| e.kind())
        != Some(SynthErrorKind::InvalidSampleRate)
    {
        return Err(String::from("下限未満サンプルレートが拒否されません"));
    }
    if ChiptuneSynth::create(48_000, 3).err().map(|e| e.kind())
        != Some(SynthErrorKind::InvalidChannelCount)
    {
        return Err(String::from("不正チャンネル数 3 が拒否されません"));
    }
    let mut synth = ChiptuneSynth::create(48_000, 2)
        .map_err(|_| String::from("ステレオ ChiptuneSynth 構築失敗"))?;
    let mut bad_buf = [0.0f32; 3];
    if synth
        .render_frames_f32(&mut bad_buf)
        .err()
        .map(|e| e.kind())
        != Some(SynthErrorKind::BufferAlignment)
    {
        return Err(String::from("奇数長ステレオ出力バッファが拒否されません"));
    }
    Ok(())
}

pub fn test_pulse_voice_properties() -> Result<(), String> {
    const SR: u32 = 48_000;
    let cases = [
        (PulseDuty::Duty12_5, 0.125f32),
        (PulseDuty::Duty25, 0.25f32),
        (PulseDuty::Duty50, 0.5f32),
        (PulseDuty::Duty75, 0.75f32),
    ];

    for (duty, expected_ratio) in cases {
        let mut voice =
            PulseVoice::create(SR).map_err(|_| String::from("PulseVoice 構築に失敗しました"))?;
        voice.set_duty(duty);
        voice.set_quality(WaveformQuality::RawSteps);
        voice.set_envelope(ChipEnvelope::constant(1.0f32));
        voice
            .note_on(Pitch::hz(480.0f32), GateLength::Infinite)
            .map_err(|_| String::from("PulseVoice 発音に失敗しました"))?;

        let mut pos_count = 0usize;
        let total = 1_000usize;
        for _ in 0..total {
            let s = voice.next_sample();
            if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
                return Err(format!("PulseVoice 出力が範囲外です: {s}"));
            }
            if s > 0.0f32 {
                pos_count = pos_count.saturating_add(1);
            }
        }
        let ratio = (pos_count as f32) / (total as f32);
        if !approx_eq(ratio, expected_ratio, 0.03f32) {
            return Err(format!(
                "デューティ比率不一致: duty={duty:?}, expected={expected_ratio}, got={ratio}"
            ));
        }

        // PolyBLEP モード有界性検証
        voice.set_quality(WaveformQuality::PolyBlep);
        for _ in 0..200 {
            let s = voice.next_sample();
            if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
                return Err(format!("PulseVoice PolyBLEP 出力が範囲外です: {s}"));
            }
        }
    }

    // 上昇スイープによる周波数変化と上限自動消音
    let mut sweep_up =
        PulseVoice::create(SR).map_err(|_| String::from("上昇スイープ PulseVoice 構築失敗"))?;
    sweep_up.set_sweep(Some(
        PitchSweep::new(SweepDirection::Up, 20.0f32)
            .with_limits_hz(50.0f32, 2_000.0f32)
            .with_mute_at_limit(true),
    ));
    sweep_up
        .note_on(Pitch::hz(500.0f32), GateLength::Infinite)
        .map_err(|_| String::from("上昇スイープ発音失敗"))?;
    for _ in 0..500 {
        let _ = sweep_up.next_sample();
    }
    let mid_freq = sweep_up.current_frequency_hz();
    if mid_freq <= 500.0f32 {
        return Err(format!(
            "上昇スイープで周波数が上昇していません: {mid_freq}"
        ));
    }
    for _ in 0..10_000 {
        let _ = sweep_up.next_sample();
    }
    if sweep_up.is_active() {
        return Err(String::from(
            "上昇スイープ上限到達後に自動消音しませんでした",
        ));
    }

    // 下降スイープ検証
    let mut sweep_down =
        PulseVoice::create(SR).map_err(|_| String::from("下降スイープ PulseVoice 構築失敗"))?;
    sweep_down.set_sweep(Some(
        PitchSweep::down(10.0f32)
            .with_limits_hz(100.0f32, 4_000.0f32)
            .with_mute_at_limit(false),
    ));
    sweep_down
        .note_on(Pitch::hz(800.0f32), GateLength::Infinite)
        .map_err(|_| String::from("下降スイープ発音失敗"))?;
    for _ in 0..2_000 {
        let _ = sweep_down.next_sample();
    }
    if sweep_down.current_frequency_hz() >= 800.0f32 || !sweep_down.is_active() {
        return Err(String::from("下降スイープクランプ継続動作が不正です"));
    }

    // エンベロープ減衰完了とループ検証
    let mut env_once = PulseVoice::create(SR).map_err(|_| String::from("減衰検証構築失敗"))?;
    env_once.set_envelope(ChipEnvelope::decay(1.0f32, 0.01f32, false));
    env_once
        .note_on(Pitch::note(Note::C5), GateLength::Infinite)
        .map_err(|_| String::from("減衰検証発音失敗"))?;
    for _ in 0..1_000 {
        let _ = env_once.next_sample();
    }
    if env_once.is_active() {
        return Err(String::from("非ループ減衰エンベロープが終了しませんでした"));
    }

    let mut env_loop =
        PulseVoice::create(SR).map_err(|_| String::from("ループ減衰検証構築失敗"))?;
    env_loop.set_envelope(ChipEnvelope::decay(1.0f32, 0.01f32, true));
    env_loop
        .note_on(Pitch::note(Note::C5), GateLength::Frames(2_000))
        .map_err(|_| String::from("ループ減衰検証発音失敗"))?;
    for _ in 0..1_000 {
        let _ = env_loop.next_sample();
    }
    if !env_loop.is_active() {
        return Err(String::from("ループ減衰エンベロープが途中で停止しました"));
    }
    for _ in 0..1_010 {
        let _ = env_loop.next_sample();
    }
    if env_loop.is_active() {
        return Err(String::from(
            "GateLength::Frames 満了後に自動停止しませんでした",
        ));
    }
    Ok(())
}

pub fn test_triangle_voice_quantization_and_declick() -> Result<(), String> {
    const SR: u32 = 48_000;
    let mut tri = TriangleVoice::create(SR).map_err(|_| String::from("TriangleVoice 構築失敗"))?;
    tri.set_quality(WaveformQuality::RawSteps);
    tri.note_on(Pitch::hz(240.0f32), GateLength::Infinite)
        .map_err(|_| String::from("TriangleVoice 発音失敗"))?;

    let mut unique_bits: Vec<u32> = Vec::new();
    let mut last_active = 0.0f32;
    for _ in 0..400 {
        let s = tri.next_sample();
        if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
            return Err(format!("TriangleVoice 出力が範囲外です: {s}"));
        }
        let bits = s.to_bits();
        if !unique_bits.contains(&bits) {
            unique_bits.push(bits);
        }
        last_active = s;
    }
    if unique_bits.len() > 16 || unique_bits.len() < 8 {
        return Err(format!(
            "RawSteps 三角波のユニーク振幅数が 4-bit 階段特性を満たしません: {}",
            unique_bits.len()
        ));
    }

    // 非ゼロ位置まで進めてから note_off() して脱クリック減衰を確認する
    let mut safety = 0usize;
    while MathF::abs(last_active) < 0.4f32 && safety < 200 {
        last_active = tri.next_sample();
        safety = safety.saturating_add(1);
    }
    let start_abs = MathF::abs(last_active);
    if start_abs < 0.4f32 {
        return Err(String::from(
            "脱クリック検証用の非ゼロ振幅位置に到達できません",
        ));
    }

    tri.note_off();
    let first_release = tri.next_sample();
    let step_jump = MathF::abs(first_release - last_active);
    if step_jump > start_abs * 0.2f32 || MathF::abs(first_release) == 0.0f32 {
        return Err(format!(
            "note_off 直後に急落クリックが発生しました: prev={last_active}, first={first_release}"
        ));
    }

    let mut final_sample = first_release;
    for _ in 0..64 {
        final_sample = tri.next_sample();
    }
    if final_sample.to_bits() != 0 || tri.is_active() {
        return Err(format!(
            "脱クリック減衰後に厳密な +0.0 へ収束していません: bits={:#010x}, active={}",
            final_sample.to_bits(),
            tri.is_active()
        ));
    }
    Ok(())
}

pub fn test_noise_and_dpcm_voices() -> Result<(), String> {
    const SR: u32 = 44_100;

    // NoiseVoice 長周期 vs 短周期
    let mut noise_long =
        NoiseVoice::create(SR).map_err(|_| String::from("NoiseVoice(Long) 構築失敗"))?;
    noise_long.set_mode(NoiseMode::Long);
    noise_long.set_envelope(ChipEnvelope::constant(1.0f32));
    noise_long
        .trigger_preset(4, GateLength::Infinite)
        .map_err(|_| String::from("NoiseVoice 長周期発音失敗"))?;
    let mut long_buf: Vec<f32> = Vec::with_capacity(512);
    for _ in 0..512 {
        long_buf.push(noise_long.next_sample());
    }

    let mut noise_short =
        NoiseVoice::create(SR).map_err(|_| String::from("NoiseVoice(Short) 構築失敗"))?;
    noise_short.set_mode(NoiseMode::Short);
    noise_short.set_envelope(ChipEnvelope::constant(1.0f32));
    noise_short
        .trigger_preset(4, GateLength::Infinite)
        .map_err(|_| String::from("NoiseVoice 短周期発音失敗"))?;
    let mut short_buf: Vec<f32> = Vec::with_capacity(512);
    for _ in 0..512 {
        short_buf.push(noise_short.next_sample());
    }

    let diff_count = long_buf
        .iter()
        .zip(short_buf.iter())
        .filter(|(a, b)| a.to_bits() != b.to_bits())
        .count();
    if diff_count < 32 {
        return Err(format!(
            "NoiseMode::Long と Short の出力差が小さすぎます: diff={diff_count}"
        ));
    }

    // 16 段プリセット全数 + Hz 指定 + 不正番号拒否
    for idx in 0..=15u8 {
        let hz = NoiseVoice::preset_frequency_hz(idx)
            .map_err(|_| format!("Noise プリセット {idx} 取得失敗"))?;
        if !hz.is_finite() || hz <= 0.0f32 {
            return Err(format!("Noise プリセット {idx} 周波数が不正です: {hz}"));
        }
    }
    if NoiseVoice::preset_frequency_hz(16).err().map(|e| e.kind())
        != Some(SynthErrorKind::InvalidParameter)
    {
        return Err(String::from("Noise プリセット 16 が拒否されません"));
    }
    noise_long
        .note_on(Pitch::hz(6_000.0f32), GateLength::Frames(128))
        .map_err(|_| String::from("NoiseVoice Hz 指定発音失敗"))?;
    noise_long.set_envelope(ChipEnvelope::decay(1.0f32, 0.005f32, false));
    noise_long
        .trigger_preset(2, GateLength::Infinite)
        .map_err(|_| String::from("NoiseVoice 減衰再発音失敗"))?;
    for _ in 0..600 {
        let _ = noise_long.next_sample();
    }
    if noise_long.is_active() {
        return Err(String::from(
            "NoiseVoice エンベロープ減衰完了後に停止しませんでした",
        ));
    }

    // DpcmVoice: 0xFF 上昇 & 0x00 下降 & 7-bit クランプ & ループ
    let mut dpcm = DpcmVoice::create(SR).map_err(|_| String::from("DpcmVoice 構築失敗"))?;
    dpcm.play_hz(&[0xFFu8; 16], 44_100.0f32, 64, false)
        .map_err(|_| String::from("DpcmVoice 上昇再生失敗"))?;
    for _ in 0..160 {
        let _ = dpcm.next_sample();
    }
    if dpcm.current_level() != 126 && dpcm.current_level() != 127 {
        return Err(format!(
            "DPCM 0xFF 連続再生で上限クランプされません: level={}",
            dpcm.current_level()
        ));
    }

    dpcm.play_hz(&[0x00u8; 16], 44_100.0f32, 64, true)
        .map_err(|_| String::from("DpcmVoice 下降ループ再生失敗"))?;
    for _ in 0..200 {
        let _ = dpcm.next_sample();
    }
    if dpcm.current_level() > 1 || !dpcm.is_active() {
        return Err(format!(
            "DPCM 0x00 連続ループ再生が不正です: level={}, active={}",
            dpcm.current_level(),
            dpcm.is_active()
        ));
    }

    // encode_dpcm_1bit 手続き生成キック波形
    let mut kick: Vec<f32> = Vec::with_capacity(256);
    let mut phase = 0.0f32;
    for i in 0..256 {
        let t = (i as f32) / 256.0f32;
        let freq = 180.0f32 * (1.0f32 - t) + 45.0f32 * t;
        phase += MathF::TAU * freq / (SR as f32);
        kick.push(MathF::sin(phase) * (1.0f32 - t));
    }
    let encoded =
        encode_dpcm_1bit(&kick, 64, 64).map_err(|_| String::from("encode_dpcm_1bit 変換失敗"))?;
    if encoded.len() != 32 {
        return Err(format!("encode_dpcm_1bit 出力長不一致: {}", encoded.len()));
    }
    dpcm.play_preset(&encoded, 15, 64, false)
        .map_err(|_| String::from("エンコード済みキック DPCM 再生失敗"))?;
    let mut non_zero = 0usize;
    for _ in 0..256 {
        if MathF::abs(dpcm.next_sample()) > 0.01f32 {
            non_zero = non_zero.saturating_add(1);
        }
    }
    if non_zero == 0 {
        return Err(String::from("エンコード済みキック DPCM 再生が無音です"));
    }

    if encode_dpcm_1bit(&kick, 64, 10).err().map(|e| e.kind()) != Some(SynthErrorKind::DataTooLarge)
    {
        return Err(String::from("encode_dpcm_1bit 上限超過が拒否されません"));
    }
    let oversized = alloc::vec![0u8; MAX_DPCM_BYTES.saturating_add(1)];
    if dpcm.load_sample(&oversized).err().map(|e| e.kind()) != Some(SynthErrorKind::DataTooLarge) {
        return Err(String::from("DpcmVoice 上限超過サンプルが拒否されません"));
    }
    Ok(())
}
