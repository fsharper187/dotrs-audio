//! ALAC（Apple Lossless Audio Codec）共通定数・設定型・チャンネル配置定義です。

use crate::quota::CodecQuota;

/// `ALACSpecificConfig` 固定長バイトサイズ（Big-Endian）。
pub const ALAC_SPECIFIC_CONFIG_BYTES: usize = 24;

/// `ALACChannelLayoutInfo` 固定長バイトサイズ（Big-Endian）。
pub const ALAC_CHANNEL_LAYOUT_INFO_BYTES: usize = 24;

/// ALAC 既定フレーム長（1 パケットあたりの基準フレーム数）。
pub const ALAC_DEFAULT_FRAME_LENGTH: u32 = 4_096;

/// ALAC 最大許容フレーム長。
pub const ALAC_MAX_FRAME_LENGTH: u32 = 65_536;

/// ALAC 最大チャンネル数。
pub const ALAC_MAX_CHANNELS: u8 = 8;

/// ALAC 既定 Adaptive Golomb-Rice パラメータ `pb`。
pub const ALAC_DEFAULT_PB: u8 = 40;

/// ALAC 既定 Adaptive Golomb-Rice パラメータ `mb`。
pub const ALAC_DEFAULT_MB: u8 = 10;

/// ALAC 既定 Adaptive Golomb-Rice パラメータ `kb`。
pub const ALAC_DEFAULT_KB: u8 = 14;

/// ALAC 既定ゼロラン上限 `max_run`。
pub const ALAC_DEFAULT_MAX_RUN: u16 = 255;

/// ALAC 標準チャンネルレイアウトタグ定数（Core Audio 公開仕様準拠）。
pub struct AlacChannelLayoutTag;

impl AlacChannelLayoutTag {
    /// 1ch Mono: `(100 << 16) | 1`
    pub const MONO: u32 = (100 << 16) | 1;
    /// 2ch Stereo: `(101 << 16) | 2`
    pub const STEREO: u32 = (101 << 16) | 2;
    /// 3ch MPEG 3.0B (C, L, R): `(113 << 16) | 3`
    pub const MPEG_3_0_B: u32 = (113 << 16) | 3;
    /// 4ch MPEG 4.0B (C, L, R, Cs): `(116 << 16) | 4`
    pub const MPEG_4_0_B: u32 = (116 << 16) | 4;
    /// 5ch MPEG 5.0D (C, L, R, Ls, Rs): `(120 << 16) | 5`
    pub const MPEG_5_0_D: u32 = (120 << 16) | 5;
    /// 6ch MPEG 5.1D (C, L, R, Ls, Rs, LFE): `(124 << 16) | 6`
    pub const MPEG_5_1_D: u32 = (124 << 16) | 6;
    /// 7ch AAC 6.1 (C, L, R, Ls, Rs, Cs, LFE): `(142 << 16) | 7`
    pub const AAC_6_1: u32 = (142 << 16) | 7;
    /// 8ch MPEG 7.1B (C, Lc, Rc, L, R, Ls, Rs, LFE): `(127 << 16) | 8`
    pub const MPEG_7_1_B: u32 = (127 << 16) | 8;

    /// チャンネル数 `1..=8` に対応する標準レイアウトタグを返します。
    pub const fn for_channels(channels: u8) -> Option<u32> {
        match channels {
            1 => Some(Self::MONO),
            2 => Some(Self::STEREO),
            3 => Some(Self::MPEG_3_0_B),
            4 => Some(Self::MPEG_4_0_B),
            5 => Some(Self::MPEG_5_0_D),
            6 => Some(Self::MPEG_5_1_D),
            7 => Some(Self::AAC_6_1),
            8 => Some(Self::MPEG_7_1_B),
            _ => None,
        }
    }
}

/// マルチチャンネル ALAC のチャンネル順序マッピング方式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AlacChannelOrder {
    /// ALAC パケット内のエレメント出現順をそのまま入出力します。
    ElementOrder,
    /// Apple 標準編成時に SMPTE/WAV 順（L, R, C, LFE, ...）と相互変換します。
    WaveOrder,
}

/// ALAC 標準チャンネル数 `1..=8` に対する「エレメントスロット → PCM チャンネル番号」対応表を返します。
pub const fn standard_slot_to_pcm(channels: u8) -> &'static [usize] {
    match channels {
        1 => &[0],
        2 => &[0, 1],
        3 => &[2, 0, 1],
        4 => &[2, 0, 1, 3],
        5 => &[2, 0, 1, 3, 4],
        6 => &[2, 0, 1, 4, 5, 3],
        7 => &[2, 0, 1, 4, 5, 6, 3],
        8 => &[2, 6, 7, 0, 1, 4, 5, 3],
        _ => &[],
    }
}

/// `ALACSpecificConfig`（24 バイト）および任意のレイアウトタグを保持する設定構造体です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AlacConfig {
    pub frame_length: u32,
    pub compatible_version: u8,
    pub bit_depth: u8,
    pub pb: u8,
    pub mb: u8,
    pub kb: u8,
    pub num_channels: u8,
    pub max_run: u16,
    pub max_frame_bytes: u32,
    pub avg_bit_rate: u32,
    pub sample_rate: u32,
    pub channel_layout_tag: Option<u32>,
}

impl AlacConfig {
    /// 標準パラメータで新しい `AlacConfig` を構築します。
    pub const fn new(sample_rate: u32, num_channels: u8, bit_depth: u8) -> Self {
        Self {
            frame_length: ALAC_DEFAULT_FRAME_LENGTH,
            compatible_version: 0,
            bit_depth,
            pb: ALAC_DEFAULT_PB,
            mb: ALAC_DEFAULT_MB,
            kb: ALAC_DEFAULT_KB,
            num_channels,
            max_run: ALAC_DEFAULT_MAX_RUN,
            max_frame_bytes: 0,
            avg_bit_rate: 0,
            sample_rate,
            channel_layout_tag: AlacChannelLayoutTag::for_channels(num_channels),
        }
    }

    /// 1 パケットあたりの基準サンプルフレーム数を設定します。
    pub const fn with_frame_length(mut self, frame_length: u32) -> Self {
        self.frame_length = frame_length;
        self
    }

    /// 最大パケットバイト長を設定します。
    pub const fn with_max_frame_bytes(mut self, max_frame_bytes: u32) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    /// 平均ビットレート（bps）を設定します。
    pub const fn with_avg_bit_rate(mut self, avg_bit_rate: u32) -> Self {
        self.avg_bit_rate = avg_bit_rate;
        self
    }

    /// チャンネルレイアウトタグを設定します。
    pub const fn with_channel_layout_tag(mut self, tag: Option<u32>) -> Self {
        self.channel_layout_tag = tag;
        self
    }

    /// 符号付き整数 `bit_depth` の 1 パケットあたり最大非圧縮バイト数目安を返します。
    pub const fn max_uncompressed_bytes(&self) -> usize {
        let ch = self.num_channels as usize;
        let bits = self.bit_depth as usize;
        let fl = self.frame_length as usize;
        let raw_bits = ch.saturating_mul(bits).saturating_mul(fl);
        raw_bits.div_ceil(8).saturating_add(32)
    }
}

/// ALAC エンコードオプションです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AlacEncodeOptions {
    frame_length: u32,
    fast_mode: bool,
    channel_order: AlacChannelOrder,
    include_channel_layout: bool,
    verify: bool,
    quota: CodecQuota,
}

impl Default for AlacEncodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl AlacEncodeOptions {
    /// 既定の ALAC エンコードオプションを構築します。
    pub const fn new() -> Self {
        Self {
            frame_length: ALAC_DEFAULT_FRAME_LENGTH,
            fast_mode: false,
            channel_order: AlacChannelOrder::WaveOrder,
            include_channel_layout: true,
            verify: false,
            quota: CodecQuota::new(),
        }
    }

    /// 基準フレーム長を設定します（標準 `4096`、`1..=65536`）。
    pub const fn with_frame_length(mut self, frame_length: u32) -> Self {
        self.frame_length = frame_length;
        self
    }

    /// 高速モード（4 次固定初期予測 LMS のみ）の有効／無効を設定します。
    pub const fn with_fast_mode(mut self, fast_mode: bool) -> Self {
        self.fast_mode = fast_mode;
        self
    }

    /// マルチチャンネル順序マッピング方式を設定します。
    pub const fn with_channel_order(mut self, channel_order: AlacChannelOrder) -> Self {
        self.channel_order = channel_order;
        self
    }

    /// `chan` レイアウト情報チャンク付与の有効／無効を設定します。
    pub const fn with_include_channel_layout(mut self, include: bool) -> Self {
        self.include_channel_layout = include;
        self
    }

    /// エンコード直後の復号自己検証の有効／無効を設定します。
    pub const fn with_verify(mut self, verify: bool) -> Self {
        self.verify = verify;
        self
    }

    /// 適用するクォータ上限を設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// 基準フレーム長を返します。
    pub const fn frame_length(&self) -> u32 {
        self.frame_length
    }

    /// 高速モードが有効かを返します。
    pub const fn fast_mode(&self) -> bool {
        self.fast_mode
    }

    /// チャンネル順序マッピング方式を返します。
    pub const fn channel_order(&self) -> AlacChannelOrder {
        self.channel_order
    }

    /// `chan` チャンク付与が有効かを返します。
    pub const fn include_channel_layout(&self) -> bool {
        self.include_channel_layout
    }

    /// 自己検証が有効かを返します。
    pub const fn verify(&self) -> bool {
        self.verify
    }

    /// 適用中のクォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}
