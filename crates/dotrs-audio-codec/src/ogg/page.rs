//! RFC 3533 §6 Ogg ページ構造・再同期リーダー・BOS ペイロード識別モジュールです。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecRead, CodecReadSeek};
use crate::ogg::crc::compute_ogg_page_crc;

/// Ogg ページ先頭キャプチャパターン（`"OggS"`）。
pub const OGG_CAPTURE_PATTERN: [u8; 4] = *b"OggS";

/// RFC 3533 Ogg ストリーム構造バージョン（現行は `0` のみ）。
pub const OGG_STREAM_STRUCTURE_VERSION: u8 = 0;

/// Ogg ページ固定ヘッダ長（バイト）。
pub const OGG_PAGE_FIXED_HEADER_BYTES: usize = 27;

/// 1 ページあたりの最大セグメント数。
pub const OGG_MAX_SEGMENTS: usize = 255;

/// 1 セグメントあたりの最大データ長（バイト）。
pub const OGG_MAX_SEGMENT_LEN: usize = 255;

/// 1 ページあたりの最大ボディ長（`255 * 255` バイト）。
pub const OGG_MAX_PAGE_BODY_BYTES: usize = 65_025;

/// 1 ページ全体の最大長（`27 + 255 + 65_025` バイト）。
pub const OGG_MAX_PAGE_BYTES: usize = 65_307;

/// 完了パケットが存在しないページを示す `granule_position` 値（`-1`）。
pub const OGG_GRANULE_UNKNOWN: i64 = -1;

const SYNC_READ_CHUNK_BYTES: usize = 8_192;
const SYNC_COMPACT_THRESHOLD: usize = 16_384;

/// Ogg ページヘッダの `header_type_flag` ビット集合です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OggPageFlags(u8);

impl OggPageFlags {
    pub const NONE: Self = Self(0x00);
    pub const CONTINUED: Self = Self(0x01);
    pub const BOS: Self = Self(0x02);
    pub const EOS: Self = Self(0x04);
    pub const VALID_MASK: u8 = 0x07;

    /// 未定義予約ビットを含めて生のフラグ値を保持して構築します。
    pub const fn from_bits_retain(bits: u8) -> Self {
        Self(bits)
    }

    /// 予約ビットがゼロである場合のみフラグ値を返します。
    pub const fn from_bits_strict(bits: u8) -> Option<Self> {
        if (bits & !Self::VALID_MASK) != 0 {
            None
        } else {
            Some(Self(bits))
        }
    }

    /// 生の 8-bit フラグ値を返します。
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// 前ページからの継続パケットフラグ（`0x01`）が立っているかを返します。
    pub const fn is_continued(self) -> bool {
        (self.0 & Self::CONTINUED.0) != 0
    }

    /// 論理ビットストリーム先頭フラグ（`0x02`）が立っているかを返します。
    pub const fn is_bos(self) -> bool {
        (self.0 & Self::BOS.0) != 0
    }

    /// 論理ビットストリーム終端フラグ（`0x04`）が立っているかを返します。
    pub const fn is_eos(self) -> bool {
        (self.0 & Self::EOS.0) != 0
    }

    /// 未定義予約ビットがセットされているかを返します。
    pub const fn has_reserved_bits(self) -> bool {
        (self.0 & !Self::VALID_MASK) != 0
    }

    /// 2 つのフラグ集合の論理和を返します。
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// RFC 3533 §6 Ogg ページ固定ヘッダおよびセグメントテーブルです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OggPageHeader {
    pub version: u8,
    pub flags: OggPageFlags,
    pub granule_position: i64,
    pub stream_serial: u32,
    pub page_sequence: u32,
    pub crc_checksum: u32,
    pub page_segments: u8,
    segment_table: [u8; OGG_MAX_SEGMENTS],
}

impl OggPageHeader {
    /// セグメント長配列からページヘッダを構築します（CRC は別途算出・格納します）。
    pub fn create(
        flags: OggPageFlags,
        granule_position: i64,
        stream_serial: u32,
        page_sequence: u32,
        segments: &[u8],
    ) -> CodecResult<Self> {
        if segments.len() > OGG_MAX_SEGMENTS {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Ogg ページのセグメント数が上限 255 を超過しています",
            ));
        }
        let mut segment_table = [0u8; OGG_MAX_SEGMENTS];
        if let Some(dst) = segment_table.get_mut(..segments.len()) {
            dst.copy_from_slice(segments);
        }
        Ok(Self {
            version: OGG_STREAM_STRUCTURE_VERSION,
            flags,
            granule_position,
            stream_serial,
            page_sequence,
            crc_checksum: 0,
            page_segments: segments.len() as u8,
            segment_table,
        })
    }

    /// `granule_position` を生の 64-bit 符号なし整数として返します。
    pub const fn granule_position_raw(&self) -> u64 {
        self.granule_position as u64
    }

    /// 有効な `granule_position`（`>= 0`）を持つかを返します。
    pub const fn has_known_granule(&self) -> bool {
        self.granule_position >= 0
    }

    /// 有効なセグメントテーブル切片を返します。
    pub fn segments(&self) -> &[u8] {
        let count = self.page_segments as usize;
        self.segment_table.get(..count).unwrap_or(&[])
    }

    /// セグメントテーブル合計によるボディ総バイト数を返します。
    pub fn body_byte_len(&self) -> usize {
        let mut total = 0usize;
        for &seg in self.segments() {
            total = total.saturating_add(seg as usize);
        }
        total
    }

    /// 固定ヘッダ 27 バイト＋セグメントテーブル長を返します。
    pub const fn header_byte_len(&self) -> usize {
        OGG_PAGE_FIXED_HEADER_BYTES.saturating_add(self.page_segments as usize)
    }

    /// ページ全体の総バイト長を返します。
    pub fn total_page_byte_len(&self) -> usize {
        self.header_byte_len().saturating_add(self.body_byte_len())
    }

    /// 27 バイトの固定ヘッダ配列へ直列化します（`crc_checksum` も Little-Endian 出力）。
    pub fn encode_fixed_header(&self) -> [u8; OGG_PAGE_FIXED_HEADER_BYTES] {
        let [g0, g1, g2, g3, g4, g5, g6, g7] = self.granule_position.to_le_bytes();
        let [s0, s1, s2, s3] = self.stream_serial.to_le_bytes();
        let [p0, p1, p2, p3] = self.page_sequence.to_le_bytes();
        let [c0, c1, c2, c3] = self.crc_checksum.to_le_bytes();
        [
            b'O',
            b'g',
            b'g',
            b'S',
            self.version,
            self.flags.bits(),
            g0,
            g1,
            g2,
            g3,
            g4,
            g5,
            g6,
            g7,
            s0,
            s1,
            s2,
            s3,
            p0,
            p1,
            p2,
            p3,
            c0,
            c1,
            c2,
            c3,
            self.page_segments,
        ]
    }

    /// 固定 27 バイトヘッダ配列を検証・解析します（セグメントテーブルは別途充填）。
    pub fn parse_fixed_header(
        raw: &[u8; OGG_PAGE_FIXED_HEADER_BYTES],
        strict_flags: bool,
    ) -> CodecResult<Self> {
        let [
            m0,
            m1,
            m2,
            m3,
            version,
            flag_bits,
            g0,
            g1,
            g2,
            g3,
            g4,
            g5,
            g6,
            g7,
            s0,
            s1,
            s2,
            s3,
            p0,
            p1,
            p2,
            p3,
            c0,
            c1,
            c2,
            c3,
            page_segments,
        ] = *raw;
        if [m0, m1, m2, m3] != OGG_CAPTURE_PATTERN {
            return Err(CodecError::new(
                CodecErrorKind::InvalidMagic,
                "Ogg ページのキャプチャパターン（OggS）が一致しません",
            ));
        }
        if version != OGG_STREAM_STRUCTURE_VERSION {
            return Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "未対応の Ogg ストリーム構造バージョンです",
            ));
        }
        let flags = OggPageFlags::from_bits_retain(flag_bits);
        if strict_flags && flags.has_reserved_bits() {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Ogg ページヘッダに未定義の予約フラグビットが立っています",
            ));
        }
        Ok(Self {
            version,
            flags,
            granule_position: i64::from_le_bytes([g0, g1, g2, g3, g4, g5, g6, g7]),
            stream_serial: u32::from_le_bytes([s0, s1, s2, s3]),
            page_sequence: u32::from_le_bytes([p0, p1, p2, p3]),
            crc_checksum: u32::from_le_bytes([c0, c1, c2, c3]),
            page_segments,
            segment_table: [0u8; OGG_MAX_SEGMENTS],
        })
    }

    pub(crate) fn set_segment_table(&mut self, table: &[u8]) -> CodecResult<()> {
        if table.len() != (self.page_segments as usize) {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Ogg セグメントテーブル長がヘッダ値と一致しません",
            ));
        }
        if let Some(dst) = self.segment_table.get_mut(..table.len()) {
            dst.copy_from_slice(table);
        }
        Ok(())
    }
}

/// ストリームオフセット情報付きの検証済み Ogg ページです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OggPage {
    pub offset: u64,
    pub header: OggPageHeader,
    pub body: Vec<u8>,
}

impl OggPage {
    /// このページの RFC 3533 直接 CRC-32 を算出します。
    pub fn compute_crc(&self) -> u32 {
        let fixed = self.header.encode_fixed_header();
        compute_ogg_page_crc(&fixed, self.header.segments(), &self.body)
    }

    /// ページヘッダに格納された CRC-32 と計算値が完全一致するかを返します。
    pub fn verify_crc(&self) -> bool {
        self.compute_crc() == self.header.crc_checksum
    }

    /// 計算済み CRC-32 を埋め込んだ生 Ogg ページバイト列を生成します。
    pub fn encode_bytes(&self) -> Vec<u8> {
        let mut hdr = self.header;
        let mut fixed = hdr.encode_fixed_header();
        let crc = compute_ogg_page_crc(&fixed, hdr.segments(), &self.body);
        hdr.crc_checksum = crc;
        if let Some(dst) = fixed.get_mut(22..26) {
            dst.copy_from_slice(&crc.to_le_bytes());
        }
        let mut out = Vec::with_capacity(hdr.total_page_byte_len());
        out.extend_from_slice(&fixed);
        out.extend_from_slice(hdr.segments());
        out.extend_from_slice(&self.body);
        out
    }
}

/// 先読みバッファ付きの Ogg ページ同期リーダーです。
pub struct OggSyncReader<R> {
    reader: R,
    buf: Vec<u8>,
    head: usize,
    logical_offset: u64,
    eof: bool,
}

impl<R> OggSyncReader<R> {
    /// 新規同期リーダーを構築します。
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            buf: Vec::new(),
            head: 0,
            logical_offset: 0,
            eof: false,
        }
    }

    /// 現在の未消費先頭に対応するストリーム論理バイト位置を返します。
    pub const fn logical_offset(&self) -> u64 {
        self.logical_offset
    }

    /// 内部バッファを破棄し、指定論理バイト位置にリセットします。
    pub fn reset_at(&mut self, offset: u64) {
        self.buf.clear();
        self.head = 0;
        self.logical_offset = offset;
        self.eof = false;
    }

    /// 内部リーダーへの可変参照を返します。
    pub fn inner_mut(&mut self) -> &mut R {
        &mut self.reader
    }

    /// リーダーを消費して内部ストリームを返します。
    pub fn into_inner(self) -> R {
        self.reader
    }

    fn available(&self) -> usize {
        self.buf.len().saturating_sub(self.head)
    }

    fn compact(&mut self) {
        if self.head == 0 {
            return;
        }
        if self.head >= self.buf.len() {
            self.buf.clear();
            self.head = 0;
            return;
        }
        if self.head >= SYNC_COMPACT_THRESHOLD {
            let _ = self.buf.drain(..self.head);
            self.head = 0;
        }
    }

    fn consume(&mut self, count: usize) {
        let take = count.min(self.available());
        self.head = self.head.saturating_add(take);
        self.logical_offset = self.logical_offset.saturating_add(take as u64);
        self.compact();
    }
}

impl<R: CodecRead> OggSyncReader<R> {
    fn ensure_buffered(&mut self, needed: usize) -> CodecResult<usize> {
        while self.available() < needed && !self.eof {
            let mut tmp = [0u8; SYNC_READ_CHUNK_BYTES];
            let n = self.reader.read_up_to(&mut tmp)?;
            if n == 0 {
                self.eof = true;
                break;
            }
            if let Some(valid) = tmp.get(..n) {
                self.buf.extend_from_slice(valid);
            }
        }
        Ok(self.available())
    }

    fn try_parse_at_head(&self, strict_flags: bool) -> Result<OggPage, Option<CodecError>> {
        let avail = self.buf.get(self.head..).unwrap_or(&[]);
        let Some(fixed_slice) = avail.get(..OGG_PAGE_FIXED_HEADER_BYTES) else {
            return Err(None);
        };
        let Ok(fixed_arr) = <[u8; OGG_PAGE_FIXED_HEADER_BYTES]>::try_from(fixed_slice) else {
            return Err(None);
        };
        let mut header =
            OggPageHeader::parse_fixed_header(&fixed_arr, strict_flags).map_err(Some)?;
        let header_len = header.header_byte_len();
        let Some(seg_slice) = avail.get(OGG_PAGE_FIXED_HEADER_BYTES..header_len) else {
            return Err(None);
        };
        header.set_segment_table(seg_slice).map_err(Some)?;
        let total_len = header.total_page_byte_len();
        let Some(body_slice) = avail.get(header_len..total_len) else {
            return Err(None);
        };
        let actual_crc = compute_ogg_page_crc(&fixed_arr, seg_slice, body_slice);
        if actual_crc != header.crc_checksum {
            return Err(Some(CodecError::new(
                CodecErrorKind::ChecksumMismatch,
                "Ogg ページの CRC-32 チェックサムが一致しません",
            )));
        }
        Ok(OggPage {
            offset: self.logical_offset,
            header,
            body: body_slice.to_vec(),
        })
    }

    /// 次の有効 Ogg ページを読み取ります。
    ///
    /// `allow_eof_with_garbage` が `false` かつ未消費ゴミデータのみ残って終端へ達した場合はエラーを返します。
    pub fn read_next_page(
        &mut self,
        allow_resync: bool,
        max_resync_bytes: usize,
        strict_flags: bool,
        allow_eof_with_garbage: bool,
    ) -> CodecResult<Option<OggPage>> {
        let mut skipped = 0usize;
        loop {
            let avail = self.ensure_buffered(OGG_PAGE_FIXED_HEADER_BYTES)?;
            if avail == 0 {
                if skipped > 0 && !allow_eof_with_garbage {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptData,
                        "有効な Ogg ページへ再同期できないまま終端へ到達しました",
                    ));
                }
                return Ok(None);
            }
            if !allow_resync {
                if avail < OGG_PAGE_FIXED_HEADER_BYTES {
                    return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
                }
                let fixed_slice = self
                    .buf
                    .get(self.head..self.head.saturating_add(OGG_PAGE_FIXED_HEADER_BYTES))
                    .unwrap_or(&[]);
                let fixed_arr = <[u8; OGG_PAGE_FIXED_HEADER_BYTES]>::try_from(fixed_slice)
                    .map_err(|_| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                let mut header = OggPageHeader::parse_fixed_header(&fixed_arr, strict_flags)?;
                let header_len = header.header_byte_len();
                if self.ensure_buffered(header_len)? < header_len {
                    return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
                }
                let total_len = {
                    let seg_start = self.head.saturating_add(OGG_PAGE_FIXED_HEADER_BYTES);
                    let seg_end = self.head.saturating_add(header_len);
                    let seg_slice = self.buf.get(seg_start..seg_end).unwrap_or(&[]);
                    header.set_segment_table(seg_slice)?;
                    header.total_page_byte_len()
                };
                if self.ensure_buffered(total_len)? < total_len {
                    return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
                }
                let page = match self.try_parse_at_head(strict_flags) {
                    Ok(p) => p,
                    Err(Some(err)) => return Err(err),
                    Err(None) => return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof)),
                };
                self.consume(total_len);
                return Ok(Some(page));
            }

            let cur_slice = self.buf.get(self.head..).unwrap_or(&[]);
            if cur_slice.starts_with(&OGG_CAPTURE_PATTERN) {
                let mut need = OGG_PAGE_FIXED_HEADER_BYTES;
                if let Some(fixed_slice) = cur_slice.get(..OGG_PAGE_FIXED_HEADER_BYTES)
                    && let Ok(fixed_arr) =
                        <[u8; OGG_PAGE_FIXED_HEADER_BYTES]>::try_from(fixed_slice)
                    && let Ok(hdr) = OggPageHeader::parse_fixed_header(&fixed_arr, strict_flags)
                {
                    let hdr_len = hdr.header_byte_len();
                    need = hdr_len;
                    if self.ensure_buffered(hdr_len)? >= hdr_len {
                        let seg_start = self.head.saturating_add(OGG_PAGE_FIXED_HEADER_BYTES);
                        let seg_end = self.head.saturating_add(hdr_len);
                        if let Some(seg_slice) = self.buf.get(seg_start..seg_end) {
                            let mut body_len = 0usize;
                            for &seg in seg_slice {
                                body_len = body_len.saturating_add(seg as usize);
                            }
                            need = hdr_len.saturating_add(body_len);
                        }
                    }
                }
                let have = self.ensure_buffered(need)?;
                if have >= need
                    && let Ok(page) = self.try_parse_at_head(strict_flags)
                {
                    let total_len = page.header.total_page_byte_len();
                    self.consume(total_len);
                    return Ok(Some(page));
                }
            }

            skipped = skipped.saturating_add(1);
            if skipped > max_resync_bytes {
                return Err(CodecError::new(
                    CodecErrorKind::QuotaExceeded,
                    "Ogg ページ再同期の探索上限バイト数を超過しました",
                ));
            }
            self.consume(1);
        }
    }
}

/// シーク可能ストリームの現在位置から CRC 検証済みの次有効 Ogg ページを探索して返します。
///
/// 有効ページが見つかった場合、リーダー位置をそのページ直後へ合わせて返します。
pub fn sync_next_page(
    reader: &mut dyn CodecReadSeek,
    max_resync_bytes: usize,
    strict_flags: bool,
) -> CodecResult<Option<OggPage>> {
    let start = reader.position()?;
    let mut sync = OggSyncReader::new(&mut *reader);
    sync.reset_at(start);
    let page = sync.read_next_page(true, max_resync_bytes, strict_flags, true)?;
    let next_pos = match &page {
        Some(p) => p
            .offset
            .saturating_add(p.header.total_page_byte_len() as u64),
        None => sync.logical_offset(),
    };
    let _ = reader.seek_abs(next_pos)?;
    Ok(page)
}

/// BOS ペイロードから識別される Ogg 格納コーデック種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OggStreamCodec {
    Flac,
    Opus,
    Skeleton,
    Speex,
    Theora,
    Unknown,
    Vorbis,
}

impl OggStreamCodec {
    /// コーデック識別名を返します。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Flac => "FLAC",
            Self::Opus => "Opus",
            Self::Skeleton => "Skeleton",
            Self::Speex => "Speex",
            Self::Theora => "Theora",
            Self::Unknown => "Unknown",
            Self::Vorbis => "Vorbis",
        }
    }

    /// 音声コーデックかどうかを返します。
    pub const fn is_audio_codec(self) -> bool {
        matches!(self, Self::Flac | Self::Opus | Self::Speex | Self::Vorbis)
    }
}

/// BOS ペイロード解析から抽出される論理ビットストリーム基本情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OggBosInfo {
    pub stream_serial: u32,
    pub codec: OggStreamCodec,
    pub codec_version: Option<u32>,
    pub channels: Option<u8>,
    pub sample_rate: Option<u32>,
    pub bits_per_sample: Option<u8>,
    pub total_samples: Option<u64>,
    pub pre_skip: Option<u16>,
    pub input_sample_rate: Option<u32>,
    pub output_gain: Option<i16>,
    pub mapping_family: Option<u8>,
    pub flac_header_packets: Option<u16>,
}

impl OggBosInfo {
    /// 未知または最小属性のみの BOS 情報を構築します。
    pub const fn unknown(stream_serial: u32, codec: OggStreamCodec) -> Self {
        Self {
            stream_serial,
            codec,
            codec_version: None,
            channels: None,
            sample_rate: None,
            bits_per_sample: None,
            total_samples: None,
            pre_skip: None,
            input_sample_rate: None,
            output_gain: None,
            mapping_family: None,
            flac_header_packets: None,
        }
    }
}

/// BOS パケット先頭バイト列から格納コーデック種別を判別します。
pub fn identify_ogg_bos_payload(payload: &[u8]) -> OggStreamCodec {
    if payload.len() >= 8 {
        if payload.get(..8) == Some(b"OpusHead") {
            return OggStreamCodec::Opus;
        }
        if payload.get(..8) == Some(b"Speex   ") {
            return OggStreamCodec::Speex;
        }
        if payload.get(..8) == Some(b"fishead\0") {
            return OggStreamCodec::Skeleton;
        }
    }
    if payload.len() >= 7 {
        if payload.get(..7) == Some(&[0x01, b'v', b'o', b'r', b'b', b'i', b's']) {
            return OggStreamCodec::Vorbis;
        }
        if payload.get(..7) == Some(&[0x80, b't', b'h', b'e', b'o', b'r', b'a']) {
            return OggStreamCodec::Theora;
        }
    }
    if payload.len() >= 5 && payload.get(..5) == Some(&[0x7F, b'F', b'L', b'A', b'C']) {
        return OggStreamCodec::Flac;
    }
    OggStreamCodec::Unknown
}

fn read_u16_le_at(data: &[u8], off: usize) -> Option<u16> {
    let slice = data.get(off..off.saturating_add(2))?;
    <[u8; 2]>::try_from(slice).ok().map(u16::from_le_bytes)
}

fn read_i16_le_at(data: &[u8], off: usize) -> Option<i16> {
    let slice = data.get(off..off.saturating_add(2))?;
    <[u8; 2]>::try_from(slice).ok().map(i16::from_le_bytes)
}

fn read_u16_be_at(data: &[u8], off: usize) -> Option<u16> {
    let slice = data.get(off..off.saturating_add(2))?;
    <[u8; 2]>::try_from(slice).ok().map(u16::from_be_bytes)
}

fn read_u32_le_at(data: &[u8], off: usize) -> Option<u32> {
    let slice = data.get(off..off.saturating_add(4))?;
    <[u8; 4]>::try_from(slice).ok().map(u32::from_le_bytes)
}

fn read_u64_be_at(data: &[u8], off: usize) -> Option<u64> {
    let slice = data.get(off..off.saturating_add(8))?;
    <[u8; 8]>::try_from(slice).ok().map(u64::from_be_bytes)
}

/// BOS パケットを解析し、コーデック種別および利用可能な基本ストリーム属性を抽出します。
pub fn parse_ogg_bos_info(stream_serial: u32, payload: &[u8]) -> OggBosInfo {
    let codec = identify_ogg_bos_payload(payload);
    let mut info = OggBosInfo::unknown(stream_serial, codec);
    match codec {
        OggStreamCodec::Vorbis => {
            if payload.len() >= 30
                && let Some(ver) = read_u32_le_at(payload, 7)
                && ver == 0
                && let Some(&framing) = payload.get(29)
                && (framing & 0x01) != 0
            {
                info.codec_version = Some(ver);
                info.channels = payload.get(11).copied();
                info.sample_rate = read_u32_le_at(payload, 12);
            }
        }
        OggStreamCodec::Opus => {
            if payload.len() >= 19
                && let Some(&ver) = payload.get(8)
            {
                info.codec_version = Some(ver as u32);
                info.channels = payload.get(9).copied();
                info.pre_skip = read_u16_le_at(payload, 10);
                info.input_sample_rate = read_u32_le_at(payload, 12);
                info.sample_rate = Some(48_000);
                info.output_gain = read_i16_le_at(payload, 16);
                info.mapping_family = payload.get(18).copied();
            }
        }
        OggStreamCodec::Flac => {
            if payload.len() >= 51
                && let (Some(&major), Some(&minor)) = (payload.get(5), payload.get(6))
                && major == 0x01
                && minor == 0x00
                && payload.get(9..13) == Some(b"fLaC")
                && let Some(&hdr_byte) = payload.get(13)
                && (hdr_byte & 0x7F) == 0
                && let (Some(&l0), Some(&l1), Some(&l2)) =
                    (payload.get(14), payload.get(15), payload.get(16))
                && u32::from_be_bytes([0, l0, l1, l2]) == 34
                && let Some(packed) = read_u64_be_at(payload, 27)
            {
                info.codec_version = Some(((major as u32) << 8) | (minor as u32));
                info.flac_header_packets = read_u16_be_at(payload, 7);
                info.sample_rate = Some((packed >> 44) as u32);
                info.channels = Some((((packed >> 41) & 0x07) as u8).saturating_add(1));
                info.bits_per_sample = Some((((packed >> 36) & 0x1F) as u8).saturating_add(1));
                info.total_samples = Some(packed & 0x0000_000F_FFFF_FFFF);
            }
        }
        OggStreamCodec::Speex | OggStreamCodec::Theora | OggStreamCodec::Skeleton => {}
        OggStreamCodec::Unknown => {}
    }
    info
}
