//! RFC 9639 §9.1 / §4.2 FLAC フレームヘッダ解析およびステレオ相関復元です。

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::flac::bitreader::FlacBitReader;
use crate::flac::metadata::FlacStreamInfo;
use crate::io::CodecRead;

/// FLAC チャンネル割当（RFC 9639 §9.1.3）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlacChannelAssignment {
    Independent(u8),
    LeftSide,
    SideRight,
    MidSide,
}

impl FlacChannelAssignment {
    /// この割当が表すチャンネル数を返します。
    pub const fn channels(self) -> u8 {
        match self {
            Self::Independent(ch) => ch,
            Self::LeftSide | Self::SideRight | Self::MidSide => 2,
        }
    }

    /// 指定チャンネルのサブフレーム有効ビット幅を返します（Side は `+1` bit）。
    pub const fn subframe_bps(self, ch_idx: usize, stream_bps: u8) -> u32 {
        let base = stream_bps as u32;
        match self {
            Self::LeftSide | Self::MidSide if ch_idx == 1 => base.saturating_add(1),
            Self::SideRight if ch_idx == 0 => base.saturating_add(1),
            _ => base,
        }
    }
}

/// 解析済み FLAC フレームヘッダ（RFC 9639 §9.1）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FlacFrameHeader {
    pub variable_block_size: bool,
    pub block_size: u32,
    pub sample_rate: u32,
    pub channel_assignment: FlacChannelAssignment,
    pub bits_per_sample: u8,
    pub start_sample: u64,
    pub crc8: u8,
}

fn resolve_sample_rate_base(code: u8, stream_rate: u32) -> CodecResult<Option<u32>> {
    let rate = match code {
        0b0000 => Some(stream_rate),
        0b0001 => Some(88_200),
        0b0010 => Some(176_400),
        0b0011 => Some(192_000),
        0b0100 => Some(8_000),
        0b0101 => Some(16_000),
        0b0110 => Some(22_050),
        0b0111 => Some(24_000),
        0b1000 => Some(32_000),
        0b1001 => Some(44_100),
        0b1010 => Some(48_000),
        0b1011 => Some(96_000),
        0b1100 | 0b1101 | 0b1110 => None,
        _ => {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "FLAC フレームヘッダのサンプルレートコード 0b1111 は禁止されています",
            ));
        }
    };
    Ok(rate)
}

fn resolve_bit_depth(code: u8, stream_bps: u8) -> CodecResult<u8> {
    match code {
        0b000 => Ok(stream_bps),
        0b001 => Ok(8),
        0b010 => Ok(12),
        0b011 => Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC フレームヘッダのビット深度コード 0b011 は予約されています",
        )),
        0b100 => Ok(16),
        0b101 => Ok(20),
        0b110 => Ok(24),
        0b111 => Ok(32),
        _ => Err(CodecError::from_kind(CodecErrorKind::CorruptHeader)),
    }
}

/// ストリームの次フレームヘッダを読み取り、CRC-8 および `STREAMINFO` 整合性を検証します。
///
/// フレーム境界で EOF に到達した場合は `Ok(None)` を返します。
pub fn read_frame_header(
    br: &mut FlacBitReader,
    reader: &mut dyn CodecRead,
    stream_info: &FlacStreamInfo,
) -> CodecResult<Option<FlacFrameHeader>> {
    if br.peek_is_eof(reader)? {
        return Ok(None);
    }

    br.begin_frame();
    let b0 = br.read_u8(reader)?;
    let b1 = br.read_u8(reader)?;
    if b0 != 0xFF || (b1 & 0xFE) != 0xF8 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC フレーム同期コードまたは予約ビットが不正です",
        ));
    }
    let variable_block_size = (b1 & 0x01) != 0;

    let b2 = br.read_u8(reader)?;
    let b3 = br.read_u8(reader)?;
    if (b3 & 0x01) != 0 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC フレームヘッダの予約ビット（Byte 3 bit 0）が非ゼロです",
        ));
    }

    let bs_code = (b2 >> 4) & 0x0F;
    if bs_code == 0 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC フレームヘッダのブロックサイズコード 0 は予約されています",
        ));
    }

    let sr_code = b2 & 0x0F;
    let base_sr = resolve_sample_rate_base(sr_code, stream_info.sample_rate)?;

    let ch_code = (b3 >> 4) & 0x0F;
    let channel_assignment = match ch_code {
        0b0000..=0b0111 => FlacChannelAssignment::Independent(ch_code.saturating_add(1)),
        0b1000 => FlacChannelAssignment::LeftSide,
        0b1001 => FlacChannelAssignment::SideRight,
        0b1010 => FlacChannelAssignment::MidSide,
        _ => {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "FLAC フレームヘッダのチャンネル割当コードが予約されています",
            ));
        }
    };
    if channel_assignment.channels() != stream_info.channels {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC フレームのチャンネル数が STREAMINFO と一致しません",
        ));
    }

    let bps_code = (b3 >> 1) & 0x07;
    let bits_per_sample = resolve_bit_depth(bps_code, stream_info.bits_per_sample)?;
    if bits_per_sample != stream_info.bits_per_sample {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC フレームのビット深度が STREAMINFO と一致しません",
        ));
    }

    let max_utf8_bytes = if variable_block_size { 7 } else { 6 };
    let coded_num = br.read_utf8_coded_number(reader, max_utf8_bytes)?;
    let start_sample = if variable_block_size {
        coded_num
    } else {
        coded_num
            .checked_mul(stream_info.min_block_size as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?
    };

    let block_size = match bs_code {
        0b0001 => 192u32,
        0b0010..=0b0101 => 576u32 << (bs_code.saturating_sub(2) as u32),
        0b0110 => (br.read_u8(reader)? as u32).saturating_add(1),
        0b0111 => {
            let raw = br.read_u16_be(reader)?;
            if raw == 0xFFFF {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "FLAC ブロックサイズ 65536 は RFC 9639 で禁止されています",
                ));
            }
            (raw as u32).saturating_add(1)
        }
        0b1000..=0b1111 => 256u32 << (bs_code.saturating_sub(8) as u32),
        _ => return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader)),
    };
    if block_size == 0 || block_size > (stream_info.max_block_size as u32) {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC フレームのブロックサイズが STREAMINFO.max_block_size を超過しました",
        ));
    }

    let sample_rate = match base_sr {
        Some(sr) => sr,
        None => match sr_code {
            0b1100 => (br.read_u8(reader)? as u32).saturating_mul(1_000),
            0b1101 => br.read_u16_be(reader)? as u32,
            0b1110 => (br.read_u16_be(reader)? as u32).saturating_mul(10),
            _ => return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader)),
        },
    };
    if sample_rate == 0 || sample_rate != stream_info.sample_rate {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC フレームのサンプルレートが STREAMINFO と一致しません",
        ));
    }

    let expected_crc8 = br.crc8();
    let crc8 = br.read_u8(reader)?;
    if crc8 != expected_crc8 {
        return Err(CodecError::new(
            CodecErrorKind::ChecksumMismatch,
            "FLAC フレームヘッダの CRC-8 チェックサムが一致しません",
        ));
    }

    Ok(Some(FlacFrameHeader {
        variable_block_size,
        block_size,
        sample_rate,
        channel_assignment,
        bits_per_sample,
        start_sample,
        crc8,
    }))
}

#[inline]
fn validate_signed_bps(sample: i64, min_val: i64, max_val: i64) -> CodecResult<i32> {
    if sample < min_val || sample > max_val {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC 復元サンプルがビット深度の有効範囲を逸脱しました",
        ));
    }
    Ok(sample as i32)
}

/// チャンネル別 `i64` サブフレーム配列に対してステレオ相関復元を行い、
/// 範囲検証済みのインターリーブ `i32` バッファへ格納します。
pub fn decorrelate_and_interleave(
    assignment: FlacChannelAssignment,
    bits_per_sample: u8,
    block_size: usize,
    channels_buf: &[i64],
    out_interleaved: &mut [i32],
) -> CodecResult<()> {
    let ch = assignment.channels() as usize;
    let total = block_size
        .checked_mul(ch)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if channels_buf.len() < total || out_interleaved.len() < total {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
    }

    let min_val = -(1i64 << (bits_per_sample.saturating_sub(1) as u32));
    let max_val = (1i64 << (bits_per_sample.saturating_sub(1) as u32)).saturating_sub(1);

    match assignment {
        FlacChannelAssignment::Independent(_) => {
            for f in 0..block_size {
                let dst_base = f.saturating_mul(ch);
                for c in 0..ch {
                    let src_idx = c.saturating_mul(block_size).saturating_add(f);
                    let raw = channels_buf
                        .get(src_idx)
                        .copied()
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                    let val = validate_signed_bps(raw, min_val, max_val)?;
                    if let Some(dst) = out_interleaved.get_mut(dst_base.saturating_add(c)) {
                        *dst = val;
                    }
                }
            }
        }
        FlacChannelAssignment::LeftSide => {
            let (Some(ch0), Some(ch1)) = (
                channels_buf.get(..block_size),
                channels_buf.get(block_size..total),
            ) else {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
            };
            for ((&left, &side), dst) in ch0
                .iter()
                .zip(ch1.iter())
                .zip(out_interleaved.chunks_exact_mut(2))
            {
                let right = left
                    .checked_sub(side)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                let l_i32 = validate_signed_bps(left, min_val, max_val)?;
                let r_i32 = validate_signed_bps(right, min_val, max_val)?;
                if let [dl, dr] = dst {
                    *dl = l_i32;
                    *dr = r_i32;
                }
            }
        }
        FlacChannelAssignment::SideRight => {
            let (Some(ch0), Some(ch1)) = (
                channels_buf.get(..block_size),
                channels_buf.get(block_size..total),
            ) else {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
            };
            for ((&side, &right), dst) in ch0
                .iter()
                .zip(ch1.iter())
                .zip(out_interleaved.chunks_exact_mut(2))
            {
                let left = right
                    .checked_add(side)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                let l_i32 = validate_signed_bps(left, min_val, max_val)?;
                let r_i32 = validate_signed_bps(right, min_val, max_val)?;
                if let [dl, dr] = dst {
                    *dl = l_i32;
                    *dr = r_i32;
                }
            }
        }
        FlacChannelAssignment::MidSide => {
            let (Some(ch0), Some(ch1)) = (
                channels_buf.get(..block_size),
                channels_buf.get(block_size..total),
            ) else {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
            };
            for ((&mid, &side), dst) in ch0
                .iter()
                .zip(ch1.iter())
                .zip(out_interleaved.chunks_exact_mut(2))
            {
                let mid_shifted = (mid << 1) | (side & 1);
                let left = mid_shifted
                    .checked_add(side)
                    .map(|v| v >> 1)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                let right = mid_shifted
                    .checked_sub(side)
                    .map(|v| v >> 1)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                let l_i32 = validate_signed_bps(left, min_val, max_val)?;
                let r_i32 = validate_signed_bps(right, min_val, max_val)?;
                if let [dl, dr] = dst {
                    *dl = l_i32;
                    *dr = r_i32;
                }
            }
        }
    }
    Ok(())
}
