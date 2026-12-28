//! `dotrs-audio-synth` コンポーネントを直接組み合わせた GM1 128 プログラム・Ch.10 ドラム・2A03 チップチューン音色定義です。

use dotrs_audio_synth::{
    AdsrConfig, BiquadConfig, BiquadMode, ChipEnvelope, EnvelopeCurve, FilterSweepConfig,
    LfoConfig, LfoWaveform, ModulationConfig, NoiseMode, PitchEnvelopeConfig, PitchSweep,
    PulseDuty, SynthPatch, SynthWaveform, WaveformQuality,
};

/// `GeneralSynth` 用のデュアルレイヤ音色仕様です。
#[derive(Clone, Copy, Debug)]
pub struct GmVoiceSpec {
    pub primary: SynthPatch,
    pub secondary: Option<(
        SynthPatch,
        f32, /* mix */
        f32, /* semitone_offset */
    )>,
    pub fixed_freq_hz: Option<f32>,
    pub is_oneshot_perc: bool,
    pub choke_group: Option<u8>,
}

/// `ChiptuneNes` 用の 2A03 音色割り当てです。
#[derive(Clone, Copy, Debug)]
pub enum ChipVoiceSpec {
    Pulse {
        duty: PulseDuty,
        env: ChipEnvelope,
        sweep: Option<PitchSweep>,
        fixed_hz: Option<f32>,
    },
    Triangle {
        env: ChipEnvelope,
        fixed_hz: Option<f32>,
    },
    Noise {
        mode: NoiseMode,
        preset_index: u8,
        env: ChipEnvelope,
        choke_group: Option<u8>,
    },
}

fn adsr_lin(a: f32, d: f32, s: f32, r: f32) -> AdsrConfig {
    AdsrConfig::new()
        .with_attack_secs(a)
        .with_decay_secs(d)
        .with_sustain_level(s)
        .with_release_secs(r)
        .with_curve(EnvelopeCurve::Linear)
}

fn adsr_exp_oneshot(a: f32, d: f32, hold: f32, r: f32) -> AdsrConfig {
    AdsrConfig::new()
        .with_attack_secs(a)
        .with_decay_secs(d)
        .with_sustain_level(0.0f32)
        .with_sustain_hold_secs(Some(hold))
        .with_release_secs(r)
        .with_curve(EnvelopeCurve::Exponential)
}

/// General MIDI Level 1 プログラム（`0..=127`、16 ファミリー）を `SynthPatch` へマッピングします。
pub fn gm_program_spec(program: u8) -> GmVoiceSpec {
    let p = program & 0x7F;
    let family = p / 8;
    let var = (p % 8) as f32;

    let (primary, secondary) = match family {
        // 0: Piano (0..=7)
        0 => {
            let cutoff = 2_400.0 + var * 260.0;
            let main = SynthPatch::new()
                .with_waveform(if p == 4 || p == 5 {
                    SynthWaveform::Sine
                } else {
                    SynthWaveform::Saw
                })
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.62)
                .with_adsr(adsr_lin(0.004, 0.28 + var * 0.03, 0.22, 0.18))
                .with_filter(BiquadMode::LowPass, cutoff, 0.9)
                .with_filter_sweep(FilterSweepConfig::new().with_sweep(18.0, -6.0, 0.22));
            let sub = SynthPatch::new()
                .with_waveform(SynthWaveform::Triangle)
                .with_gain(0.55)
                .with_adsr(adsr_lin(0.002, 0.18, 0.12, 0.12));
            (main, Some((sub, 0.45, 12.0)))
        }
        // 1: Chromatic Percussion (8..=15)
        1 => {
            let main = SynthPatch::new()
                .with_waveform(SynthWaveform::Sine)
                .with_gain(0.72)
                .with_adsr(adsr_lin(0.002, 0.22 + var * 0.04, 0.06, 0.24))
                .with_vibrato(5.5, if p == 11 { 0.18 } else { 0.04 });
            let over = SynthPatch::new()
                .with_waveform(SynthWaveform::Triangle)
                .with_gain(0.4)
                .with_adsr(adsr_lin(0.001, 0.08, 0.0, 0.06));
            (main, Some((over, 0.35, if p == 12 { 19.0 } else { 12.0 })))
        }
        // 2: Organ (16..=23)
        2 => {
            let main = SynthPatch::new()
                .with_waveform(SynthWaveform::VariablePulse)
                .with_pulse_duty(0.5 - var * 0.03)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.48)
                .with_adsr(adsr_lin(0.006, 0.04, 0.88, 0.07))
                .with_filter(BiquadMode::LowPass, 2_800.0 + var * 200.0, 0.707);
            let drawbar = SynthPatch::new()
                .with_waveform(SynthWaveform::Sine)
                .with_gain(0.5)
                .with_adsr(adsr_lin(0.006, 0.03, 0.82, 0.07));
            (main, Some((drawbar, 0.50, 12.0)))
        }
        // 3: Guitar (24..=31)
        3 => {
            let dist = p >= 29;
            let main = SynthPatch::new()
                .with_waveform(if dist {
                    SynthWaveform::Saw
                } else {
                    SynthWaveform::VariablePulse
                })
                .with_pulse_duty(if dist { 0.5 } else { 0.28 + var * 0.03 })
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.58)
                .with_adsr(adsr_lin(0.003, 0.24, if dist { 0.52 } else { 0.16 }, 0.14))
                .with_filter(
                    BiquadMode::LowPass,
                    if dist { 3_400.0 } else { 2_100.0 + var * 180.0 },
                    if dist { 2.2 } else { 1.1 },
                )
                .with_filter_sweep(FilterSweepConfig::new().with_sweep(16.0, -8.0, 0.18));
            (main, None)
        }
        // 4: Bass (32..=39)
        4 => {
            let is_synth = p >= 38;
            let main = SynthPatch::new()
                .with_waveform(if is_synth {
                    SynthWaveform::Saw
                } else {
                    SynthWaveform::VariablePulse
                })
                .with_pulse_duty(0.35 + var * 0.02)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.72)
                .with_adsr(adsr_lin(0.005, 0.16, 0.55, 0.09))
                .with_filter(
                    BiquadMode::LowPass,
                    if is_synth {
                        1_300.0
                    } else {
                        900.0 + var * 90.0
                    },
                    if is_synth { 2.8 } else { 1.4 },
                )
                .with_filter_sweep(FilterSweepConfig::new().with_sweep(14.0, -10.0, 0.14));
            let sub = SynthPatch::new()
                .with_waveform(SynthWaveform::Sine)
                .with_gain(0.65)
                .with_adsr(adsr_lin(0.004, 0.12, 0.68, 0.09));
            (main, Some((sub, 0.45, -12.0)))
        }
        // 5: Strings (40..=47)
        5 => {
            let pizz = p == 45;
            let vib = LfoConfig::new()
                .with_waveform(LfoWaveform::Sine)
                .with_rate_hz(5.4)
                .with_delay_secs(0.18)
                .with_fade_in_secs(0.22);
            let main = SynthPatch::new()
                .with_waveform(SynthWaveform::Saw)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.52)
                .with_adsr(if pizz {
                    adsr_lin(0.003, 0.14, 0.02, 0.08)
                } else {
                    adsr_lin(0.095 + var * 0.015, 0.15, 0.80, 0.28)
                })
                .with_modulation(
                    ModulationConfig::new().with_vibrato(vib, if pizz { 0.0 } else { 0.16 }),
                )
                .with_filter(BiquadMode::LowPass, 2_300.0 + var * 150.0, 0.8);
            let det = SynthPatch::new()
                .with_waveform(SynthWaveform::Saw)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.42)
                .with_adsr(if pizz {
                    adsr_lin(0.003, 0.14, 0.02, 0.08)
                } else {
                    adsr_lin(0.11, 0.15, 0.78, 0.30)
                })
                .with_filter(BiquadMode::LowPass, 2_100.0, 0.8);
            (main, Some((det, 0.45, 0.09)))
        }
        // 6: Ensemble (48..=55)
        6 => {
            let main = SynthPatch::new()
                .with_waveform(SynthWaveform::Saw)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.48)
                .with_adsr(adsr_lin(0.12 + var * 0.01, 0.20, 0.82, 0.36))
                .with_filter(BiquadMode::LowPass, 1_900.0 + var * 180.0, 0.9);
            let det = SynthPatch::new()
                .with_waveform(SynthWaveform::Triangle)
                .with_gain(0.5)
                .with_adsr(adsr_lin(0.14, 0.20, 0.80, 0.38));
            (main, Some((det, 0.45, -0.10)))
        }
        // 7: Brass (56..=63)
        7 => {
            let main = SynthPatch::new()
                .with_waveform(SynthWaveform::Saw)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.58)
                .with_adsr(adsr_lin(0.032, 0.14, 0.76, 0.12))
                .with_filter(BiquadMode::LowPass, 1_750.0 + var * 200.0, 1.5)
                .with_filter_sweep(FilterSweepConfig::new().with_sweep(-14.0, 12.0, 0.08));
            let layer = SynthPatch::new()
                .with_waveform(SynthWaveform::VariablePulse)
                .with_pulse_duty(0.45)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.35)
                .with_adsr(adsr_lin(0.038, 0.14, 0.72, 0.12));
            (main, Some((layer, 0.35, 0.06)))
        }
        // 8: Reed (64..=71)
        8 => {
            let main = SynthPatch::new()
                .with_waveform(SynthWaveform::VariablePulse)
                .with_pulse_duty(0.32 + var * 0.03)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.56)
                .with_adsr(adsr_lin(0.025, 0.10, 0.78, 0.10))
                .with_vibrato(5.0, 0.10)
                .with_filter(BiquadMode::BandPass, 1_400.0 + var * 200.0, 0.9);
            (main, None)
        }
        // 9: Pipe (72..=79)
        9 => {
            let main = SynthPatch::new()
                .with_waveform(SynthWaveform::Triangle)
                .with_gain(0.68)
                .with_adsr(adsr_lin(0.045, 0.08, 0.84, 0.14))
                .with_vibrato(5.2, 0.12);
            let breath = SynthPatch::new()
                .with_waveform(SynthWaveform::PinkNoise)
                .with_gain(0.16)
                .with_adsr(adsr_lin(0.02, 0.08, 0.18, 0.08))
                .with_filter(BiquadMode::BandPass, 2_400.0, 1.5);
            (main, Some((breath, 0.25, 0.0)))
        }
        // 10: Synth Lead (80..=87)
        10 => {
            let is_square = p == 80 || p == 83;
            let main = SynthPatch::new()
                .with_waveform(if is_square {
                    SynthWaveform::VariablePulse
                } else {
                    SynthWaveform::Saw
                })
                .with_pulse_duty(0.5)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.60)
                .with_adsr(adsr_lin(0.008, 0.12, 0.78, 0.12))
                .with_filter(BiquadMode::LowPass, 3_600.0 + var * 220.0, 1.8)
                .with_vibrato(6.0, 0.12);
            let sec = if p == 86 {
                Some((
                    SynthPatch::new()
                        .with_waveform(SynthWaveform::Saw)
                        .with_quality(WaveformQuality::PolyBlep)
                        .with_gain(0.42)
                        .with_adsr(adsr_lin(0.008, 0.12, 0.74, 0.12)),
                    0.45,
                    7.0,
                ))
            } else {
                Some((
                    SynthPatch::new()
                        .with_waveform(SynthWaveform::Saw)
                        .with_quality(WaveformQuality::PolyBlep)
                        .with_gain(0.36)
                        .with_adsr(adsr_lin(0.008, 0.12, 0.76, 0.12)),
                    0.35,
                    0.11,
                ))
            };
            (main, sec)
        }
        // 11: Synth Pad (88..=95)
        11 => {
            let main = SynthPatch::new()
                .with_waveform(SynthWaveform::Saw)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.45)
                .with_adsr(adsr_lin(0.24 + var * 0.02, 0.30, 0.78, 0.42))
                .with_filter(BiquadMode::LowPass, 1_100.0 + var * 140.0, 1.4)
                .with_filter_sweep(FilterSweepConfig::new().with_sweep(-8.0, 12.0, 0.55));
            let layer = SynthPatch::new()
                .with_waveform(SynthWaveform::Sine)
                .with_gain(0.48)
                .with_adsr(adsr_lin(0.28, 0.30, 0.75, 0.45));
            (main, Some((layer, 0.48, 0.12)))
        }
        // 12..=15: Synth FX / Ethnic / Percussive / SFX
        _ => {
            let main = SynthPatch::new()
                .with_waveform(match p % 4 {
                    0 => SynthWaveform::Triangle,
                    1 => SynthWaveform::VariablePulse,
                    2 => SynthWaveform::Saw,
                    _ => SynthWaveform::Sine,
                })
                .with_pulse_duty(0.25)
                .with_quality(WaveformQuality::PolyBlep)
                .with_gain(0.55)
                .with_adsr(adsr_lin(0.008, 0.22, 0.36, 0.18))
                .with_filter(BiquadMode::LowPass, 2_200.0 + var * 250.0, 1.2);
            (main, None)
        }
    };

    GmVoiceSpec {
        primary,
        secondary,
        fixed_freq_hz: None,
        is_oneshot_perc: false,
        choke_group: None,
    }
}

/// MIDI Channel 10（index `9`）パーカッション専用 `dotrs-audio-synth` パッチです。
pub fn gm_drum_spec(note: u8) -> GmVoiceSpec {
    match note {
        // Acoustic Bass Drum / Bass Drum 1
        35 | 36 => {
            let body = SynthPatch::new()
                .with_waveform(SynthWaveform::Sine)
                .with_base_freq_hz(if note == 35 { 54.0 } else { 62.0 })
                .with_gain(0.95)
                .with_adsr(adsr_exp_oneshot(0.002, 0.18, 0.0, 0.04))
                .with_pitch_envelope(
                    PitchEnvelopeConfig::new()
                        .with_start_semitones(24.0)
                        .with_end_semitones(-5.0)
                        .with_sweep_secs(0.08),
                );
            let click = SynthPatch::new()
                .with_waveform(SynthWaveform::WhiteNoise)
                .with_gain(0.35)
                .with_adsr(adsr_exp_oneshot(0.001, 0.025, 0.0, 0.01))
                .with_filter(BiquadMode::LowPass, 1_800.0, 1.0);
            GmVoiceSpec {
                primary: body,
                secondary: Some((click, 0.35, 0.0)),
                fixed_freq_hz: Some(if note == 35 { 54.0 } else { 62.0 }),
                is_oneshot_perc: true,
                choke_group: None,
            }
        }
        // Side Stick
        37 => GmVoiceSpec {
            primary: SynthPatch::new()
                .with_waveform(SynthWaveform::Triangle)
                .with_base_freq_hz(920.0)
                .with_gain(0.70)
                .with_adsr(adsr_exp_oneshot(0.001, 0.045, 0.0, 0.015))
                .with_filter(BiquadMode::BandPass, 1_600.0, 3.0),
            secondary: None,
            fixed_freq_hz: Some(920.0),
            is_oneshot_perc: true,
            choke_group: None,
        },
        // Acoustic Snare / Electric Snare
        38 | 40 => {
            let noise = SynthPatch::new()
                .with_waveform(SynthWaveform::WhiteNoise)
                .with_gain(0.78)
                .with_adsr(adsr_exp_oneshot(0.001, 0.16, 0.0, 0.04))
                .with_filter(BiquadMode::HighPass, 1_200.0, 0.9);
            let body = SynthPatch::new()
                .with_waveform(SynthWaveform::Triangle)
                .with_base_freq_hz(if note == 38 { 185.0 } else { 210.0 })
                .with_gain(0.65)
                .with_adsr(adsr_exp_oneshot(0.001, 0.09, 0.0, 0.02))
                .with_pitch_envelope(
                    PitchEnvelopeConfig::new()
                        .with_start_semitones(9.0)
                        .with_end_semitones(-2.0)
                        .with_sweep_secs(0.045),
                );
            GmVoiceSpec {
                primary: noise,
                secondary: Some((body, 0.60, 0.0)),
                fixed_freq_hz: Some(if note == 38 { 185.0 } else { 210.0 }),
                is_oneshot_perc: true,
                choke_group: None,
            }
        }
        // Hand Clap
        39 => GmVoiceSpec {
            primary: SynthPatch::new()
                .with_waveform(SynthWaveform::WhiteNoise)
                .with_gain(0.72)
                .with_adsr(adsr_exp_oneshot(0.003, 0.13, 0.0, 0.03))
                .with_filter(BiquadMode::BandPass, 1_450.0, 1.8),
            secondary: None,
            fixed_freq_hz: Some(440.0),
            is_oneshot_perc: true,
            choke_group: None,
        },
        // Closed Hi-Hat (42) / Pedal Hi-Hat (44) — Open Hi-Hat をチョークする
        42 | 44 => GmVoiceSpec {
            primary: SynthPatch::new()
                .with_waveform(SynthWaveform::WhiteNoise)
                .with_gain(0.62)
                .with_adsr(adsr_exp_oneshot(
                    0.001,
                    if note == 42 { 0.045 } else { 0.065 },
                    0.0,
                    0.015,
                ))
                .with_filter(BiquadMode::HighPass, 6_500.0, 1.2),
            secondary: None,
            fixed_freq_hz: Some(8_000.0),
            is_oneshot_perc: true,
            choke_group: Some(1),
        },
        // Open Hi-Hat (46) — Choke group 1 対象
        46 => GmVoiceSpec {
            primary: SynthPatch::new()
                .with_waveform(SynthWaveform::WhiteNoise)
                .with_gain(0.62)
                .with_adsr(adsr_exp_oneshot(0.001, 0.42, 0.0, 0.08))
                .with_filter(BiquadMode::HighPass, 5_800.0, 1.1),
            secondary: None,
            fixed_freq_hz: Some(8_000.0),
            is_oneshot_perc: true,
            choke_group: Some(1),
        },
        // Toms (41, 43, 45, 47, 48, 50)
        41 | 43 | 45 | 47 | 48 | 50 => {
            let hz = match note {
                41 => 82.0,
                43 => 98.0,
                45 => 118.0,
                47 => 142.0,
                48 => 168.0,
                _ => 204.0,
            };
            GmVoiceSpec {
                primary: SynthPatch::new()
                    .with_waveform(SynthWaveform::Sine)
                    .with_base_freq_hz(hz)
                    .with_gain(0.84)
                    .with_adsr(adsr_exp_oneshot(0.002, 0.24, 0.0, 0.05))
                    .with_pitch_envelope(
                        PitchEnvelopeConfig::new()
                            .with_start_semitones(10.0)
                            .with_end_semitones(-2.0)
                            .with_sweep_secs(0.09),
                    ),
                secondary: None,
                fixed_freq_hz: Some(hz),
                is_oneshot_perc: true,
                choke_group: None,
            }
        }
        // Crash / Splash / Ride Cymbals
        49 | 51 | 52 | 55 | 57 | 59 => GmVoiceSpec {
            primary: SynthPatch::new()
                .with_waveform(SynthWaveform::WhiteNoise)
                .with_gain(0.55)
                .with_adsr(adsr_exp_oneshot(
                    0.002,
                    if note == 51 || note == 59 { 0.45 } else { 0.85 },
                    0.0,
                    0.15,
                ))
                .with_filter(BiquadMode::HighPass, 4_200.0, 0.8),
            secondary: None,
            fixed_freq_hz: Some(6_000.0),
            is_oneshot_perc: true,
            choke_group: None,
        },
        // Cowbell (56)
        56 => GmVoiceSpec {
            primary: SynthPatch::new()
                .with_waveform(SynthWaveform::VariablePulse)
                .with_pulse_duty(0.5)
                .with_base_freq_hz(540.0)
                .with_gain(0.50)
                .with_adsr(adsr_exp_oneshot(0.001, 0.16, 0.0, 0.03))
                .with_filter_config(BiquadConfig::band_pass(720.0, 2.2)),
            secondary: Some((
                SynthPatch::new()
                    .with_waveform(SynthWaveform::VariablePulse)
                    .with_pulse_duty(0.5)
                    .with_base_freq_hz(800.0)
                    .with_gain(0.50)
                    .with_adsr(adsr_exp_oneshot(0.001, 0.14, 0.0, 0.03)),
                0.5,
                6.8,
            )),
            fixed_freq_hz: Some(540.0),
            is_oneshot_perc: true,
            choke_group: None,
        },
        // その他／範囲外ドラムの安全なフォールバック打楽器音
        other => {
            let hz = 180.0 + ((other % 24) as f32) * 35.0;
            GmVoiceSpec {
                primary: SynthPatch::new()
                    .with_waveform(SynthWaveform::PinkNoise)
                    .with_gain(0.55)
                    .with_adsr(adsr_exp_oneshot(0.001, 0.11, 0.0, 0.02))
                    .with_filter(BiquadMode::BandPass, hz * 2.5, 1.5),
                secondary: Some((
                    SynthPatch::new()
                        .with_waveform(SynthWaveform::Triangle)
                        .with_base_freq_hz(hz)
                        .with_gain(0.42)
                        .with_adsr(adsr_exp_oneshot(0.001, 0.07, 0.0, 0.02)),
                    0.45,
                    0.0,
                )),
                fixed_freq_hz: Some(hz),
                is_oneshot_perc: true,
                choke_group: None,
            }
        }
    }
}

/// `ChiptuneNes`（2A03 ファミコン風）モード向けのプログラム音色割り当てです。
pub fn chip_program_spec(program: u8) -> ChipVoiceSpec {
    let p = program & 0x7F;
    // ベース帯域プログラムは 32 段階段三角波
    if (32..=39).contains(&p) || p == 43 || p == 58 {
        return ChipVoiceSpec::Triangle {
            env: ChipEnvelope::constant(0.85),
            fixed_hz: None,
        };
    }
    let family = p / 8;
    let duty = match family {
        0 | 3 | 7 => PulseDuty::Duty25,
        1 | 6 | 10 => PulseDuty::Duty12_5,
        _ => PulseDuty::Duty50,
    };
    let env = match family {
        0 | 1 | 3 => ChipEnvelope::decay_to_sustain(0.75, 0.25, 0.28),
        _ => ChipEnvelope::constant(0.65),
    };
    ChipVoiceSpec::Pulse {
        duty,
        env,
        sweep: None,
        fixed_hz: None,
    }
}

/// `ChiptuneNes`（2A03 ファミコン風）モード向けの Channel 10 ドラム割り当てです。
pub fn chip_drum_spec(note: u8) -> ChipVoiceSpec {
    match note {
        35 | 36 => ChipVoiceSpec::Triangle {
            env: ChipEnvelope::decay(0.95, 0.14, false),
            fixed_hz: Some(92.0),
        },
        41 | 43 | 45 | 47 | 48 | 50 => ChipVoiceSpec::Pulse {
            duty: PulseDuty::Duty50,
            env: ChipEnvelope::decay(0.75, 0.14, false),
            sweep: Some(PitchSweep::down(4.5)),
            fixed_hz: Some(190.0),
        },
        42 | 44 => ChipVoiceSpec::Noise {
            mode: NoiseMode::Short,
            preset_index: 2,
            env: ChipEnvelope::decay(0.60, 0.055, false),
            choke_group: Some(1),
        },
        46 => ChipVoiceSpec::Noise {
            mode: NoiseMode::Short,
            preset_index: 3,
            env: ChipEnvelope::decay(0.60, 0.36, false),
            choke_group: Some(1),
        },
        38 | 40 => ChipVoiceSpec::Noise {
            mode: NoiseMode::Long,
            preset_index: 5,
            env: ChipEnvelope::decay(0.85, 0.16, false),
            choke_group: None,
        },
        _ => ChipVoiceSpec::Noise {
            mode: NoiseMode::Long,
            preset_index: 4,
            env: ChipEnvelope::decay(0.62, 0.12, false),
            choke_group: None,
        },
    }
}
