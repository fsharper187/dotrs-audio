//! RFC 9639 §7–§8 FLAC メタデータブロック解析器です。

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecRead, CodecReadSeek, read_fourcc, read_u8, read_u24_be, read_u32_le};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// FLAC ストリーム先頭のマジックバイト（`b"fLaC"`）。
pub const FLAC_MAGIC: [u8; 4] = *b"fLaC";

/// `STREAMINFO` メタデータブロックの固定ペイロード長（バイト）。
pub const FLAC_STREAMINFO_BYTES: usize = 34;

/// `SEEKTABLE` の 1 エントリ固定長（バイト）。
pub const FLAC_SEEKPOINT_BYTES: usize = 18;

/// `SEEKTABLE` のプレースホルダポイント識別値（RFC 9639 §8.5）。
pub const FLAC_SEEKPOINT_PLACEHOLDER: u64 = 0xFFFF_FFFF_FFFF_FFFF;

const BLOCK_TYPE_STREAMINFO: u8 = 0;
const BLOCK_TYPE_SEEKTABLE: u8 = 3;
const BLOCK_TYPE_VORBIS_COMMENT: u8 = 4;
const BLOCK_TYPE_FORBIDDEN: u8 = 127;
const SKIP_SCRATCH_BYTES: usize = 256;
const MAX_VORBIS_COMMENTS: usize = 4_096;

/// `STREAMINFO` メタデータブロック（RFC 9639 §8.2）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FlacStreamInfo {
    pub min_block_size: u16,
    pub max_block_size: u16,
    pub min_frame_size: u32,
    pub max_frame_size: u32,
    pub sample_rate: u32,
    pub channels: u8,
    pub bits_per_sample: u8,
    pub total_samples: u64,
    pub md5_signature: [u8; 16],
}

impl FlacStreamInfo {
    /// 34 バイトの `STREAMINFO` ペイロードを解析・厳格検証します。
    pub fn parse_bytes(bytes: &[u8; 34], quota: &CodecQuota) -> CodecResult<Self> {
        let [
            b0,
            b1,
            b2,
            b3,
            b4,
            b5,
            b6,
            b7,
            b8,
            b9,
            b10,
            b11,
            b12,
            b13,
            b14,
            b15,
            b16,
            b17,
            m0,
            m1,
            m2,
            m3,
            m4,
            m5,
            m6,
            m7,
            m8,
            m9,
            m10,
            m11,
            m12,
            m13,
            m14,
            m15,
        ] = *bytes;

        let min_block_size = u16::from_be_bytes([b0, b1]);
        let max_block_size = u16::from_be_bytes([b2, b3]);
        if min_block_size < 16 || max_block_size < 16 || min_block_size > max_block_size {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "FLAC STREAMINFO のブロックサイズ範囲が RFC 9639 規定外です",
            ));
        }

        let min_frame_size = u32::from_be_bytes([0, b4, b5, b6]);
        let max_frame_size = u32::from_be_bytes([0, b7, b8, b9]);
        if min_frame_size > 0 && max_frame_size > 0 && min_frame_size > max_frame_size {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "FLAC STREAMINFO のフレームサイズ最小値が最大値を超過しています",
            ));
        }

        let packed = u64::from_be_bytes([b10, b11, b12, b13, b14, b15, b16, b17]);
        let sample_rate = (packed >> 44) as u32;
        if sample_rate == 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "FLAC STREAMINFO のサンプルレートが 0 です",
            ));
        }
        quota.validate_sample_rate(sample_rate)?;

        let channels = (((packed >> 41) & 0x07) as u8).saturating_add(1);
        quota.validate_channels(channels as u16)?;

        let bits_per_sample = (((packed >> 36) & 0x1F) as u8).saturating_add(1);
        if !(4..=32).contains(&bits_per_sample) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidBitsPerSample,
                "FLAC STREAMINFO のビット深度が規定範囲（4..=32 bits）外です",
            ));
        }

        let total_samples = packed & 0x000F_FFFF_FFFF;
        if total_samples > 0 {
            quota.validate_frames(total_samples)?;
        }

        let md5_signature = [
            m0, m1, m2, m3, m4, m5, m6, m7, m8, m9, m10, m11, m12, m13, m14, m15,
        ];

        Ok(Self {
            min_block_size,
            max_block_size,
            min_frame_size,
            max_frame_size,
            sample_rate,
            channels,
            bits_per_sample,
            total_samples,
            md5_signature,
        })
    }

    /// `STREAMINFO` を 34 バイト Big-Endian 配列へ符号化します（次期エンコーダ・テスト共用）。
    pub const fn encode_bytes(&self) -> [u8; 34] {
        let [b0, b1] = self.min_block_size.to_be_bytes();
        let [b2, b3] = self.max_block_size.to_be_bytes();
        let [_, b4, b5, b6] = self.min_frame_size.to_be_bytes();
        let [_, b7, b8, b9] = self.max_frame_size.to_be_bytes();
        let ch_m1 = (self.channels.saturating_sub(1) & 0x07) as u64;
        let bps_m1 = (self.bits_per_sample.saturating_sub(1) & 0x1F) as u64;
        let packed = ((self.sample_rate as u64 & 0x000F_FFFF) << 44)
            | (ch_m1 << 41)
            | (bps_m1 << 36)
            | (self.total_samples & 0x000F_FFFF_FFFF);
        let [b10, b11, b12, b13, b14, b15, b16, b17] = packed.to_be_bytes();
        let [
            m0,
            m1,
            m2,
            m3,
            m4,
            m5,
            m6,
            m7,
            m8,
            m9,
            m10,
            m11,
            m12,
            m13,
            m14,
            m15,
        ] = self.md5_signature;
        [
            b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, b12, b13, b14, b15, b16, b17, m0, m1,
            m2, m3, m4, m5, m6, m7, m8, m9, m10, m11, m12, m13, m14, m15,
        ]
    }

    /// `md5_signature` に非ゼロ MD5 ダイジェストが記録されているかを返します。
    pub const fn has_md5(&self) -> bool {
        let [
            m0,
            m1,
            m2,
            m3,
            m4,
            m5,
            m6,
            m7,
            m8,
            m9,
            m10,
            m11,
            m12,
            m13,
            m14,
            m15,
        ] = self.md5_signature;
        (m0 | m1 | m2 | m3 | m4 | m5 | m6 | m7 | m8 | m9 | m10 | m11 | m12 | m13 | m14 | m15) != 0
    }
}

/// `SEEKTABLE` の有効シークポイント（RFC 9639 §8.5）。
///
/// `stream_offset` は先頭オーディオフレーム（`first_frame_offset`）からの相対バイト位置です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FlacSeekPoint {
    pub sample_number: u64,
    pub stream_offset: u64,
    pub frame_samples: u16,
}

/// `VORBIS_COMMENT` メタデータブロック（RFC 9639 §8.6）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlacVorbisComments {
    pub vendor: String,
    pub comments: Vec<String>,
}

impl FlacVorbisComments {
    /// 指定キー（ASCII 大文字小文字非区別）に一致する最初のタグ値を返します。
    pub fn get_first(&self, key: &str) -> Option<&str> {
        for entry in &self.comments {
            if let Some(eq_pos) = entry.find('=')
                && let (Some(k), Some(v)) =
                    (entry.get(..eq_pos), entry.get(eq_pos.saturating_add(1)..))
                && k.eq_ignore_ascii_case(key)
            {
                return Some(v);
            }
        }
        None
    }
}

/// 解析済み FLAC ストリームメタデータ一式です。
pub struct ParsedFlacMetadata {
    pub info: AudioStreamInfo,
    pub stream_info: FlacStreamInfo,
    pub seek_points: Vec<FlacSeekPoint>,
    pub vorbis_comments: Option<FlacVorbisComments>,
    pub first_frame_offset: u64,
}

fn skip_block_bytes(reader: &mut dyn CodecRead, mut remaining: u64) -> CodecResult<()> {
    let mut scratch = [0u8; SKIP_SCRATCH_BYTES];
    while remaining > 0 {
        let take = remaining.min(SKIP_SCRATCH_BYTES as u64) as usize;
        let Some(dst) = scratch.get_mut(..take) else {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        };
        reader.read_exact_bytes(dst)?;
        remaining = remaining.saturating_sub(take as u64);
    }
    Ok(())
}

fn parse_seektable(
    reader: &mut dyn CodecRead,
    length: u32,
    quota: &CodecQuota,
) -> CodecResult<Vec<FlacSeekPoint>> {
    if (length as usize) % FLAC_SEEKPOINT_BYTES != 0 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC SEEKTABLE のバイト長が 18 の倍数ではありません",
        ));
    }
    let count = (length as usize) / FLAC_SEEKPOINT_BYTES;
    quota.validate_chunk_count(count)?;

    let mut points: Vec<FlacSeekPoint> = Vec::with_capacity(count.min(256));
    let mut prev_sample: Option<u64> = None;
    let mut entry_buf = [0u8; FLAC_SEEKPOINT_BYTES];
    for _ in 0..count {
        reader.read_exact_bytes(&mut entry_buf)?;
        let [
            s0,
            s1,
            s2,
            s3,
            s4,
            s5,
            s6,
            s7,
            o0,
            o1,
            o2,
            o3,
            o4,
            o5,
            o6,
            o7,
            f0,
            f1,
        ] = entry_buf;
        let sample_number = u64::from_be_bytes([s0, s1, s2, s3, s4, s5, s6, s7]);
        let stream_offset = u64::from_be_bytes([o0, o1, o2, o3, o4, o5, o6, o7]);
        let frame_samples = u16::from_be_bytes([f0, f1]);

        if sample_number == FLAC_SEEKPOINT_PLACEHOLDER {
            continue;
        }
        if let Some(prev) = prev_sample
            && sample_number < prev
        {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "FLAC SEEKTABLE のサンプル番号が昇順ではありません",
            ));
        }
        prev_sample = Some(sample_number);
        points.push(FlacSeekPoint {
            sample_number,
            stream_offset,
            frame_samples,
        });
    }
    Ok(points)
}

fn read_utf8_le_field(
    reader: &mut dyn CodecRead,
    remaining: &mut u64,
    quota: &CodecQuota,
) -> CodecResult<String> {
    if *remaining < 4 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC VORBIS_COMMENT の長さフィールドが不足しています",
        ));
    }
    let len = read_u32_le(reader)? as u64;
    *remaining = remaining.saturating_sub(4);
    if len > *remaining {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC VORBIS_COMMENT の文字列長がブロック境界を超過しています",
        ));
    }
    quota.validate_metadata_bytes(len)?;
    let len_usize =
        usize::try_from(len).map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    let mut buf = alloc::vec![0u8; len_usize];
    if !buf.is_empty() {
        reader.read_exact_bytes(&mut buf)?;
    }
    *remaining = remaining.saturating_sub(len);
    String::from_utf8(buf).map_err(|_| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC VORBIS_COMMENT に不正な UTF-8 文字列が含まれています",
        )
    })
}

fn parse_vorbis_comment(
    reader: &mut dyn CodecRead,
    length: u32,
    quota: &CodecQuota,
) -> CodecResult<FlacVorbisComments> {
    let mut remaining = length as u64;
    let vendor = read_utf8_le_field(reader, &mut remaining, quota)?;
    if remaining < 4 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC VORBIS_COMMENT のコメント件数フィールドが不足しています",
        ));
    }
    let count = read_u32_le(reader)?;
    remaining = remaining.saturating_sub(4);
    let max_count = quota.max_chunks().min(MAX_VORBIS_COMMENTS);
    if (count as usize) > max_count {
        return Err(CodecError::new(
            CodecErrorKind::QuotaExceeded,
            "FLAC VORBIS_COMMENT のコメント件数が上限を超過しました",
        ));
    }

    let mut comments: Vec<String> = Vec::with_capacity((count as usize).min(64));
    for _ in 0..count {
        let entry = read_utf8_le_field(reader, &mut remaining, quota)?;
        comments.push(entry);
    }
    if remaining != 0 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC VORBIS_COMMENT ブロック末尾に余剰バイトがあります",
        ));
    }
    Ok(FlacVorbisComments { vendor, comments })
}

/// 順次読み取り可能な `CodecRead` から `fLaC` マーカと全メタデータブロックを解析します。
pub fn parse_flac_metadata_reader(
    reader: &mut dyn CodecRead,
    quota: &CodecQuota,
    stream_len: Option<u64>,
    start_pos: u64,
) -> CodecResult<ParsedFlacMetadata> {
    if let Some(len) = stream_len {
        quota.validate_stream_bytes(len)?;
    }

    let magic = read_fourcc(reader)?;
    if magic != FLAC_MAGIC {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic));
    }

    let mut stream_info: Option<FlacStreamInfo> = None;
    let mut seek_points: Vec<FlacSeekPoint> = Vec::new();
    let mut has_seektable = false;
    let mut vorbis_comments: Option<FlacVorbisComments> = None;
    let mut block_count = 0usize;
    let mut total_meta_bytes = 4u64;
    let mut bytes_consumed = 4u64;

    loop {
        let hdr_b0 = read_u8(reader)?;
        let is_last = (hdr_b0 & 0x80) != 0;
        let block_type = hdr_b0 & 0x7F;
        if block_type == BLOCK_TYPE_FORBIDDEN {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "FLAC メタデータブロック種別 127 は禁止されています",
            ));
        }
        let length = read_u24_be(reader)?;

        block_count = block_count.saturating_add(1);
        quota.validate_chunk_count(block_count)?;

        total_meta_bytes = total_meta_bytes
            .checked_add(4)
            .and_then(|v| v.checked_add(length as u64))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_metadata_bytes(total_meta_bytes)?;

        if block_count == 1 {
            if block_type != BLOCK_TYPE_STREAMINFO || length != FLAC_STREAMINFO_BYTES as u32 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "FLAC 先頭メタデータブロックは 34 バイトの STREAMINFO である必要があります",
                ));
            }
            let mut raw = [0u8; FLAC_STREAMINFO_BYTES];
            reader.read_exact_bytes(&mut raw)?;
            stream_info = Some(FlacStreamInfo::parse_bytes(&raw, quota)?);
        } else {
            match block_type {
                BLOCK_TYPE_STREAMINFO => {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "FLAC ストリームに重複した STREAMINFO ブロックが検出されました",
                    ));
                }
                BLOCK_TYPE_SEEKTABLE => {
                    if has_seektable {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "FLAC ストリームに重複した SEEKTABLE ブロックが検出されました",
                        ));
                    }
                    has_seektable = true;
                    seek_points = parse_seektable(reader, length, quota)?;
                }
                BLOCK_TYPE_VORBIS_COMMENT => {
                    if vorbis_comments.is_some() {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "FLAC ストリームに重複した VORBIS_COMMENT ブロックが検出されました",
                        ));
                    }
                    vorbis_comments = Some(parse_vorbis_comment(reader, length, quota)?);
                }
                _ => {
                    skip_block_bytes(reader, length as u64)?;
                }
            }
        }

        bytes_consumed = bytes_consumed
            .checked_add(4)
            .and_then(|v| v.checked_add(length as u64))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;

        if is_last {
            break;
        }
    }

    let si = stream_info.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "FLAC STREAMINFO ブロックが存在しません",
        )
    })?;
    let first_frame_offset = start_pos
        .checked_add(bytes_consumed)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    let data_byte_len = stream_len
        .map(|len| len.saturating_sub(first_frame_offset))
        .unwrap_or(0);
    let total_frames = if si.total_samples > 0 {
        Some(si.total_samples)
    } else {
        None
    };

    let info = AudioStreamInfo {
        container: ContainerFormat::Flac,
        encoding: WaveSampleEncoding::Flac,
        sample_rate: si.sample_rate,
        channels: si.channels as u16,
        bits_per_sample: si.bits_per_sample as u16,
        valid_bits_per_sample: si.bits_per_sample as u16,
        channel_mask: AudioStreamInfo::default_channel_mask(si.channels as u16),
        block_align: 0,
        samples_per_block: si.max_block_size as u32,
        total_frames,
        data_byte_len,
        is_extensible: false,
    };

    Ok(ParsedFlacMetadata {
        info,
        stream_info: si,
        seek_points,
        vorbis_comments,
        first_frame_offset,
    })
}

/// シーク可能なストリームから FLAC メタデータを解析します（`probe_stream` 共用）。
pub fn parse_flac_metadata(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<ParsedFlacMetadata> {
    let start_pos = reader.position()?;
    let stream_len = reader.stream_len()?;
    parse_flac_metadata_reader(reader, quota, stream_len, start_pos)
}
