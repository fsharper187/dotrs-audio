//! RFC 9639 FLAC エンコーダ圧縮レベル・ステレオモード・設定検証モジュールです。

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::flac::metadata::FLAC_SEEKPOINT_BYTES;
use crate::quota::CodecQuota;

/// RFC 9639 FLAC の最大サンプルレート（Hz）です。
pub const FLAC_MAX_SAMPLE_RATE: u32 = 655_350;

/// RFC 9639 FLAC の最大チャンネル数です。
pub const FLAC_MAX_CHANNELS: u16 = 8;

/// RFC 9639 FLAC メタデータブロックの 24-bit 最大長（バイト）です。
pub const FLAC_MAX_METADATA_BLOCK_BYTES: usize = 0x00FF_FFFF;

/// `VORBIS_COMMENT` の既定ベンダ文字列です。
pub const FLAC_DEFAULT_VENDOR_STRING: &str = "dotrs-audio 0.1.4";

const MAX_VORBIS_COMMENTS: usize = 4_096;

/// FLAC 圧縮レベル（`0` 最速〜`8` 高圧縮 Subset 準拠）です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FlacCompressionLevel {
    Level0,
    Level1,
    Level2,
    Level3,
    Level4,
    #[default]
    Level5,
    Level6,
    Level7,
    Level8,
}

impl FlacCompressionLevel {
    /// 数値（`0..=8`）から圧縮レベルへ変換します。
    pub const fn from_u8(level: u8) -> Option<Self> {
        match level {
            0 => Some(Self::Level0),
            1 => Some(Self::Level1),
            2 => Some(Self::Level2),
            3 => Some(Self::Level3),
            4 => Some(Self::Level4),
            5 => Some(Self::Level5),
            6 => Some(Self::Level6),
            7 => Some(Self::Level7),
            8 => Some(Self::Level8),
            _ => None,
        }
    }

    /// 圧縮レベルの数値（`0..=8`）を返します。
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Level0 => 0,
            Self::Level1 => 1,
            Self::Level2 => 2,
            Self::Level3 => 3,
            Self::Level4 => 4,
            Self::Level5 => 5,
            Self::Level6 => 6,
            Self::Level7 => 7,
            Self::Level8 => 8,
        }
    }

    /// 圧縮レベル既定のブロックサイズを返します。
    pub const fn default_block_size(self) -> u16 {
        match self {
            Self::Level0 | Self::Level1 | Self::Level2 => 1_152,
            Self::Level3
            | Self::Level4
            | Self::Level5
            | Self::Level6
            | Self::Level7
            | Self::Level8 => 4_096,
        }
    }

    /// 圧縮レベル既定の最大 LPC 次数を返します。
    pub const fn default_max_lpc_order(self) -> u8 {
        match self {
            Self::Level0 | Self::Level1 | Self::Level2 => 0,
            Self::Level3 => 6,
            Self::Level4 | Self::Level5 | Self::Level6 => 8,
            Self::Level7 | Self::Level8 => 12,
        }
    }

    /// 圧縮レベル既定の最大 Rice パーティション次数を返します。
    pub const fn default_max_partition_order(self) -> u8 {
        match self {
            Self::Level0 | Self::Level1 | Self::Level2 => 3,
            Self::Level3 | Self::Level4 => 4,
            Self::Level5 => 5,
            Self::Level6 | Self::Level7 | Self::Level8 => 6,
        }
    }

    /// 圧縮レベル既定のステレオ相関除去モードを返します。
    pub const fn default_stereo_mode(self) -> FlacStereoMode {
        match self {
            Self::Level0 | Self::Level3 => FlacStereoMode::Independent,
            Self::Level1
            | Self::Level2
            | Self::Level4
            | Self::Level5
            | Self::Level6
            | Self::Level7
            | Self::Level8 => FlacStereoMode::Adaptive,
        }
    }

    /// LPC 次数候補の厳密ビット長比較件数を返します。
    pub(crate) const fn lpc_candidates(self) -> usize {
        match self {
            Self::Level0 | Self::Level1 | Self::Level2 => 0,
            Self::Level3 | Self::Level4 => 1,
            Self::Level5 | Self::Level6 => 2,
            Self::Level7 => 3,
            Self::Level8 => 4,
        }
    }

    /// Rice パラメータ推定値からの近傍探索半径を返します。
    pub(crate) const fn rice_search_radius(self) -> u32 {
        match self {
            Self::Level0 | Self::Level1 => 1,
            Self::Level2 | Self::Level3 | Self::Level4 | Self::Level5 => 2,
            Self::Level6 | Self::Level7 => 3,
            Self::Level8 => 4,
        }
    }
}

/// 2ch ステレオ相関除去モードです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FlacStereoMode {
    /// フレームごとに 4 方式すべての最小ビット長を自動選択します。
    #[default]
    Adaptive,
    /// L/R を独立符号化します。
    Independent,
    /// Left / Side（`L`, `L - R`）符号化を強制します。
    LeftSide,
    /// Mid / Side（`(L + R) >> 1`, `L - R`）符号化を強制します。
    MidSide,
    /// Side / Right（`L - R`, `R`）符号化を強制します。
    SideRight,
}

/// RFC 9639 FLAC 可逆エンコード設定です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlacEncodeOptions {
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u8,
    compression_level: FlacCompressionLevel,
    block_size: Option<u16>,
    max_lpc_order: Option<u8>,
    qlp_precision: Option<u8>,
    max_partition_order: Option<u8>,
    stereo_mode: Option<FlacStereoMode>,
    seek_point_capacity: usize,
    seek_interval_frames: u64,
    vendor: Option<String>,
    vorbis_comments: Vec<(String, String)>,
    padding_bytes: u32,
    verify: bool,
    quota: CodecQuota,
}

impl Default for FlacEncodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl FlacEncodeOptions {
    /// 既定設定（44.1 kHz / 2ch / 16-bit / `Level5` / `Adaptive`）を構築します。
    pub const fn new() -> Self {
        Self {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: 16,
            compression_level: FlacCompressionLevel::Level5,
            block_size: None,
            max_lpc_order: None,
            qlp_precision: None,
            max_partition_order: None,
            stereo_mode: None,
            seek_point_capacity: 0,
            seek_interval_frames: 0,
            vendor: None,
            vorbis_comments: Vec::new(),
            padding_bytes: 0,
            verify: false,
            quota: CodecQuota::new(),
        }
    }

    /// サンプルレート（Hz、`1..=655_350`）を設定します。
    pub const fn with_sample_rate(mut self, sample_rate: u32) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// チャンネル数（`1..=8`）を設定します。
    pub const fn with_channels(mut self, channels: u16) -> Self {
        self.channels = channels;
        self
    }

    /// 量子化ビット深度（`4..=32`）を設定します。
    pub const fn with_bits_per_sample(mut self, bits_per_sample: u8) -> Self {
        self.bits_per_sample = bits_per_sample;
        self
    }

    /// 圧縮レベル（`Level0..=Level8`）を設定します。
    pub const fn with_compression_level(mut self, level: FlacCompressionLevel) -> Self {
        self.compression_level = level;
        self
    }

    /// 固定ブロックサイズ（`16..=65_535`）を明示上書きします。
    pub const fn with_block_size(mut self, block_size: u16) -> Self {
        self.block_size = Some(block_size);
        self
    }

    /// 最大 LPC 予測次数（`0..=32`）を明示上書きします。
    pub const fn with_max_lpc_order(mut self, order: u8) -> Self {
        self.max_lpc_order = Some(order);
        self
    }

    /// LPC 係数の量子化ビット精度（`1..=15`）を明示指定します。
    pub const fn with_qlp_precision(mut self, precision: u8) -> Self {
        self.qlp_precision = Some(precision);
        self
    }

    /// 最大 Rice パーティション次数（`0..=8`）を明示上書きします。
    pub const fn with_max_partition_order(mut self, order: u8) -> Self {
        self.max_partition_order = Some(order);
        self
    }

    /// 2ch ステレオ相関除去モードを明示上書きします。
    pub const fn with_stereo_mode(mut self, mode: FlacStereoMode) -> Self {
        self.stereo_mode = Some(mode);
        self
    }

    /// 事前予約する `SEEKTABLE` エントリ数と記録間隔（フレーム単位）を設定します。
    pub const fn with_seek_table(
        mut self,
        seek_point_capacity: usize,
        seek_interval_frames: u64,
    ) -> Self {
        self.seek_point_capacity = seek_point_capacity;
        self.seek_interval_frames = seek_interval_frames;
        self
    }

    /// `VORBIS_COMMENT` タグを 1 件追加します（キー検証は `create` 時に実施）。
    pub fn with_vorbis_comment(mut self, key: &str, value: &str) -> Self {
        self.vorbis_comments
            .push((String::from(key), String::from(value)));
        self
    }

    /// `VORBIS_COMMENT` のベンダ文字列を設定します。
    pub fn with_vendor_string(mut self, vendor: &str) -> Self {
        self.vendor = Some(String::from(vendor));
        self
    }

    /// `PADDING` メタデータブロックのゼロバイト数を設定します。
    pub const fn with_padding_bytes(mut self, padding_bytes: u32) -> Self {
        self.padding_bytes = padding_bytes;
        self
    }

    /// フレーム出力直後のインメモリ自己復号照合の有効／無効を設定します。
    pub const fn with_verify(mut self, verify: bool) -> Self {
        self.verify = verify;
        self
    }

    /// 適用するコーデッククォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 量子化ビット深度を返します。
    pub const fn bits_per_sample(&self) -> u8 {
        self.bits_per_sample
    }

    /// 圧縮レベルを返します。
    pub const fn compression_level(&self) -> FlacCompressionLevel {
        self.compression_level
    }

    /// 実効ブロックサイズを返します。
    pub const fn effective_block_size(&self) -> u16 {
        match self.block_size {
            Some(bs) => bs,
            None => self.compression_level.default_block_size(),
        }
    }

    /// 実効最大 LPC 次数を返します。
    pub const fn effective_max_lpc_order(&self) -> u8 {
        match self.max_lpc_order {
            Some(ord) => ord,
            None => self.compression_level.default_max_lpc_order(),
        }
    }

    /// 明示指定された QLP 精度を返します。
    pub const fn qlp_precision(&self) -> Option<u8> {
        self.qlp_precision
    }

    /// 実効最大 Rice パーティション次数を返します。
    pub const fn effective_max_partition_order(&self) -> u8 {
        match self.max_partition_order {
            Some(ord) => ord,
            None => self.compression_level.default_max_partition_order(),
        }
    }

    /// 実効ステレオ相関除去モードを返します。
    pub const fn effective_stereo_mode(&self) -> FlacStereoMode {
        match self.stereo_mode {
            Some(mode) => mode,
            None => self.compression_level.default_stereo_mode(),
        }
    }

    /// `SEEKTABLE` 予約スロット数を返します。
    pub const fn seek_point_capacity(&self) -> usize {
        self.seek_point_capacity
    }

    /// `SEEKTABLE` 記録間隔（フレーム単位）を返します。
    pub const fn seek_interval_frames(&self) -> u64 {
        self.seek_interval_frames
    }

    /// 明示指定されたベンダ文字列を返します。
    pub fn vendor_string(&self) -> Option<&str> {
        self.vendor.as_deref()
    }

    /// 登録済み `VORBIS_COMMENT` ペア一覧を返します。
    pub fn vorbis_comments(&self) -> &[(String, String)] {
        &self.vorbis_comments
    }

    /// `PADDING` バイト数を返します。
    pub const fn padding_bytes(&self) -> u32 {
        self.padding_bytes
    }

    /// 自己復号照合モードが有効かを返します。
    pub const fn verify(&self) -> bool {
        self.verify
    }

    /// 適用中のコーデッククォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}

/// RFC 9639 §8.6 に従い `VORBIS_COMMENT` のフィールド名（キー）を検証します。
pub(crate) fn validate_vorbis_key(key: &str) -> CodecResult<()> {
    if key.is_empty() {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "VORBIS_COMMENT のキー文字列は 1 文字以上である必要があります",
        ));
    }
    for &b in key.as_bytes() {
        if !(0x20..=0x7D).contains(&b) || b == b'=' {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "VORBIS_COMMENT のキーに使用禁止文字が含まれています",
            ));
        }
    }
    Ok(())
}

/// `VORBIS_COMMENT` ペイロード（32-bit Little-Endian 長さ形式）を構築します。
pub(crate) fn build_vorbis_comment_block(
    vendor: Option<&str>,
    comments: &[(String, String)],
    quota: &CodecQuota,
) -> CodecResult<Option<Vec<u8>>> {
    if vendor.is_none() && comments.is_empty() {
        return Ok(None);
    }
    let max_count = quota.max_chunks().min(MAX_VORBIS_COMMENTS);
    if comments.len() > max_count {
        return Err(CodecError::new(
            CodecErrorKind::QuotaExceeded,
            "VORBIS_COMMENT のコメント件数が上限を超過しました",
        ));
    }
    let vendor_str = vendor.unwrap_or(FLAC_DEFAULT_VENDOR_STRING);
    let mut payload_len = 4usize
        .checked_add(vendor_str.len())
        .and_then(|v| v.checked_add(4))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    for (k, v) in comments {
        validate_vorbis_key(k)?;
        let entry_len = k
            .len()
            .checked_add(1)
            .and_then(|n| n.checked_add(v.len()))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        payload_len = payload_len
            .checked_add(4)
            .and_then(|n| n.checked_add(entry_len))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    }
    if payload_len > FLAC_MAX_METADATA_BLOCK_BYTES {
        return Err(CodecError::new(
            CodecErrorKind::ContainerSizeOverflow,
            "VORBIS_COMMENT ブロック長が 24-bit 上限を超過しました",
        ));
    }
    quota.validate_metadata_bytes(payload_len as u64)?;

    let mut out = Vec::with_capacity(payload_len);
    out.extend_from_slice(&(vendor_str.len() as u32).to_le_bytes());
    out.extend_from_slice(vendor_str.as_bytes());
    out.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for (k, v) in comments {
        let entry_len = k.len().saturating_add(1).saturating_add(v.len());
        out.extend_from_slice(&(entry_len as u32).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
        out.push(b'=');
        out.extend_from_slice(v.as_bytes());
    }
    Ok(Some(out))
}

/// エンコードオプションとメタデータ総量を一括検証し、`VORBIS_COMMENT` ペイロードを返します。
pub(crate) fn validate_encode_options(options: &FlacEncodeOptions) -> CodecResult<Option<Vec<u8>>> {
    let quota = options.quota();
    let channels = options.channels();
    if channels == 0 || channels > FLAC_MAX_CHANNELS {
        return Err(CodecError::new(
            CodecErrorKind::InvalidChannelCount,
            "FLAC チャンネル数は 1..=8 の範囲である必要があります",
        ));
    }
    quota.validate_channels(channels)?;

    let sample_rate = options.sample_rate();
    if sample_rate == 0 || sample_rate > FLAC_MAX_SAMPLE_RATE {
        return Err(CodecError::new(
            CodecErrorKind::InvalidSampleRate,
            "FLAC サンプルレートは 1..=655350 Hz の範囲である必要があります",
        ));
    }
    quota.validate_sample_rate(sample_rate)?;

    let bps = options.bits_per_sample();
    if !(4..=32).contains(&bps) {
        return Err(CodecError::new(
            CodecErrorKind::InvalidBitsPerSample,
            "FLAC 量子化ビット深度は 4..=32 bits の範囲である必要があります",
        ));
    }

    let block_size = options.effective_block_size();
    if block_size < 16 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "FLAC ブロックサイズは 16..=65535 の範囲である必要があります",
        ));
    }

    let max_lpc_order = options.effective_max_lpc_order();
    if max_lpc_order > 32 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "FLAC 最大 LPC 次数は 0..=32 の範囲である必要があります",
        ));
    }

    let max_part_order = options.effective_max_partition_order();
    if max_part_order > 8 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "FLAC 最大 Rice パーティション次数は 0..=8 の範囲である必要があります",
        ));
    }

    if let Some(prec) = options.qlp_precision()
        && !(1..=15).contains(&prec)
    {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "FLAC QLP 精度は 1..=15 bits の範囲である必要があります",
        ));
    }

    let mut block_count = 1usize;
    let mut total_meta_bytes = 4u64.saturating_add(38);

    let seek_cap = options.seek_point_capacity();
    if seek_cap > 0 {
        let seek_bytes = seek_cap
            .checked_mul(FLAC_SEEKPOINT_BYTES)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if seek_bytes > FLAC_MAX_METADATA_BLOCK_BYTES {
            return Err(CodecError::new(
                CodecErrorKind::ContainerSizeOverflow,
                "SEEKTABLE ブロック長が 24-bit 上限を超過しました",
            ));
        }
        block_count = block_count.saturating_add(1);
        total_meta_bytes = total_meta_bytes
            .checked_add(4)
            .and_then(|v| v.checked_add(seek_bytes as u64))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    }

    let vc_payload =
        build_vorbis_comment_block(options.vendor_string(), options.vorbis_comments(), &quota)?;
    if let Some(ref vc) = vc_payload {
        block_count = block_count.saturating_add(1);
        total_meta_bytes = total_meta_bytes
            .checked_add(4)
            .and_then(|v| v.checked_add(vc.len() as u64))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    }

    let pad = options.padding_bytes();
    if pad > 0 {
        if (pad as usize) > FLAC_MAX_METADATA_BLOCK_BYTES {
            return Err(CodecError::new(
                CodecErrorKind::ContainerSizeOverflow,
                "PADDING ブロック長が 24-bit 上限を超過しました",
            ));
        }
        block_count = block_count.saturating_add(1);
        total_meta_bytes = total_meta_bytes
            .checked_add(4)
            .and_then(|v| v.checked_add(pad as u64))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    }

    quota.validate_chunk_count(block_count)?;
    quota.validate_metadata_bytes(total_meta_bytes)?;
    Ok(vc_payload)
}
