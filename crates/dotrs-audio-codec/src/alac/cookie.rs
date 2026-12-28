//! ALAC Magic Cookie（`ALACSpecificConfig` / `alac` FullBox / 旧 `frma+alac`）解析・生成です。

use alloc::vec::Vec;

use crate::alac::types::{
    ALAC_CHANNEL_LAYOUT_INFO_BYTES, ALAC_MAX_CHANNELS, ALAC_MAX_FRAME_LENGTH,
    ALAC_SPECIFIC_CONFIG_BYTES, AlacConfig,
};
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;

fn read_u16_be_slice(bytes: &[u8], offset: usize) -> CodecResult<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    let sub = bytes
        .get(offset..end)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    let [b0, b1] = *sub else {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    };
    Ok(u16::from_be_bytes([b0, b1]))
}

fn read_u32_be_slice(bytes: &[u8], offset: usize) -> CodecResult<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    let sub = bytes
        .get(offset..end)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    let [b0, b1, b2, b3] = *sub else {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    };
    Ok(u32::from_be_bytes([b0, b1, b2, b3]))
}

fn parse_optional_chan_atom(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < ALAC_CHANNEL_LAYOUT_INFO_BYTES {
        return None;
    }
    let size = read_u32_be_slice(bytes, 0).ok()?;
    let id = bytes.get(4..8)?;
    let ver_flags = read_u32_be_slice(bytes, 8).ok()?;
    if size == (ALAC_CHANNEL_LAYOUT_INFO_BYTES as u32) && id == b"chan" && ver_flags == 0 {
        read_u32_be_slice(bytes, 12).ok()
    } else {
        None
    }
}

/// `AlacConfig` のパラメータ妥当性とクォータ上限を検証します。
pub fn validate_alac_config(config: &AlacConfig, quota: &CodecQuota) -> CodecResult<()> {
    if config.compatible_version != 0 {
        return Err(CodecError::new(
            CodecErrorKind::UnsupportedEncoding,
            "未対応の ALAC compatible_version です（0 のみ対応）",
        ));
    }
    if !matches!(config.bit_depth, 16 | 20 | 24 | 32) {
        return Err(CodecError::new(
            CodecErrorKind::InvalidBitsPerSample,
            "未対応の ALAC ビット深度です（16 / 20 / 24 / 32 のみ対応）",
        ));
    }
    if config.kb > 31 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "ALAC Golomb-Rice パラメータ kb が上限 31 を超過しています",
        ));
    }
    if config.num_channels == 0 || config.num_channels > ALAC_MAX_CHANNELS {
        return Err(CodecError::new(
            CodecErrorKind::InvalidChannelCount,
            "ALAC チャンネル数が対応範囲（1..=8）外です",
        ));
    }
    quota.validate_channels(u16::from(config.num_channels))?;
    if config.frame_length == 0 || config.frame_length > ALAC_MAX_FRAME_LENGTH {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "ALAC frame_length が対応範囲（1..=65536）外です",
        ));
    }
    quota.validate_frames(u64::from(config.frame_length))?;
    quota.validate_sample_rate(config.sample_rate)?;
    let frame_buf_bytes = (config.frame_length as usize)
        .checked_mul(config.num_channels as usize)
        .and_then(|s| s.checked_mul(4))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    quota.validate_decode_alloc_bytes(frame_buf_bytes)?;
    Ok(())
}

fn parse_specific_config_body(
    body: &[u8],
    channel_layout_tag: Option<u32>,
    quota: &CodecQuota,
) -> CodecResult<AlacConfig> {
    if body.len() < ALAC_SPECIFIC_CONFIG_BYTES {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "ALACSpecificConfig が 24 バイト未満です",
        ));
    }
    let frame_length = read_u32_be_slice(body, 0)?;
    let compatible_version = body.get(4).copied().unwrap_or(u8::MAX);
    let bit_depth = body.get(5).copied().unwrap_or(0);
    let pb = body.get(6).copied().unwrap_or(0);
    let mb = body.get(7).copied().unwrap_or(0);
    let kb = body.get(8).copied().unwrap_or(u8::MAX);
    let num_channels = body.get(9).copied().unwrap_or(0);
    let max_run = read_u16_be_slice(body, 10)?;
    let max_frame_bytes = read_u32_be_slice(body, 12)?;
    let avg_bit_rate = read_u32_be_slice(body, 16)?;
    let sample_rate = read_u32_be_slice(body, 20)?;

    let cfg = AlacConfig {
        frame_length,
        compatible_version,
        bit_depth,
        pb,
        mb,
        kb,
        num_channels,
        max_run,
        max_frame_bytes,
        avg_bit_rate,
        sample_rate,
        channel_layout_tag,
    };
    validate_alac_config(&cfg, quota)?;
    Ok(cfg)
}

impl AlacConfig {
    /// 3 形式（生 24B / `alac` FullBox 36B / 旧 QuickTime `frma+alac`）の Magic Cookie を解析します。
    pub fn parse_magic_cookie(bytes: &[u8], quota: &CodecQuota) -> CodecResult<Self> {
        quota.validate_metadata_bytes(bytes.len() as u64)?;
        if bytes.len() < ALAC_SPECIFIC_CONFIG_BYTES {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "ALAC Magic Cookie が短すぎます",
            ));
        }

        // 形式 3: 旧 QuickTime Atom ラップ（12B frma + alac FullBox + 任意 chan）
        let mut cursor = bytes;
        if cursor.len() >= 12
            && read_u32_be_slice(cursor, 0)? == 12
            && cursor.get(4..8) == Some(b"frma")
            && cursor.get(8..12) == Some(b"alac")
        {
            cursor = cursor
                .get(12..)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        }

        // 形式 2: 12B `alac` FullBox ヘッダ（size >= 36, "alac", version_flags == 0）
        if cursor.len() >= 36
            && cursor.get(4..8) == Some(b"alac")
            && read_u32_be_slice(cursor, 8)? == 0
        {
            let box_size = read_u32_be_slice(cursor, 0)? as usize;
            if box_size < 36 || box_size > cursor.len() {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "ALAC FullBox サイズが不正です",
                ));
            }
            let body = cursor
                .get(12..36)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
            let tail = cursor.get(box_size..).unwrap_or(&[]);
            let layout_tag = parse_optional_chan_atom(tail);
            return parse_specific_config_body(body, layout_tag, quota);
        }

        // 形式 1: 生 24B ALACSpecificConfig（＋任意 24B `chan`）
        let body = cursor
            .get(..ALAC_SPECIFIC_CONFIG_BYTES)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let tail = cursor.get(ALAC_SPECIFIC_CONFIG_BYTES..).unwrap_or(&[]);
        let layout_tag = parse_optional_chan_atom(tail);
        parse_specific_config_body(body, layout_tag, quota)
    }

    /// 24 バイト Big-Endian の `ALACSpecificConfig` を生成します。
    pub fn encode_specific_config(&self) -> [u8; ALAC_SPECIFIC_CONFIG_BYTES] {
        let mut out = [0u8; ALAC_SPECIFIC_CONFIG_BYTES];
        if let Some(d) = out.get_mut(0..4) {
            d.copy_from_slice(&self.frame_length.to_be_bytes());
        }
        if let Some(d) = out.get_mut(4) {
            *d = self.compatible_version;
        }
        if let Some(d) = out.get_mut(5) {
            *d = self.bit_depth;
        }
        if let Some(d) = out.get_mut(6) {
            *d = self.pb;
        }
        if let Some(d) = out.get_mut(7) {
            *d = self.mb;
        }
        if let Some(d) = out.get_mut(8) {
            *d = self.kb;
        }
        if let Some(d) = out.get_mut(9) {
            *d = self.num_channels;
        }
        if let Some(d) = out.get_mut(10..12) {
            d.copy_from_slice(&self.max_run.to_be_bytes());
        }
        if let Some(d) = out.get_mut(12..16) {
            d.copy_from_slice(&self.max_frame_bytes.to_be_bytes());
        }
        if let Some(d) = out.get_mut(16..20) {
            d.copy_from_slice(&self.avg_bit_rate.to_be_bytes());
        }
        if let Some(d) = out.get_mut(20..24) {
            d.copy_from_slice(&self.sample_rate.to_be_bytes());
        }
        out
    }

    /// 24 バイト Big-Endian の `ALACChannelLayoutInfo`（`chan` チャンク）を生成します。
    pub fn encode_channel_layout_info(tag: u32) -> [u8; ALAC_CHANNEL_LAYOUT_INFO_BYTES] {
        let mut out = [0u8; ALAC_CHANNEL_LAYOUT_INFO_BYTES];
        if let Some(d) = out.get_mut(0..4) {
            d.copy_from_slice(&(ALAC_CHANNEL_LAYOUT_INFO_BYTES as u32).to_be_bytes());
        }
        if let Some(d) = out.get_mut(4..8) {
            d.copy_from_slice(b"chan");
        }
        if let Some(d) = out.get_mut(12..16) {
            d.copy_from_slice(&tag.to_be_bytes());
        }
        out
    }

    /// CAF `kuki` チャンク用 Magic Cookie（24B または `chan` 付き 48B）を生成します。
    pub fn encode_caf_kuki(&self, include_channel_layout: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(if include_channel_layout { 48 } else { 24 });
        out.extend_from_slice(&self.encode_specific_config());
        if include_channel_layout && let Some(tag) = self.channel_layout_tag {
            out.extend_from_slice(&Self::encode_channel_layout_info(tag));
        }
        out
    }

    /// ISO BMFF / M4A `alac` FullBox（36 バイト）を生成します。
    pub fn encode_mp4_alac_box(&self) -> [u8; 36] {
        let mut out = [0u8; 36];
        if let Some(d) = out.get_mut(0..4) {
            d.copy_from_slice(&36u32.to_be_bytes());
        }
        if let Some(d) = out.get_mut(4..8) {
            d.copy_from_slice(b"alac");
        }
        if let Some(d) = out.get_mut(12..36) {
            d.copy_from_slice(&self.encode_specific_config());
        }
        out
    }
}
