use dotrs::System::MathF;

use crate::error::{SynthError, SynthErrorKind, clamp_gain_f32};

/// 波形生成品質モードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaveformQuality {
    /// 実機そのままの量子化ステップ生波形（矩形波 8 ステップ、三角波 4-bit 32 ステップ）。
    RawSteps,
    /// 高域折り返し雑音を抑えたバンド制限モード（2 次 PolyBLEP / 連続バンド制限三角波）。
    PolyBlep,
}

impl Default for WaveformQuality {
    fn default() -> Self {
        Self::RawSteps
    }
}

impl WaveformQuality {
    /// 汎用オシレータ向けの補正なし生波形指定（`WaveformQuality::RawSteps` と同一値）です。
    #[allow(non_upper_case_globals)]
    pub const Raw: Self = Self::RawSteps;
}

/// ノートの自動発音ゲート長です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GateLength {
    /// `note_off()` が呼ばれるまで持続します。
    Infinite,
    /// 指定秒数の経過で自動的にノートオフします。
    Seconds(f32),
    /// 指定サンプルフレーム数の経過で自動的にノートオフします。
    Frames(u64),
}

impl GateLength {
    /// 指定サンプルレートでの残りフレーム数（`None` は無制限）へ変換します。
    pub(crate) fn to_frames(self, sample_rate: u32) -> Result<Option<u64>, SynthError> {
        match self {
            Self::Infinite => Ok(None),
            Self::Frames(frames) => Ok(Some(frames)),
            Self::Seconds(secs) => {
                if !secs.is_finite() || secs < 0.0f32 {
                    return Err(SynthError::new(
                        SynthErrorKind::InvalidParameter,
                        "ゲート秒数は 0 以上の有限値で指定してください",
                    ));
                }
                let scaled = MathF::round(secs * (sample_rate as f32));
                if !scaled.is_finite() || scaled <= 0.0f32 {
                    return Ok(Some(0));
                }
                if scaled >= (u64::MAX as f32) {
                    return Ok(Some(u64::MAX));
                }
                Ok(Some(scaled as u64))
            }
        }
    }
}

/// ピッチスイープ方向です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SweepDirection {
    Up,
    Down,
}

/// 効果音生成向けのピッチスイープ設定です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PitchSweep {
    direction: SweepDirection,
    octaves_per_sec: f32,
    min_hz: f32,
    max_hz: f32,
    mute_at_limit: bool,
}

impl PitchSweep {
    /// 方向とスイープ速度（オクターブ / 秒）から構築します。
    pub const fn new(direction: SweepDirection, octaves_per_sec: f32) -> Self {
        let safe_rate = if octaves_per_sec.is_finite() && octaves_per_sec > 0.0f32 {
            octaves_per_sec
        } else {
            0.0f32
        };
        Self {
            direction,
            octaves_per_sec: safe_rate,
            min_hz: 16.0f32,
            max_hz: 20_000.0f32,
            mute_at_limit: true,
        }
    }

    /// 上昇スイープを構築します。
    pub const fn up(octaves_per_sec: f32) -> Self {
        Self::new(SweepDirection::Up, octaves_per_sec)
    }

    /// 下降スイープを構築します。
    pub const fn down(octaves_per_sec: f32) -> Self {
        Self::new(SweepDirection::Down, octaves_per_sec)
    }

    /// 下限周波数（Hz）を設定します。
    pub const fn with_min_hz(mut self, min_hz: f32) -> Self {
        if min_hz.is_finite() && min_hz >= 0.5f32 {
            self.min_hz = min_hz;
        }
        self
    }

    /// 上限周波数（Hz）を設定します。
    pub const fn with_max_hz(mut self, max_hz: f32) -> Self {
        if max_hz.is_finite() && max_hz >= 1.0f32 {
            self.max_hz = max_hz;
        }
        self
    }

    /// 下限・上限周波数を同時に設定します。
    pub const fn with_limits_hz(mut self, min_hz: f32, max_hz: f32) -> Self {
        if min_hz.is_finite() && max_hz.is_finite() && min_hz >= 0.5f32 && max_hz >= min_hz {
            self.min_hz = min_hz;
            self.max_hz = max_hz;
        }
        self
    }

    /// 境界到達時に自動ミュートするかどうかを設定します。
    pub const fn with_mute_at_limit(mut self, mute_at_limit: bool) -> Self {
        self.mute_at_limit = mute_at_limit;
        self
    }

    /// スイープ方向を返します。
    pub const fn direction(&self) -> SweepDirection {
        self.direction
    }

    /// スイープ速度（オクターブ / 秒）を返します。
    pub const fn octaves_per_sec(&self) -> f32 {
        self.octaves_per_sec
    }

    /// 下限周波数（Hz）を返します。
    pub const fn min_hz(&self) -> f32 {
        self.min_hz
    }

    /// 上限周波数（Hz）を返します。
    pub const fn max_hz(&self) -> f32 {
        self.max_hz
    }

    /// 境界到達時に自動ミュートするかどうかを返します。
    pub const fn mute_at_limit(&self) -> bool {
        self.mute_at_limit
    }

    /// 1 サンプルあたりの周波数乗数と実効上限周波数を算出します。
    pub(crate) fn step_factor_and_max(&self, sample_rate: u32) -> (f32, f32) {
        let signed = match self.direction {
            SweepDirection::Up => self.octaves_per_sec,
            SweepDirection::Down => -self.octaves_per_sec,
        };
        let factor = if signed == 0.0f32 {
            1.0f32
        } else {
            MathF::exp2(signed / (sample_rate as f32))
        };
        let nyquist_cap = (sample_rate as f32) * 0.495f32;
        let max_hz = MathF::min(self.max_hz, nyquist_cap);
        (factor, max_hz)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum EnvelopeMode {
    Constant,
    Decay { loop_decay: bool },
    DecayToSustain { sustain_volume: f32 },
}

/// ファミコン風エンベロープ設定です（整数フレーム駆動・4-bit 量子化対応）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChipEnvelope {
    initial_volume: f32,
    decay_time_secs: f32,
    mode: EnvelopeMode,
    quantize_4bit: bool,
}

impl Default for ChipEnvelope {
    fn default() -> Self {
        Self::constant(1.0f32)
    }
}

impl ChipEnvelope {
    /// 固定音量エンベロープを構築します（`[0.0, 1.0]` クランプ）。
    pub const fn constant(volume: f32) -> Self {
        Self {
            initial_volume: clamp_gain_f32(volume),
            decay_time_secs: 0.0f32,
            mode: EnvelopeMode::Constant,
            quantize_4bit: false,
        }
    }

    /// ゼロへ減衰するエンベロープを構築します（既定で 4-bit 16 段階量子化有効）。
    pub const fn decay(initial_volume: f32, decay_time_secs: f32, loop_decay: bool) -> Self {
        let safe_time = if decay_time_secs.is_finite() && decay_time_secs > 0.0f32 {
            decay_time_secs
        } else {
            0.0f32
        };
        Self {
            initial_volume: clamp_gain_f32(initial_volume),
            decay_time_secs: safe_time,
            mode: EnvelopeMode::Decay { loop_decay },
            quantize_4bit: true,
        }
    }

    /// 初期音量からサステイン音量へ減衰するエンベロープを構築します。
    pub const fn decay_to_sustain(
        initial_volume: f32,
        sustain_volume: f32,
        decay_time_secs: f32,
    ) -> Self {
        let safe_time = if decay_time_secs.is_finite() && decay_time_secs > 0.0f32 {
            decay_time_secs
        } else {
            0.0f32
        };
        Self {
            initial_volume: clamp_gain_f32(initial_volume),
            decay_time_secs: safe_time,
            mode: EnvelopeMode::DecayToSustain {
                sustain_volume: clamp_gain_f32(sustain_volume),
            },
            quantize_4bit: true,
        }
    }

    /// 4-bit（16 段階）ステップ量子化の有効／無効を切り替えます。
    pub const fn with_quantize_4bit(mut self, enabled: bool) -> Self {
        self.quantize_4bit = enabled;
        self
    }

    /// 初期音量を返します。
    pub const fn initial_volume(&self) -> f32 {
        self.initial_volume
    }

    /// 減衰時間（秒）を返します。
    pub const fn decay_time_secs(&self) -> f32 {
        self.decay_time_secs
    }

    /// 4-bit 量子化が有効かどうかを返します。
    pub const fn quantize_4bit(&self) -> bool {
        self.quantize_4bit
    }
}

/// 整数フレームカウンタ駆動でドリフトゼロのエンベロープ実行器です。
#[derive(Clone, Copy, Debug)]
pub(crate) struct EnvelopeRunner {
    config: ChipEnvelope,
    elapsed_frames: u64,
    decay_frames: u64,
    finished: bool,
}

impl EnvelopeRunner {
    pub(crate) const fn new(config: ChipEnvelope) -> Self {
        Self {
            config,
            elapsed_frames: 0,
            decay_frames: 0,
            finished: false,
        }
    }

    pub(crate) fn set_config(&mut self, config: ChipEnvelope, sample_rate: u32) {
        self.config = config;
        self.decay_frames = calc_decay_frames(config.decay_time_secs, sample_rate);
    }

    pub(crate) const fn config(&self) -> ChipEnvelope {
        self.config
    }

    pub(crate) fn trigger(&mut self, sample_rate: u32) {
        self.elapsed_frames = 0;
        self.decay_frames = calc_decay_frames(self.config.decay_time_secs, sample_rate);
        self.finished = false;
    }

    pub(crate) fn reset(&mut self) {
        self.elapsed_frames = 0;
        self.finished = false;
    }

    pub(crate) const fn is_finished(&self) -> bool {
        self.finished
    }

    pub(crate) fn next_level(&mut self) -> f32 {
        let raw = match self.config.mode {
            EnvelopeMode::Constant => self.config.initial_volume,
            EnvelopeMode::Decay { loop_decay } => {
                if self.decay_frames == 0 {
                    if loop_decay {
                        self.config.initial_volume
                    } else {
                        self.finished = true;
                        f32::from_bits(0)
                    }
                } else if self.elapsed_frames >= self.decay_frames {
                    if loop_decay {
                        self.elapsed_frames = 0;
                        self.config.initial_volume
                    } else {
                        self.finished = true;
                        f32::from_bits(0)
                    }
                } else {
                    let progress = (self.elapsed_frames as f64) / (self.decay_frames as f64);
                    let remaining = (1.0 - progress) as f32;
                    self.elapsed_frames = self.elapsed_frames.saturating_add(1);
                    self.config.initial_volume * clamp_gain_f32(remaining)
                }
            }
            EnvelopeMode::DecayToSustain { sustain_volume } => {
                if self.decay_frames == 0 || self.elapsed_frames >= self.decay_frames {
                    sustain_volume
                } else {
                    let progress = (self.elapsed_frames as f64) / (self.decay_frames as f64);
                    let remaining = (1.0 - progress) as f32;
                    self.elapsed_frames = self.elapsed_frames.saturating_add(1);
                    sustain_volume + (self.config.initial_volume - sustain_volume) * remaining
                }
            }
        };

        let clamped = clamp_gain_f32(raw);
        if self.config.quantize_4bit {
            clamp_gain_f32(MathF::round(clamped * 15.0f32) * (1.0f32 / 15.0f32))
        } else {
            clamped
        }
    }
}

fn calc_decay_frames(decay_time_secs: f32, sample_rate: u32) -> u64 {
    if !decay_time_secs.is_finite() || decay_time_secs <= 0.0f32 {
        return 0;
    }
    let scaled = MathF::round(decay_time_secs * (sample_rate as f32));
    if !scaled.is_finite() || scaled <= 0.0f32 {
        return 0;
    }
    if scaled >= (u64::MAX as f32) {
        u64::MAX
    } else {
        scaled as u64
    }
}
