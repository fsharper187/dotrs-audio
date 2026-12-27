//! RFC 3533 / RFC 5334 標準準拠 Ogg コンテナ層（CRC-32・Demuxer・Muxer・Granule 二分探索シーク）です。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::CodecResult;
#[cfg(feature = "fs")]
use crate::io::{FileReader, FileWriter};
use crate::io::{SliceReader, VecWriter};

pub use crc::{
    OGG_CRC32_POLY, OGG_CRC32_TABLE, compute_ogg_page_crc, ogg_crc32, ogg_crc32_byte,
    ogg_crc32_update,
};
pub use demuxer::{OggDemuxOptions, OggDemuxer, OggPacket};
pub use muxer::{
    DEFAULT_OGG_MAX_PAGE_PAYLOAD_BYTES, DEFAULT_OGG_STREAM_SERIAL, OggMuxOptions, OggMuxer,
};
pub use page::{
    OGG_CAPTURE_PATTERN, OGG_GRANULE_UNKNOWN, OGG_MAX_PAGE_BODY_BYTES, OGG_MAX_PAGE_BYTES,
    OGG_MAX_SEGMENT_LEN, OGG_MAX_SEGMENTS, OGG_PAGE_FIXED_HEADER_BYTES,
    OGG_STREAM_STRUCTURE_VERSION, OggBosInfo, OggPage, OggPageFlags, OggPageHeader, OggStreamCodec,
    OggSyncReader, identify_ogg_bos_payload, parse_ogg_bos_info, sync_next_page,
};
pub use seek::OggSeekResult;

pub mod crc;
pub mod demuxer;
pub mod muxer;
pub mod page;
pub mod seek;

/// BOS・ヘッダ群・データパケット列をインメモリで Ogg バイト列へ一括マルチプレクスします。
pub fn mux_ogg_bytes(
    bos_payload: &[u8],
    header_packets: &[&[u8]],
    data_packets: &[(&[u8], i64)],
    options: &OggMuxOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut muxer = OggMuxer::new(&mut writer, *options);
        if data_packets.is_empty() && header_packets.is_empty() {
            muxer.write_bos_eos_packet(bos_payload, 0)?;
        } else {
            muxer.write_bos_packet(bos_payload, 0)?;
            let last_header_idx = header_packets.len().saturating_sub(1);
            for (idx, hdr) in header_packets.iter().enumerate() {
                let is_eos = data_packets.is_empty() && idx == last_header_idx;
                if is_eos {
                    muxer.write_packet(hdr, 0, true)?;
                } else {
                    muxer.write_header_packet(hdr)?;
                }
            }
            let last_data_idx = data_packets.len().saturating_sub(1);
            for (idx, &(payload, granule)) in data_packets.iter().enumerate() {
                let is_eos = idx == last_data_idx;
                muxer.write_packet(payload, granule, is_eos)?;
            }
        }
    }
    Ok(writer.into_vec())
}

/// インメモリ Ogg バイト列をデマルチプレクスし、主 BOS 情報と全パケット列を返します。
pub fn demux_ogg_bytes(
    data: &[u8],
    options: &OggDemuxOptions,
) -> CodecResult<(OggBosInfo, Vec<OggPacket>)> {
    let mut demux = OggDemuxer::open(SliceReader::new(data), *options)?;
    let mut packets = Vec::new();
    while let Some(pkt) = demux.next_packet()? {
        packets.push(pkt);
    }
    let info = demux
        .primary_bos_info()
        .copied()
        .unwrap_or_else(|| OggBosInfo::unknown(0, OggStreamCodec::Unknown));
    Ok((info, packets))
}

#[cfg(feature = "fs")]
fn write_ogg_file_path(
    path: Path<'_>,
    bos_payload: &[u8],
    header_packets: &[&[u8]],
    data_packets: &[(&[u8], i64)],
    options: &OggMuxOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut muxer = OggMuxer::new(writer, *options);
    if data_packets.is_empty() && header_packets.is_empty() {
        muxer.write_bos_eos_packet(bos_payload, 0)?;
    } else {
        muxer.write_bos_packet(bos_payload, 0)?;
        let last_header_idx = header_packets.len().saturating_sub(1);
        for (idx, hdr) in header_packets.iter().enumerate() {
            let is_eos = data_packets.is_empty() && idx == last_header_idx;
            if is_eos {
                muxer.write_packet(hdr, 0, true)?;
            } else {
                muxer.write_header_packet(hdr)?;
            }
        }
        let last_data_idx = data_packets.len().saturating_sub(1);
        for (idx, &(payload, granule)) in data_packets.iter().enumerate() {
            let is_eos = idx == last_data_idx;
            muxer.write_packet(payload, granule, is_eos)?;
        }
    }
    Ok(())
}

#[cfg(feature = "fs")]
fn demux_ogg_file_path(
    path: Path<'_>,
    options: &OggDemuxOptions,
) -> CodecResult<(OggBosInfo, Vec<OggPacket>)> {
    let mut demux = OggDemuxer::open(FileReader::open(path)?, *options)?;
    let mut packets = Vec::new();
    while let Some(pkt) = demux.next_packet()? {
        packets.push(pkt);
    }
    let info = demux
        .primary_bos_info()
        .copied()
        .unwrap_or_else(|| OggBosInfo::unknown(0, OggStreamCodec::Unknown));
    Ok((info, packets))
}

/// BOS・ヘッダ群・データパケット列を `.ogg` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_ogg_file(
    path: impl AsPath,
    bos_payload: &[u8],
    header_packets: &[&[u8]],
    data_packets: &[(&[u8], i64)],
    options: &OggMuxOptions,
) -> CodecResult<()> {
    write_ogg_file_path(
        path.as_path(),
        bos_payload,
        header_packets,
        data_packets,
        options,
    )
}

/// `.ogg` ファイルをデマルチプレクスし、主 BOS 情報と全パケット列を返します。
#[cfg(feature = "fs")]
pub fn demux_ogg_file(
    path: impl AsPath,
    options: &OggDemuxOptions,
) -> CodecResult<(OggBosInfo, Vec<OggPacket>)> {
    demux_ogg_file_path(path.as_path(), options)
}
