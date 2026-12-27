//! RFC 3533 §4–6 ストリーミング Ogg パケット再構成デマルチプレクサです。

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecRead;
use crate::ogg::page::{
    OGG_GRANULE_UNKNOWN, OGG_MAX_SEGMENT_LEN, OggBosInfo, OggPage, OggStreamCodec, OggSyncReader,
    parse_ogg_bos_info,
};
use crate::quota::CodecQuota;

const DEFAULT_MAX_PACKET_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_MAX_RESYNC_BYTES: usize = 1_048_576;
const DEFAULT_MAX_SKIPPED_PAGES: usize = 4_096;

/// Ogg ページ列から再構成された論理パケットです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OggPacket {
    pub data: Vec<u8>,
    pub stream_serial: u32,
    pub page_sequence: u32,
    pub granule_position: i64,
    pub is_bos: bool,
    pub is_eos: bool,
}

impl OggPacket {
    /// 有効な `granule_position`（`>= 0`）を持つかを返します。
    pub const fn has_known_granule(&self) -> bool {
        self.granule_position >= 0
    }

    /// `granule_position` を生の 64-bit 符号なし整数として返します。
    pub const fn granule_position_raw(&self) -> u64 {
        self.granule_position as u64
    }
}

/// `OggDemuxer` の挙動およびリソース防御設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OggDemuxOptions {
    target_serial: Option<u32>,
    strict_sequence: bool,
    strict_flags: bool,
    allow_chained_streams: bool,
    resync_corrupt_pages: bool,
    max_packet_bytes: usize,
    max_resync_bytes: usize,
    max_skipped_pages: usize,
    quota: CodecQuota,
}

impl Default for OggDemuxOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl OggDemuxOptions {
    /// 既定オプション（厳格連番検証・厳格フラグ検証・連鎖無効・上限 16 MiB）を構築します。
    pub const fn new() -> Self {
        Self {
            target_serial: None,
            strict_sequence: true,
            strict_flags: true,
            allow_chained_streams: false,
            resync_corrupt_pages: false,
            max_packet_bytes: DEFAULT_MAX_PACKET_BYTES,
            max_resync_bytes: DEFAULT_MAX_RESYNC_BYTES,
            max_skipped_pages: DEFAULT_MAX_SKIPPED_PAGES,
            quota: CodecQuota::new(),
        }
    }

    /// 抽出対象の論理シリアル番号を明示指定します（`None` は自動選択）。
    pub const fn with_target_serial(mut self, serial: Option<u32>) -> Self {
        self.target_serial = serial;
        self
    }

    /// ページ連番検証の厳格モードを設定します。
    pub const fn with_strict_sequence(mut self, strict: bool) -> Self {
        self.strict_sequence = strict;
        self
    }

    /// 未定義予約ヘッダフラグの厳格拒否を設定します。
    pub const fn with_strict_flags(mut self, strict: bool) -> Self {
        self.strict_flags = strict;
        self
    }

    /// `EOS` 後の連鎖論理ストリーム（Chained Ogg）継続読み取りを設定します。
    pub const fn with_allow_chained_streams(mut self, allow: bool) -> Self {
        self.allow_chained_streams = allow;
        self
    }

    /// 破損データ／偽 `"OggS"` を CRC 検証でスキップする再同期モードを設定します。
    pub const fn with_resync_corrupt_pages(mut self, resync: bool) -> Self {
        self.resync_corrupt_pages = resync;
        self
    }

    /// 1 パケットあたりの最大累積バイト数を設定します（クォータ上限以下で適用）。
    pub const fn with_max_packet_bytes(mut self, max_bytes: usize) -> Self {
        self.max_packet_bytes = max_bytes;
        self
    }

    /// 再同期時にスキップを許可する最大バイト数を設定します。
    pub const fn with_max_resync_bytes(mut self, max_bytes: usize) -> Self {
        self.max_resync_bytes = max_bytes;
        self
    }

    /// 非対象シリアルページをスキップできる最大件数を設定します。
    pub const fn with_max_skipped_pages(mut self, max_pages: usize) -> Self {
        self.max_skipped_pages = max_pages;
        self
    }

    /// 共通コーデッククォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    pub const fn target_serial(&self) -> Option<u32> {
        self.target_serial
    }

    pub const fn strict_sequence(&self) -> bool {
        self.strict_sequence
    }

    pub const fn strict_flags(&self) -> bool {
        self.strict_flags
    }

    pub const fn allow_chained_streams(&self) -> bool {
        self.allow_chained_streams
    }

    pub const fn resync_corrupt_pages(&self) -> bool {
        self.resync_corrupt_pages
    }

    pub const fn max_packet_bytes(&self) -> usize {
        self.max_packet_bytes
    }

    pub const fn max_resync_bytes(&self) -> usize {
        self.max_resync_bytes
    }

    pub const fn max_skipped_pages(&self) -> usize {
        self.max_skipped_pages
    }

    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }

    pub(crate) fn effective_max_packet_bytes(&self) -> usize {
        self.max_packet_bytes
            .min(self.quota.max_decode_alloc_bytes())
    }

    pub(crate) fn effective_max_skipped_pages(&self) -> usize {
        self.max_skipped_pages.min(self.quota.max_chunks())
    }
}

/// ストリーミング Ogg パケット再構成デマルチプレクサです。
pub struct OggDemuxer<R> {
    pub(crate) sync: OggSyncReader<R>,
    pub(crate) options: OggDemuxOptions,
    pub(crate) streams: Vec<OggBosInfo>,
    pub(crate) primary_serial: Option<u32>,
    pub(crate) primary_bos_info: Option<OggBosInfo>,
    pub(crate) last_stream_serial: Option<u32>,
    pub(crate) expected_page_seq: Option<u32>,
    pub(crate) primary_eos: bool,
    pub(crate) assembling: Vec<u8>,
    pub(crate) has_partial_packet: bool,
    pub(crate) discard_continued: bool,
    pub(crate) ready_packets: VecDeque<OggPacket>,
    pub(crate) pending_bos_packets: Vec<(OggBosInfo, Vec<OggPacket>, u32, bool)>,
    pub(crate) audio_start_offset: Option<u64>,
    pub(crate) finished: bool,
    pub(crate) skipped_pages: usize,
}

impl<R: CodecRead> OggDemuxer<R> {
    /// 既定オプションでデマルチプレクサを構築します。
    pub fn new(reader: R) -> Self {
        Self::with_options(reader, OggDemuxOptions::new())
    }

    /// 指定オプションでデマルチプレクサを構築します。
    pub fn with_options(reader: R, options: OggDemuxOptions) -> Self {
        Self {
            sync: OggSyncReader::new(reader),
            options,
            streams: Vec::new(),
            primary_serial: options.target_serial,
            primary_bos_info: None,
            last_stream_serial: None,
            expected_page_seq: None,
            primary_eos: false,
            assembling: Vec::new(),
            has_partial_packet: false,
            discard_continued: false,
            ready_packets: VecDeque::new(),
            pending_bos_packets: Vec::new(),
            audio_start_offset: None,
            finished: false,
            skipped_pages: 0,
        }
    }

    /// 初期 BOS ページ群を先読みして主論理ストリームを確定し、デマルチプレクサを開きます。
    ///
    /// 主ストリームの BOS パケットは内部キューに保持されるため、初回の `next_packet()` で返却されます。
    pub fn open(reader: R, options: OggDemuxOptions) -> CodecResult<Self> {
        let mut demux = Self::with_options(reader, options);
        demux.prime_primary_stream()?;
        Ok(demux)
    }

    /// 検出された論理ビットストリーム情報の一覧を返します。
    pub fn streams(&self) -> &[OggBosInfo] {
        &self.streams
    }

    /// 現在選択中の主論理ストリームの BOS 情報を返します。
    pub fn primary_bos_info(&self) -> Option<&OggBosInfo> {
        self.primary_bos_info.as_ref()
    }

    /// 現在ロック中の主論理ストリーム番号を返します。
    pub const fn active_serial(&self) -> Option<u32> {
        self.primary_serial
    }

    /// 適用中のデマルチプレクスオプションを返します。
    pub const fn options(&self) -> &OggDemuxOptions {
        &self.options
    }

    /// デマルチプレクサを消費して内部ストリームを返します。
    pub fn into_inner(self) -> R {
        self.sync.into_inner()
    }

    pub(crate) fn clear_packet_state(&mut self) {
        self.assembling.clear();
        self.has_partial_packet = false;
        self.discard_continued = false;
        self.ready_packets.clear();
    }

    fn read_page(&mut self) -> CodecResult<Option<OggPage>> {
        self.sync.read_next_page(
            self.options.resync_corrupt_pages,
            self.options.max_resync_bytes,
            self.options.strict_flags,
            false,
        )
    }

    fn is_preferred_primary(codec: OggStreamCodec) -> bool {
        !matches!(codec, OggStreamCodec::Skeleton | OggStreamCodec::Theora)
    }

    fn record_bos_info(&mut self, info: OggBosInfo) {
        if !self
            .streams
            .iter()
            .any(|existing| existing.stream_serial == info.stream_serial)
        {
            self.streams.push(info);
        }
    }

    fn commit_pending_bos_at(&mut self, idx: usize) {
        if idx >= self.pending_bos_packets.len() {
            return;
        }
        let (info, pkts, next_seq, is_eos) = self.pending_bos_packets.remove(idx);
        self.pending_bos_packets.clear();
        self.primary_serial = Some(info.stream_serial);
        self.primary_bos_info = Some(info);
        self.last_stream_serial = Some(info.stream_serial);
        self.expected_page_seq = Some(next_seq);
        self.primary_eos = is_eos;
        self.skipped_pages = 0;
        for p in pkts {
            self.ready_packets.push_back(p);
        }
    }

    pub(crate) fn prime_primary_stream(&mut self) -> CodecResult<()> {
        while self.primary_bos_info.is_none() {
            let Some(page) = self.read_page()? else {
                if !self.pending_bos_packets.is_empty() {
                    self.commit_pending_bos_at(0);
                } else {
                    self.finished = true;
                }
                return Ok(());
            };
            self.handle_page(page)?;
        }
        Ok(())
    }

    fn check_and_append(&mut self, chunk: &[u8]) -> CodecResult<()> {
        let max_bytes = self.options.effective_max_packet_bytes();
        let next_len = self
            .assembling
            .len()
            .checked_add(chunk.len())
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        if next_len > max_bytes {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "Ogg パケットサイズがクォータ上限を超過しました",
            ));
        }
        self.assembling.extend_from_slice(chunk);
        Ok(())
    }

    fn extract_packets_from_page(&mut self, page: &OggPage) -> CodecResult<Vec<OggPacket>> {
        let mut completed: Vec<Vec<u8>> = Vec::new();
        let mut body_pos = 0usize;
        for &seg in page.header.segments() {
            let seg_len = seg as usize;
            let seg_end = body_pos.saturating_add(seg_len);
            let Some(chunk) = page.body.get(body_pos..seg_end) else {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Ogg ページボディ長がセグメントテーブル合計と一致しません",
                ));
            };
            body_pos = seg_end;

            if self.discard_continued {
                if seg_len < OGG_MAX_SEGMENT_LEN {
                    self.discard_continued = false;
                }
                continue;
            }

            self.check_and_append(chunk)?;
            if seg_len < OGG_MAX_SEGMENT_LEN {
                let data = core::mem::take(&mut self.assembling);
                self.has_partial_packet = false;
                completed.push(data);
            } else {
                self.has_partial_packet = true;
            }
        }

        let is_bos_page = page.header.flags.is_bos();
        let is_eos_page = page.header.flags.is_eos();
        if is_eos_page && self.has_partial_packet {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "Ogg EOS ページ末尾に未完了パケットが残っています",
            ));
        }

        let mut packets = Vec::with_capacity(completed.len());
        let last_idx = completed.len().saturating_sub(1);
        for (idx, data) in completed.into_iter().enumerate() {
            let is_first = idx == 0;
            let is_last = idx == last_idx;
            packets.push(OggPacket {
                data,
                stream_serial: page.header.stream_serial,
                page_sequence: page.header.page_sequence,
                granule_position: if is_last {
                    page.header.granule_position
                } else {
                    OGG_GRANULE_UNKNOWN
                },
                is_bos: is_bos_page && is_first,
                is_eos: is_eos_page && is_last,
            });
        }
        Ok(packets)
    }

    fn count_skipped_or_err(&mut self) -> CodecResult<()> {
        self.skipped_pages = self.skipped_pages.saturating_add(1);
        if self.skipped_pages > self.options.effective_max_skipped_pages() {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "非対象 Ogg ページのスキップ件数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    fn handle_bos_page(&mut self, page: &OggPage) -> CodecResult<()> {
        let saved_assembling = core::mem::take(&mut self.assembling);
        let saved_partial = self.has_partial_packet;
        let saved_discard = self.discard_continued;
        self.has_partial_packet = false;
        self.discard_continued = false;

        let packets = self.extract_packets_from_page(page);

        self.assembling = saved_assembling;
        self.has_partial_packet = saved_partial;
        self.discard_continued = saved_discard;

        let packets = packets?;
        let first_payload = packets
            .first()
            .map(|p| p.data.as_slice())
            .unwrap_or(page.body.as_slice());
        let info = parse_ogg_bos_info(page.header.stream_serial, first_payload);
        self.record_bos_info(info);

        let serial = page.header.stream_serial;
        let next_seq = page.header.page_sequence.wrapping_add(1);
        let is_eos = page.header.flags.is_eos();

        if let Some(target) = self.options.target_serial {
            if serial == target {
                self.primary_serial = Some(serial);
                self.primary_bos_info = Some(info);
                self.last_stream_serial = Some(serial);
                self.expected_page_seq = Some(next_seq);
                self.primary_eos = is_eos;
                self.skipped_pages = 0;
                for p in packets {
                    self.ready_packets.push_back(p);
                }
            } else {
                self.count_skipped_or_err()?;
            }
            return Ok(());
        }

        if Self::is_preferred_primary(info.codec) {
            self.pending_bos_packets.clear();
            self.primary_serial = Some(serial);
            self.primary_bos_info = Some(info);
            self.last_stream_serial = Some(serial);
            self.expected_page_seq = Some(next_seq);
            self.primary_eos = is_eos;
            self.skipped_pages = 0;
            for p in packets {
                self.ready_packets.push_back(p);
            }
        } else {
            self.pending_bos_packets
                .push((info, packets, next_seq, is_eos));
            self.count_skipped_or_err()?;
        }
        Ok(())
    }

    fn process_primary_page(&mut self, page: &OggPage) -> CodecResult<()> {
        if let Some(expected_seq) = self.expected_page_seq
            && page.header.page_sequence != expected_seq
        {
            if self.options.strict_sequence {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Ogg ページの連番（page_sequence）に欠落または逆転が検出されました",
                ));
            }
            self.assembling.clear();
            self.has_partial_packet = false;
            self.discard_continued = page.header.flags.is_continued();
        }

        let is_continued = page.header.flags.is_continued();
        if !self.discard_continued && self.has_partial_packet != is_continued {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Ogg ページの CONTINUED フラグとパケット継続状態が矛盾しています",
            ));
        }

        let packets = self.extract_packets_from_page(page)?;
        self.expected_page_seq = Some(page.header.page_sequence.wrapping_add(1));
        self.skipped_pages = 0;
        if page.header.flags.is_eos() {
            self.primary_eos = true;
        }
        for p in packets {
            self.ready_packets.push_back(p);
        }
        Ok(())
    }

    fn handle_page(&mut self, page: OggPage) -> CodecResult<()> {
        if self.primary_eos {
            if !self.options.allow_chained_streams {
                self.finished = true;
                return Ok(());
            }
            if !page.header.flags.is_bos() {
                self.count_skipped_or_err()?;
                return Ok(());
            }
            self.clear_packet_state();
            self.primary_serial = self.options.target_serial;
            self.primary_bos_info = None;
            self.expected_page_seq = None;
            self.primary_eos = false;
            self.audio_start_offset = None;
            self.handle_bos_page(&page)?;
            return Ok(());
        }

        if self.primary_bos_info.is_none() {
            if page.header.flags.is_bos() {
                return self.handle_bos_page(&page);
            }
            if !self.pending_bos_packets.is_empty() {
                self.commit_pending_bos_at(0);
            } else {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Ogg ストリーム先頭に有効な BOS ページが存在しません",
                ));
            }
        }

        if Some(page.header.stream_serial) != self.primary_serial {
            if page.header.flags.is_bos() {
                let info = parse_ogg_bos_info(page.header.stream_serial, &page.body);
                self.record_bos_info(info);
            }
            self.count_skipped_or_err()?;
            return Ok(());
        }

        self.process_primary_page(&page)
    }

    /// 次の完了済み Ogg パケットを読み取ります（終端は `Ok(None)`）。
    pub fn next_packet(&mut self) -> CodecResult<Option<OggPacket>> {
        loop {
            if let Some(pkt) = self.ready_packets.pop_front() {
                return Ok(Some(pkt));
            }
            if self.finished {
                return Ok(None);
            }
            if self.primary_eos && !self.options.allow_chained_streams {
                self.finished = true;
                return Ok(None);
            }
            let Some(page) = self.read_page()? else {
                if self.primary_bos_info.is_none() && !self.pending_bos_packets.is_empty() {
                    self.commit_pending_bos_at(0);
                    continue;
                }
                if self.has_partial_packet {
                    return Err(CodecError::new(
                        CodecErrorKind::UnexpectedEof,
                        "Ogg パケット終端前にストリームが終了しました",
                    ));
                }
                self.finished = true;
                return Ok(None);
            };
            self.handle_page(page)?;
        }
    }
}
