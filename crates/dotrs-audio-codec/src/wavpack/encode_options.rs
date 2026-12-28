//! WavPack エンコーダのオプション・モード・サンプル形式定義です。

use dotrs::System::Math;

use crate::quota::CodecQuota;

/// WavPack エンコーダ出力サンプル形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WavPackSampleFormat {
    /// 符号付き整数 LPCM（`8..=32` bit）。
    Lpcm { bits_per_sample: u8 },
    /// 32-bit IEEE 754 浮動小数点（完全可逆）。
    Float32,
}

/// WavPack エンコードモードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WavPackEncodeMode {
    /// ビット完全可逆モードです。
    Lossless,
    /// ハイブリッド非可逆モード（`.wvc` 補正ストリーム同時生成で完全可逆復元可能）です。
    HybridLossy {
        target_bps_q8: u16,
        noise_shaping: bool,
    },
}

impl WavPackEncodeMode {
    /// 目標ビット/サンプル（例：`4.0`）からハイブリッド設定を構築します。
    pub fn hybrid_bps(bits_per_sample: f32, noise_shaping: bool) -> Self {
        let safe = if bits_per_sample.is_finite() {
            bits_per_sample.clamp(2.0, 24.0)
        } else {
            4.0
        };
        let q8 = Math::round((safe as f64) * 256.0) as u16;
        Self::HybridLossy {
            target_bps_q8: q8,
            noise_shaping,
        }
    }

    /// 目標ビットレート（kbps）・レート・チャンネル数からハイブリッド設定を構築します。
    pub fn hybrid_kbps(kbps: u32, sample_rate: u32, channels: u16, noise_shaping: bool) -> Self {
        let denom = (sample_rate as u64).saturating_mul((channels.max(1)) as u64);
        if denom == 0 {
            return Self::HybridLossy {
                target_bps_q8: 1_024,
                noise_shaping,
            };
        }
        let q8 = ((kbps as u64)
            .saturating_mul(1_000)
            .saturating_mul(256)
            .saturating_div(denom))
        .clamp(512, 6_144) as u16;
        Self::HybridLossy {
            target_bps_q8: q8,
            noise_shaping,
        }
    }
}

/// WavPack 圧縮レベル（デコリレーションパス段数）です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WavPackCompressionLevel {
    Fast,
    #[default]
    Normal,
    High,
}

impl WavPackCompressionLevel {
    pub(crate) const fn as_u8(self) -> u8 {
        match self {
            Self::Fast => 0,
            Self::Normal => 1,
            Self::High => 2,
        }
    }
}

/// WavPack エンコード設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WavPackEncodeOptions {
    pub(crate) sample_rate: u32,
    pub(crate) channels: u16,
    pub(crate) sample_format: WavPackSampleFormat,
    pub(crate) mode: WavPackEncodeMode,
    pub(crate) compression_level: WavPackCompressionLevel,
    pub(crate) joint_stereo: bool,
    pub(crate) false_stereo_detection: bool,
    pub(crate) block_frames: u32,
    pub(crate) channel_mask: Option<u32>,
    pub(crate) quota: CodecQuota,
}

impl WavPackEncodeOptions {
    /// 指定レート・チャンネル数で既定の可逆 16-bit エンコード設定を構築します。
    pub const fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
            sample_format: WavPackSampleFormat::Lpcm {
                bits_per_sample: 16,
            },
            mode: WavPackEncodeMode::Lossless,
            compression_level: WavPackCompressionLevel::Normal,
            joint_stereo: true,
            false_stereo_detection: false,
            block_frames: 4_096,
            channel_mask: None,
            quota: CodecQuota::new(),
        }
    }

    /// 出力サンプル形式を設定します。
    pub const fn with_sample_format(mut self, sample_format: WavPackSampleFormat) -> Self {
        self.sample_format = sample_format;
        self
    }

    /// 整数ビット深度（`8..=32`）を設定します。
    pub const fn with_bits_per_sample(mut self, bits_per_sample: u8) -> Self {
        self.sample_format = WavPackSampleFormat::Lpcm { bits_per_sample };
        self
    }

    /// 32-bit IEEE Float 可逆モードを有効化します。
    pub const fn with_float32(mut self) -> Self {
        self.sample_format = WavPackSampleFormat::Float32;
        self
    }

    /// 可逆／ハイブリッドモードを設定します。
    pub const fn with_mode(mut self, mode: WavPackEncodeMode) -> Self {
        self.mode = mode;
        self
    }

    /// 圧縮レベルを設定します。
    pub const fn with_compression_level(mut self, level: WavPackCompressionLevel) -> Self {
        self.compression_level = level;
        self
    }

    /// Joint Stereo M/S 相関除去の有効／無効を設定します。
    pub const fn with_joint_stereo(mut self, enabled: bool) -> Self {
        self.joint_stereo = enabled;
        self
    }

    /// 同一 L/R 波形時の `FALSE_STEREO` 自動検出を設定します。
    pub const fn with_false_stereo_detection(mut self, enabled: bool) -> Self {
        self.false_stereo_detection = enabled;
        self
    }

    /// 1 ブロックあたりのサンプルフレーム数を設定します。
    pub const fn with_block_frames(mut self, block_frames: u32) -> Self {
        self.block_frames = block_frames;
        self
    }

    /// マルチチャンネルマスクを設定します。
    pub const fn with_channel_mask(mut self, channel_mask: u32) -> Self {
        self.channel_mask = Some(channel_mask);
        self
    }

    /// コーデッククォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// サンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// サンプル形式を返します。
    pub const fn sample_format(&self) -> WavPackSampleFormat {
        self.sample_format
    }

    /// エンコードモードを返します。
    pub const fn mode(&self) -> WavPackEncodeMode {
        self.mode
    }

    /// 圧縮レベルを返します。
    pub const fn compression_level(&self) -> WavPackCompressionLevel {
        self.compression_level
    }

    /// クォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}
