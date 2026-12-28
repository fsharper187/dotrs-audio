//! WavPack メタデータサブブロックのゼロコピー解析およびシリアライザです。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;

/// サブブロック ID: パディング用ダミー。
pub const ID_DUMMY: u8 = 0x00;
/// サブブロック ID: デコリレーション項・デルタ配列。
pub const ID_DECORR_TERMS: u8 = 0x02;
/// サブブロック ID: デコリレーション重み配列。
pub const ID_DECORR_WEIGHTS: u8 = 0x03;
/// サブブロック ID: デコリレーション過去サンプル履歴。
pub const ID_DECORR_SAMPLES: u8 = 0x04;
/// サブブロック ID: 3-Median エントロピー変数。
pub const ID_ENTROPY_VARS: u8 = 0x05;
/// サブブロック ID: ハイブリッド量子化プロファイル。
pub const ID_HYBRID_PROFILE: u8 = 0x06;
/// サブブロック ID: ハイブリッドノイズシェーピング重み。
pub const ID_SHAPING_WEIGHTS: u8 = 0x07;
/// サブブロック ID: IEEE `f32` 拡張情報。
pub const ID_FLOAT_INFO: u8 = 0x08;
/// サブブロック ID: 32-bit 整数拡張情報。
pub const ID_INT32_INFO: u8 = 0x09;
/// サブブロック ID: メイン `.wv` ビットストリーム。
pub const ID_WV_BITSTREAM: u8 = 0x0A;
/// サブブロック ID: 補正 `.wvc` ビットストリーム。
pub const ID_WVC_BITSTREAM: u8 = 0x0B;
/// サブブロック ID: 拡張 `.wvx` ビットストリーム。
pub const ID_WVX_BITSTREAM: u8 = 0x0C;
/// サブブロック ID: マルチチャンネル構成・マスク情報。
pub const ID_CHANNEL_INFO: u8 = 0x0D;
/// サブブロック ID: 非標準カスタムサンプルレート（オプション扱い `0x27`）。
pub const ID_SAMPLE_RATE: u8 = 0x27;

/// サブブロック ID マスク（下位 6 ビット）。
pub const ID_MASK: u8 = 0x3F;
/// オプションサブブロックフラグ（bit 5：未知でも安全スキップ可能）。
pub const ID_OPTIONAL_DATA: u8 = 0x20;
/// 奇数論理バイト長フラグ（bit 6）。
pub const ID_ODD_SIZE: u8 = 0x40;
/// 24-bit ワード長ヘッダフラグ（bit 7）。
pub const ID_LARGE: u8 = 0x80;

/// ブロック本文から抽出したサブブロック群のゼロコピー参照集合です。
#[derive(Clone, Copy, Debug, Default)]
pub struct ParsedSubblocks<'a> {
    pub decorr_terms: Option<&'a [u8]>,
    pub decorr_weights: Option<&'a [u8]>,
    pub decorr_samples: Option<&'a [u8]>,
    pub entropy_vars: Option<&'a [u8]>,
    pub hybrid_profile: Option<&'a [u8]>,
    pub shaping_weights: Option<&'a [u8]>,
    pub float_info: Option<&'a [u8]>,
    pub int32_info: Option<&'a [u8]>,
    pub wv_bitstream: Option<&'a [u8]>,
    pub wvc_bitstream: Option<&'a [u8]>,
    pub wvx_bitstream: Option<&'a [u8]>,
    pub channel_info: Option<&'a [u8]>,
    pub sample_rate: Option<&'a [u8]>,
}

/// ブロック本文バイト列を走査し、サブブロック境界とクォータを厳密検証して抽出します。
pub fn parse_subblocks<'a>(body: &'a [u8], quota: &CodecQuota) -> CodecResult<ParsedSubblocks<'a>> {
    let mut out = ParsedSubblocks::default();
    let mut pos = 0usize;
    let mut count = 0usize;

    while pos < body.len() {
        count = count.saturating_add(1);
        quota.validate_chunk_count(count)?;

        let id_byte = body
            .get(pos)
            .copied()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        pos = pos.saturating_add(1);

        let id = id_byte & ID_MASK;
        let odd_size = (id_byte & ID_ODD_SIZE) != 0;
        let large = (id_byte & ID_LARGE) != 0;

        let word_count = if large {
            let b0 = body
                .get(pos)
                .copied()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let b1 = body
                .get(pos.saturating_add(1))
                .copied()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let b2 = body
                .get(pos.saturating_add(2))
                .copied()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            pos = pos.saturating_add(3);
            u32::from_le_bytes([b0, b1, b2, 0]) as usize
        } else {
            let b0 = body
                .get(pos)
                .copied()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            pos = pos.saturating_add(1);
            b0 as usize
        };

        let phys_len = word_count
            .checked_mul(2)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let end = pos
            .checked_add(phys_len)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if end > body.len() {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "WavPack サブブロック長がブロック境界を超過しています",
            ));
        }
        if odd_size && phys_len == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack サブブロックの ODD_SIZE 指定が不正です",
            ));
        }
        let logical_len = if odd_size {
            phys_len.saturating_sub(1)
        } else {
            phys_len
        };
        let payload = body
            .get(pos..pos.saturating_add(logical_len))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        pos = end;

        let is_bitstream = matches!(id, ID_WV_BITSTREAM | ID_WVC_BITSTREAM | ID_WVX_BITSTREAM);
        if !is_bitstream {
            quota.validate_metadata_bytes(logical_len as u64)?;
        }

        match id {
            ID_DUMMY => {}
            ID_DECORR_TERMS => out.decorr_terms = Some(payload),
            ID_DECORR_WEIGHTS => out.decorr_weights = Some(payload),
            ID_DECORR_SAMPLES => out.decorr_samples = Some(payload),
            ID_ENTROPY_VARS => out.entropy_vars = Some(payload),
            ID_HYBRID_PROFILE => out.hybrid_profile = Some(payload),
            ID_SHAPING_WEIGHTS => out.shaping_weights = Some(payload),
            ID_FLOAT_INFO => out.float_info = Some(payload),
            ID_INT32_INFO => out.int32_info = Some(payload),
            ID_WV_BITSTREAM => out.wv_bitstream = Some(payload),
            ID_WVC_BITSTREAM => out.wvc_bitstream = Some(payload),
            ID_WVX_BITSTREAM => out.wvx_bitstream = Some(payload),
            ID_CHANNEL_INFO => out.channel_info = Some(payload),
            ID_SAMPLE_RATE => out.sample_rate = Some(payload),
            other => {
                if (other & ID_OPTIONAL_DATA) == 0 {
                    return Err(CodecError::new(
                        CodecErrorKind::UnsupportedEncoding,
                        "未知の必須 WavPack サブブロックが含まれています",
                    ));
                }
            }
        }
    }

    Ok(out)
}

/// サブブロックを偶数バイト境界パディング付きで書き込みます。
pub fn write_subblock(out: &mut Vec<u8>, id: u8, payload: &[u8]) -> CodecResult<()> {
    let logical_len = payload.len();
    let odd = (logical_len & 1) == 1;
    let word_count = logical_len
        .checked_add(1)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?
        / 2;
    if word_count > 0x00FF_FFFF {
        return Err(CodecError::new(
            CodecErrorKind::ContainerSizeOverflow,
            "WavPack サブブロック長が 24-bit ワード上限を超過しました",
        ));
    }
    let mut id_byte = id & ID_MASK;
    if odd {
        id_byte |= ID_ODD_SIZE;
    }
    if word_count > 255 {
        id_byte |= ID_LARGE;
        let [w0, w1, w2, _] = (word_count as u32).to_le_bytes();
        out.push(id_byte);
        out.extend_from_slice(&[w0, w1, w2]);
    } else {
        out.push(id_byte);
        out.push(word_count as u8);
    }
    out.extend_from_slice(payload);
    if odd {
        out.push(0);
    }
    Ok(())
}

/// `ID_SAMPLE_RATE` サブブロックからカスタムサンプルレートを読み取ります。
pub fn decode_sample_rate_subblock(bytes: &[u8]) -> CodecResult<u32> {
    let val = match *bytes {
        [b0, b1, b2] => u32::from_le_bytes([b0, b1, b2, 0]),
        [b0, b1, b2, b3] => u32::from_le_bytes([b0, b1, b2, b3]),
        _ => {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack ID_SAMPLE_RATE サブブロック長が不正です",
            ));
        }
    };
    if val == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidSampleRate));
    }
    Ok(val)
}

/// カスタムサンプルレートを `ID_SAMPLE_RATE` 形式で書き出します。
pub fn write_sample_rate_subblock(out: &mut Vec<u8>, sample_rate: u32) -> CodecResult<()> {
    let [b0, b1, b2, b3] = sample_rate.to_le_bytes();
    if b3 == 0 {
        write_subblock(out, ID_SAMPLE_RATE, &[b0, b1, b2])
    } else {
        write_subblock(out, ID_SAMPLE_RATE, &[b0, b1, b2, b3])
    }
}

/// `ID_CHANNEL_INFO` サブブロックを解析し、`(total_channels, channel_mask)` を返します。
pub fn decode_channel_info_subblock(bytes: &[u8]) -> CodecResult<(u16, u32)> {
    let total_ch = bytes
        .first()
        .copied()
        .ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack ID_CHANNEL_INFO が空です",
            )
        })?
        .saturating_add(1) as u16;
    let mask = match bytes.len() {
        1 => 0u32,
        2 => u32::from(bytes.get(1).copied().unwrap_or(0)),
        3 => u32::from_le_bytes([
            bytes.get(1).copied().unwrap_or(0),
            bytes.get(2).copied().unwrap_or(0),
            0,
            0,
        ]),
        4 => u32::from_le_bytes([
            bytes.get(1).copied().unwrap_or(0),
            bytes.get(2).copied().unwrap_or(0),
            bytes.get(3).copied().unwrap_or(0),
            0,
        ]),
        _ => u32::from_le_bytes([
            bytes.get(1).copied().unwrap_or(0),
            bytes.get(2).copied().unwrap_or(0),
            bytes.get(3).copied().unwrap_or(0),
            bytes.get(4).copied().unwrap_or(0),
        ]),
    };
    Ok((total_ch, mask))
}

/// `ID_CHANNEL_INFO` サブブロックを書き出します。
pub fn write_channel_info_subblock(
    out: &mut Vec<u8>,
    channels: u16,
    channel_mask: u32,
) -> CodecResult<()> {
    let ch_byte = channels.saturating_sub(1).min(255) as u8;
    let [m0, m1, m2, m3] = channel_mask.to_le_bytes();
    if m3 != 0 {
        write_subblock(out, ID_CHANNEL_INFO, &[ch_byte, m0, m1, m2, m3])
    } else if m2 != 0 {
        write_subblock(out, ID_CHANNEL_INFO, &[ch_byte, m0, m1, m2])
    } else if m1 != 0 {
        write_subblock(out, ID_CHANNEL_INFO, &[ch_byte, m0, m1])
    } else {
        write_subblock(out, ID_CHANNEL_INFO, &[ch_byte, m0])
    }
}
