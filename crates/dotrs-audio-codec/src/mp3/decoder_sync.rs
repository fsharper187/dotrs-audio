//! シーク可能 MP3 ストリームの同期探索・フレームオフセット索引構築ヘルパーです。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecRead, CodecReadSeek};
use crate::mp3::decoder_core::Mp3FrameIndexEntry;
use crate::mp3::header::{
    MP3_HEADER_BYTES, Mp3FrameHeader, MpegVersion, is_trailing_tag_prefix, read_header_array,
};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// 終端またはバッファ満杯まで読み取ります。
pub(crate) fn read_exact_or_eof(reader: &mut dyn CodecRead, dst: &mut [u8]) -> CodecResult<usize> {
    let mut filled = 0usize;
    while filled < dst.len() {
        let Some(rem) = dst.get_mut(filled..) else {
            break;
        };
        let n = reader.read_up_to(rem)?;
        if n == 0 {
            break;
        }
        filled = filled.saturating_add(n);
    }
    Ok(filled)
}

/// 指定オフセットへシークしてから最大 `dst.len()` バイト読み取ります。
pub(crate) fn read_exact_at(
    reader: &mut dyn CodecReadSeek,
    offset: u64,
    dst: &mut [u8],
) -> CodecResult<usize> {
    let _ = reader.seek_abs(offset)?;
    read_exact_or_eof(reader, dst)
}

/// 索引済みフレームをスクラッチバッファへ読み込んでヘッダを検証します。
pub(crate) fn read_indexed_frame(
    reader: &mut dyn CodecReadSeek,
    entry: &Mp3FrameIndexEntry,
    scratch: &mut [u8],
) -> CodecResult<(Mp3FrameHeader, usize)> {
    let frame_len = entry.frame_bytes as usize;
    let Some(dst) = scratch.get_mut(..frame_len) else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
    };
    if read_exact_at(reader, entry.offset, dst)? < frame_len {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    }
    let Some(hdr_arr) = read_header_array(dst, 0) else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    };
    let Some(hdr) = Mp3FrameHeader::parse_layer3(&hdr_arr) else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    };
    Ok((hdr, frame_len))
}

/// 共通 `AudioStreamInfo` を構築します。
pub(crate) fn build_stream_info(
    header: &Mp3FrameHeader,
    total_frames: Option<u64>,
    data_len: u64,
) -> AudioStreamInfo {
    let channels = header.channels();
    AudioStreamInfo {
        container: ContainerFormat::Mp3,
        encoding: WaveSampleEncoding::Mp3,
        sample_rate: header.sample_rate,
        channels,
        bits_per_sample: 32,
        valid_bits_per_sample: 32,
        channel_mask: AudioStreamInfo::default_channel_mask(channels),
        block_align: 0,
        samples_per_block: header.samples_per_frame(),
        total_frames,
        data_byte_len: data_len,
        is_extensible: false,
    }
}

fn same_mpeg_version(a: MpegVersion, b: MpegVersion) -> bool {
    matches!(
        (a, b),
        (MpegVersion::Mpeg1, MpegVersion::Mpeg1)
            | (MpegVersion::Mpeg2, MpegVersion::Mpeg2)
            | (MpegVersion::Mpeg2_5, MpegVersion::Mpeg2_5)
    )
}

/// シーク可能なストリームで 2 フレーム連続同期ロックを満たす最初の Layer III フレームを探します。
pub(crate) fn find_first_sync_seekable(
    reader: &mut dyn CodecReadSeek,
    start: u64,
    end: u64,
    quota: &CodecQuota,
) -> CodecResult<(u64, Mp3FrameHeader)> {
    if start >= end {
        return Err(CodecError::new(
            CodecErrorKind::UnexpectedEof,
            "MP3 フレーム同期ヘッダが見つかりません",
        ));
    }
    let max_scan = quota.max_metadata_bytes() as u64;
    let scan_end = start.saturating_add(max_scan).min(end);
    let mut pos = start;
    let mut chunk = [0u8; 4_096];
    let mut saw_other_layer = false;

    while pos.saturating_add(MP3_HEADER_BYTES as u64) <= scan_end {
        let to_read = (scan_end.saturating_sub(pos)).min(chunk.len() as u64) as usize;
        let Some(dst) = chunk.get_mut(..to_read) else {
            break;
        };
        let got = read_exact_at(reader, pos, dst)?;
        if got < MP3_HEADER_BYTES {
            break;
        }
        let Some(valid) = dst.get(..got) else {
            break;
        };

        let mut local = 0usize;
        while local.saturating_add(MP3_HEADER_BYTES) <= valid.len() {
            if let Some(arr) = read_header_array(valid, local)
                && let Some(hdr) = Mp3FrameHeader::parse_any_layer(&arr)
            {
                let abs_pos = pos.saturating_add(local as u64);
                if let Some(next_pos) = abs_pos.checked_add(hdr.frame_bytes as u64)
                    && next_pos <= end
                {
                    let matched_next = if next_pos == end {
                        true
                    } else {
                        let probe_len = (end.saturating_sub(next_pos) as usize).min(12);
                        let mut next_buf = [0u8; 12];
                        let next_slice = next_buf.get_mut(..probe_len).unwrap_or(&mut []);
                        let got_next = read_exact_at(reader, next_pos, next_slice)?;
                        let ns = next_slice.get(..got_next).unwrap_or(&[]);
                        if is_trailing_tag_prefix(ns) {
                            true
                        } else if let Some(narr) = read_header_array(ns, 0)
                            && let Some(nhdr) = Mp3FrameHeader::parse_any_layer(&narr)
                        {
                            nhdr.layer == hdr.layer
                                && same_mpeg_version(hdr.version, nhdr.version)
                                && nhdr.sample_rate == hdr.sample_rate
                        } else {
                            false
                        }
                    };
                    if matched_next {
                        if hdr.layer == 3 {
                            return Ok((abs_pos, hdr));
                        }
                        saw_other_layer = true;
                    }
                }
            }
            local = local.saturating_add(1);
        }

        if got < chunk.len() {
            break;
        }
        pos = pos.saturating_add((got.saturating_sub(3)) as u64);
    }

    if saw_other_layer {
        return Err(CodecError::new(
            CodecErrorKind::UnsupportedEncoding,
            "MPEG Layer I / II は未対応です（Layer III のみ対応）",
        ));
    }
    if scan_end < end {
        return Err(CodecError::new(
            CodecErrorKind::QuotaExceeded,
            "MP3 同期ヘッダ探索がクォータ上限を超過しました",
        ));
    }
    Err(CodecError::new(
        CodecErrorKind::CorruptHeader,
        "有効な MP3 Layer III 同期フレームが見つかりません",
    ))
}

/// 音声フレーム群を 4 バイトヘッダ走査してオフセット索引と総生サンプルフレーム数を構築します。
pub(crate) fn index_mp3_frames(
    reader: &mut dyn CodecReadSeek,
    scan_pos: u64,
    audio_end: u64,
    first_hdr: Mp3FrameHeader,
    quota: &CodecQuota,
) -> CodecResult<(Mp3FrameHeader, Vec<Mp3FrameIndexEntry>, u64)> {
    let spf = first_hdr.samples_per_frame() as u64;
    let mut index = Vec::new();
    let mut hdr_buf = [0u8; MP3_HEADER_BYTES];
    let mut raw_pcm_frames = 0u64;
    let mut pos = scan_pos;
    let mut audio_header = first_hdr;
    let mut saw_audio_header = false;

    while pos.saturating_add(MP3_HEADER_BYTES as u64) <= audio_end {
        if read_exact_at(reader, pos, &mut hdr_buf)? < MP3_HEADER_BYTES {
            break;
        }
        if is_trailing_tag_prefix(&hdr_buf) {
            break;
        }
        let Some(hdr) = Mp3FrameHeader::parse_layer3(&hdr_buf) else {
            break;
        };
        if !saw_audio_header {
            if !first_hdr.is_compatible_stream(&hdr) {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "MP3 音声フレームのフォーマットが先頭ヘッダと一致しません",
                ));
            }
            audio_header = hdr;
            saw_audio_header = true;
        } else if !audio_header.is_compatible_audio(&hdr) {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "MP3 ストリーム途中でサンプルレートまたはチャンネル数が変化しました",
            ));
        }
        let next_pos = pos.saturating_add(hdr.frame_bytes as u64);
        if next_pos > audio_end {
            break;
        }
        raw_pcm_frames = raw_pcm_frames.saturating_add(spf);
        quota.validate_frames(raw_pcm_frames)?;
        quota.validate_stream_bytes(next_pos)?;
        index.push(Mp3FrameIndexEntry {
            offset: pos,
            frame_bytes: hdr.frame_bytes as u16,
            main_data_bytes: hdr.main_data_bytes() as u16,
        });
        pos = next_pos;
    }

    Ok((audio_header, index, raw_pcm_frames))
}
