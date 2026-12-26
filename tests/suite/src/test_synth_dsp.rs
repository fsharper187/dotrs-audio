use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::{
    AdsrConfig, AdsrEnvelope, AdsrStage, BiquadConfig, BiquadFilter, BiquadMode, EnvelopeCurve,
    Lfo, LfoConfig, LfoWaveform, RetriggerMode, SynthOscillator, SynthPatch, SynthVoice,
    SynthWaveform, WaveformQuality, semitones_to_freq_ratio,
};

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

fn calc_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return f32::from_bits(0);
    }
    let mut sum_sq = 0.0f64;
    for &s in samples {
        let v = s as f64;
        sum_sq += v * v;
    }
    MathF::sqrt((sum_sq / (samples.len() as f64)) as f32)
}

fn calc_low_high_energy_ratio(samples: &[f32], sample_rate: u32) -> f32 {
    let mut lp = BiquadFilter::new(BiquadConfig::low_pass(500.0f32, 0.7071f32), sample_rate);
    let mut hp = BiquadFilter::new(BiquadConfig::high_pass(3_000.0f32, 0.7071f32), sample_rate);
    let mut low_e = 0.0f64;
    let mut high_e = 0.0f64;
    for &s in samples {
        let l = lp.process_sample(s) as f64;
        let h = hp.process_sample(s) as f64;
        low_e += l * l;
        high_e += h * h;
    }
    if high_e <= 1.0e-12 {
        return 0.0f32;
    }
    (low_e / high_e) as f32
}

pub fn test_oscillator_six_waveforms() -> Result<(), String> {
    const SR: u32 = 48_000;
    const FRAMES: usize = 4_800; // 0.1 秒
    const TARGET_HZ: f32 = 400.0f32; // 期待ゼロクロス 40 回前後

    let periodic = [
        SynthWaveform::Sine,
        SynthWaveform::Saw,
        SynthWaveform::VariablePulse,
        SynthWaveform::Triangle,
    ];
    for wf in periodic {
        let mut osc = SynthOscillator::new(SR)
            .with_waveform(wf)
            .with_quality(WaveformQuality::PolyBlep);
        osc.set_frequency_hz(TARGET_HZ);
        let mut buf = Vec::with_capacity(FRAMES);
        for _ in 0..FRAMES {
            let s = osc.next_sample();
            if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
                return Err(format!("波形 {wf:?} で範囲外サンプル: {s}"));
            }
            buf.push(s);
        }
        let zc = count_rising_zero_crossings(&buf);
        if zc < 38 || zc > 42 {
            return Err(format!("波形 {wf:?} のゼロクロス数異常: zc={zc}"));
        }
    }

    // VariablePulse デューティ比（20% / 50% / 80%）検証
    for duty in [0.20f32, 0.50f32, 0.80f32] {
        let mut osc = SynthOscillator::new(SR)
            .with_waveform(SynthWaveform::VariablePulse)
            .with_duty(duty)
            .with_quality(WaveformQuality::Raw);
        osc.set_frequency_hz(500.0f32);
        let mut pos = 0usize;
        for _ in 0..FRAMES {
            if osc.next_sample() > 0.0f32 {
                pos = pos.saturating_add(1);
            }
        }
        let ratio = (pos as f32) / (FRAMES as f32);
        if MathF::abs(ratio - duty) > 0.03f32 {
            return Err(format!(
                "VariablePulse デューティ不一致: expected={duty}, got={ratio}"
            ));
        }
    }

    // PolyBlep vs Raw 切替動作検証
    let mut osc_blep = SynthOscillator::new(SR)
        .with_waveform(SynthWaveform::Saw)
        .with_quality(WaveformQuality::PolyBlep);
    let mut osc_raw = SynthOscillator::new(SR)
        .with_waveform(SynthWaveform::Saw)
        .with_quality(WaveformQuality::Raw);
    osc_blep.set_frequency_hz(2_400.0f32);
    osc_raw.set_frequency_hz(2_400.0f32);
    let mut blep_diffs = 0usize;
    for _ in 0..512 {
        if osc_blep.next_sample().to_bits() != osc_raw.next_sample().to_bits() {
            blep_diffs = blep_diffs.saturating_add(1);
        }
    }
    if blep_diffs == 0 {
        return Err(String::from("PolyBlep と Raw モードの出力が同一です"));
    }

    // WhiteNoise / PinkNoise 決定論再現性 & 1/f スペクトル傾斜検証
    let mut w1 = SynthOscillator::new(SR)
        .with_waveform(SynthWaveform::WhiteNoise)
        .with_noise_seed(0);
    let mut w2 = SynthOscillator::new(SR)
        .with_waveform(SynthWaveform::WhiteNoise)
        .with_noise_seed(0);
    let mut p1 = SynthOscillator::new(SR)
        .with_waveform(SynthWaveform::PinkNoise)
        .with_noise_seed(42);
    let mut p2 = SynthOscillator::new(SR)
        .with_waveform(SynthWaveform::PinkNoise)
        .with_noise_seed(42);

    const NOISE_FRAMES: usize = 8_192;
    let mut white_buf = Vec::with_capacity(NOISE_FRAMES);
    let mut pink_buf = Vec::with_capacity(NOISE_FRAMES);
    for _ in 0..NOISE_FRAMES {
        let ws1 = w1.next_sample();
        let ws2 = w2.next_sample();
        let ps1 = p1.next_sample();
        let ps2 = p2.next_sample();
        if ws1.to_bits() != ws2.to_bits() || ps1.to_bits() != ps2.to_bits() {
            return Err(String::from("同一シードノイズの再現性が崩れました"));
        }
        if !ws1.is_finite() || ws1 < -1.0f32 || ws1 > 1.0f32 {
            return Err(format!("WhiteNoise 範囲外: {ws1}"));
        }
        if !ps1.is_finite() || ps1 < -1.0f32 || ps1 > 1.0f32 {
            return Err(format!("PinkNoise 範囲外: {ps1}"));
        }
        white_buf.push(ws1);
        pink_buf.push(ps1);
    }

    if calc_rms(&white_buf) < 0.1f32 || calc_rms(&pink_buf) < 0.05f32 {
        return Err(String::from("ノイズ出力エネルギーが不足しています"));
    }

    let white_ratio = calc_low_high_energy_ratio(&white_buf, SR);
    let pink_ratio = calc_low_high_energy_ratio(&pink_buf, SR);
    if pink_ratio <= white_ratio * 4.0f32 {
        return Err(format!(
            "PinkNoise の 1/f 低域強調が不足しています: white={white_ratio}, pink={pink_ratio}"
        ));
    }

    // sample_rate == 0 の安全保護確認
    let mut zero_sr = SynthOscillator::new(0);
    zero_sr.set_frequency_hz(440.0f32);
    let s0 = zero_sr.next_sample();
    if !s0.is_finite() {
        return Err(String::from("sample_rate=0 で非有限値が発生しました"));
    }
    Ok(())
}

pub fn test_adsr_envelope_transitions() -> Result<(), String> {
    const SR: u32 = 1_000;
    let cfg = AdsrConfig::new()
        .with_attack_secs(0.010f32)
        .with_decay_secs(0.010f32)
        .with_sustain_level(0.50f32)
        .with_release_secs(0.010f32)
        .with_curve(EnvelopeCurve::Linear)
        .with_retrigger_mode(RetriggerMode::FromCurrentLevel);
    let mut env = AdsrEnvelope::new(cfg, SR);
    if env.stage() != AdsrStage::Idle || env.is_active() {
        return Err(String::from("ADSR 初期状態が Idle ではありません"));
    }

    env.note_on();
    if env.stage() != AdsrStage::Attack {
        return Err(String::from("note_on 後に Attack へ遷移していません"));
    }
    for _ in 0..10 {
        let _ = env.next_level();
    }
    if env.stage() != AdsrStage::Decay {
        return Err(format!(
            "Attack 完了後に Decay へ遷移していません: {:?}",
            env.stage()
        ));
    }
    for _ in 0..10 {
        let _ = env.next_level();
    }
    if env.stage() != AdsrStage::Sustain || MathF::abs(env.current_level() - 0.50f32) > 0.01f32 {
        return Err(format!(
            "Decay 完了後の Sustain 状態が不正です: {:?} / {}",
            env.stage(),
            env.current_level()
        ));
    }
    env.note_off();
    if env.stage() != AdsrStage::Release {
        return Err(String::from("note_off 後に Release へ遷移していません"));
    }
    for _ in 0..10 {
        let _ = env.next_level();
    }
    if env.stage() != AdsrStage::Idle || env.current_level().to_bits() != 0 {
        return Err(String::from("Release 完了後に Idle/+0.0 になりません"));
    }

    // 0.0 秒ステージでの NaN ゼロ・即時遷移確認
    let zero_cfg = AdsrConfig::new()
        .with_attack_secs(0.0f32)
        .with_decay_secs(0.0f32)
        .with_sustain_level(0.6f32)
        .with_release_secs(0.0f32);
    let mut zero_env = AdsrEnvelope::new(zero_cfg, SR);
    zero_env.note_on();
    if zero_env.stage() != AdsrStage::Sustain || !zero_env.current_level().is_finite() {
        return Err(String::from(
            "0 秒 Attack/Decay で即時 Sustain になりません",
        ));
    }
    zero_env.note_off();
    if zero_env.stage() != AdsrStage::Idle || zero_env.current_level().to_bits() != 0 {
        return Err(String::from("0 秒 Release で即時 Idle/+0.0 になりません"));
    }

    // Attack 途中早期 note_off の連続減衰検証
    let mut early = AdsrEnvelope::new(cfg.with_sustain_level(0.95f32), SR);
    early.note_on();
    let mut before_off = 0.0f32;
    for _ in 0..4 {
        before_off = early.next_level();
    }
    early.note_off();
    let first_rel = early.next_level();
    if first_rel >= before_off || MathF::abs(before_off - first_rel) > 0.15f32 {
        return Err(format!(
            "早期 note_off で不連続ジャンプが発生: before={before_off}, first={first_rel}"
        ));
    }

    // sustain_hold_secs 自動リリース完了検証
    let hold_cfg = AdsrConfig::new()
        .with_attack_secs(0.005f32)
        .with_decay_secs(0.005f32)
        .with_sustain_level(0.5f32)
        .with_release_secs(0.005f32)
        .with_sustain_hold_secs(Some(0.005f32));
    let mut hold_env = AdsrEnvelope::new(hold_cfg, SR);
    hold_env.note_on();
    for _ in 0..30 {
        let _ = hold_env.next_level();
    }
    if hold_env.is_active() {
        return Err(String::from(
            "sustain_hold_secs 経過後に自動リリース完了していません",
        ));
    }

    // sustain_hold_secs: Some(0.0) の即時 Release 遷移検証
    let hold0 = AdsrEnvelope::new(hold_cfg.with_sustain_hold_secs(Some(0.0f32)), SR);
    let mut h0 = hold0;
    h0.note_on();
    for _ in 0..10 {
        let _ = h0.next_level();
    }
    if h0.stage() != AdsrStage::Release {
        return Err(format!(
            "hold=Some(0.0) で Decay 直後に Release へ遷移しません: {:?}",
            h0.stage()
        ));
    }
    Ok(())
}

pub fn test_lfo_and_pitch_bend() -> Result<(), String> {
    const SR: u32 = 1_000;
    // delay 区間 0.0 維持と fade-in 単調増加確認
    let lfo_cfg = LfoConfig::new()
        .with_waveform(LfoWaveform::Square)
        .with_rate_hz(1.0f32)
        .with_delay_secs(0.010f32)
        .with_fade_in_secs(0.010f32);
    let mut lfo = Lfo::new(lfo_cfg, SR);
    lfo.trigger();
    for _ in 0..10 {
        let v = lfo.next_bipolar();
        if v.to_bits() != 0 {
            return Err(format!("LFO 遅延区間が 0.0 ではありません: {v}"));
        }
    }
    let mut prev = 0.0f32;
    for _ in 0..10 {
        let v = lfo.next_bipolar();
        if v <= prev {
            return Err(format!(
                "LFO フェードイン区間が単調増加していません: prev={prev}, cur={v}"
            ));
        }
        prev = v;
    }

    // 半音倍率変換ヘルパー確認
    let up12 = semitones_to_freq_ratio(12.0f32);
    let dn12 = semitones_to_freq_ratio(-12.0f32);
    if semitones_to_freq_ratio(0.0f32).to_bits() != 1.0f32.to_bits()
        || MathF::abs(up12 - 2.0f32) > 1.0e-5f32
        || MathF::abs(dn12 - 0.5f32) > 1.0e-5f32
    {
        return Err(format!(
            "semitones_to_freq_ratio 異常: +12={up12}, -12={dn12}"
        ));
    }

    // ピッチベンド +12 / -12 半音検証
    let mut voice = SynthVoice::new(48_000);
    let base_patch = SynthPatch::new()
        .with_waveform(SynthWaveform::Sine)
        .with_base_freq_hz(440.0f32)
        .with_adsr(
            AdsrConfig::new()
                .with_attack_secs(0.0f32)
                .with_decay_secs(0.0f32)
                .with_sustain_level(1.0f32),
        );
    voice.trigger_oneshot(&base_patch);
    voice.set_pitch_bend_semitones(12.0f32);
    let _ = voice.next_sample();
    if MathF::abs(voice.current_frequency_hz() - 880.0f32) > 0.05f32 {
        return Err(format!(
            "ピッチベンド +12 半音が 880 Hz になりません: {}",
            voice.current_frequency_hz()
        ));
    }
    voice.set_pitch_bend_semitones(-12.0f32);
    let _ = voice.next_sample();
    if MathF::abs(voice.current_frequency_hz() - 220.0f32) > 0.05f32 {
        return Err(format!(
            "ピッチベンド -12 半音が 220 Hz になりません: {}",
            voice.current_frequency_hz()
        ));
    }

    // ビブラート・トレモロ・PWM 複合動作検証
    let mod_patch = base_patch
        .with_waveform(SynthWaveform::VariablePulse)
        .with_pulse_duty(0.5f32)
        .with_vibrato(20.0f32, 1.5f32)
        .with_tremolo(25.0f32, 0.8f32)
        .with_pwm(18.0f32, 0.3f32);
    voice.set_pitch_bend_semitones(0.0f32);
    voice.trigger_oneshot(&mod_patch);
    let mut min_f = f32::MAX;
    let mut max_f = 0.0f32;
    let mut max_abs = 0.0f32;
    let mut min_env_win = f32::MAX;
    let mut win_buf = vec![0.0f32; 200];
    for w in 0..12 {
        voice.render_mono(&mut win_buf);
        let f = voice.current_frequency_hz();
        min_f = MathF::min(min_f, f);
        max_f = MathF::max(max_f, f);
        if w > 0 {
            let rms = calc_rms(&win_buf);
            max_abs = MathF::max(max_abs, rms);
            min_env_win = MathF::min(min_env_win, rms);
        }
    }
    if max_f - min_f < 20.0f32 {
        return Err(format!(
            "ビブラート周波数変化が不足: min={min_f}, max={max_f}"
        ));
    }
    if max_abs <= min_env_win * 1.4f32 {
        return Err(format!(
            "トレモロ振幅変調が不足: min_rms={min_env_win}, max_rms={max_abs}"
        ));
    }
    Ok(())
}

pub fn test_biquad_response_and_stability() -> Result<(), String> {
    const SR: u32 = 48_000;
    const FRAMES: usize = 4_800;

    let synth_mix = |f1: f32, f2: f32| -> Vec<f32> {
        let mut out = Vec::with_capacity(FRAMES);
        for i in 0..FRAMES {
            let t = (i as f32) / (SR as f32);
            let s =
                0.5f32 * MathF::sin(MathF::TAU * f1 * t) + 0.5f32 * MathF::sin(MathF::TAU * f2 * t);
            out.push(s);
        }
        out
    };

    // LowPass (600 Hz): 200 Hz を通し 8,000 Hz を減衰させる
    let low_only = synth_mix(200.0f32, 200.0f32);
    let high_only = synth_mix(8_000.0f32, 8_000.0f32);
    let mid_only = synth_mix(1_000.0f32, 1_000.0f32);
    let low150 = synth_mix(150.0f32, 150.0f32);

    let mut lpf_lo = BiquadFilter::new(BiquadConfig::low_pass(600.0f32, 0.7071f32), SR);
    let mut lpf_hi = BiquadFilter::new(BiquadConfig::low_pass(600.0f32, 0.7071f32), SR);
    let mut lo_out = low_only.clone();
    let mut hi_out = high_only.clone();
    lpf_lo.process_buffer(&mut lo_out);
    lpf_hi.process_buffer(&mut hi_out);
    let lpf_lo_rms = calc_rms(lo_out.get(1_000..).unwrap_or(&[]));
    let lpf_hi_rms = calc_rms(hi_out.get(1_000..).unwrap_or(&[]));
    if lpf_lo_rms <= lpf_hi_rms * 10.0f32 {
        return Err(format!(
            "LowPass 減衰比不足: lo={lpf_lo_rms}, hi={lpf_hi_rms}"
        ));
    }

    // HighPass (3,000 Hz): 8,000 Hz を通し 200 Hz を減衰させる
    let mut hpf_lo = BiquadFilter::new(BiquadConfig::high_pass(3_000.0f32, 0.7071f32), SR);
    let mut hpf_hi = BiquadFilter::new(BiquadConfig::high_pass(3_000.0f32, 0.7071f32), SR);
    let mut lo_hp = low_only.clone();
    let mut hi_hp = high_only.clone();
    hpf_lo.process_buffer(&mut lo_hp);
    hpf_hi.process_buffer(&mut hi_hp);
    let hpf_lo_rms = calc_rms(lo_hp.get(1_000..).unwrap_or(&[]));
    let hpf_hi_rms = calc_rms(hi_hp.get(1_000..).unwrap_or(&[]));
    if hpf_hi_rms <= hpf_lo_rms * 10.0f32 {
        return Err(format!(
            "HighPass 減衰比不足: lo={hpf_lo_rms}, hi={hpf_hi_rms}"
        ));
    }

    // BandPass (1,000 Hz, Q = 4.0): 150 Hz / 8,000 Hz を減衰させ 1,000 Hz を通す
    let mut bpf_l = BiquadFilter::new(BiquadConfig::band_pass(1_000.0f32, 4.0f32), SR);
    let mut bpf_m = BiquadFilter::new(BiquadConfig::band_pass(1_000.0f32, 4.0f32), SR);
    let mut bpf_h = BiquadFilter::new(BiquadConfig::band_pass(1_000.0f32, 4.0f32), SR);
    let mut bp_l = low150;
    let mut bp_m = mid_only;
    let mut bp_h = high_only;
    bpf_l.process_buffer(&mut bp_l);
    bpf_m.process_buffer(&mut bp_m);
    bpf_h.process_buffer(&mut bp_h);
    let rms_l = calc_rms(bp_l.get(1_000..).unwrap_or(&[]));
    let rms_m = calc_rms(bp_m.get(1_000..).unwrap_or(&[]));
    let rms_h = calc_rms(bp_h.get(1_000..).unwrap_or(&[]));
    if rms_m <= rms_l * 5.0f32 || rms_m <= rms_h * 5.0f32 {
        return Err(format!(
            "BandPass 選択比不足: low={rms_l}, mid={rms_m}, high={rms_h}"
        ));
    }

    // Bypass パススルー検証
    let mut bypass = BiquadFilter::new(BiquadConfig::new().with_mode(BiquadMode::Bypass), SR);
    let pass_val = bypass.process_sample(0.321f32);
    if pass_val.to_bits() != 0.321f32.to_bits() {
        return Err(String::from("Biquad Bypass が完全パススルーしていません"));
    }

    // 極限パラメータ・NaN/Inf 入力安定性検証
    let extremes = [
        (0.0f32, 0.0f32),
        (1_000_000.0f32, 500.0f32),
        (f32::NAN, f32::INFINITY),
        (-50.0f32, -10.0f32),
    ];
    let bad_inputs = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5f32, -0.5f32];
    for (cut, q) in extremes {
        let mut flt = BiquadFilter::new(BiquadConfig::low_pass(cut, q), SR);
        for &inp in &bad_inputs {
            let y = flt.process_sample(inp);
            if !y.is_finite() {
                return Err(format!(
                    "Biquad 極限入力で非有限値が発生: cut={cut}, q={q}, in={inp}, out={y}"
                ));
            }
        }
    }
    Ok(())
}
