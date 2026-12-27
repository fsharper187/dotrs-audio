use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecReadSeek, read_fourcc, read_u8, read_u32_be};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// QOA ファイル先頭のマジックバイト（`b"qoaf"`）。
pub const QOA_MAGIC: [u8; 4] = *b"qoaf";

/// QOA ファイルヘッダのバイト長。
pub const QOA_FILE_HEADER_BYTES: usize = 8;

/// QOA フレームヘッダのバイト長。
pub const QOA_FRAME_HEADER_BYTES: usize = 8;

/// QOA 4-tap LMS のタップ数。
pub const QOA_LMS_LEN: usize = 4;

/// 1 チャンネルあたり LMS 状態のバイト長（`history: [i16; 4]` + `weights: [i16; 4]`）。
pub const QOA_LMS_BYTES_PER_CHANNEL: usize = 16;

/// 1 スライスに含まれるサンプル数（1 チャンネルあたり）。
pub const QOA_SLICE_LEN: usize = 20;

/// 1 スライスのバイト長（64-bit BE 固定）。
pub const QOA_SLICE_BYTES: usize = 8;

/// 1 フレーム・1 チャンネルあたりの最大スライス数。
pub const QOA_SLICES_PER_FRAME: usize = 256;

/// 1 フレーム・1 チャンネルあたりの最大サンプル数（`256 * 20`）。
pub const QOA_FRAME_LEN: usize = QOA_SLICES_PER_FRAME * QOA_SLICE_LEN;

/// QOA Specification v1.1 の最大チャンネル数上限（32ch 以上は `u16` フレーム長超過）。
pub const QOA_MAX_CHANNELS: u8 = 31;

/// QOA 24-bit サンプルレート上限（`0x00FF_FFFF`）。
pub const QOA_MAX_SAMPLE_RATE: u32 = 16_777_215;

/// チャンネル数とフレーム内サンプル数から期待フレーム総バイト長（ヘッダ 8B 込み）を算出します。
pub const fn expected_qoa_frame_bytes(channels: u8, fsamples: u16) -> Option<u16> {
    if channels == 0 || channels > QOA_MAX_CHANNELS {
        return None;
    }
    if fsamples == 0 || (fsamples as usize) > QOA_FRAME_LEN {
        return None;
    }
    let ch = channels as usize;
    let slices_per_ch = (fsamples as usize).div_ceil(QOA_SLICE_LEN);
    let lms_bytes = QOA_LMS_BYTES_PER_CHANNEL * ch;
    let slice_bytes = QOA_SLICE_BYTES * slices_per_ch * ch;
    let total = QOA_FRAME_HEADER_BYTES + lms_bytes + slice_bytes;
    if total > (u16::MAX as usize) {
        None
    } else {
        Some(total as u16)
    }
}

/// フルサイズ（5,120 サンプル）QOA フレームのバイト長を返します。
pub const fn full_qoa_frame_bytes(channels: u8) -> Option<u16> {
    expected_qoa_frame_bytes(channels, QOA_FRAME_LEN as u16)
}

/// QOA フレームヘッダ（8 バイト Big-Endian）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QoaFrameHeader {
    pub channels: u8,
    pub sample_rate: u32,
    pub fsamples: u16,
    pub fsize: u16,
}

impl QoaFrameHeader {
    /// 8 バイト Big-Endian 配列からフレームヘッダを解析・検証します。
    pub fn parse_bytes(bytes: &[u8; 8], quota: &CodecQuota) -> CodecResult<Self> {
        let [ch, sr0, sr1, sr2, fs0, fs1, sz0, sz1] = *bytes;
        if ch == 0 || ch > QOA_MAX_CHANNELS {
            return Err(CodecError::new(
                CodecErrorKind::InvalidChannelCount,
                "QOA チャンネル数が仕様範囲（1..=31）外です",
            ));
        }
        quota.validate_channels(ch as u16)?;

        let sample_rate = u32::from_be_bytes([0, sr0, sr1, sr2]);
        if sample_rate == 0 || sample_rate > QOA_MAX_SAMPLE_RATE {
            return Err(CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "QOA サンプルレートが仕様範囲（1..=16777215）外です",
            ));
        }
        quota.validate_sample_rate(sample_rate)?;

        let fsamples = u16::from_be_bytes([fs0, fs1]);
        if fsamples == 0 || (fsamples as usize) > QOA_FRAME_LEN {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "QOA フレーム内サンプル数が仕様範囲（1..=5120）外です",
            ));
        }

        let fsize = u16::from_be_bytes([sz0, sz1]);
        let expected = expected_qoa_frame_bytes(ch, fsamples).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptHeader,
                "QOA フレームサイズの計算で仕様上限を超過しました",
            )
        })?;
        if fsize != expected {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "QOA フレームサイズ（fsize）が期待値と一致しません",
            ));
        }

        Ok(Self {
            channels: ch,
            sample_rate,
            fsamples,
            fsize,
        })
    }

    /// フレームヘッダを 8 バイト Big-Endian 配列へ符号化します。
    pub const fn encode_bytes(&self) -> [u8; 8] {
        let [_, sr0, sr1, sr2] = self.sample_rate.to_be_bytes();
        let [fs0, fs1] = self.fsamples.to_be_bytes();
        let [sz0, sz1] = self.fsize.to_be_bytes();
        [self.channels, sr0, sr1, sr2, fs0, fs1, sz0, sz1]
    }
}

/// ストリーミングモード（`header_samples == 0`）解析時に構築するフレーム索引要素です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QoaFrameIndexEntry {
    pub byte_offset: u64,
    pub start_frame: u64,
    pub sample_frames: u16,
    pub frame_bytes: u16,
}

/// 解析済み QOA ストリームのメタ情報です。
pub struct ParsedQoaStream {
    pub info: AudioStreamInfo,
    pub data_offset: u64,
    pub header_samples: u32,
    pub full_frame_bytes: u16,
    pub streaming_index: Vec<QoaFrameIndexEntry>,
}

fn verify_byte_reachable(reader: &mut dyn CodecReadSeek, byte_pos: u64) -> CodecResult<()> {
    let _ = reader.seek_abs(byte_pos)?;
    let _ = read_u8(reader)?;
    Ok(())
}

fn parse_static_qoa(
    reader: &mut dyn CodecReadSeek,
    data_offset: u64,
    header_samples: u32,
    stream_len: Option<u64>,
    quota: &CodecQuota,
) -> CodecResult<ParsedQoaStream> {
    let total_frames = header_samples as u64;
    quota.validate_frames(total_frames)?;

    let mut hdr_buf = [0u8; 8];
    reader.read_exact_bytes(&mut hdr_buf)?;
    let fh0 = QoaFrameHeader::parse_bytes(&hdr_buf, quota)?;

    let frame_len_u64 = QOA_FRAME_LEN as u64;
    let num_qoa_frames = total_frames.div_ceil(frame_len_u64);
    let last_fsamples = {
        let rem = total_frames % frame_len_u64;
        if rem == 0 {
            QOA_FRAME_LEN as u16
        } else {
            rem as u16
        }
    };
    let expected_first_fsamples = if num_qoa_frames > 1 {
        QOA_FRAME_LEN as u16
    } else {
        last_fsamples
    };
    if fh0.fsamples != expected_first_fsamples {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "QOA 先頭フレームのサンプル数がファイルヘッダと整合しません",
        ));
    }

    let full_bytes = full_qoa_frame_bytes(fh0.channels).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "QOA フルフレーム長が仕様上限を超過しました",
        )
    })?;
    let last_bytes = expected_qoa_frame_bytes(fh0.channels, last_fsamples).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "QOA 最終フレーム長が仕様上限を超過しました",
        )
    })?;
    let data_byte_len = num_qoa_frames
        .saturating_sub(1)
        .checked_mul(full_bytes as u64)
        .and_then(|v| v.checked_add(last_bytes as u64))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    let total_stream_bytes = (QOA_FILE_HEADER_BYTES as u64)
        .checked_add(data_byte_len)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    quota.validate_stream_bytes(total_stream_bytes)?;

    if let Some(len) = stream_len {
        let end = data_offset
            .checked_add(data_byte_len)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if end > len {
            return Err(CodecError::new(
                CodecErrorKind::UnexpectedEof,
                "QOA の実データ長がヘッダの総サンプル数に対して不足しています",
            ));
        }
    } else {
        let first_end = data_offset
            .checked_add(fh0.fsize as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        verify_byte_reachable(reader, first_end.saturating_sub(1))?;
    }

    let _ = reader.seek_abs(data_offset)?;
    let info = AudioStreamInfo {
        container: ContainerFormat::Qoa,
        encoding: WaveSampleEncoding::Qoa,
        sample_rate: fh0.sample_rate,
        channels: fh0.channels as u16,
        bits_per_sample: 16,
        valid_bits_per_sample: 16,
        channel_mask: AudioStreamInfo::default_channel_mask(fh0.channels as u16),
        block_align: full_bytes as u32,
        samples_per_block: QOA_FRAME_LEN as u32,
        total_frames: Some(total_frames),
        data_byte_len,
        is_extensible: false,
    };

    Ok(ParsedQoaStream {
        info,
        data_offset,
        header_samples,
        full_frame_bytes: full_bytes,
        streaming_index: Vec::new(),
    })
}

fn parse_streaming_qoa(
    reader: &mut dyn CodecReadSeek,
    data_offset: u64,
    stream_len: Option<u64>,
    quota: &CodecQuota,
) -> CodecResult<ParsedQoaStream> {
    let mut index: Vec<QoaFrameIndexEntry> = Vec::new();
    let mut cur_offset = data_offset;
    let mut total_frames = 0u64;
    let mut data_byte_len = 0u64;
    let mut first_channels = 0u8;
    let mut first_sample_rate = 0u32;
    let mut full_bytes = 0u16;

    loop {
        if let Some(len) = stream_len
            && cur_offset >= len
        {
            break;
        }
        let _ = reader.seek_abs(cur_offset)?;
        let mut hdr_buf = [0u8; 8];
        let first_n = reader.read_up_to(&mut hdr_buf)?;
        if first_n == 0 {
            break;
        }
        if first_n < hdr_buf.len() {
            let Some(rest) = hdr_buf.get_mut(first_n..) else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            };
            reader.read_exact_bytes(rest)?;
        }

        let fh = QoaFrameHeader::parse_bytes(&hdr_buf, quota)?;
        if index.is_empty() {
            first_channels = fh.channels;
            first_sample_rate = fh.sample_rate;
            full_bytes = full_qoa_frame_bytes(fh.channels).ok_or_else(|| {
                CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "QOA フルフレーム長が仕様上限を超過しました",
                )
            })?;
        } else if fh.channels != first_channels || fh.sample_rate != first_sample_rate {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "QOA ストリーム途中でチャンネル数またはサンプルレートが変化しました",
            ));
        }

        let next_offset = cur_offset
            .checked_add(fh.fsize as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if let Some(len) = stream_len {
            if next_offset > len {
                return Err(CodecError::new(
                    CodecErrorKind::UnexpectedEof,
                    "QOA ストリーミングフレームが途中で切り詰められています",
                ));
            }
        } else {
            verify_byte_reachable(reader, next_offset.saturating_sub(1))?;
        }

        let next_total_frames = total_frames
            .checked_add(fh.fsamples as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_frames(next_total_frames)?;

        let next_data_len = data_byte_len
            .checked_add(fh.fsize as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let next_stream_bytes = (QOA_FILE_HEADER_BYTES as u64)
            .checked_add(next_data_len)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_stream_bytes(next_stream_bytes)?;

        let next_idx_bytes = index
            .len()
            .checked_add(1)
            .and_then(|n| n.checked_mul(core::mem::size_of::<QoaFrameIndexEntry>()))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_decode_alloc_bytes(next_idx_bytes)?;

        index.push(QoaFrameIndexEntry {
            byte_offset: cur_offset,
            start_frame: total_frames,
            sample_frames: fh.fsamples,
            frame_bytes: fh.fsize,
        });
        cur_offset = next_offset;
        total_frames = next_total_frames;
        data_byte_len = next_data_len;
    }

    if index.is_empty() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "QOA ストリームに有効なフレームが存在しません",
        ));
    }

    let _ = reader.seek_abs(data_offset)?;
    let info = AudioStreamInfo {
        container: ContainerFormat::Qoa,
        encoding: WaveSampleEncoding::Qoa,
        sample_rate: first_sample_rate,
        channels: first_channels as u16,
        bits_per_sample: 16,
        valid_bits_per_sample: 16,
        channel_mask: AudioStreamInfo::default_channel_mask(first_channels as u16),
        block_align: full_bytes as u32,
        samples_per_block: QOA_FRAME_LEN as u32,
        total_frames: Some(total_frames),
        data_byte_len,
        is_extensible: false,
    };

    Ok(ParsedQoaStream {
        info,
        data_offset,
        header_samples: 0,
        full_frame_bytes: full_bytes,
        streaming_index: index,
    })
}

/// ストリーム先頭から QOA ファイルヘッダおよびフレーム構造を解析・検証します。
pub fn parse_qoa_stream(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<ParsedQoaStream> {
    let start_pos = reader.position()?;
    let stream_len = reader.stream_len()?;
    if let Some(len) = stream_len {
        quota.validate_stream_bytes(len)?;
    }

    let magic = read_fourcc(reader)?;
    if magic != QOA_MAGIC {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic));
    }
    let header_samples = read_u32_be(reader)?;
    let data_offset = start_pos
        .checked_add(QOA_FILE_HEADER_BYTES as u64)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;

    if header_samples > 0 {
        parse_static_qoa(reader, data_offset, header_samples, stream_len, quota)
    } else {
        parse_streaming_qoa(reader, data_offset, stream_len, quota)
    }
}
