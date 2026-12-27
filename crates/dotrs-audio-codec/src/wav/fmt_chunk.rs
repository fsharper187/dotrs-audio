use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, WaveSampleEncoding};
use crate::wav::adpcm_ima::compute_ima_samples_per_block;
use crate::wav::adpcm_ms::{DEFAULT_MS_ADPCM_COEFFS, compute_ms_samples_per_block};

/// `WAVEFORMATEXTENSIBLE` の標準 `SubFormat` 共通末尾 14 バイト。
const SUBFORMAT_BASE_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// 既定の 16-bit `SubFormat` GUID を構築します。
pub const fn make_subformat_guid(format_tag: u16) -> [u8; 16] {
    let [lo, hi] = format_tag.to_le_bytes();
    [
        lo, hi, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
    ]
}

fn parse_subformat_tag(guid: &[u8]) -> Option<u16> {
    if guid.len() != 16 {
        return None;
    }
    if guid.get(2..16) != Some(SUBFORMAT_BASE_TAIL.as_slice()) {
        return None;
    }
    let (Some(&b0), Some(&b1)) = (guid.first(), guid.get(1)) else {
        return None;
    };
    Some(u16::from_le_bytes([b0, b1]))
}

pub(crate) fn read_u16_from_slice(bytes: &[u8], off: usize) -> CodecResult<u16> {
    let (Some(&b0), Some(&b1)) = (bytes.get(off), bytes.get(off.saturating_add(1))) else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    };
    Ok(u16::from_le_bytes([b0, b1]))
}

fn read_i16_from_slice(bytes: &[u8], off: usize) -> CodecResult<i16> {
    let (Some(&b0), Some(&b1)) = (bytes.get(off), bytes.get(off.saturating_add(1))) else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    };
    Ok(i16::from_le_bytes([b0, b1]))
}

pub(crate) fn read_u32_from_slice(bytes: &[u8], off: usize) -> CodecResult<u32> {
    let (Some(&b0), Some(&b1), Some(&b2), Some(&b3)) = (
        bytes.get(off),
        bytes.get(off.saturating_add(1)),
        bytes.get(off.saturating_add(2)),
        bytes.get(off.saturating_add(3)),
    ) else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    };
    Ok(u32::from_le_bytes([b0, b1, b2, b3]))
}

pub(crate) fn read_u64_from_slice(bytes: &[u8], off: usize) -> CodecResult<u64> {
    let sub = bytes
        .get(off..off.saturating_add(8))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    let arr = <[u8; 8]>::try_from(sub)
        .map_err(|_| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    Ok(u64::from_le_bytes(arr))
}

/// `fmt ` チャンクから解析されたフォーマット情報です。
pub struct ParsedFmt {
    pub encoding: WaveSampleEncoding,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub valid_bits_per_sample: u16,
    pub channel_mask: u32,
    pub block_align: u32,
    pub samples_per_block: u32,
    pub is_extensible: bool,
    pub ms_coeffs: Vec<(i16, i16)>,
}

/// `fmt ` チャンクの payload バイト列を検証・解析します。
pub fn parse_fmt_chunk(bytes: &[u8], quota: &CodecQuota) -> CodecResult<ParsedFmt> {
    if bytes.len() < 16 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "fmt チャンク長が 16 バイト未満です",
        ));
    }
    let raw_tag = read_u16_from_slice(bytes, 0)?;
    let channels = read_u16_from_slice(bytes, 2)?;
    let sample_rate = read_u32_from_slice(bytes, 4)?;
    let _byte_rate = read_u32_from_slice(bytes, 8)?;
    let raw_block_align = read_u16_from_slice(bytes, 12)? as u32;
    let bits_per_sample = read_u16_from_slice(bytes, 14)?;

    quota.validate_sample_rate(sample_rate)?;
    quota.validate_channels(channels)?;
    quota.validate_block_align(raw_block_align)?;

    let mut is_extensible = false;
    let mut effective_tag = raw_tag;
    let mut valid_bits = bits_per_sample;
    let mut channel_mask = AudioStreamInfo::default_channel_mask(channels);
    let mut ext_samples_per_block: Option<u16> = None;
    let mut ms_coeffs: Vec<(i16, i16)> = Vec::new();

    if raw_tag == 0xFFFE {
        if bytes.len() < 40 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WAVEFORMATEXTENSIBLE の fmt チャンク長が 40 バイト未満です",
            ));
        }
        let cb_size = read_u16_from_slice(bytes, 16)?;
        if cb_size < 22 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WAVEFORMATEXTENSIBLE の cbSize が 22 未満です",
            ));
        }
        valid_bits = read_u16_from_slice(bytes, 18)?;
        channel_mask = read_u32_from_slice(bytes, 20)?;
        let sub_guid = bytes
            .get(24..40)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        effective_tag = parse_subformat_tag(sub_guid).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::UnsupportedEncoding,
                "未知の WAVEFORMATEXTENSIBLE SubFormat GUID です",
            )
        })?;
        is_extensible = true;
    }

    let encoding = match effective_tag {
        0x0001 => match bits_per_sample {
            8 => WaveSampleEncoding::LpcmU8,
            16 => WaveSampleEncoding::LpcmI16Le,
            24 => WaveSampleEncoding::LpcmI24Le,
            32 => WaveSampleEncoding::LpcmI32Le,
            _ => return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample)),
        },
        0x0003 => match bits_per_sample {
            32 => WaveSampleEncoding::IeeeFloat32Le,
            64 => WaveSampleEncoding::IeeeFloat64Le,
            _ => return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample)),
        },
        0x0006 => {
            if bits_per_sample != 8 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            WaveSampleEncoding::G711ALaw
        }
        0x0007 => {
            if bits_per_sample != 8 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            WaveSampleEncoding::G711MuLaw
        }
        0x0011 => {
            if bits_per_sample != 4 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            if !is_extensible && bytes.len() >= 20 {
                let cb_size = read_u16_from_slice(bytes, 16)?;
                if cb_size >= 2 {
                    ext_samples_per_block = Some(read_u16_from_slice(bytes, 18)?);
                }
            }
            WaveSampleEncoding::ImaAdpcm
        }
        0x0002 => {
            if bits_per_sample != 4 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            if !is_extensible && bytes.len() >= 22 {
                let cb_size = read_u16_from_slice(bytes, 16)?;
                if cb_size >= 4 {
                    ext_samples_per_block = Some(read_u16_from_slice(bytes, 18)?);
                    let num_coef = read_u16_from_slice(bytes, 20)? as usize;
                    let coef_bytes = num_coef
                        .checked_mul(4)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                    let need = 22usize
                        .checked_add(coef_bytes)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                    if bytes.len() < need || num_coef == 0 {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "MS ADPCM の予測係数テーブルが不正です",
                        ));
                    }
                    let mut off = 22usize;
                    ms_coeffs.reserve(num_coef.min(64));
                    for _ in 0..num_coef {
                        let c1 = read_i16_from_slice(bytes, off)?;
                        let c2 = read_i16_from_slice(bytes, off.saturating_add(2))?;
                        ms_coeffs.push((c1, c2));
                        off = off.saturating_add(4);
                    }
                }
            }
            if ms_coeffs.is_empty() {
                ms_coeffs.extend_from_slice(&DEFAULT_MS_ADPCM_COEFFS);
            }
            WaveSampleEncoding::MsAdpcm
        }
        _ => return Err(CodecError::from_kind(CodecErrorKind::UnsupportedEncoding)),
    };

    if is_extensible && valid_bits == 0 {
        valid_bits = bits_per_sample;
    }
    if valid_bits == 0 || valid_bits > bits_per_sample {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
    }

    let samples_per_block = match encoding {
        WaveSampleEncoding::ImaAdpcm => {
            let derived = compute_ima_samples_per_block(channels, raw_block_align)?;
            if let Some(spb) = ext_samples_per_block
                && spb != 0
                && (spb as u32) != derived
            {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidBlockAlign,
                    "IMA ADPCM の wSamplesPerBlock と block_align が矛盾しています",
                ));
            }
            derived
        }
        WaveSampleEncoding::MsAdpcm => {
            let derived = compute_ms_samples_per_block(channels, raw_block_align)?;
            if let Some(spb) = ext_samples_per_block {
                if spb < 2 || (spb as u32) > derived {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidBlockAlign,
                        "MS ADPCM の wSamplesPerBlock と block_align が矛盾しています",
                    ));
                }
                spb as u32
            } else {
                derived
            }
        }
        _ => {
            let bps = encoding.fixed_bytes_per_sample().unwrap_or(1) as u32;
            let expected = (channels as u32)
                .checked_mul(bps)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            if raw_block_align != expected {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
            }
            1
        }
    };

    Ok(ParsedFmt {
        encoding,
        sample_rate,
        channels,
        bits_per_sample,
        valid_bits_per_sample: valid_bits,
        channel_mask,
        block_align: raw_block_align,
        samples_per_block,
        is_extensible,
        ms_coeffs,
    })
}

/// `fmt ` チャンクの payload バイト列を構築します。
pub fn build_fmt_payload(info: &AudioStreamInfo) -> Vec<u8> {
    let byte_rate = info.sample_rate.saturating_mul(info.block_align);
    let mut out = Vec::with_capacity(64);
    let tag = if info.is_extensible {
        0xFFFEu16
    } else {
        info.encoding.format_tag()
    };
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&info.channels.to_le_bytes());
    out.extend_from_slice(&info.sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(info.block_align as u16).to_le_bytes());
    out.extend_from_slice(&info.bits_per_sample.to_le_bytes());

    if info.is_extensible {
        out.extend_from_slice(&22u16.to_le_bytes());
        let valid_or_spb = if info.encoding.is_adpcm() {
            info.samples_per_block as u16
        } else {
            info.valid_bits_per_sample
        };
        out.extend_from_slice(&valid_or_spb.to_le_bytes());
        out.extend_from_slice(&info.channel_mask.to_le_bytes());
        out.extend_from_slice(&make_subformat_guid(info.encoding.format_tag()));
    } else {
        match info.encoding {
            WaveSampleEncoding::ImaAdpcm => {
                out.extend_from_slice(&2u16.to_le_bytes());
                out.extend_from_slice(&(info.samples_per_block as u16).to_le_bytes());
            }
            WaveSampleEncoding::MsAdpcm => {
                let num_coef = DEFAULT_MS_ADPCM_COEFFS.len() as u16;
                let cb_size = 4u16.saturating_add(num_coef.saturating_mul(4));
                out.extend_from_slice(&cb_size.to_le_bytes());
                out.extend_from_slice(&(info.samples_per_block as u16).to_le_bytes());
                out.extend_from_slice(&num_coef.to_le_bytes());
                for &(c1, c2) in &DEFAULT_MS_ADPCM_COEFFS {
                    out.extend_from_slice(&c1.to_le_bytes());
                    out.extend_from_slice(&c2.to_le_bytes());
                }
            }
            WaveSampleEncoding::IeeeFloat32Le
            | WaveSampleEncoding::IeeeFloat64Le
            | WaveSampleEncoding::G711ALaw
            | WaveSampleEncoding::G711MuLaw => {
                out.extend_from_slice(&0u16.to_le_bytes());
            }
            _ => {}
        }
    }
    out
}
