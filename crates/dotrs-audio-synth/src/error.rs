use core::fmt;

pub(crate) const MIN_SYNTH_SAMPLE_RATE: u32 = 8_000;
pub(crate) const MAX_SYNTH_SAMPLE_RATE: u32 = 384_000;
pub(crate) const MAX_VOICE_FREQ_HZ: f32 = 192_000.0;
pub(crate) const NTSC_CPU_HZ: f32 = 1_789_773.0;

/// シンセサイザ処理のエラー種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SynthErrorKind {
    BufferAlignment,
    DataTooLarge,
    InvalidChannelCount,
    InvalidFrequency,
    InvalidNote,
    InvalidParameter,
    InvalidSampleRate,
}

impl SynthErrorKind {
    /// エラー種別の既定の日本語メッセージを返します。
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::BufferAlignment => "出力バッファ長がチャンネル数の倍数ではありません",
            Self::DataTooLarge => "サンプルデータが許可上限サイズを超過しました",
            Self::InvalidChannelCount => "チャンネル数は 1 または 2 のみ指定できます",
            Self::InvalidFrequency => "周波数の指定値が不正です",
            Self::InvalidNote => "音階ノート指定が有効範囲外です",
            Self::InvalidParameter => "パラメータの指定値が不正です",
            Self::InvalidSampleRate => {
                "サンプルレートは 8,000〜384,000 Hz の範囲で指定してください"
            }
        }
    }
}

impl fmt::Display for SynthErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.default_message())
    }
}

/// シンセサイザ処理が返すエラー値です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SynthError {
    kind: SynthErrorKind,
    message: &'static str,
}

impl SynthError {
    /// 種別と詳細メッセージからエラー値を構築します。
    pub const fn new(kind: SynthErrorKind, message: &'static str) -> Self {
        Self { kind, message }
    }

    /// 種別に対応する既定メッセージでエラー値を構築します。
    pub const fn from_kind(kind: SynthErrorKind) -> Self {
        Self {
            kind,
            message: kind.default_message(),
        }
    }

    /// エラー種別を返します。
    pub const fn kind(&self) -> SynthErrorKind {
        self.kind
    }

    /// エラーメッセージを返します。
    pub const fn message(&self) -> &'static str {
        self.message
    }
}

impl fmt::Display for SynthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

/// シンセ用のサンプルレート（8,000〜384,000 Hz）を検証します。
pub(crate) const fn validate_synth_sample_rate(sample_rate: u32) -> Result<(), SynthError> {
    if sample_rate < MIN_SYNTH_SAMPLE_RATE || sample_rate > MAX_SYNTH_SAMPLE_RATE {
        return Err(SynthError::from_kind(SynthErrorKind::InvalidSampleRate));
    }
    Ok(())
}

/// 音程系ボイスの発音周波数を検証します。
pub(crate) const fn validate_voice_freq_hz(freq_hz: f32) -> Result<f32, SynthError> {
    if !freq_hz.is_finite() || freq_hz < 0.5f32 || freq_hz > MAX_VOICE_FREQ_HZ {
        return Err(SynthError::from_kind(SynthErrorKind::InvalidFrequency));
    }
    Ok(freq_hz)
}

/// 単位区間 `[-1.0, 1.0]` へのサニタイズ（`NaN`/`Inf`/`-0.0` 無音化）を行います。
pub(crate) const fn sanitize_unit_f32(sample: f32) -> f32 {
    if !sample.is_finite() || sample == 0.0 {
        return f32::from_bits(0);
    }
    if sample > 1.0 {
        1.0
    } else if sample < -1.0 {
        -1.0
    } else {
        sample
    }
}

/// `[0.0, 1.0]` へのクランプ（`NaN`/`Inf` は `0.0`）を行います。
pub(crate) const fn clamp_gain_f32(value: f32) -> f32 {
    if !value.is_finite() || value <= 0.0 {
        return f32::from_bits(0);
    }
    if value >= 1.0 { 1.0 } else { value }
}

/// 周波数とサンプルレートから 32-bit 固定小数点位相増分を算出します。
pub(crate) fn calc_phase_step_u32(freq_hz: f32, sample_rate: u32) -> u32 {
    let ratio = (freq_hz as f64) / (sample_rate as f64);
    let scaled = ratio * 4_294_967_296.0;
    if !scaled.is_finite() || scaled <= 0.0 {
        return 0;
    }
    if scaled >= 4_294_967_295.0 {
        return u32::MAX;
    }
    scaled as u32
}

/// 周波数とサンプルレートから 64-bit Q32.32 固定小数点増分を算出します。
pub(crate) fn calc_rate_step_q32(rate_hz: f32, sample_rate: u32) -> u64 {
    let ratio = (rate_hz as f64) / (sample_rate as f64);
    let scaled = ratio * 4_294_967_296.0;
    if !scaled.is_finite() || scaled <= 0.0 {
        return 0;
    }
    let max_step = (16u64) << 32;
    if scaled >= (max_step as f64) {
        return max_step;
    }
    scaled as u64
}
