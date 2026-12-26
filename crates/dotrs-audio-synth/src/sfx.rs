use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::adsr::{AdsrConfig, EnvelopeCurve};
use crate::biquad::BiquadMode;
use crate::error::{SynthError, SynthErrorKind, sanitize_unit_f32, validate_synth_sample_rate};
use crate::lfo::{LfoConfig, LfoWaveform, PitchEnvelopeConfig};
use crate::oscillator::{SplitMix64, SynthWaveform};
use crate::patch::{FilterSweepConfig, SynthPatch};
use crate::voice::SynthVoice;

const MIN_SFX_DURATION_SECS: f32 = 0.01f32;
const MAX_SFX_DURATION_SECS: f32 = 10.0f32;
const MIN_SFX_FREQ_HZ: f32 = 20.0f32;
const MAX_SFX_FREQ_HZ: f32 = 16_000.0f32;
const LN2_INV_12: f32 = 12.0f32 / core::f32::consts::LN_2;

/// オフラインワンショット SE レンダリングの最大許容フレーム数です。
pub const MAX_SFX_RENDER_FRAMES: usize = 3_840_000;

/// あらゆるアプリ・UI から汎用利用できる 8 種の音響信号アルケタイプです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SfxArchetype {
    /// 短い単音クリック／ティック音です。
    Blip,
    /// 2 音ステップ上昇チャイム／ベル音です。
    Chime,
    /// 滑らかな上昇ピッチグライド音です。
    SweepUp,
    /// 滑らかな下降ピッチグライド音です。
    SweepDown,
    /// 高域から低域への高速ピッチ急降下ザップ音です。
    Laser,
    /// 低域パーカッシブ打撃音です。
    Impact,
    /// フィルタスイープ付きノイズバースト音です。
    NoiseBurst,
    /// LFO 変調ブザー／警告トーンです。
    Alert,
}

impl SfxArchetype {
    /// 全 8 種の音響信号アルケタイプ一覧です。
    pub const ALL: [Self; 8] = [
        Self::Blip,
        Self::Chime,
        Self::SweepUp,
        Self::SweepDown,
        Self::Laser,
        Self::Impact,
        Self::NoiseBurst,
        Self::Alert,
    ];
}

fn clamp_duration_secs(secs: f32) -> f32 {
    if !secs.is_finite() {
        return 0.15f32;
    }
    MathF::clamp(secs, MIN_SFX_DURATION_SECS, MAX_SFX_DURATION_SECS)
}

fn clamp_sfx_freq_hz(freq_hz: f32, fallback: f32) -> f32 {
    if !freq_hz.is_finite() || freq_hz <= 0.0f32 {
        return fallback;
    }
    MathF::clamp(freq_hz, MIN_SFX_FREQ_HZ, MAX_SFX_FREQ_HZ)
}

fn freq_ratio_to_semitones(from_hz: f32, to_hz: f32) -> f32 {
    let ratio = MathF::clamp(to_hz / from_hz, 1.0f32 / 256.0f32, 256.0f32);
    MathF::ln(ratio) * LN2_INV_12
}

fn split_oneshot_envelope(
    duration_secs: f32,
    attack_ratio: f32,
    decay_ratio: f32,
    sustain_level: f32,
    curve: EnvelopeCurve,
) -> AdsrConfig {
    let dur = clamp_duration_secs(duration_secs);
    let attack = MathF::clamp(dur * attack_ratio, 0.001f32, dur * 0.35f32);
    let decay = MathF::clamp(dur * decay_ratio, 0.002f32, dur * 0.45f32);
    let release = MathF::clamp(dur * 0.30f32, 0.003f32, dur * 0.50f32);
    let used = attack + decay + release;
    let hold = if dur > used { dur - used } else { 0.0f32 };
    AdsrConfig::new()
        .with_attack_secs(attack)
        .with_decay_secs(decay)
        .with_sustain_level(sustain_level)
        .with_release_secs(release)
        .with_sustain_hold_secs(Some(hold))
        .with_curve(curve)
}

/// 乱数を介さず引数から決定論的にワンショット SE パッチを構築するビルダです。
pub struct SfxPatchBuilder;

impl SfxPatchBuilder {
    /// 短い単音クリック／ティック音のパッチを構築します。
    pub fn blip(freq_hz: f32, duration_secs: f32) -> SynthPatch {
        let freq = clamp_sfx_freq_hz(freq_hz, 880.0f32);
        let adsr = split_oneshot_envelope(duration_secs, 0.05, 0.35, 0.35, EnvelopeCurve::Linear);
        SynthPatch::new()
            .with_waveform(SynthWaveform::VariablePulse)
            .with_pulse_duty(0.25f32)
            .with_base_freq_hz(freq)
            .with_gain(0.65f32)
            .with_adsr(adsr)
            .with_filter(
                BiquadMode::LowPass,
                MathF::min(freq * 4.5f32, 12_000.0f32),
                0.8f32,
            )
    }

    /// 2 音ステップ上昇チャイム／ベル音のパッチを構築します。
    pub fn chime(base_freq_hz: f32, interval_semitones: f32, duration_secs: f32) -> SynthPatch {
        let freq = clamp_sfx_freq_hz(base_freq_hz, 660.0f32);
        let dur = clamp_duration_secs(duration_secs);
        let interval = if interval_semitones.is_finite() {
            MathF::clamp(interval_semitones, -36.0f32, 36.0f32)
        } else {
            5.0f32
        };
        let adsr = split_oneshot_envelope(dur, 0.03, 0.25, 0.55, EnvelopeCurve::Exponential);
        let pitch_env = PitchEnvelopeConfig::new().with_step(Some(dur * 0.32f32), interval);
        SynthPatch::new()
            .with_waveform(SynthWaveform::Triangle)
            .with_base_freq_hz(freq)
            .with_gain(0.75f32)
            .with_adsr(adsr)
            .with_pitch_envelope(pitch_env)
            .with_filter(
                BiquadMode::LowPass,
                MathF::min(freq * 6.0f32, 14_000.0f32),
                0.9f32,
            )
    }

    /// 滑らかな上昇ピッチグライド音のパッチを構築します。
    pub fn sweep_up(start_freq_hz: f32, end_freq_hz: f32, duration_secs: f32) -> SynthPatch {
        let start = clamp_sfx_freq_hz(start_freq_hz, 260.0f32);
        let end = clamp_sfx_freq_hz(end_freq_hz, 1_040.0f32);
        let dur = clamp_duration_secs(duration_secs);
        let semis = freq_ratio_to_semitones(start, end);
        let adsr = split_oneshot_envelope(dur, 0.05, 0.20, 0.70, EnvelopeCurve::Linear);
        let pitch_env = PitchEnvelopeConfig::new()
            .with_start_semitones(0.0f32)
            .with_end_semitones(semis)
            .with_sweep_secs(dur * 0.85f32);
        SynthPatch::new()
            .with_waveform(SynthWaveform::Sine)
            .with_base_freq_hz(start)
            .with_gain(0.75f32)
            .with_adsr(adsr)
            .with_pitch_envelope(pitch_env)
            .with_vibrato(7.0f32, 0.15f32)
    }

    /// 滑らかな下降ピッチグライド音のパッチを構築します。
    pub fn sweep_down(start_freq_hz: f32, end_freq_hz: f32, duration_secs: f32) -> SynthPatch {
        let start = clamp_sfx_freq_hz(start_freq_hz, 1_040.0f32);
        let end = clamp_sfx_freq_hz(end_freq_hz, 220.0f32);
        let dur = clamp_duration_secs(duration_secs);
        let semis = freq_ratio_to_semitones(start, end);
        let adsr = split_oneshot_envelope(dur, 0.04, 0.25, 0.60, EnvelopeCurve::Exponential);
        let pitch_env = PitchEnvelopeConfig::new()
            .with_start_semitones(0.0f32)
            .with_end_semitones(semis)
            .with_sweep_secs(dur * 0.85f32);
        SynthPatch::new()
            .with_waveform(SynthWaveform::Saw)
            .with_base_freq_hz(start)
            .with_gain(0.70f32)
            .with_adsr(adsr)
            .with_pitch_envelope(pitch_env)
            .with_filter(
                BiquadMode::LowPass,
                MathF::min(start * 2.5f32, 10_000.0f32),
                1.1f32,
            )
    }

    /// 高域から低域への高速ピッチ急降下ザップ音のパッチを構築します。
    pub fn laser(start_freq_hz: f32, end_freq_hz: f32, duration_secs: f32) -> SynthPatch {
        let start = clamp_sfx_freq_hz(start_freq_hz, 1_800.0f32);
        let end = clamp_sfx_freq_hz(end_freq_hz, 180.0f32);
        let dur = clamp_duration_secs(duration_secs);
        let semis = freq_ratio_to_semitones(start, end);
        let adsr = split_oneshot_envelope(dur, 0.02, 0.40, 0.35, EnvelopeCurve::Exponential);
        let pitch_env = PitchEnvelopeConfig::new()
            .with_start_semitones(0.0f32)
            .with_end_semitones(semis)
            .with_sweep_secs(dur * 0.72f32);
        let flt_sweep = FilterSweepConfig::new().with_sweep(18.0f32, -24.0f32, dur * 0.80f32);
        SynthPatch::new()
            .with_waveform(SynthWaveform::Saw)
            .with_base_freq_hz(start)
            .with_gain(0.75f32)
            .with_adsr(adsr)
            .with_pitch_envelope(pitch_env)
            .with_filter(
                BiquadMode::BandPass,
                MathF::min(start * 1.2f32, 8_000.0f32),
                2.2f32,
            )
            .with_filter_sweep(flt_sweep)
    }

    /// 低域パーカッシブ打撃音のパッチを構築します。
    pub fn impact(punch_freq_hz: f32, cutoff_hz: f32, duration_secs: f32) -> SynthPatch {
        let punch = clamp_sfx_freq_hz(punch_freq_hz, 160.0f32);
        let cutoff = clamp_sfx_freq_hz(cutoff_hz, 700.0f32);
        let dur = clamp_duration_secs(duration_secs);
        let adsr = split_oneshot_envelope(dur, 0.01, 0.45, 0.20, EnvelopeCurve::Exponential);
        let pitch_env = PitchEnvelopeConfig::new()
            .with_start_semitones(18.0f32)
            .with_end_semitones(-14.0f32)
            .with_sweep_secs(dur * 0.55f32);
        let flt_sweep = FilterSweepConfig::new().with_sweep(12.0f32, -28.0f32, dur * 0.75f32);
        SynthPatch::new()
            .with_waveform(SynthWaveform::Triangle)
            .with_base_freq_hz(punch)
            .with_gain(0.85f32)
            .with_adsr(adsr)
            .with_pitch_envelope(pitch_env)
            .with_filter(BiquadMode::LowPass, cutoff, 1.4f32)
            .with_filter_sweep(flt_sweep)
    }

    /// フィルタスイープ付きノイズバースト音のパッチを構築します。
    pub fn noise_burst(
        use_pink_noise: bool,
        filter_mode: BiquadMode,
        start_cutoff_hz: f32,
        end_cutoff_hz: f32,
        duration_secs: f32,
    ) -> SynthPatch {
        let start_cut = clamp_sfx_freq_hz(start_cutoff_hz, 3_600.0f32);
        let end_cut = clamp_sfx_freq_hz(end_cutoff_hz, 400.0f32);
        let dur = clamp_duration_secs(duration_secs);
        let semis = freq_ratio_to_semitones(start_cut, end_cut);
        let waveform = if use_pink_noise {
            SynthWaveform::PinkNoise
        } else {
            SynthWaveform::WhiteNoise
        };
        let adsr = split_oneshot_envelope(dur, 0.02, 0.40, 0.30, EnvelopeCurve::Exponential);
        let flt_sweep = FilterSweepConfig::new().with_sweep(0.0f32, semis, dur * 0.90f32);
        SynthPatch::new()
            .with_waveform(waveform)
            .with_base_freq_hz(440.0f32)
            .with_gain(0.80f32)
            .with_adsr(adsr)
            .with_filter(filter_mode, start_cut, 1.2f32)
            .with_filter_sweep(flt_sweep)
            .with_noise_seed(0x5F37_59DF_2026_0006)
    }

    /// LFO 変調ブザー／警告トーンのパッチを構築します。
    pub fn alert(freq_hz: f32, mod_rate_hz: f32, duration_secs: f32) -> SynthPatch {
        let freq = clamp_sfx_freq_hz(freq_hz, 620.0f32);
        let rate = if mod_rate_hz.is_finite() && mod_rate_hz > 0.0f32 {
            MathF::clamp(mod_rate_hz, 1.0f32, 60.0f32)
        } else {
            16.0f32
        };
        let dur = clamp_duration_secs(duration_secs);
        let adsr = split_oneshot_envelope(dur, 0.03, 0.15, 0.78, EnvelopeCurve::Linear);
        let pitch_env = PitchEnvelopeConfig::new().with_step(Some(dur * 0.50f32), -3.0f32);
        let mut patch = SynthPatch::new()
            .with_waveform(SynthWaveform::VariablePulse)
            .with_pulse_duty(0.35f32)
            .with_base_freq_hz(freq)
            .with_gain(0.72f32)
            .with_adsr(adsr)
            .with_pitch_envelope(pitch_env)
            .with_filter(
                BiquadMode::LowPass,
                MathF::min(freq * 4.0f32, 9_000.0f32),
                1.0f32,
            );
        let mod_cfg = patch
            .modulation()
            .with_tremolo(
                LfoConfig::new()
                    .with_waveform(LfoWaveform::Square)
                    .with_rate_hz(rate),
                0.55f32,
            )
            .with_vibrato(
                LfoConfig::new()
                    .with_waveform(LfoWaveform::Sine)
                    .with_rate_hz(rate * 0.5f32),
                0.35f32,
            );
        patch = patch.with_modulation(mod_cfg);
        patch
    }
}

fn lerp_range(rng: &mut SplitMix64, min: f32, max: f32) -> f32 {
    min + (max - min) * rng.next_unit_f32()
}

fn mutate_scale(rng: &mut SplitMix64, amount: f32, spread: f32) -> f32 {
    1.0f32 + rng.next_bipolar_f32() * amount * spread
}

/// 決定論的シードに基づく汎用パラメトリック SE 生成・変異器です。
pub struct SfxGenerator;

impl SfxGenerator {
    /// 指定アルケタイプと 64-bit シードから 3 環境同一の `SynthPatch` を生成します。
    pub fn generate(archetype: SfxArchetype, seed: u64) -> SynthPatch {
        let mut rng = SplitMix64::new(seed ^ 0xA5A5_5A5A_1234_5678);
        let mut patch = match archetype {
            SfxArchetype::Blip => {
                let freq = lerp_range(&mut rng, 480.0f32, 1_900.0f32);
                let dur = lerp_range(&mut rng, 0.04f32, 0.14f32);
                let duty = lerp_range(&mut rng, 0.15f32, 0.65f32);
                let wf = match rng.next_u64() % 3 {
                    0 => SynthWaveform::Sine,
                    1 => SynthWaveform::Triangle,
                    _ => SynthWaveform::VariablePulse,
                };
                SfxPatchBuilder::blip(freq, dur)
                    .with_waveform(wf)
                    .with_pulse_duty(duty)
            }
            SfxArchetype::Chime => {
                let freq = lerp_range(&mut rng, 440.0f32, 1_320.0f32);
                let interval = lerp_range(&mut rng, 3.0f32, 12.0f32);
                let dur = lerp_range(&mut rng, 0.14f32, 0.42f32);
                SfxPatchBuilder::chime(freq, interval, dur)
            }
            SfxArchetype::SweepUp => {
                let start = lerp_range(&mut rng, 180.0f32, 520.0f32);
                let ratio = lerp_range(&mut rng, 1.8f32, 4.2f32);
                let dur = lerp_range(&mut rng, 0.12f32, 0.40f32);
                SfxPatchBuilder::sweep_up(start, start * ratio, dur)
            }
            SfxArchetype::SweepDown => {
                let end = lerp_range(&mut rng, 140.0f32, 420.0f32);
                let ratio = lerp_range(&mut rng, 1.8f32, 4.2f32);
                let dur = lerp_range(&mut rng, 0.12f32, 0.40f32);
                SfxPatchBuilder::sweep_down(end * ratio, end, dur)
            }
            SfxArchetype::Laser => {
                let start = lerp_range(&mut rng, 1_100.0f32, 2_800.0f32);
                let end = lerp_range(&mut rng, 100.0f32, 340.0f32);
                let dur = lerp_range(&mut rng, 0.08f32, 0.28f32);
                SfxPatchBuilder::laser(start, end, dur)
            }
            SfxArchetype::Impact => {
                let punch = lerp_range(&mut rng, 70.0f32, 220.0f32);
                let cut = lerp_range(&mut rng, 350.0f32, 1_500.0f32);
                let dur = lerp_range(&mut rng, 0.10f32, 0.36f32);
                SfxPatchBuilder::impact(punch, cut, dur)
            }
            SfxArchetype::NoiseBurst => {
                let use_pink = (rng.next_u64() & 1) != 0;
                let mode = if (rng.next_u64() & 1) != 0 {
                    BiquadMode::LowPass
                } else {
                    BiquadMode::BandPass
                };
                let start_cut = lerp_range(&mut rng, 1_800.0f32, 6_500.0f32);
                let end_cut = lerp_range(&mut rng, 200.0f32, 1_100.0f32);
                let dur = lerp_range(&mut rng, 0.08f32, 0.38f32);
                SfxPatchBuilder::noise_burst(use_pink, mode, start_cut, end_cut, dur)
            }
            SfxArchetype::Alert => {
                let freq = lerp_range(&mut rng, 360.0f32, 980.0f32);
                let mod_rate = lerp_range(&mut rng, 8.0f32, 28.0f32);
                let dur = lerp_range(&mut rng, 0.16f32, 0.45f32);
                SfxPatchBuilder::alert(freq, mod_rate, dur)
            }
        };
        patch = patch.with_noise_seed(rng.next_u64() | 1);
        patch
    }

    /// 既存パッチの主要パラメータを `amount`（`[0.0, 1.0]` クランプ）に応じて決定論的に微少変異させます。
    pub fn mutate(base: &SynthPatch, seed: u64, amount: f32) -> SynthPatch {
        let amt = if amount.is_finite() {
            MathF::clamp(amount, 0.0f32, 1.0f32)
        } else {
            f32::from_bits(0)
        };
        if amt == 0.0f32 {
            return *base;
        }
        let mut rng = SplitMix64::new(seed ^ 0xC6BC_2796_92B5_CC83);
        let freq = clamp_sfx_freq_hz(
            base.base_freq_hz() * mutate_scale(&mut rng, amt, 0.35),
            440.0,
        );
        let duty = MathF::clamp(
            base.pulse_duty() + rng.next_bipolar_f32() * amt * 0.25f32,
            0.05f32,
            0.95f32,
        );
        let gain = MathF::clamp(base.gain() * mutate_scale(&mut rng, amt, 0.20), 0.10, 1.0);
        let adsr = base.adsr();
        let new_adsr = adsr
            .with_attack_secs(MathF::max(
                0.001f32,
                adsr.attack_secs() * mutate_scale(&mut rng, amt, 0.40),
            ))
            .with_decay_secs(MathF::max(
                0.002f32,
                adsr.decay_secs() * mutate_scale(&mut rng, amt, 0.40),
            ))
            .with_release_secs(MathF::max(
                0.003f32,
                adsr.release_secs() * mutate_scale(&mut rng, amt, 0.40),
            ))
            .with_sustain_hold_secs(
                adsr.sustain_hold_secs()
                    .map(|h| MathF::max(0.0f32, h * mutate_scale(&mut rng, amt, 0.35))),
            );
        let flt = base.filter();
        let new_flt = flt
            .with_cutoff_hz(flt.cutoff_hz() * mutate_scale(&mut rng, amt, 0.40))
            .with_q(MathF::clamp(
                flt.q() * mutate_scale(&mut rng, amt, 0.30),
                0.1f32,
                12.0f32,
            ));
        let mut out = *base;
        out = out
            .with_base_freq_hz(freq)
            .with_pulse_duty(duty)
            .with_gain(gain)
            .with_adsr(new_adsr)
            .with_filter_config(new_flt)
            .with_noise_seed(rng.next_u64() | 1);
        out
    }
}

/// ワンショット SE パッチをモノラル `f32` PCM へ安全にオフライン描画します。
pub fn render_sfx_mono(
    patch: &SynthPatch,
    sample_rate: u32,
    max_frames: usize,
) -> Result<Vec<f32>, SynthError> {
    validate_synth_sample_rate(sample_rate)?;
    if max_frames == 0 {
        return Ok(Vec::new());
    }
    if max_frames > MAX_SFX_RENDER_FRAMES {
        return Err(SynthError::from_kind(SynthErrorKind::DataTooLarge));
    }

    let mut voice = SynthVoice::new(sample_rate);
    let mut safe_patch = *patch;
    // sustain_hold_secs が None のパッチでも上限フレーム手前で自動ゲートオフさせる
    let force_release_at = if safe_patch.adsr().sustain_hold_secs().is_none() {
        Some(max_frames.saturating_mul(3) / 4)
    } else {
        None
    };
    safe_patch = safe_patch.with_noise_seed(patch.noise_seed());
    voice.trigger_oneshot(&safe_patch);

    let mut out = Vec::new();
    let reserve_hint = max_frames.min(sample_rate as usize);
    out.reserve(reserve_hint);

    let mut released = false;
    for frame in 0..max_frames {
        if !released
            && let Some(trigger_at) = force_release_at
            && frame >= trigger_at
        {
            voice.note_off();
            released = true;
        }
        let s = voice.next_sample();
        out.push(s);
        if !voice.is_active() {
            break;
        }
    }

    // 上限フレーム到達時に非ゼロ残留している場合は末尾で滑らかに +0.0 へフェードアウトする
    if voice.is_active() && !out.is_empty() {
        let fade_len = out.len().min(64);
        let start_idx = out.len().saturating_sub(fade_len);
        if let Some(tail) = out.get_mut(start_idx..) {
            let denom = fade_len as f32;
            for (i, dst) in tail.iter_mut().enumerate() {
                let remain = fade_len.saturating_sub(i.saturating_add(1)) as f32;
                let gain = remain / denom;
                *dst = sanitize_unit_f32(*dst * gain);
            }
        }
    }

    Ok(out)
}

/// ワンショット SE パッチをインターリーブ `f32` PCM（1ch / 2ch）へ安全に描画します。
pub fn render_sfx_interleaved(
    patch: &SynthPatch,
    sample_rate: u32,
    channels: u16,
    max_frames: usize,
) -> Result<Vec<f32>, SynthError> {
    if channels != 1 && channels != 2 {
        return Err(SynthError::from_kind(SynthErrorKind::InvalidChannelCount));
    }
    let mono = render_sfx_mono(patch, sample_rate, max_frames)?;
    if channels == 1 {
        return Ok(mono);
    }
    let sample_len = mono
        .len()
        .checked_mul(2)
        .ok_or_else(|| SynthError::from_kind(SynthErrorKind::DataTooLarge))?;
    let mut stereo = Vec::with_capacity(sample_len);
    for &s in &mono {
        stereo.push(s);
        stereo.push(s);
    }
    Ok(stereo)
}
