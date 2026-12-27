//! Xiph.Org Vorbis I Identification（Packet 1）および Setup（Packet 3）ヘッダ解析です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;
use crate::vorbis::bitreader::VorbisBitReader;
use crate::vorbis::codebook::VorbisCodebook;
use crate::vorbis::floor0::VorbisFloor0;
use crate::vorbis::floor1::VorbisFloor1;
use crate::vorbis::mapping::{VorbisFloor, VorbisMapping, VorbisMode};
use crate::vorbis::residue::VorbisResidue;

/// Vorbis I Identification ヘッダパケット先頭識別子（`0x01` + `"vorbis"`）。
pub const VORBIS_PACKET_IDENTIFICATION: [u8; 7] = [0x01, b'v', b'o', b'r', b'b', b'i', b's'];

/// Vorbis I Setup ヘッダパケット先頭識別子（`0x05` + `"vorbis"`）。
pub const VORBIS_PACKET_SETUP: [u8; 7] = [0x05, b'v', b'o', b'r', b'b', b'i', b's'];

/// 解析済み Vorbis I Identification ヘッダ（Packet 1）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VorbisIdentHeader {
    pub version: u32,
    pub channels: u8,
    pub sample_rate: u32,
    pub bitrate_maximum: i32,
    pub bitrate_nominal: i32,
    pub bitrate_minimum: i32,
    pub blocksize_0: u16,
    pub blocksize_1: u16,
}

fn read_u32_le_slice(data: &[u8], off: usize) -> CodecResult<u32> {
    let slice = data
        .get(off..off.saturating_add(4))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    let arr = <[u8; 4]>::try_from(slice)
        .map_err(|_| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    Ok(u32::from_le_bytes(arr))
}

fn read_i32_le_slice(data: &[u8], off: usize) -> CodecResult<i32> {
    read_u32_le_slice(data, off).map(|v| v as i32)
}

impl VorbisIdentHeader {
    /// Identification ヘッダパケット（固定 30 バイト）をクォータ検証付きで解析します。
    pub fn parse_packet(packet: &[u8], quota: &CodecQuota) -> CodecResult<Self> {
        if packet.len() != 30 || packet.get(..7) != Some(VORBIS_PACKET_IDENTIFICATION.as_slice()) {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Identification パケット長または識別子が不正です",
            ));
        }
        let version = read_u32_le_slice(packet, 7)?;
        if version != 0 {
            return Err(CodecError::new(
                CodecErrorKind::UnsupportedEncoding,
                "未対応の Vorbis バージョンです（0 以外は不正）",
            ));
        }
        let channels = packet.get(11).copied().unwrap_or(0);
        quota.validate_channels(channels as u16)?;
        let sample_rate = read_u32_le_slice(packet, 12)?;
        quota.validate_sample_rate(sample_rate)?;

        let bitrate_maximum = read_i32_le_slice(packet, 16)?;
        let bitrate_nominal = read_i32_le_slice(packet, 20)?;
        let bitrate_minimum = read_i32_le_slice(packet, 24)?;

        let bs_byte = packet.get(28).copied().unwrap_or(0);
        let exp0 = bs_byte & 0x0F;
        let exp1 = bs_byte >> 4;
        if !(6..=13).contains(&exp0) || !(6..=13).contains(&exp1) || exp0 > exp1 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis ブロックサイズ指数が仕様範囲（6 <= exp0 <= exp1 <= 13）外です",
            ));
        }
        let blocksize_0 = 1u16 << (exp0 as u32);
        let blocksize_1 = 1u16 << (exp1 as u32);

        let framing = packet.get(29).copied().unwrap_or(0);
        if (framing & 0x01) == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Identification の framing_flag が 1 ではありません",
            ));
        }

        Ok(Self {
            version,
            channels,
            sample_rate,
            bitrate_maximum,
            bitrate_nominal,
            bitrate_minimum,
            blocksize_0,
            blocksize_1,
        })
    }
}

/// 解析済み Vorbis I Setup ヘッダ（Packet 3）です。
#[derive(Clone, Debug)]
pub struct VorbisSetup {
    pub codebooks: Vec<VorbisCodebook>,
    pub floors: Vec<VorbisFloor>,
    pub residues: Vec<VorbisResidue>,
    pub mappings: Vec<VorbisMapping>,
    pub modes: Vec<VorbisMode>,
}

impl VorbisSetup {
    /// Setup ヘッダパケット（Packet 3）を単一連続ビットリーダで検証・解析します。
    pub fn parse_packet(
        packet: &[u8],
        ident: &VorbisIdentHeader,
        quota: &CodecQuota,
    ) -> CodecResult<Self> {
        if packet.len() < 8 || packet.get(..7) != Some(VORBIS_PACKET_SETUP.as_slice()) {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Setup パケットのヘッダ識別子が不正です",
            ));
        }
        let body = packet
            .get(7..)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let mut br = VorbisBitReader::new(body);

        // 1. Codebooks
        let codebook_count = (br
            .read_bits(8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as usize)
            .saturating_add(1);
        let mut codebooks = Vec::with_capacity(codebook_count);
        for _ in 0..codebook_count {
            codebooks.push(VorbisCodebook::parse(&mut br, quota)?);
        }

        // 2. Time domain transforms（全要素 16-bit 0 必須）
        let time_count = (br
            .read_bits(6)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as usize)
            .saturating_add(1);
        for _ in 0..time_count {
            let val = br
                .read_bits(16)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            if val != 0 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis time_domain_transform 予約値が 0 ではありません",
                ));
            }
        }

        // 3. Floors（Type 0 / Type 1）
        let floor_count = (br
            .read_bits(6)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as usize)
            .saturating_add(1);
        let mut floors = Vec::with_capacity(floor_count);
        for _ in 0..floor_count {
            let ftype = br
                .read_bits(16)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let floor = match ftype {
                0 => VorbisFloor::Floor0(VorbisFloor0::parse(
                    &mut br,
                    &codebooks,
                    ident.blocksize_0,
                    ident.blocksize_1,
                )?),
                1 => VorbisFloor::Floor1(VorbisFloor1::parse(&mut br, &codebooks)?),
                _ => {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "未対応の Vorbis Floor タイプが指定されました",
                    ));
                }
            };
            floors.push(floor);
        }

        // 4. Residues（Type 0 / 1 / 2）
        let residue_count = (br
            .read_bits(6)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as usize)
            .saturating_add(1);
        let mut residues = Vec::with_capacity(residue_count);
        for _ in 0..residue_count {
            let rtype = br
                .read_bits(16)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                as u16;
            residues.push(VorbisResidue::parse(&mut br, rtype, &codebooks)?);
        }

        // 5. Mappings（Type 0）
        let mapping_count = (br
            .read_bits(6)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as usize)
            .saturating_add(1);
        let mut mappings = Vec::with_capacity(mapping_count);
        for _ in 0..mapping_count {
            let mtype = br
                .read_bits(16)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            if mtype != 0 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "未対応の Vorbis Mapping タイプが指定されました",
                ));
            }
            mappings.push(VorbisMapping::parse(
                &mut br,
                ident.channels,
                floors.len(),
                residues.len(),
            )?);
        }

        // 6. Modes
        let mode_count = (br
            .read_bits(6)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as usize)
            .saturating_add(1);
        let mut modes = Vec::with_capacity(mode_count);
        for _ in 0..mode_count {
            let blockflag = br
                .read_bool()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let windowtype = br
                .read_bits(16)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let transformtype = br
                .read_bits(16)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let mapping = br
                .read_bits(8)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                as u8;
            if windowtype != 0 || transformtype != 0 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Mode の windowtype/transformtype が 0 ではありません",
                ));
            }
            if (mapping as usize) >= mappings.len() {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Mode の mapping 番号が範囲外です",
                ));
            }
            modes.push(VorbisMode { blockflag, mapping });
        }

        // 7. Framing bit == 1
        let framing = br
            .read_bit()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        if framing != 1 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Setup の終端 framing_bit が 1 ではありません",
            ));
        }

        Ok(Self {
            codebooks,
            floors,
            residues,
            mappings,
            modes,
        })
    }
}
