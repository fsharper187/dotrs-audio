//! Apple Core Audio Format（`.caf`）チャンク解析・7-bit BE varint・構築ユーティリティです。

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{
    CodecRead, CodecReadSeek, CodecWrite, read_f64_be, read_fourcc, read_u16_be, read_u32_be,
    write_f64_be, write_i32_be, write_i64_be, write_u16_be, write_u32_be,
};
use crate::quota::CodecQuota;

/// CAF ファイルマジック（`b"caff"`）。
pub const CAF_MAGIC: [u8; 4] = *b"caff";

/// CAF 標準バージョン（`1`）。
pub const CAF_VERSION: u16 = 1;

/// `desc` チャンクの固定本文バイト数。
pub const CAF_DESC_CHUNK_BYTES: i64 = 32;

/// `pakt` チャンクヘッダ部の固定バイト数。
pub const CAF_PAKT_HEADER_BYTES: usize = 24;

/// `mFormatFlags`: IEEE Float フラグ（bit 0）。
pub const CAF_LPCM_FLAG_IS_FLOAT: u32 = 1 << 0;

/// `mFormatFlags`: Little-Endian フラグ（bit 1）。
pub const CAF_LPCM_FLAG_IS_LITTLE_ENDIAN: u32 = 1 << 1;

/// CAF 7-bit BE 可変長整数の最大バイト数（64-bit 保護）。
pub const CAF_VARINT_MAX_BYTES: usize = 10;

/// `desc` チャンク構造です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CafAudioDescription {
    pub sample_rate: f64,
    pub format_id: [u8; 4],
    pub format_flags: u32,
    pub bytes_per_packet: u32,
    pub frames_per_packet: u32,
    pub channels_per_frame: u32,
    pub bits_per_channel: u32,
}

/// `pakt` チャンクヘッダ＋パケットテーブルです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CafPacketTable {
    pub number_packets: i64,
    pub number_valid_frames: i64,
    pub priming_frames: i32,
    pub remainder_frames: i32,
    pub packet_sizes: Vec<u32>,
    pub packet_frames: Vec<u32>,
    pub packet_offsets: Vec<u64>,
}

/// 解析済み CAF コンテナ情報です。
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedCafContainer {
    pub desc: CafAudioDescription,
    pub kuki: Option<Vec<u8>>,
    pub pakt: Option<CafPacketTable>,
    pub channel_layout_tag: Option<u32>,
    pub info_entries: Vec<(String, String)>,
    pub data_chunk_pos: u64,
    pub data_payload_pos: u64,
    pub data_payload_len: Option<u64>,
    pub data_edit_count: u32,
}

/// CAF ファイルヘッダ（8B: `"caff"`, version `1`, flags `0`）を読み取り検証します。
pub fn read_caf_file_header(reader: &mut dyn CodecRead) -> CodecResult<()> {
    let magic = read_fourcc(reader)?;
    if magic != CAF_MAGIC {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic));
    }
    let version = read_u16_be(reader)?;
    if version != CAF_VERSION {
        return Err(CodecError::new(
            CodecErrorKind::UnsupportedContainer,
            "未対応の CAF ファイルバージョンです（1 のみ対応）",
        ));
    }
    let _flags = read_u16_be(reader)?;
    Ok(())
}

/// CAF ファイルヘッダ（8B）を書き込みます。
pub fn write_caf_file_header(writer: &mut dyn CodecWrite) -> CodecResult<()> {
    writer.write_all_bytes(&CAF_MAGIC)?;
    write_u16_be(writer, CAF_VERSION)?;
    write_u16_be(writer, 0)?;
    Ok(())
}

/// CAF チャンクヘッダ（12B: `chunk_type`, `chunk_size`）を書き込みます。
pub fn write_caf_chunk_header(
    writer: &mut dyn CodecWrite,
    chunk_type: [u8; 4],
    chunk_size: i64,
) -> CodecResult<()> {
    writer.write_all_bytes(&chunk_type)?;
    write_i64_be(writer, chunk_size)?;
    Ok(())
}

/// CAF `desc` チャンク本文（32B BE）を書き込みます。
pub fn write_caf_desc_chunk(
    writer: &mut dyn CodecWrite,
    desc: &CafAudioDescription,
) -> CodecResult<()> {
    write_caf_chunk_header(writer, *b"desc", CAF_DESC_CHUNK_BYTES)?;
    write_f64_be(writer, desc.sample_rate)?;
    writer.write_all_bytes(&desc.format_id)?;
    write_u32_be(writer, desc.format_flags)?;
    write_u32_be(writer, desc.bytes_per_packet)?;
    write_u32_be(writer, desc.frames_per_packet)?;
    write_u32_be(writer, desc.channels_per_frame)?;
    write_u32_be(writer, desc.bits_per_channel)?;
    Ok(())
}

/// MSB 継続ビット方式の CAF 7-bit BE 可変長整数をバイト列から読み取ります。
pub fn read_caf_varint_u64(data: &[u8], pos: &mut usize) -> CodecResult<u64> {
    let mut val = 0u64;
    for i in 0..CAF_VARINT_MAX_BYTES {
        let b = data
            .get(*pos)
            .copied()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        *pos = pos.saturating_add(1);
        if i == 9 && (b & 0x7F) > 1 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "CAF 可変長整数が 64-bit 範囲を超過しました",
            ));
        }
        if val > (u64::MAX >> 7) {
            return Err(CodecError::new(
                CodecErrorKind::ArithmeticOverflow,
                "CAF 可変長整数の復号中に桁あふれが発生しました",
            ));
        }
        val = (val << 7) | u64::from(b & 0x7F);
        if (b & 0x80) == 0 {
            return Ok(val);
        }
    }
    Err(CodecError::new(
        CodecErrorKind::CorruptData,
        "CAF 可変長整数が 10 バイト上限を超過しました",
    ))
}

/// MSB 継続ビット方式の CAF 7-bit BE 可変長整数をエンコードして書き込みます。
pub fn encode_caf_varint_u64(mut val: u64, out: &mut Vec<u8>) {
    let mut tmp = [0u8; CAF_VARINT_MAX_BYTES];
    let mut len = 1usize;
    if let Some(d) = tmp.first_mut() {
        *d = (val & 0x7F) as u8;
    }
    val >>= 7;
    while val > 0 && len < CAF_VARINT_MAX_BYTES {
        if let Some(d) = tmp.get_mut(len) {
            *d = ((val & 0x7F) as u8) | 0x80;
        }
        val >>= 7;
        len = len.saturating_add(1);
    }
    let mut i = len;
    while i > 0 {
        i = i.saturating_sub(1);
        if let Some(&b) = tmp.get(i) {
            out.push(b);
        }
    }
}

/// CAF `pakt` チャンク本文を解析します。
pub fn parse_caf_pakt(
    body: &[u8],
    desc: &CafAudioDescription,
    quota: &CodecQuota,
) -> CodecResult<CafPacketTable> {
    if body.len() < CAF_PAKT_HEADER_BYTES {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "CAF pakt チャンクが 24 バイト未満です",
        ));
    }
    let b0 = body.get(0..8).unwrap_or(&[]);
    let b1 = body.get(8..16).unwrap_or(&[]);
    let b2 = body.get(16..20).unwrap_or(&[]);
    let b3 = body.get(20..24).unwrap_or(&[]);
    let number_packets = match *b0 {
        [x0, x1, x2, x3, x4, x5, x6, x7] => i64::from_be_bytes([x0, x1, x2, x3, x4, x5, x6, x7]),
        _ => return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader)),
    };
    let number_valid_frames = match *b1 {
        [x0, x1, x2, x3, x4, x5, x6, x7] => i64::from_be_bytes([x0, x1, x2, x3, x4, x5, x6, x7]),
        _ => return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader)),
    };
    let priming_frames = match *b2 {
        [x0, x1, x2, x3] => i32::from_be_bytes([x0, x1, x2, x3]),
        _ => return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader)),
    };
    let remainder_frames = match *b3 {
        [x0, x1, x2, x3] => i32::from_be_bytes([x0, x1, x2, x3]),
        _ => return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader)),
    };
    if number_packets < 0 || number_valid_frames < 0 || priming_frames < 0 || remainder_frames < 0 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "CAF pakt チャンクに負のカウンタが含まれています",
        ));
    }
    quota.validate_frames(number_valid_frames as u64)?;
    let pkt_count = usize::try_from(number_packets)
        .map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if pkt_count > quota.max_chunks().saturating_mul(64).max(65_536) {
        return Err(CodecError::new(
            CodecErrorKind::QuotaExceeded,
            "CAF pakt パケット数がクォータ上限を超過しました",
        ));
    }

    let var_bytes = desc.bytes_per_packet == 0;
    let var_frames = desc.frames_per_packet == 0;
    let mut packet_sizes = Vec::with_capacity(pkt_count.min(4_096));
    let mut packet_frames = Vec::with_capacity(pkt_count.min(4_096));
    let mut packet_offsets = Vec::with_capacity(pkt_count.min(4_096));
    let mut pos = CAF_PAKT_HEADER_BYTES;
    let mut cum_offset = 0u64;

    for _ in 0..pkt_count {
        let p_size = if var_bytes {
            let v = read_caf_varint_u64(body, &mut pos)?;
            u32::try_from(v).map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?
        } else {
            desc.bytes_per_packet
        };
        let p_frames = if var_frames {
            let v = read_caf_varint_u64(body, &mut pos)?;
            u32::try_from(v).map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?
        } else {
            desc.frames_per_packet
        };
        packet_offsets.push(cum_offset);
        packet_sizes.push(p_size);
        packet_frames.push(p_frames);
        cum_offset = cum_offset
            .checked_add(u64::from(p_size))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    }

    Ok(CafPacketTable {
        number_packets,
        number_valid_frames,
        priming_frames,
        remainder_frames,
        packet_sizes,
        packet_frames,
        packet_offsets,
    })
}

/// CAF `pakt` チャンク（ヘッダ 12B ＋本文）を書き出します。
pub fn write_caf_pakt_chunk(
    writer: &mut dyn CodecWrite,
    packet_sizes: &[u32],
    valid_frames: u64,
    priming_frames: i32,
    remainder_frames: i32,
) -> CodecResult<()> {
    let mut var_buf = Vec::with_capacity(packet_sizes.len().saturating_mul(2));
    for &sz in packet_sizes {
        encode_caf_varint_u64(u64::from(sz), &mut var_buf);
    }
    let body_len = (CAF_PAKT_HEADER_BYTES as i64)
        .checked_add(var_buf.len() as i64)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    write_caf_chunk_header(writer, *b"pakt", body_len)?;
    write_i64_be(writer, packet_sizes.len() as i64)?;
    write_i64_be(writer, valid_frames as i64)?;
    write_i32_be(writer, priming_frames)?;
    write_i32_be(writer, remainder_frames)?;
    writer.write_all_bytes(&var_buf)?;
    Ok(())
}

/// CAF `info` チャンクの NUL 区切り Key-Value 文字列辞書を解析します。
fn parse_caf_info_chunk(body: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if body.len() < 4 {
        return out;
    }
    let cnt_slice = body.get(0..4).unwrap_or(&[]);
    let num_entries = match *cnt_slice {
        [b0, b1, b2, b3] => u32::from_be_bytes([b0, b1, b2, b3]) as usize,
        _ => return out,
    };
    let mut pos = 4usize;
    let limit = num_entries.min(256);
    for _ in 0..limit {
        let Some(k_rel) = body.get(pos..).and_then(|s| s.iter().position(|&b| b == 0)) else {
            break;
        };
        let k_end = pos.saturating_add(k_rel);
        let key = body
            .get(pos..k_end)
            .and_then(|s| core::str::from_utf8(s).ok())
            .unwrap_or("");
        pos = k_end.saturating_add(1);

        let Some(v_rel) = body.get(pos..).and_then(|s| s.iter().position(|&b| b == 0)) else {
            break;
        };
        let v_end = pos.saturating_add(v_rel);
        let val = body
            .get(pos..v_end)
            .and_then(|s| core::str::from_utf8(s).ok())
            .unwrap_or("");
        pos = v_end.saturating_add(1);

        if !key.is_empty() {
            out.push((String::from(key), String::from(val)));
        }
    }
    out
}

/// CAF `info` チャンクを書き出します。
pub fn write_caf_info_chunk(
    writer: &mut dyn CodecWrite,
    entries: &[(String, String)],
) -> CodecResult<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut body = Vec::new();
    body.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for (k, v) in entries {
        body.extend_from_slice(k.as_bytes());
        body.push(0);
        body.extend_from_slice(v.as_bytes());
        body.push(0);
    }
    write_caf_chunk_header(writer, *b"info", body.len() as i64)?;
    writer.write_all_bytes(&body)?;
    Ok(())
}

/// CAF コンテナ全体を走査し、`desc` / `kuki` / `pakt` / `chan` / `info` / `data` 位置を解決します。
pub fn parse_caf_container(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<ParsedCafContainer> {
    let stream_len = reader.stream_len()?;
    if let Some(len) = stream_len {
        quota.validate_stream_bytes(len)?;
    }
    read_caf_file_header(reader)?;

    let mut desc: Option<CafAudioDescription> = None;
    let mut kuki: Option<Vec<u8>> = None;
    let mut pakt_raw: Option<Vec<u8>> = None;
    let mut channel_layout_tag: Option<u32> = None;
    let mut info_entries = Vec::new();
    let mut data_chunk_pos: Option<u64> = None;
    let mut data_payload_pos: Option<u64> = None;
    let mut data_payload_len: Option<u64> = None;
    let mut data_edit_count = 0u32;
    let mut chunk_count = 0usize;

    loop {
        let chunk_start = reader.position()?;
        if let Some(total) = stream_len
            && chunk_start >= total
        {
            break;
        }
        let mut hdr = [0u8; 12];
        let n = reader.read_up_to(&mut hdr)?;
        if n == 0 {
            break;
        }
        if n < 12 {
            let Some(rest) = hdr.get_mut(n..) else {
                return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
            };
            reader.read_exact_bytes(rest)?;
        }

        chunk_count = chunk_count.saturating_add(1);
        quota.validate_chunk_count(chunk_count)?;

        let [t0, t1, t2, t3, s0, s1, s2, s3, s4, s5, s6, s7] = hdr;
        let chunk_type = [t0, t1, t2, t3];
        let chunk_size = i64::from_be_bytes([s0, s1, s2, s3, s4, s5, s6, s7]);
        if chunk_size < -1 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "CAF チャンクサイズに -1 未満の不正値が含まれています",
            ));
        }
        if chunk_size == -1 && chunk_type != *b"data" {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "data 以外の CAF チャンクでサイズ -1 は許可されていません",
            ));
        }

        let body_start = reader.position()?;
        match &chunk_type {
            b"desc" => {
                if chunk_size != CAF_DESC_CHUNK_BYTES {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "CAF desc チャンクサイズが 32 バイトではありません",
                    ));
                }
                let sample_rate = read_f64_be(reader)?;
                let format_id = read_fourcc(reader)?;
                let format_flags = read_u32_be(reader)?;
                let bytes_per_packet = read_u32_be(reader)?;
                let frames_per_packet = read_u32_be(reader)?;
                let channels_per_frame = read_u32_be(reader)?;
                let bits_per_channel = read_u32_be(reader)?;

                if !sample_rate.is_finite() || sample_rate <= 0.0 || sample_rate > 1.0e9 {
                    return Err(CodecError::from_kind(CodecErrorKind::InvalidSampleRate));
                }
                let sr_u32 = sample_rate as u32;
                quota.validate_sample_rate(sr_u32)?;
                let ch_u16 = u16::try_from(channels_per_frame)
                    .map_err(|_| CodecError::from_kind(CodecErrorKind::InvalidChannelCount))?;
                quota.validate_channels(ch_u16)?;
                desc = Some(CafAudioDescription {
                    sample_rate,
                    format_id,
                    format_flags,
                    bytes_per_packet,
                    frames_per_packet,
                    channels_per_frame,
                    bits_per_channel,
                });
            }
            b"kuki" => {
                let sz = chunk_size as u64;
                quota.validate_metadata_bytes(sz)?;
                let mut buf = alloc::vec![0u8; sz as usize];
                reader.read_exact_bytes(&mut buf)?;
                kuki = Some(buf);
            }
            b"pakt" => {
                let sz = chunk_size as u64;
                quota.validate_metadata_bytes(sz)?;
                let mut buf = alloc::vec![0u8; sz as usize];
                reader.read_exact_bytes(&mut buf)?;
                pakt_raw = Some(buf);
            }
            b"chan" => {
                let sz = chunk_size as u64;
                quota.validate_metadata_bytes(sz)?;
                if sz >= 4 {
                    channel_layout_tag = Some(read_u32_be(reader)?);
                    let rem = sz.saturating_sub(4);
                    if rem > 0 {
                        let _ = reader.seek_abs(body_start.saturating_add(sz))?;
                    }
                } else {
                    let _ = reader.seek_abs(body_start.saturating_add(sz))?;
                }
            }
            b"info" => {
                let sz = chunk_size as u64;
                quota.validate_metadata_bytes(sz)?;
                let mut buf = alloc::vec![0u8; sz as usize];
                reader.read_exact_bytes(&mut buf)?;
                info_entries = parse_caf_info_chunk(&buf);
            }
            b"data" => {
                if chunk_size != -1 && chunk_size < 4 {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "CAF data チャンクサイズが 4 バイト未満です",
                    ));
                }
                data_edit_count = read_u32_be(reader)?;
                data_chunk_pos = Some(chunk_start);
                data_payload_pos = Some(body_start.saturating_add(4));
                if chunk_size == -1 {
                    data_payload_len =
                        stream_len.map(|total| total.saturating_sub(body_start.saturating_add(4)));
                    break;
                }
                let payload_len = (chunk_size as u64).saturating_sub(4);
                let next_pos = body_start
                    .checked_add(chunk_size as u64)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                if let Some(total) = stream_len
                    && next_pos > total
                {
                    return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
                }
                data_payload_len = Some(payload_len);
                let _ = reader.seek_abs(next_pos)?;
            }
            _ => {
                let sz = chunk_size as u64;
                let next_pos = body_start
                    .checked_add(sz)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                if let Some(total) = stream_len
                    && next_pos > total
                {
                    return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
                }
                let _ = reader.seek_abs(next_pos)?;
            }
        }
    }

    let desc_val = desc.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "CAF ファイルに必須の desc チャンクが存在しません",
        )
    })?;
    let (d_chunk_pos, d_pay_pos) = match (data_chunk_pos, data_payload_pos) {
        (Some(c), Some(p)) => (c, p),
        _ => {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "CAF ファイルに必須の data チャンクが存在しません",
            ));
        }
    };
    let pakt = match pakt_raw {
        Some(ref raw) => Some(parse_caf_pakt(raw, &desc_val, quota)?),
        None => None,
    };

    Ok(ParsedCafContainer {
        desc: desc_val,
        kuki,
        pakt,
        channel_layout_tag,
        info_entries,
        data_chunk_pos: d_chunk_pos,
        data_payload_pos: d_pay_pos,
        data_payload_len,
        data_edit_count,
    })
}
