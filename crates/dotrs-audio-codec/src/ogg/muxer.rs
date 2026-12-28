//! RFC 3533 §4–6 ストリーミング Ogg パケット分割マルチプレクサです。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecWrite;
use crate::ogg::crc::compute_ogg_page_crc;
use crate::ogg::page::{
    OGG_GRANULE_UNKNOWN, OGG_MAX_PAGE_BODY_BYTES, OGG_MAX_SEGMENT_LEN, OGG_MAX_SEGMENTS,
    OggPageFlags, OggPageHeader,
};
use crate::quota::CodecQuota;

/// 既定の決定論的論理ストリームシリアル番号（OS 乱数非依存）。
pub const DEFAULT_OGG_STREAM_SERIAL: u32 = 1;

/// 既定の 1 ページあたり最大ペイロードバイト数（4 KiB）。
pub const DEFAULT_OGG_MAX_PAGE_PAYLOAD_BYTES: usize = 4_096;

/// `OggMuxer` の決定論的設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OggMuxOptions {
    stream_serial: u32,
    max_page_payload_bytes: usize,
    quota: CodecQuota,
}

impl Default for OggMuxOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl OggMuxOptions {
    /// 既定オプション（シリアル `1`・最大ペイロード `4096` バイト）を構築します。
    pub const fn new() -> Self {
        Self {
            stream_serial: DEFAULT_OGG_STREAM_SERIAL,
            max_page_payload_bytes: DEFAULT_OGG_MAX_PAGE_PAYLOAD_BYTES,
            quota: CodecQuota::new(),
        }
    }

    /// 論理ビットストリームシリアル番号を設定します。
    pub const fn with_stream_serial(mut self, serial: u32) -> Self {
        self.stream_serial = serial;
        self
    }

    /// 1 ページあたりの最大ペイロード長を設定します（`255..=65_025` にクランプ）。
    pub const fn with_max_page_payload_bytes(mut self, max_bytes: usize) -> Self {
        let clamped = if max_bytes < OGG_MAX_SEGMENT_LEN {
            OGG_MAX_SEGMENT_LEN
        } else if max_bytes > OGG_MAX_PAGE_BODY_BYTES {
            OGG_MAX_PAGE_BODY_BYTES
        } else {
            max_bytes
        };
        self.max_page_payload_bytes = clamped;
        self
    }

    /// 共通コーデッククォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    pub const fn stream_serial(&self) -> u32 {
        self.stream_serial
    }

    pub const fn max_page_payload_bytes(&self) -> usize {
        self.max_page_payload_bytes
    }

    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}

/// ストリーミング Ogg ページマルチプレクサです。
pub struct OggMuxer<W> {
    writer: W,
    options: OggMuxOptions,
    stream_serial: u32,
    page_sequence: u32,
    bos_written: bool,
    eos_written: bool,
    pending_segments: Vec<u8>,
    pending_body: Vec<u8>,
    page_starts_continued: bool,
    page_is_bos: bool,
    page_is_eos: bool,
    page_has_completed_packet: bool,
    page_last_completed_granule: i64,
    pages_written: u64,
    packets_written: u64,
    bytes_written: u64,
}

impl<W: CodecWrite> OggMuxer<W> {
    /// 指定オプションでマルチプレクサを構築します。
    pub fn new(writer: W, options: OggMuxOptions) -> Self {
        let serial = options.stream_serial();
        Self {
            writer,
            options,
            stream_serial: serial,
            page_sequence: 0,
            bos_written: false,
            eos_written: false,
            pending_segments: Vec::with_capacity(OGG_MAX_SEGMENTS),
            pending_body: Vec::new(),
            page_starts_continued: false,
            page_is_bos: false,
            page_is_eos: false,
            page_has_completed_packet: false,
            page_last_completed_granule: OGG_GRANULE_UNKNOWN,
            pages_written: 0,
            packets_written: 0,
            bytes_written: 0,
        }
    }

    /// 既定オプションでマルチプレクサを構築します。
    pub fn with_default_options(writer: W) -> Self {
        Self::new(writer, OggMuxOptions::new())
    }

    /// 既に書き出し済みのヘッダページ群に継続する形でマルチプレクサを構築します。
    #[cfg(any(feature = "opus", feature = "vorbis"))]
    pub(crate) fn resume_after_headers(
        writer: W,
        options: OggMuxOptions,
        page_sequence: u32,
        pages_written: u64,
        packets_written: u64,
        bytes_written: u64,
    ) -> Self {
        let serial = options.stream_serial();
        Self {
            writer,
            options,
            stream_serial: serial,
            page_sequence,
            bos_written: true,
            eos_written: false,
            pending_segments: Vec::with_capacity(OGG_MAX_SEGMENTS),
            pending_body: Vec::new(),
            page_starts_continued: false,
            page_is_bos: false,
            page_is_eos: false,
            page_has_completed_packet: false,
            page_last_completed_granule: OGG_GRANULE_UNKNOWN,
            pages_written,
            packets_written,
            bytes_written,
        }
    }

    pub const fn pages_written(&self) -> u64 {
        self.pages_written
    }

    pub const fn packets_written(&self) -> u64 {
        self.packets_written
    }

    pub const fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    pub const fn is_finished(&self) -> bool {
        self.eos_written
    }

    pub const fn stream_serial(&self) -> u32 {
        self.stream_serial
    }

    pub fn writer_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    pub fn into_inner(self) -> W {
        self.writer
    }

    /// EOS 確定済みの論理ストリームに続けて、新しいシリアル番号の連鎖ストリームを開始します。
    pub fn begin_chained_stream(&mut self, new_stream_serial: u32) -> CodecResult<()> {
        if !self.eos_written {
            return Err(CodecError::new(
                CodecErrorKind::NotFinalized,
                "連鎖ストリームを開始する前に現在のストリームを EOS 確定してください",
            ));
        }
        if new_stream_serial == self.stream_serial {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "連鎖ストリームには直前と異なるシリアル番号を指定してください",
            ));
        }
        self.stream_serial = new_stream_serial;
        self.page_sequence = 0;
        self.bos_written = false;
        self.eos_written = false;
        self.pending_segments.clear();
        self.pending_body.clear();
        self.page_starts_continued = false;
        self.page_is_bos = false;
        self.page_is_eos = false;
        self.page_has_completed_packet = false;
        self.page_last_completed_granule = OGG_GRANULE_UNKNOWN;
        Ok(())
    }

    /// 先頭 BOS パケットを書き込み、完了直後に必ずページを即時フラッシュします。
    pub fn write_bos_packet(&mut self, payload: &[u8], granule_position: i64) -> CodecResult<()> {
        self.write_bos_internal(payload, granule_position, false)
    }

    /// BOS 単独 1 パケット完結ストリーム（`BOS | EOS`）を書き込み、即時確定します。
    pub fn write_bos_eos_packet(
        &mut self,
        payload: &[u8],
        granule_position: i64,
    ) -> CodecResult<()> {
        self.write_bos_internal(payload, granule_position, true)
    }

    fn write_bos_internal(
        &mut self,
        payload: &[u8],
        granule_position: i64,
        is_eos: bool,
    ) -> CodecResult<()> {
        if self.bos_written {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "BOS パケットは論理ストリームごとに 1 回のみ書き込みできます",
            ));
        }
        self.bos_written = true;
        self.page_is_bos = true;
        self.write_packet_segments(payload, granule_position, is_eos)?;
        self.flush_page_with_continuation(false)?;
        if is_eos {
            self.eos_written = true;
        }
        Ok(())
    }

    /// ヘッダパケット（コメント・セットアップ等）を `granule_position = 0` で書き込み、ページを確定します。
    pub fn write_header_packet(&mut self, payload: &[u8]) -> CodecResult<()> {
        self.write_packet(payload, 0, false)?;
        self.flush_page()
    }

    /// 通常または EOS パケットを 255 レーシング規則に従って書き込みます。
    pub fn write_packet(
        &mut self,
        payload: &[u8],
        granule_position: i64,
        is_eos: bool,
    ) -> CodecResult<()> {
        if !self.bos_written {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "データパケットを書き込む前に BOS パケットを書き込んでください",
            ));
        }
        if self.eos_written {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        self.write_packet_segments(payload, granule_position, is_eos)?;
        if is_eos {
            self.flush_page_with_continuation(false)?;
            self.eos_written = true;
        }
        Ok(())
    }

    fn write_packet_segments(
        &mut self,
        payload: &[u8],
        granule_position: i64,
        is_eos: bool,
    ) -> CodecResult<()> {
        let mut offset = 0usize;
        loop {
            let remaining = payload.len().saturating_sub(offset);
            let is_terminating = remaining < OGG_MAX_SEGMENT_LEN;
            let seg_len = if is_terminating {
                remaining
            } else {
                OGG_MAX_SEGMENT_LEN
            };

            let seg_full = self.pending_segments.len() >= OGG_MAX_SEGMENTS;
            let payload_full = seg_len > 0
                && self.pending_body.len().saturating_add(seg_len)
                    > self.options.max_page_payload_bytes();
            if !self.pending_segments.is_empty() && (seg_full || payload_full) {
                self.flush_page_with_continuation(offset > 0)?;
            }

            if seg_len > 0 {
                let end = offset.saturating_add(seg_len);
                let Some(chunk) = payload.get(offset..end) else {
                    return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
                };
                self.pending_body.extend_from_slice(chunk);
                offset = end;
            }
            self.pending_segments.push(seg_len as u8);

            if is_terminating {
                self.page_has_completed_packet = true;
                self.page_last_completed_granule = granule_position;
                if is_eos {
                    self.page_is_eos = true;
                }
                self.packets_written = self.packets_written.saturating_add(1);
                break;
            }
        }
        Ok(())
    }

    /// 保留中のセグメント・ボディを即座に 1 ページとしてフラッシュします。
    pub fn flush_page(&mut self) -> CodecResult<()> {
        self.flush_page_with_continuation(false)
    }

    fn flush_page_with_continuation(&mut self, next_continues: bool) -> CodecResult<()> {
        if self.pending_segments.is_empty() {
            return Ok(());
        }
        let mut flags = OggPageFlags::NONE;
        if self.page_starts_continued {
            flags = flags.union(OggPageFlags::CONTINUED);
        }
        if self.page_is_bos {
            flags = flags.union(OggPageFlags::BOS);
        }
        if self.page_is_eos {
            flags = flags.union(OggPageFlags::EOS);
        }
        let granule = if self.page_has_completed_packet {
            self.page_last_completed_granule
        } else {
            OGG_GRANULE_UNKNOWN
        };

        let header = OggPageHeader::create(
            flags,
            granule,
            self.stream_serial,
            self.page_sequence,
            &self.pending_segments,
        )?;
        let mut fixed = header.encode_fixed_header();
        let crc = compute_ogg_page_crc(&fixed, &self.pending_segments, &self.pending_body);
        if let Some(dst) = fixed.get_mut(22..26) {
            dst.copy_from_slice(&crc.to_le_bytes());
        }

        let page_total = fixed
            .len()
            .saturating_add(self.pending_segments.len())
            .saturating_add(self.pending_body.len()) as u64;
        self.options
            .quota()
            .validate_stream_bytes(self.bytes_written.saturating_add(page_total))?;

        self.writer.write_all_bytes(&fixed)?;
        self.writer.write_all_bytes(&self.pending_segments)?;
        self.writer.write_all_bytes(&self.pending_body)?;
        self.writer.flush_bytes()?;

        self.page_sequence = self.page_sequence.wrapping_add(1);
        self.pages_written = self.pages_written.saturating_add(1);
        self.bytes_written = self.bytes_written.saturating_add(page_total);

        self.pending_segments.clear();
        self.pending_body.clear();
        self.page_starts_continued = next_continues;
        self.page_is_bos = false;
        self.page_is_eos = false;
        self.page_has_completed_packet = false;
        self.page_last_completed_granule = OGG_GRANULE_UNKNOWN;
        Ok(())
    }
}
