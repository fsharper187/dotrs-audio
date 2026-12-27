//! RFC 3533 Ogg 論理ストリーム向け Granule Position 二分探索シーク基盤です。

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecRead, CodecSeek};
use crate::ogg::demuxer::OggDemuxer;
use crate::ogg::page::{OGG_MAX_SEGMENT_LEN, OggPage, sync_next_page};

const BINARY_SEEK_MAX_STEPS: usize = 48;
const BINARY_SEEK_LINEAR_THRESHOLD: u64 = 65_536;
const TAIL_SCAN_INITIAL_WINDOW: u64 = 65_536;
const TAIL_SCAN_MAX_WINDOW: u64 = 16 * 1024 * 1024;

/// `seek_to_granule` の着地位置および上位トリム計算用情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OggSeekResult {
    pub page_offset: u64,
    pub base_granule: u64,
    pub effective_target: u64,
    pub target_granule: u64,
}

impl<R: CodecRead + CodecSeek> OggDemuxer<R> {
    /// 音声データ開始オフセットを明示設定します（既知ヘッダ長を持つ上位デコーダ向け）。
    pub fn set_audio_start_offset(&mut self, offset: u64) {
        self.audio_start_offset = Some(offset);
    }

    /// ストリーム先頭の BOS ページへ巻き戻し、初期状態を再確立します。
    pub fn rewind_to_bos(&mut self) -> CodecResult<()> {
        let _ = self.sync.inner_mut().seek_abs(0)?;
        self.sync.reset_at(0);
        self.clear_packet_state();
        self.streams.clear();
        self.primary_serial = self.options.target_serial();
        self.primary_bos_info = None;
        self.last_stream_serial = None;
        self.expected_page_seq = None;
        self.primary_eos = false;
        self.finished = false;
        self.skipped_pages = 0;
        let _ = self.next_bos_ready()?;
        Ok(())
    }

    fn next_bos_ready(&mut self) -> CodecResult<Option<u32>> {
        if self.primary_serial.is_some() && self.primary_bos_info.is_some() {
            return Ok(self.primary_serial);
        }
        let saved_pos = self.sync.inner_mut().position()?;
        let saved_logical = self.sync.logical_offset();
        let saved_finished = self.finished;
        let saved_eos = self.primary_eos;
        let _ = self.sync.inner_mut().seek_abs(0)?;
        self.sync.reset_at(0);
        self.clear_packet_state();
        self.primary_eos = false;
        self.finished = false;
        let res = self.prime_primary_stream();
        if self.primary_serial.is_none() {
            let _ = self.sync.inner_mut().seek_abs(saved_pos);
            self.sync.reset_at(saved_logical);
            self.finished = saved_finished;
            self.primary_eos = saved_eos;
        }
        res?;
        Ok(self.primary_serial)
    }

    fn resolve_audio_start_offset(&mut self, serial: u32) -> CodecResult<u64> {
        if let Some(cached) = self.audio_start_offset {
            return Ok(cached);
        }
        let saved_pos = self.sync.inner_mut().position()?;
        let res = self.scan_audio_start_offset(serial);
        let _ = self.sync.inner_mut().seek_abs(saved_pos);
        let offset = res?;
        self.audio_start_offset = Some(offset);
        Ok(offset)
    }

    fn scan_audio_start_offset(&mut self, serial: u32) -> CodecResult<u64> {
        let _ = self.sync.inner_mut().seek_abs(0)?;
        let max_resync = self.options.max_resync_bytes();
        let strict_flags = self.options.strict_flags();
        let mut after_bos_offset: Option<u64> = None;
        let mut after_zero_header_offset: Option<u64> = None;
        let mut pending_minus1_offset: Option<u64> = None;
        let mut scanned = 0usize;
        let max_pages = self.options.effective_max_skipped_pages().max(256);

        while scanned < max_pages {
            let Some(page) = sync_next_page(self.sync.inner_mut(), max_resync, strict_flags)?
            else {
                break;
            };
            scanned = scanned.saturating_add(1);
            if page.header.stream_serial != serial {
                continue;
            }
            let next_off = page
                .offset
                .saturating_add(page.header.total_page_byte_len() as u64);
            if page.header.flags.is_bos() {
                after_bos_offset = Some(next_off);
                pending_minus1_offset = None;
                continue;
            }
            if page.header.granule_position == 0 {
                after_zero_header_offset = Some(next_off);
                pending_minus1_offset = None;
                continue;
            }
            if page.header.granule_position < 0 {
                if pending_minus1_offset.is_none() {
                    pending_minus1_offset = Some(page.offset);
                }
                continue;
            }
            if let Some(start) = pending_minus1_offset {
                return Ok(start);
            }
            return Ok(page.offset);
        }

        if let Some(off) = after_zero_header_offset {
            return Ok(off);
        }
        Ok(after_bos_offset.unwrap_or(0))
    }

    fn require_stream_len(&mut self) -> CodecResult<u64> {
        self.sync.inner_mut().stream_len()?.ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::SeekUnsupported,
                "ストリーム総バイト長が不明なため Ogg シークを実行できません",
            )
        })
    }

    /// ストリーム末尾の後方ウィンドウを走査し、対象論理ストリームの終端 Granule Position を返します。
    ///
    /// 現在の逐次読み取り位置・内部状態は破壊しません。
    pub fn total_granules(&mut self) -> CodecResult<Option<u64>> {
        let Some(serial) = self.next_bos_ready()? else {
            return Ok(None);
        };
        let stream_len = self.require_stream_len()?;
        let saved_pos = self.sync.inner_mut().position()?;
        let max_resync = self.options.max_resync_bytes();
        let strict_flags = self.options.strict_flags();
        let max_window = (self.options.quota().max_stream_bytes())
            .min(TAIL_SCAN_MAX_WINDOW)
            .min(stream_len);

        let mut window = TAIL_SCAN_INITIAL_WINDOW.min(stream_len);
        let mut last_granule: Option<u64> = None;

        while window > 0 {
            let start = stream_len.saturating_sub(window);
            let _ = self.sync.inner_mut().seek_abs(start)?;
            let mut found_in_window: Option<u64> = None;
            loop {
                let cur_pos = self.sync.inner_mut().position()?;
                if cur_pos >= stream_len {
                    break;
                }
                let Some(page) = sync_next_page(self.sync.inner_mut(), max_resync, strict_flags)?
                else {
                    break;
                };
                if page.header.stream_serial == serial && page.header.has_known_granule() {
                    found_in_window = Some(page.header.granule_position as u64);
                }
            }
            if found_in_window.is_some() {
                last_granule = found_in_window;
                break;
            }
            if window >= max_window || window >= stream_len {
                break;
            }
            window = window.saturating_mul(2).min(max_window);
        }

        let _ = self.sync.inner_mut().seek_abs(saved_pos);
        Ok(last_granule)
    }

    fn find_first_known_page_from(
        &mut self,
        start_offset: u64,
        limit_offset: u64,
        serial: u32,
    ) -> CodecResult<Option<OggPage>> {
        let max_resync = self.options.max_resync_bytes();
        let strict_flags = self.options.strict_flags();
        let _ = self.sync.inner_mut().seek_abs(start_offset)?;
        loop {
            let pos = self.sync.inner_mut().position()?;
            if pos >= limit_offset {
                return Ok(None);
            }
            let Some(page) = sync_next_page(self.sync.inner_mut(), max_resync, strict_flags)?
            else {
                return Ok(None);
            };
            if page.offset >= limit_offset {
                return Ok(None);
            }
            if page.header.stream_serial == serial && page.header.has_known_granule() {
                return Ok(Some(page));
            }
        }
    }

    fn find_last_page_before_target(
        &mut self,
        low: u64,
        high: u64,
        serial: u32,
        effective_target: u64,
    ) -> CodecResult<Option<(u64, u64)>> {
        let max_resync = self.options.max_resync_bytes();
        let strict_flags = self.options.strict_flags();
        let _ = self.sync.inner_mut().seek_abs(low)?;
        let mut best: Option<(u64, u64)> = None;
        loop {
            let pos = self.sync.inner_mut().position()?;
            if pos >= high {
                break;
            }
            let Some(page) = sync_next_page(self.sync.inner_mut(), max_resync, strict_flags)?
            else {
                break;
            };
            if page.offset >= high {
                break;
            }
            if page.header.stream_serial == serial && page.header.has_known_granule() {
                let g = page.header.granule_position as u64;
                if g < effective_target {
                    best = Some((page.offset, g));
                } else {
                    break;
                }
            }
        }
        Ok(best)
    }

    fn prime_trailing_continuation_from_prev_page(&mut self, page: &OggPage) -> CodecResult<()> {
        let segs = page.header.segments();
        let mut last_term_idx: Option<usize> = None;
        let mut body_pos = 0usize;
        let mut after_last_term_body_pos = 0usize;

        for (idx, &seg) in segs.iter().enumerate() {
            let seg_len = seg as usize;
            let next_pos = body_pos.saturating_add(seg_len);
            if next_pos > page.body.len() {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Ogg シーク着地ページのボディ長がセグメントテーブルと一致しません",
                ));
            }
            body_pos = next_pos;
            if seg_len < OGG_MAX_SEGMENT_LEN {
                last_term_idx = Some(idx);
                after_last_term_body_pos = body_pos;
            }
        }

        self.clear_packet_state();
        if let Some(term_idx) = last_term_idx
            && term_idx.saturating_add(1) < segs.len()
        {
            let trailing = page.body.get(after_last_term_body_pos..).unwrap_or(&[]);
            let max_bytes = self.options.effective_max_packet_bytes();
            if trailing.len() > max_bytes {
                return Err(CodecError::new(
                    CodecErrorKind::QuotaExceeded,
                    "Ogg シーク着地ページの継続パケット長がクォータ上限を超過しました",
                ));
            }
            self.assembling.extend_from_slice(trailing);
            self.has_partial_packet = true;
        }
        Ok(())
    }

    /// 二分探索により `target_granule - preroll_granules` を欠落ゼロで復元できる位置へシークします。
    ///
    /// `P_prev` 末尾に未完了の継続セグメント列が存在する場合は内部組立バッファへ保持して着地するため、
    /// 複数 `granule = -1` ページを跨ぐ巨大パケットも先頭 1 バイト目から完全に復元されます。
    pub fn seek_to_granule(
        &mut self,
        target_granule: u64,
        preroll_granules: u64,
    ) -> CodecResult<OggSeekResult> {
        let serial = self.next_bos_ready()?.ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptHeader,
                "シーク対象の Ogg 論理ストリームが見つかりません",
            )
        })?;
        let stream_len = self.require_stream_len()?;
        let audio_start = self.resolve_audio_start_offset(serial)?;
        let effective_target = target_granule.saturating_sub(preroll_granules);

        if effective_target == 0 {
            let _ = self.sync.inner_mut().seek_abs(audio_start)?;
            self.sync.reset_at(audio_start);
            self.clear_packet_state();
            self.expected_page_seq = None;
            self.primary_eos = false;
            self.finished = false;
            self.skipped_pages = 0;
            return Ok(OggSeekResult {
                page_offset: audio_start,
                base_granule: 0,
                effective_target,
                target_granule,
            });
        }

        let mut low = audio_start.min(stream_len);
        let mut high = stream_len;
        let mut best_prev: Option<(u64, u64)> = None;
        let mut step = 0usize;

        while step < BINARY_SEEK_MAX_STEPS
            && high.saturating_sub(low) > BINARY_SEEK_LINEAR_THRESHOLD
        {
            let mid = low.saturating_add(high.saturating_sub(low) / 2);
            if mid <= low || mid >= high {
                break;
            }
            match self.find_first_known_page_from(mid, high, serial)? {
                Some(page) => {
                    let g = page.header.granule_position as u64;
                    if g < effective_target {
                        best_prev = Some((page.offset, g));
                        let next_low = page
                            .offset
                            .saturating_add(page.header.total_page_byte_len() as u64);
                        if next_low <= low {
                            break;
                        }
                        low = next_low.min(high);
                    } else {
                        high = mid;
                    }
                }
                None => {
                    high = mid;
                }
            }
            step = step.saturating_add(1);
        }

        if let Some(linear_best) =
            self.find_last_page_before_target(low, high, serial, effective_target)?
        {
            best_prev = Some(linear_best);
        }

        let Some((prev_offset, base_granule)) = best_prev else {
            let _ = self.sync.inner_mut().seek_abs(audio_start)?;
            self.sync.reset_at(audio_start);
            self.clear_packet_state();
            self.expected_page_seq = None;
            self.primary_eos = false;
            self.finished = false;
            self.skipped_pages = 0;
            return Ok(OggSeekResult {
                page_offset: audio_start,
                base_granule: 0,
                effective_target,
                target_granule,
            });
        };

        let _ = self.sync.inner_mut().seek_abs(prev_offset)?;
        let prev_page = sync_next_page(
            self.sync.inner_mut(),
            self.options.max_resync_bytes(),
            self.options.strict_flags(),
        )?
        .ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptData,
                "Ogg シーク着地ページの再読み取りに失敗しました",
            )
        })?;
        if prev_page.header.stream_serial != serial {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "Ogg シーク着地ページのシリアル番号が一致しません",
            ));
        }

        let next_pos = prev_page
            .offset
            .saturating_add(prev_page.header.total_page_byte_len() as u64);
        let _ = self.sync.inner_mut().seek_abs(next_pos)?;
        self.sync.reset_at(next_pos);
        self.prime_trailing_continuation_from_prev_page(&prev_page)?;
        self.expected_page_seq = Some(prev_page.header.page_sequence.wrapping_add(1));
        self.primary_eos = prev_page.header.flags.is_eos();
        self.finished = false;
        self.skipped_pages = 0;

        Ok(OggSeekResult {
            page_offset: prev_page.offset,
            base_granule,
            effective_target,
            target_granule,
        })
    }
}
