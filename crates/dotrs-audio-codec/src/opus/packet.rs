//! RFC 6716 §3 / Appendix B / RFC 8251 §4 Opus パケットフレーミング解析です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::opus::types::{
    OPUS_MAX_FRAMES_PER_PACKET, OPUS_MAX_PACKET_SAMPLES_48K, OpusPacketToc, OpusParsedPacket,
};

/// RFC 6716 §3.2.1 の 1 または 2 バイトフレーム長符号化を読み取ります。
pub fn parse_opus_frame_length(data: &[u8], cursor: &mut usize) -> CodecResult<usize> {
    let &b0 = data.get(*cursor).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptData,
            "Opus フレーム長バイトが不足しています",
        )
    })?;
    *cursor = cursor.checked_add(1).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::ArithmeticOverflow,
            "Opus パケットカーソルが桁あふれしました",
        )
    })?;
    if b0 < 252 {
        return Ok(b0 as usize);
    }
    let &b1 = data.get(*cursor).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptData,
            "Opus 2 バイトフレーム長の第 2 バイトが不足しています",
        )
    })?;
    *cursor = cursor.checked_add(1).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::ArithmeticOverflow,
            "Opus パケットカーソルが桁あふれしました",
        )
    })?;
    let len = (b0 as usize)
        .checked_add((b1 as usize).saturating_mul(4))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    Ok(len)
}

fn validate_frame_count_and_duration(toc: OpusPacketToc, frame_count: usize) -> CodecResult<()> {
    if frame_count == 0 || frame_count > OPUS_MAX_FRAMES_PER_PACKET {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "Opus パケットのフレーム数が有効範囲（1..=48）外です",
        ));
    }
    let per_frame = toc.frame_duration.samples_at_48k();
    let total = frame_count
        .checked_mul(per_frame)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if total > OPUS_MAX_PACKET_SAMPLES_48K {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "Opus パケットの総再生時間が上限 120 ms（5,760 サンプル）を超過しています",
        ));
    }
    Ok(())
}

/// RFC 6716 §3.2.5 / RFC 8251 §4 のパディング長ヘッダを読み取り、データ末尾の切詰長を返します。
fn parse_code3_padding(packet: &[u8], cursor: &mut usize) -> CodecResult<usize> {
    let mut pad_data_bytes = 0usize;
    loop {
        let &p = packet.get(*cursor).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptData,
                "Opus Code 3 パディング長バイトが不足しています",
            )
        })?;
        *cursor = cursor.checked_add(1).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::ArithmeticOverflow,
                "Opus パディングカーソルが桁あふれしました",
            )
        })?;
        let add = if p == 255 { 254usize } else { p as usize };
        pad_data_bytes = pad_data_bytes.checked_add(add).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptData,
                "Opus パディング長が桁あふれしました",
            )
        })?;
        // RFC 8251 §4: ヘッダ位置と末尾パディングが交差・超過した不正パケットを即時拒否
        if *cursor > packet.len().saturating_sub(pad_data_bytes) {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "Opus Code 3 パディング長がパケット有効残余長を超過しています",
            ));
        }
        if p < 255 {
            break;
        }
    }
    Ok(pad_data_bytes)
}

fn take_slice<'a>(packet: &'a [u8], cursor: &mut usize, len: usize) -> CodecResult<&'a [u8]> {
    let end = cursor.checked_add(len).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptData,
            "Opus フレーム切片の終端が桁あふれしました",
        )
    })?;
    let slice = packet.get(*cursor..end).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptData,
            "Opus フレームデータがパケット境界を超過しています",
        )
    })?;
    *cursor = end;
    Ok(slice)
}

/// 標準の Opus パケット（RFC 6716 §3）を検証し、各フレーム切片へ分解します。
pub fn parse_opus_packet(packet: &[u8]) -> CodecResult<OpusParsedPacket<'_>> {
    let &toc_byte = packet.first().ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptData,
            "空の Opus パケットは復号できません",
        )
    })?;
    let toc = OpusPacketToc::from_byte(toc_byte);
    let mut cursor = 1usize;

    match toc.frame_code {
        0 => {
            let payload = packet.get(cursor..).unwrap_or(&[]);
            let mut frames = Vec::with_capacity(1);
            frames.push(payload);
            Ok(OpusParsedPacket::from_parts(
                toc,
                frames,
                false,
                0,
                packet.len(),
            ))
        }
        1 => {
            let rem = packet.len().saturating_sub(cursor);
            if (rem & 1) != 0 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Opus Code 1 パケットのペイロード長が奇数です（RFC 6716 R2 違反）",
                ));
            }
            let half = rem / 2;
            let f0 = take_slice(packet, &mut cursor, half)?;
            let f1 = take_slice(packet, &mut cursor, half)?;
            let mut frames = Vec::with_capacity(2);
            frames.push(f0);
            frames.push(f1);
            Ok(OpusParsedPacket::from_parts(
                toc,
                frames,
                false,
                0,
                packet.len(),
            ))
        }
        2 => {
            let len0 = parse_opus_frame_length(packet, &mut cursor)?;
            let rem = packet
                .len()
                .checked_sub(cursor)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            if len0 > rem {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Opus Code 2 第 1 フレーム長がパケット残余長を超過しています",
                ));
            }
            let f0 = take_slice(packet, &mut cursor, len0)?;
            let f1 = packet.get(cursor..).unwrap_or(&[]);
            let mut frames = Vec::with_capacity(2);
            frames.push(f0);
            frames.push(f1);
            Ok(OpusParsedPacket::from_parts(
                toc,
                frames,
                true,
                0,
                packet.len(),
            ))
        }
        _ => {
            let &fc = packet.get(cursor).ok_or_else(|| {
                CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Opus Code 3 フレーム数バイトが不足しています",
                )
            })?;
            cursor = cursor.saturating_add(1);
            let vbr = (fc & 0x80) != 0;
            let has_padding = (fc & 0x40) != 0;
            let frame_count = (fc & 0x3F) as usize;
            validate_frame_count_and_duration(toc, frame_count)?;

            let pad_data_bytes = if has_padding {
                parse_code3_padding(packet, &mut cursor)?
            } else {
                0usize
            };
            let payload_end = packet.len().checked_sub(pad_data_bytes).ok_or_else(|| {
                CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Opus Code 3 パディング長がパケット長を超過しています",
                )
            })?;
            if cursor > payload_end {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Opus Code 3 ヘッダとパディング領域が重複しています",
                ));
            }

            let mut frames = Vec::with_capacity(frame_count);
            if !vbr {
                let rem = payload_end.saturating_sub(cursor);
                if rem % frame_count != 0 {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptData,
                        "Opus Code 3 CBR ペイロード長がフレーム数で割り切れません（RFC 6716 R6 違反）",
                    ));
                }
                let frame_len = rem / frame_count;
                for _ in 0..frame_count {
                    frames.push(take_slice(packet, &mut cursor, frame_len)?);
                }
            } else {
                let mut lengths = Vec::with_capacity(frame_count.saturating_sub(1));
                let mut sum = 0usize;
                for _ in 0..frame_count.saturating_sub(1) {
                    let len = parse_opus_frame_length(packet, &mut cursor)?;
                    sum = sum
                        .checked_add(len)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                    lengths.push(len);
                }
                let rem = payload_end.checked_sub(cursor).ok_or_else(|| {
                    CodecError::new(
                        CodecErrorKind::CorruptData,
                        "Opus Code 3 VBR ヘッダがペイロード終端を超過しています",
                    )
                })?;
                if sum > rem {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptData,
                        "Opus Code 3 VBR フレーム長合計が有効ペイロード長を超過しています",
                    ));
                }
                for len in lengths {
                    frames.push(take_slice(packet, &mut cursor, len)?);
                }
                let last_len = rem.saturating_sub(sum);
                frames.push(take_slice(packet, &mut cursor, last_len)?);
            }

            Ok(OpusParsedPacket::from_parts(
                toc,
                frames,
                vbr,
                pad_data_bytes,
                packet.len(),
            ))
        }
    }
}

/// 自己区切り（Self-Delimiting）Opus パケット（RFC 6716 Appendix B）を解析します。
pub fn parse_opus_packet_self_delimiting(packet: &[u8]) -> CodecResult<OpusParsedPacket<'_>> {
    let &toc_byte = packet.first().ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptData,
            "空の自己区切り Opus パケットは解析できません",
        )
    })?;
    let toc = OpusPacketToc::from_byte(toc_byte);
    let mut cursor = 1usize;

    match toc.frame_code {
        0 => {
            let len = parse_opus_frame_length(packet, &mut cursor)?;
            let f0 = take_slice(packet, &mut cursor, len)?;
            let mut frames = Vec::with_capacity(1);
            frames.push(f0);
            Ok(OpusParsedPacket::from_parts(toc, frames, false, 0, cursor))
        }
        1 => {
            let len = parse_opus_frame_length(packet, &mut cursor)?;
            let f0 = take_slice(packet, &mut cursor, len)?;
            let f1 = take_slice(packet, &mut cursor, len)?;
            let mut frames = Vec::with_capacity(2);
            frames.push(f0);
            frames.push(f1);
            Ok(OpusParsedPacket::from_parts(toc, frames, false, 0, cursor))
        }
        2 => {
            let len0 = parse_opus_frame_length(packet, &mut cursor)?;
            let len1 = parse_opus_frame_length(packet, &mut cursor)?;
            let f0 = take_slice(packet, &mut cursor, len0)?;
            let f1 = take_slice(packet, &mut cursor, len1)?;
            let mut frames = Vec::with_capacity(2);
            frames.push(f0);
            frames.push(f1);
            Ok(OpusParsedPacket::from_parts(toc, frames, true, 0, cursor))
        }
        _ => {
            let &fc = packet.get(cursor).ok_or_else(|| {
                CodecError::new(
                    CodecErrorKind::CorruptData,
                    "自己区切り Opus Code 3 フレーム数バイトが不足しています",
                )
            })?;
            cursor = cursor.saturating_add(1);
            let vbr = (fc & 0x80) != 0;
            let has_padding = (fc & 0x40) != 0;
            let frame_count = (fc & 0x3F) as usize;
            validate_frame_count_and_duration(toc, frame_count)?;

            let pad_data_bytes = if has_padding {
                parse_code3_padding(packet, &mut cursor)?
            } else {
                0usize
            };

            let mut frames = Vec::with_capacity(frame_count);
            if !vbr {
                let len = parse_opus_frame_length(packet, &mut cursor)?;
                for _ in 0..frame_count {
                    frames.push(take_slice(packet, &mut cursor, len)?);
                }
            } else {
                let mut lengths = Vec::with_capacity(frame_count);
                for _ in 0..frame_count {
                    lengths.push(parse_opus_frame_length(packet, &mut cursor)?);
                }
                for len in lengths {
                    frames.push(take_slice(packet, &mut cursor, len)?);
                }
            }
            let _pad = take_slice(packet, &mut cursor, pad_data_bytes)?;
            Ok(OpusParsedPacket::from_parts(
                toc,
                frames,
                vbr,
                pad_data_bytes,
                cursor,
            ))
        }
    }
}

/// マルチストリーム Opus パケット（RFC 7845 §5.1.1）を `stream_count` 個へ分割します。
pub fn split_multistream_packet<'a>(
    packet: &'a [u8],
    stream_count: usize,
) -> CodecResult<Vec<OpusParsedPacket<'a>>> {
    if stream_count == 0 || stream_count > 255 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "Opus マルチストリーム数が有効範囲（1..=255）外です",
        ));
    }
    let mut result = Vec::with_capacity(stream_count);
    let mut offset = 0usize;
    let mut expected_samples_48k: Option<usize> = None;

    for idx in 0..stream_count {
        let rest = packet.get(offset..).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptData,
                "Opus マルチストリームパケットが途中で終了しています",
            )
        })?;
        let parsed = if idx.saturating_add(1) < stream_count {
            parse_opus_packet_self_delimiting(rest)?
        } else {
            parse_opus_packet(rest)?
        };
        let dur = parsed.total_samples_at_48k();
        match expected_samples_48k {
            None => expected_samples_48k = Some(dur),
            Some(exp) if exp != dur => {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Opus マルチストリーム内の要素ストリーム再生長が一致しません",
                ));
            }
            Some(_) => {}
        }
        offset = offset
            .checked_add(parsed.packet_bytes_consumed)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        result.push(parsed);
    }

    Ok(result)
}
