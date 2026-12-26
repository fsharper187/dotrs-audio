use dotrs::System::MathF;

use crate::error::{AudioError, AudioErrorKind};
use crate::quota::AudioQuota;
use crate::safety::sanitize_sample_f32;

/// サンプル表現形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleFormat {
    F32,
    I16,
}

impl SampleFormat {
    /// 1 サンプルあたりのバイト数を返します。
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::F32 => 4,
            Self::I16 => 2,
        }
    }
}

/// 検証済み PCM フォーマットです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PcmFormat {
    sample_rate: u32,
    channels: u16,
    sample_format: SampleFormat,
}

impl PcmFormat {
    /// 既定クォータで検証して PCM フォーマットを構築します。
    pub const fn create(
        sample_rate: u32,
        channels: u16,
        sample_format: SampleFormat,
    ) -> Result<Self, AudioError> {
        let quota = AudioQuota::new();
        Self::create_with_quota(sample_rate, channels, sample_format, &quota)
    }

    /// 指定クォータで検証して PCM フォーマットを構築します。
    pub const fn create_with_quota(
        sample_rate: u32,
        channels: u16,
        sample_format: SampleFormat,
        quota: &AudioQuota,
    ) -> Result<Self, AudioError> {
        if let Err(err) = quota.validate_sample_rate(sample_rate) {
            return Err(err);
        }
        if let Err(err) = quota.validate_channels(channels) {
            return Err(err);
        }
        Ok(Self {
            sample_rate,
            channels,
            sample_format,
        })
    }

    /// 48,000 Hz / 2ch / F32 プリセットを返します。
    pub const fn stereo_48k_f32() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            sample_format: SampleFormat::F32,
        }
    }

    /// 44,100 Hz / 2ch / F32 プリセットを返します。
    pub const fn stereo_44k1_f32() -> Self {
        Self {
            sample_rate: 44_100,
            channels: 2,
            sample_format: SampleFormat::F32,
        }
    }

    /// 44,100 Hz / 1ch / F32 プリセットを返します。
    pub const fn mono_44k1_f32() -> Self {
        Self {
            sample_rate: 44_100,
            channels: 1,
            sample_format: SampleFormat::F32,
        }
    }

    /// 48,000 Hz / 2ch / I16 プリセットを返します。
    pub const fn stereo_48k_i16() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            sample_format: SampleFormat::I16,
        }
    }

    /// サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// サンプル形式を返します。
    pub const fn sample_format(&self) -> SampleFormat {
        self.sample_format
    }

    /// 1 フレームあたりのバイト数を返します（桁あふれ時は `ArithmeticOverflow`）。
    pub const fn bytes_per_frame(&self) -> Result<usize, AudioError> {
        match (self.channels as usize).checked_mul(self.sample_format.bytes_per_sample()) {
            Some(bytes) => Ok(bytes),
            None => Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow)),
        }
    }
}

/// 符号付き 16-bit 整数サンプルを決定論的に `f32`（`[-1.0, 1.0]`）へ変換します。
pub const fn sample_i16_to_f32(sample: i16) -> f32 {
    if sample == 0 {
        f32::from_bits(0)
    } else {
        (sample as f32) * (1.0f32 / 32768.0f32)
    }
}

/// `f32` サンプルへ安全弁 3 を適用した上で決定論的に `i16` へ変換します。
pub const fn sample_f32_to_i16(sample: f32) -> i16 {
    let clean = sanitize_sample_f32(sample);
    if clean >= 1.0 {
        return i16::MAX;
    }
    if clean <= -1.0 {
        return i16::MIN;
    }
    let scaled = MathF::round(clean * 32768.0f32);
    if scaled >= 32767.0f32 {
        i16::MAX
    } else if scaled <= -32768.0f32 {
        i16::MIN
    } else {
        scaled as i16
    }
}
