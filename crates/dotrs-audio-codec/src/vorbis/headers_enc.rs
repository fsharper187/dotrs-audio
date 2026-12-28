//! Xiph.Org Vorbis I 3 種ヘッダパケット（Identification / Comment / Setup）生成です。

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::vorbis::bitwriter::{VorbisBitWriter, vorbis_ilog_u32};
use crate::vorbis::comment::{VORBIS_PACKET_COMMENT, VorbisComment, VorbisCommentEntry};
use crate::vorbis::enc_codebooks::{EncCodebook, VORBIS_ENC_CODEBOOK_COUNT};
use crate::vorbis::enc_types::{VORBIS_DEFAULT_VENDOR_STRING, VorbisEncodeOptions};
use crate::vorbis::floor1_enc::Floor1Encoder;
use crate::vorbis::header::{VORBIS_PACKET_IDENTIFICATION, VORBIS_PACKET_SETUP, VorbisIdentHeader};
use crate::vorbis::residue_enc::ResidueEncoder;

/// Identification ヘッダパケット（Packet 1、固定 30 バイト）を生成します。
pub fn build_ident_packet(
    channels: u8,
    sample_rate: u32,
    blocksize_0: u16,
    blocksize_1: u16,
    nominal_bitrate: i32,
) -> (Vec<u8>, VorbisIdentHeader) {
    let exp0 = blocksize_0.trailing_zeros() as u8;
    let exp1 = blocksize_1.trailing_zeros() as u8;
    let mut pkt = Vec::with_capacity(30);
    pkt.extend_from_slice(&VORBIS_PACKET_IDENTIFICATION);
    pkt.extend_from_slice(&0u32.to_le_bytes()); // version = 0
    pkt.push(channels);
    pkt.extend_from_slice(&sample_rate.to_le_bytes());
    pkt.extend_from_slice(&0i32.to_le_bytes()); // bitrate_maximum
    pkt.extend_from_slice(&nominal_bitrate.to_le_bytes()); // bitrate_nominal
    pkt.extend_from_slice(&0i32.to_le_bytes()); // bitrate_minimum
    pkt.push(((exp1 & 0x0F) << 4) | (exp0 & 0x0F));
    pkt.push(0x01); // framing_flag = 1

    let ident = VorbisIdentHeader {
        version: 0,
        channels,
        sample_rate,
        bitrate_maximum: 0,
        bitrate_nominal: nominal_bitrate,
        bitrate_minimum: 0,
        blocksize_0,
        blocksize_1,
    };
    (pkt, ident)
}

fn has_comment_key(entries: &[VorbisCommentEntry], key: &str) -> bool {
    entries.iter().any(|e| e.key.eq_ignore_ascii_case(key))
}

/// Comment ヘッダパケット（Packet 2）をクォータ検証付きで生成します。
pub fn build_comment_packet(
    options: &VorbisEncodeOptions,
) -> CodecResult<(Vec<u8>, VorbisComment)> {
    let quota = options.quota();
    let vendor = options.vendor().unwrap_or(VORBIS_DEFAULT_VENDOR_STRING);
    let mut total_meta_bytes = vendor.len() as u64;
    quota.validate_metadata_bytes(total_meta_bytes)?;

    let mut entries: Vec<VorbisCommentEntry> =
        Vec::with_capacity(options.comments().len().saturating_add(3));
    for (k, v) in options.comments() {
        entries.push(VorbisCommentEntry {
            key: k.clone(),
            value: v.clone(),
        });
    }

    if let Some(start) = options.loop_start() {
        if !has_comment_key(&entries, "LOOPSTART") {
            entries.push(VorbisCommentEntry {
                key: String::from("LOOPSTART"),
                value: format!("{start}"),
            });
        }
        if let Some(len) = options.loop_length() {
            if !has_comment_key(&entries, "LOOPLENGTH") {
                entries.push(VorbisCommentEntry {
                    key: String::from("LOOPLENGTH"),
                    value: format!("{len}"),
                });
            }
        } else if let Some(end) = options.loop_end()
            && !has_comment_key(&entries, "LOOPEND")
        {
            entries.push(VorbisCommentEntry {
                key: String::from("LOOPEND"),
                value: format!("{end}"),
            });
        }
    }

    if entries.len() > quota.max_chunks() {
        return Err(CodecError::new(
            CodecErrorKind::QuotaExceeded,
            "Vorbis Comment のエントリ数がクォータ上限を超過しました",
        ));
    }

    let mut pkt = Vec::with_capacity(64);
    pkt.extend_from_slice(&VORBIS_PACKET_COMMENT);
    pkt.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    pkt.extend_from_slice(vendor.as_bytes());
    pkt.extend_from_slice(&(entries.len() as u32).to_le_bytes());

    for entry in &entries {
        let item_len = entry
            .key
            .len()
            .checked_add(1)
            .and_then(|v| v.checked_add(entry.value.len()))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        total_meta_bytes = total_meta_bytes
            .checked_add(item_len as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        quota.validate_metadata_bytes(total_meta_bytes)?;

        pkt.extend_from_slice(&(item_len as u32).to_le_bytes());
        pkt.extend_from_slice(entry.key.as_bytes());
        pkt.push(b'=');
        pkt.extend_from_slice(entry.value.as_bytes());
    }
    pkt.push(0x01); // framing_bit = 1

    let comment = VorbisComment::from_parts(String::from(vendor), entries);
    Ok((pkt, comment))
}

fn write_mapping0(
    bw: &mut VorbisBitWriter,
    channels: u8,
    use_coupling: bool,
    floor_idx: u8,
    residue_idx: u8,
) {
    bw.write_bits(0, 16); // mapping type = 0
    bw.write_bit(0); // submaps = 1
    if use_coupling && channels >= 2 {
        bw.write_bit(1); // coupling_steps present
        bw.write_bits(0, 8); // steps - 1 = 0 (1 step)
        let ch_bits = vorbis_ilog_u32((channels as u32).saturating_sub(1));
        bw.write_bits(0, ch_bits); // magnitude = ch 0 (L)
        bw.write_bits(1, ch_bits); // angle = ch 1 (R)
    } else {
        bw.write_bit(0); // coupling_steps = 0
    }
    bw.write_bits(0, 2); // reserved = 0
    // submap 0
    bw.write_bits(0, 8); // unused time placeholder
    bw.write_bits(floor_idx as u32, 8);
    bw.write_bits(residue_idx as u32, 8);
}

/// Setup ヘッダパケット（Packet 3）を生成します。
///
/// ハイブリッド時は Mode 0（短ブロック）と Mode 1（長ブロック）、
/// 固定ブロック時は Mode 0 のみを格納します。
pub fn build_setup_packet(
    channels: u8,
    is_hybrid: bool,
    codebooks: &[EncCodebook; VORBIS_ENC_CODEBOOK_COUNT],
    floor_short: &Floor1Encoder,
    floor_long: &Floor1Encoder,
    res_short: &ResidueEncoder,
    res_long: &ResidueEncoder,
) -> Vec<u8> {
    let mut bw = VorbisBitWriter::with_capacity(1024);

    // 1. Codebooks
    bw.write_bits((VORBIS_ENC_CODEBOOK_COUNT as u32).saturating_sub(1), 8);
    for cb in codebooks {
        cb.write_to_setup(&mut bw);
    }

    // 2. Time domain transforms (1 dummy zero entry)
    bw.write_bits(0, 6);
    bw.write_bits(0, 16);

    // 3. Floors
    if is_hybrid {
        bw.write_bits(1, 6); // 2 floors
        floor_short.write_to_setup(&mut bw);
        floor_long.write_to_setup(&mut bw);
    } else {
        bw.write_bits(0, 6); // 1 floor
        floor_short.write_to_setup(&mut bw);
    }

    // 4. Residues
    if is_hybrid {
        bw.write_bits(1, 6); // 2 residues
        res_short.write_to_setup(&mut bw);
        res_long.write_to_setup(&mut bw);
    } else {
        bw.write_bits(0, 6); // 1 residue
        res_short.write_to_setup(&mut bw);
    }

    // 5. Mappings
    let use_coupling = channels == 2;
    if is_hybrid {
        bw.write_bits(1, 6); // 2 mappings
        write_mapping0(&mut bw, channels, use_coupling, 0, 0);
        write_mapping0(&mut bw, channels, use_coupling, 1, 1);
    } else {
        bw.write_bits(0, 6); // 1 mapping
        write_mapping0(&mut bw, channels, use_coupling, 0, 0);
    }

    // 6. Modes
    if is_hybrid {
        bw.write_bits(1, 6); // 2 modes
        // Mode 0: short block
        bw.write_bit(0);
        bw.write_bits(0, 16);
        bw.write_bits(0, 16);
        bw.write_bits(0, 8);
        // Mode 1: long block
        bw.write_bit(1);
        bw.write_bits(0, 16);
        bw.write_bits(0, 16);
        bw.write_bits(1, 8);
    } else {
        bw.write_bits(0, 6); // 1 mode
        bw.write_bit(0);
        bw.write_bits(0, 16);
        bw.write_bits(0, 16);
        bw.write_bits(0, 8);
    }

    // 7. Framing bit = 1
    bw.write_bit(1);

    let body = bw.into_bytes();
    let mut pkt = Vec::with_capacity(VORBIS_PACKET_SETUP.len().saturating_add(body.len()));
    pkt.extend_from_slice(&VORBIS_PACKET_SETUP);
    pkt.extend_from_slice(&body);
    pkt
}
