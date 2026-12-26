use dotrs::System::MathF;

use crate::adsr::AdsrConfig;
use crate::biquad::{BiquadConfig, BiquadMode};
use crate::envelope::WaveformQuality;
use crate::error::clamp_gain_f32;
use crate::lfo::{LfoConfig, PitchEnvelopeConfig};
use crate::oscillator::SynthWaveform;

const DEFAULT_BASE_FREQ_HZ: f32 = 440.0f32;
const DEFAULT_NOISE_SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const MIN_PATCH_FREQ_HZ: f32 = 1.0f32;
const MAX_PATCH_FREQ_HZ: f32 = 24_000.0f32;
const MIN_DUTY: f32 = 0.01f32;
const MAX_DUTY: f32 = 0.99f32;
const MAX_PWM_DEPTH: f32 = 0.48f32;
const MAX_VIBRATO_DEPTH: f32 = 24.0f32;
const MAX_FILTER_OFFSET_SEMITONES: f32 = 96.0f32;

const fn sanitize_freq(hz: f32) -> f32 {
    if !hz.is_finite() || hz <= 0.0f32 {
        DEFAULT_BASE_FREQ_HZ
    } else if hz < MIN_PATCH_FREQ_HZ {
        MIN_PATCH_FREQ_HZ
    } else if hz > MAX_PATCH_FREQ_HZ {
        MAX_PATCH_FREQ_HZ
    } else {
        hz
    }
}

const fn sanitize_duty(duty: f32) -> f32 {
    if !duty.is_finite() {
        0.5f32
    } else if duty < MIN_DUTY {
        MIN_DUTY
    } else if duty > MAX_DUTY {
        MAX_DUTY
    } else {
        duty
    }
}

const fn sanitize_non_neg(v: f32) -> f32 {
    if !v.is_finite() || v <= 0.0f32 {
        f32::from_bits(0)
    } else {
        v
    }
}

fn clamp_abs_limit(v: f32, limit: f32) -> f32 {
    if !v.is_finite() {
        f32::from_bits(0)
    } else {
        MathF::clamp(v, -limit, limit)
    }
}

/// ビブラート・トレモロ・PWM の LFO 変調設定です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModulationConfig {
    vibrato_lfo: LfoConfig,
    vibrato_depth_semitones: f32,
    tremolo_lfo: LfoConfig,
    tremolo_depth: f32,
    pwm_lfo: LfoConfig,
    pwm_depth: f32,
}

impl Default for ModulationConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl ModulationConfig {
    /// すべての変調深さが `0.0` の既定設定を構築します。
    pub const fn new() -> Self {
        Self {
            vibrato_lfo: LfoConfig::new(),
            vibrato_depth_semitones: f32::from_bits(0),
            tremolo_lfo: LfoConfig::new(),
            tremolo_depth: f32::from_bits(0),
            pwm_lfo: LfoConfig::new(),
            pwm_depth: f32::from_bits(0),
        }
    }

    /// ビブラート LFO と深さ（半音）を設定します。
    pub fn with_vibrato(mut self, lfo: LfoConfig, depth_semitones: f32) -> Self {
        self.vibrato_lfo = lfo;
        self.vibrato_depth_semitones =
            MathF::clamp(sanitize_non_neg(depth_semitones), 0.0f32, MAX_VIBRATO_DEPTH);
        self
    }

    /// トレモロ LFO と深さ（`[0.0, 1.0]`）を設定します。
    pub const fn with_tremolo(mut self, lfo: LfoConfig, depth: f32) -> Self {
        self.tremolo_lfo = lfo;
        self.tremolo_depth = clamp_gain_f32(depth);
        self
    }

    /// PWM LFO と深さ（`[0.0, 0.48]`）を設定します。
    pub fn with_pwm(mut self, lfo: LfoConfig, depth: f32) -> Self {
        self.pwm_lfo = lfo;
        self.pwm_depth = MathF::clamp(sanitize_non_neg(depth), 0.0f32, MAX_PWM_DEPTH);
        self
    }

    /// ビブラート LFO 設定を返します。
    pub const fn vibrato_lfo(&self) -> LfoConfig {
        self.vibrato_lfo
    }

    /// ビブラート深さ（半音）を返します。
    pub const fn vibrato_depth_semitones(&self) -> f32 {
        self.vibrato_depth_semitones
    }

    /// トレモロ LFO 設定を返します。
    pub const fn tremolo_lfo(&self) -> LfoConfig {
        self.tremolo_lfo
    }

    /// トレモロ深さ（`[0.0, 1.0]`）を返します。
    pub const fn tremolo_depth(&self) -> f32 {
        self.tremolo_depth
    }

    /// PWM LFO 設定を返します。
    pub const fn pwm_lfo(&self) -> LfoConfig {
        self.pwm_lfo
    }

    /// PWM 深さ（`[0.0, 0.48]`）を返します。
    pub const fn pwm_depth(&self) -> f32 {
        self.pwm_depth
    }
}

/// Biquad フィルタカットオフの時間スイープおよび LFO 変調設定です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterSweepConfig {
    start_offset_semitones: f32,
    end_offset_semitones: f32,
    sweep_secs: f32,
    filter_lfo: LfoConfig,
    lfo_depth_semitones: f32,
}

impl Default for FilterSweepConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl FilterSweepConfig {
    /// スイープ・LFO 変調なしの既定設定を構築します。
    pub const fn new() -> Self {
        Self {
            start_offset_semitones: f32::from_bits(0),
            end_offset_semitones: f32::from_bits(0),
            sweep_secs: f32::from_bits(0),
            filter_lfo: LfoConfig::new(),
            lfo_depth_semitones: f32::from_bits(0),
        }
    }

    /// 開始オフセット・終了オフセット（半音）とスイープ時間（秒）を設定します。
    pub fn with_sweep(mut self, start_semitones: f32, end_semitones: f32, sweep_secs: f32) -> Self {
        self.start_offset_semitones = clamp_abs_limit(start_semitones, MAX_FILTER_OFFSET_SEMITONES);
        self.end_offset_semitones = clamp_abs_limit(end_semitones, MAX_FILTER_OFFSET_SEMITONES);
        self.sweep_secs = sanitize_non_neg(sweep_secs);
        self
    }

    /// フィルタカットオフ変調用 LFO と深さ（半音）を設定します。
    pub fn with_lfo(mut self, lfo: LfoConfig, depth_semitones: f32) -> Self {
        self.filter_lfo = lfo;
        self.lfo_depth_semitones = MathF::clamp(
            sanitize_non_neg(depth_semitones),
            0.0f32,
            MAX_FILTER_OFFSET_SEMITONES,
        );
        self
    }

    /// スイープ開始オフセット（半音）を返します。
    pub const fn start_offset_semitones(&self) -> f32 {
        self.start_offset_semitones
    }

    /// スイープ終了オフセット（半音）を返します。
    pub const fn end_offset_semitones(&self) -> f32 {
        self.end_offset_semitones
    }

    /// スイープ時間（秒）を返します。
    pub const fn sweep_secs(&self) -> f32 {
        self.sweep_secs
    }

    /// フィルタ LFO 設定を返します。
    pub const fn filter_lfo(&self) -> LfoConfig {
        self.filter_lfo
    }

    /// フィルタ LFO 深さ（半音）を返します。
    pub const fn lfo_depth_semitones(&self) -> f32 {
        self.lfo_depth_semitones
    }

    /// 動的カットオフ更新が必要かどうかを返します。
    pub const fn is_dynamic(&self) -> bool {
        (self.sweep_secs > 0.0f32 && self.start_offset_semitones != self.end_offset_semitones)
            || self.lfo_depth_semitones > 0.0f32
    }
}

/// 汎用シンセボイスの全パラメータを保持する値型パッチ定義です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SynthPatch {
    waveform: SynthWaveform,
    pulse_duty: f32,
    quality: WaveformQuality,
    base_freq_hz: f32,
    gain: f32,
    adsr: AdsrConfig,
    pitch_envelope: PitchEnvelopeConfig,
    modulation: ModulationConfig,
    filter: BiquadConfig,
    filter_sweep: FilterSweepConfig,
    noise_seed: u64,
}

impl Default for SynthPatch {
    fn default() -> Self {
        Self::new()
    }
}

impl SynthPatch {
    /// 既定パッチ（`Sine` / 440 Hz / gain 0.7 / 既定 ADSR / フィルタ Bypass）を構築します。
    pub const fn new() -> Self {
        Self {
            waveform: SynthWaveform::Sine,
            pulse_duty: 0.5f32,
            quality: WaveformQuality::PolyBlep,
            base_freq_hz: DEFAULT_BASE_FREQ_HZ,
            gain: 0.7f32,
            adsr: AdsrConfig::new(),
            pitch_envelope: PitchEnvelopeConfig::new(),
            modulation: ModulationConfig::new(),
            filter: BiquadConfig::new(),
            filter_sweep: FilterSweepConfig::new(),
            noise_seed: DEFAULT_NOISE_SEED,
        }
    }

    /// オシレータ波形種別を設定します。
    pub const fn with_waveform(mut self, waveform: SynthWaveform) -> Self {
        self.waveform = waveform;
        self
    }

    /// パルス波デューティ比（`[0.01, 0.99]` クランプ）を設定します。
    pub const fn with_pulse_duty(mut self, duty: f32) -> Self {
        self.pulse_duty = sanitize_duty(duty);
        self
    }

    /// エイリアシング抑制品質モードを設定します。
    pub const fn with_quality(mut self, quality: WaveformQuality) -> Self {
        self.quality = quality;
        self
    }

    /// ワンショット発音時の基準周波数（Hz）を設定します。
    pub const fn with_base_freq_hz(mut self, freq_hz: f32) -> Self {
        self.base_freq_hz = sanitize_freq(freq_hz);
        self
    }

    /// パッチ音量ゲイン（`[0.0, 1.0]` クランプ）を設定します。
    pub const fn with_gain(mut self, gain: f32) -> Self {
        self.gain = clamp_gain_f32(gain);
        self
    }

    /// ADSR エンベロープ設定を更新します。
    pub const fn with_adsr(mut self, adsr: AdsrConfig) -> Self {
        self.adsr = adsr;
        self
    }

    /// ピッチエンベロープ設定を更新します。
    pub const fn with_pitch_envelope(mut self, pitch_envelope: PitchEnvelopeConfig) -> Self {
        self.pitch_envelope = pitch_envelope;
        self
    }

    /// 変調設定一式を更新します。
    pub const fn with_modulation(mut self, modulation: ModulationConfig) -> Self {
        self.modulation = modulation;
        self
    }

    /// ビブラート（レート Hz・深さ半音）を簡潔に設定します。
    pub fn with_vibrato(mut self, rate_hz: f32, depth_semitones: f32) -> Self {
        let lfo = self.modulation.vibrato_lfo().with_rate_hz(rate_hz);
        self.modulation = self.modulation.with_vibrato(lfo, depth_semitones);
        self
    }

    /// トレモロ（レート Hz・深さ `[0.0, 1.0]`）を簡潔に設定します。
    pub const fn with_tremolo(mut self, rate_hz: f32, depth: f32) -> Self {
        let lfo = self.modulation.tremolo_lfo().with_rate_hz(rate_hz);
        self.modulation = self.modulation.with_tremolo(lfo, depth);
        self
    }

    /// PWM（レート Hz・深さ `[0.0, 0.48]`）を簡潔に設定します。
    pub fn with_pwm(mut self, rate_hz: f32, depth: f32) -> Self {
        let lfo = self.modulation.pwm_lfo().with_rate_hz(rate_hz);
        self.modulation = self.modulation.with_pwm(lfo, depth);
        self
    }

    /// Biquad フィルタ（モード・カットオフ Hz・Q 値）を設定します。
    pub fn with_filter(mut self, mode: BiquadMode, cutoff_hz: f32, q: f32) -> Self {
        self.filter = BiquadConfig::new()
            .with_mode(mode)
            .with_cutoff_hz(cutoff_hz)
            .with_q(q);
        self
    }

    /// Biquad フィルタ設定構造体で更新します。
    pub const fn with_filter_config(mut self, filter: BiquadConfig) -> Self {
        self.filter = filter;
        self
    }

    /// フィルタスイープ／フィルタ LFO 設定を更新します。
    pub const fn with_filter_sweep(mut self, filter_sweep: FilterSweepConfig) -> Self {
        self.filter_sweep = filter_sweep;
        self
    }

    /// ノイズオシレータの決定論シード値を設定します。
    pub const fn with_noise_seed(mut self, seed: u64) -> Self {
        self.noise_seed = seed;
        self
    }

    /// オシレータ波形種別を返します。
    pub const fn waveform(&self) -> SynthWaveform {
        self.waveform
    }

    /// パルス波デューティ比を返します。
    pub const fn pulse_duty(&self) -> f32 {
        self.pulse_duty
    }

    /// エイリアシング抑制品質モードを返します。
    pub const fn quality(&self) -> WaveformQuality {
        self.quality
    }

    /// 基準周波数（Hz）を返します。
    pub const fn base_freq_hz(&self) -> f32 {
        self.base_freq_hz
    }

    /// パッチ音量ゲインを返します。
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// ADSR エンベロープ設定を返します。
    pub const fn adsr(&self) -> AdsrConfig {
        self.adsr
    }

    /// ピッチエンベロープ設定を返します。
    pub const fn pitch_envelope(&self) -> PitchEnvelopeConfig {
        self.pitch_envelope
    }

    /// 変調設定を返します。
    pub const fn modulation(&self) -> ModulationConfig {
        self.modulation
    }

    /// Biquad フィルタ設定を返します。
    pub const fn filter(&self) -> BiquadConfig {
        self.filter
    }

    /// フィルタスイープ設定を返します。
    pub const fn filter_sweep(&self) -> FilterSweepConfig {
        self.filter_sweep
    }

    /// ノイズシード値を返します。
    pub const fn noise_seed(&self) -> u64 {
        self.noise_seed
    }
}
