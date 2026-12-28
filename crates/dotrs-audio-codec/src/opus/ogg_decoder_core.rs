//! RFC 7845 Ogg Opus 非ジェネリック復号コア（単相化肥大防止用内部モジュール）です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecRead, CodecSeek};
use crate::ogg::{OggDemuxOptions, OggDemuxer, OggPacket, OggSeekResult};
use crate::opus::header::{OpusHead, OpusTags};
use crate::opus::multistream::OpusMultistreamDecoder;
use crate::opus::packet::split_multistream_packet;
use crate::opus::types::{
    OPUS_DEFAULT_SAMPLE_RATE, OPUS_PREROLL_SAMPLES_48K, OpusGaplessInfo, OpusSampleRate,
};
use crate::pcm::{f32_to_i16, f32_to_i32, sanitize_f32};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// `OpusDecoder` の動作オプションです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusDecodeOptions {
    pub(crate) quota: CodecQuota,
    pub(crate) resync_corrupt_pages: bool,
}

impl Default for OpusDecodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl OpusDecodeOptions {
    /// 既定オプション（既定クォータ・厳格 Ogg 検証）を構築します。
    pub const fn new() -> Self {
        Self {
            quota: CodecQuota::new(),
            resync_corrupt_pages: false,
        }
    }

    /// コーデッククォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// 破損 Ogg ページの CRC 再同期スキップを設定します。
    pub const fn with_resync_corrupt_pages(mut self, resync: bool) -> Self {
        self.resync_corrupt_pages = resync;
        self
    }

    /// 適用中のクォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }

    /// 再同期が有効かを返します。
    pub const fn resync_corrupt_pages(&self) -> bool {
        self.resync_corrupt_pages
    }

    pub(crate) fn to_ogg_options(self) -> OggDemuxOptions {
        OggDemuxOptions::new()
            .with_allow_chained_streams(false)
            .with_resync_corrupt_pages(self.resync_corrupt_pages)
            .with_quota(self.quota)
    }
}

pub(crate) trait OpusPacketSource {
    fn next_packet(&mut self) -> CodecResult<Option<OggPacket>>;
    fn has_buffered_on_current_page(&self) -> bool;
}

pub(crate) trait OpusSeekableSource: OpusPacketSource {
    fn seek_to_granule(&mut self, target: u64, preroll: u64) -> CodecResult<OggSeekResult>;
    fn total_granules(&mut self) -> CodecResult<Option<u64>>;
    fn has_stream_len(&mut self) -> CodecResult<bool>;
    fn mark_audio_start_after_headers(&mut self);
}

impl<R: CodecRead> OpusPacketSource for OggDemuxer<R> {
    fn next_packet(&mut self) -> CodecResult<Option<OggPacket>> {
        OggDemuxer::next_packet(self)
    }

    fn has_buffered_on_current_page(&self) -> bool {
        !self.ready_packets.is_empty() || self.has_partial_packet
    }
}

impl<R: CodecRead + CodecSeek> OpusSeekableSource for OggDemuxer<R> {
    fn seek_to_granule(&mut self, target: u64, preroll: u64) -> CodecResult<OggSeekResult> {
        OggDemuxer::seek_to_granule(self, target, preroll)
    }

    fn total_granules(&mut self) -> CodecResult<Option<u64>> {
        OggDemuxer::total_granules(self)
    }

    fn has_stream_len(&mut self) -> CodecResult<bool> {
        Ok(self.sync.inner_mut().stream_len()?.is_some())
    }

    fn mark_audio_start_after_headers(&mut self) {
        if self.ready_packets.is_empty() && !self.has_partial_packet {
            let off = self.sync.logical_offset();
            self.set_audio_start_offset(off);
        }
    }
}

fn build_stream_info(head: &OpusHead, total_frames: Option<u64>) -> AudioStreamInfo {
    AudioStreamInfo {
        container: ContainerFormat::Ogg,
        encoding: WaveSampleEncoding::Opus,
        sample_rate: OPUS_DEFAULT_SAMPLE_RATE,
        channels: head.channels as u16,
        bits_per_sample: 32,
        valid_bits_per_sample: 32,
        channel_mask: head.channel_mask(),
        block_align: 0,
        samples_per_block: 960,
        total_frames,
        data_byte_len: 0,
        is_extensible: false,
    }
}

/// RFC 7845 §3: `OpusHead` は BOS ページ単独、`OpusTags` 完了ページへの音声パケット混在禁止。
fn parse_opus_headers(
    src: &mut dyn OpusPacketSource,
    quota: &CodecQuota,
) -> CodecResult<(OpusHead, OpusTags)> {
    let pkt1 = src.next_packet()?.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::UnexpectedEof,
            "Ogg Opus の OpusHead パケットが存在しません",
        )
    })?;
    if !pkt1.is_bos || pkt1.is_eos {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "OpusHead パケットは非 EOS の BOS ページ単独配置である必要があります",
        ));
    }
    if src.has_buffered_on_current_page() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "OpusHead の BOS ページに他のパケットが混在しています（RFC 7845 §3 違反）",
        ));
    }
    let head = OpusHead::parse_packet(&pkt1.data, quota)?;

    let pkt2 = src.next_packet()?.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::UnexpectedEof,
            "Ogg Opus の OpusTags パケットが存在しません",
        )
    })?;
    if pkt2.page_sequence == pkt1.page_sequence {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "OpusTags パケットが OpusHead と同一 Ogg ページに混在しています",
        ));
    }
    if pkt2.granule_position != 0 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "OpusTags 完了ページの granule_position は 0 である必要があります",
        ));
    }
    if src.has_buffered_on_current_page() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "OpusTags 完了ページに音声パケットが混在しています（RFC 7845 §3 違反）",
        ));
    }
    let tags = OpusTags::parse_packet(&pkt2.data, quota)?;
    Ok((head, tags))
}

pub(crate) struct OpusOggCore {
    pub(crate) info: AudioStreamInfo,
    pub(crate) head: OpusHead,
    pub(crate) tags: OpusTags,
    pub(crate) gapless: OpusGaplessInfo,
    decoder: OpusMultistreamDecoder,
    gain_linear: f32,
    pub(crate) total_frames: Option<u64>,
    pub(crate) pos_frames: u64,
    raw_decoded_frames: u64,
    pending_skip_raw: u64,
    first_audio_page_checked: bool,
    pub(crate) eof_reached: bool,
    pcm_buf: Vec<f32>,
    pcm_cursor: usize,
}

impl OpusOggCore {
    fn from_headers(head: OpusHead, tags: OpusTags) -> CodecResult<Self> {
        let decoder = OpusMultistreamDecoder::create(
            OPUS_DEFAULT_SAMPLE_RATE,
            head.channels,
            head.stream_count,
            head.coupled_count,
            &head.channel_mapping,
        )?;
        let gain_linear = head.output_gain_linear();
        let pre_skip = head.pre_skip;
        let info = build_stream_info(&head, None);
        Ok(Self {
            info,
            head,
            tags,
            gapless: OpusGaplessInfo {
                pre_skip,
                end_trim_frames: 0,
                valid_pcm_frames: None,
            },
            decoder,
            gain_linear,
            total_frames: None,
            pos_frames: 0,
            raw_decoded_frames: 0,
            pending_skip_raw: pre_skip as u64,
            first_audio_page_checked: false,
            eof_reached: false,
            pcm_buf: Vec::new(),
            pcm_cursor: 0,
        })
    }

    pub(crate) fn open_streaming(
        src: &mut dyn OpusPacketSource,
        options: &OpusDecodeOptions,
    ) -> CodecResult<Self> {
        let (head, tags) = parse_opus_headers(src, &options.quota)?;
        Self::from_headers(head, tags)
    }

    pub(crate) fn open_seekable(
        src: &mut dyn OpusSeekableSource,
        options: &OpusDecodeOptions,
    ) -> CodecResult<Self> {
        let (head, tags) = parse_opus_headers(src, &options.quota)?;
        src.mark_audio_start_after_headers();
        let mut core = Self::from_headers(head, tags)?;
        if src.has_stream_len()? {
            if let Some(eos_g) = src.total_granules()? {
                let pre_skip = core.head.pre_skip as u64;
                if eos_g < pre_skip {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptData,
                        "Ogg Opus の終端 granule_position が pre_skip 未満です",
                    ));
                }
                let total = eos_g.saturating_sub(pre_skip);
                core.total_frames = Some(total);
                core.info.total_frames = Some(total);
                core.gapless.valid_pcm_frames = Some(total);
            }
            let _ = src.seek_to_granule(0, 0)?;
        }
        Ok(core)
    }

    pub(crate) fn available_pcm_frames(&self) -> usize {
        let ch = self.head.channels as usize;
        if ch == 0 {
            0
        } else {
            (self.pcm_buf.len() / ch).saturating_sub(self.pcm_cursor)
        }
    }

    fn packet_duration_48k(&self, packet: &[u8]) -> CodecResult<usize> {
        let parsed = split_multistream_packet(packet, self.head.stream_count as usize)?;
        Ok(parsed
            .first()
            .map(|p| p.total_samples_at(OpusSampleRate::Hz48000))
            .unwrap_or(0))
    }

    fn fill_next_packet(&mut self, src: &mut dyn OpusPacketSource) -> CodecResult<bool> {
        let ch = self.head.channels as usize;
        loop {
            if self.eof_reached {
                return Ok(false);
            }
            let Some(pkt) = src.next_packet()? else {
                self.eof_reached = true;
                return Ok(false);
            };
            let pkt_frames = self.packet_duration_48k(&pkt.data)?;
            if pkt_frames == 0 {
                continue;
            }
            let needed = pkt_frames
                .checked_mul(ch)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            self.pcm_buf.resize(needed, 0.0f32);
            self.pcm_cursor = 0;
            let decoded = self
                .decoder
                .decode_packet_f32(&pkt.data, &mut self.pcm_buf)?;
            if self.head.output_gain_q8 != 0 {
                let g = self.gain_linear;
                if let Some(target) = self.pcm_buf.get_mut(..decoded.saturating_mul(ch)) {
                    for s in target.iter_mut() {
                        *s = sanitize_f32(*s * g);
                    }
                }
            }
            let prev_raw = self.raw_decoded_frames;
            self.raw_decoded_frames = self.raw_decoded_frames.saturating_add(decoded as u64);

            // RFC 7845 §4: 最初の非 EOS 完了音声ページの granule がページ完了サンプル数未満なら不正
            if !self.first_audio_page_checked && pkt.granule_position >= 0 && !pkt.is_eos {
                self.first_audio_page_checked = true;
                let g = pkt.granule_position as u64;
                if g < self.raw_decoded_frames {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptData,
                        "Ogg Opus 初回音声ページの granule_position が復号サンプル数未満です",
                    ));
                }
            }

            let mut valid_frames = decoded;
            if pkt.is_eos {
                self.eof_reached = true;
                if pkt.granule_position >= 0 {
                    let eos_g = pkt.granule_position as u64;
                    if eos_g < (self.head.pre_skip as u64) {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptData,
                            "Ogg Opus の EOS granule_position が pre_skip 未満です",
                        ));
                    }
                    if self.raw_decoded_frames > eos_g {
                        let excess = self
                            .raw_decoded_frames
                            .saturating_sub(eos_g)
                            .min(valid_frames as u64) as usize;
                        valid_frames = valid_frames.saturating_sub(excess);
                        self.gapless.end_trim_frames = excess as u64;
                        self.pcm_buf.truncate(valid_frames.saturating_mul(ch));
                        self.raw_decoded_frames = prev_raw.saturating_add(valid_frames as u64);
                    }
                    let total = eos_g.saturating_sub(self.head.pre_skip as u64);
                    self.total_frames = Some(total);
                    self.info.total_frames = Some(total);
                    self.gapless.valid_pcm_frames = Some(total);
                }
            }

            if valid_frames == 0 {
                self.pcm_buf.clear();
                continue;
            }
            if self.pending_skip_raw > 0 {
                let skip = (valid_frames as u64).min(self.pending_skip_raw) as usize;
                self.pcm_cursor = skip;
                self.pending_skip_raw = self.pending_skip_raw.saturating_sub(skip as u64);
                if self.pcm_cursor >= valid_frames {
                    continue;
                }
            }
            return Ok(true);
        }
    }

    pub(crate) fn decode_frames_f32(
        &mut self,
        src: &mut dyn OpusPacketSource,
        out: &mut [f32],
    ) -> CodecResult<usize> {
        let ch = self.head.channels as usize;
        if ch == 0 || out.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out.len() / ch;
        let mut written = 0usize;
        while written < max_frames {
            if self.available_pcm_frames() == 0 && !self.fill_next_packet(src)? {
                break;
            }
            let take = self
                .available_pcm_frames()
                .min(max_frames.saturating_sub(written));
            let s0 = self.pcm_cursor.saturating_mul(ch);
            let d0 = written.saturating_mul(ch);
            let count = take.saturating_mul(ch);
            if let (Some(s), Some(d)) = (
                self.pcm_buf.get(s0..s0.saturating_add(count)),
                out.get_mut(d0..d0.saturating_add(count)),
            ) {
                d.copy_from_slice(s);
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.pcm_cursor = self.pcm_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    pub(crate) fn decode_frames_i16(
        &mut self,
        src: &mut dyn OpusPacketSource,
        out: &mut [i16],
    ) -> CodecResult<usize> {
        self.decode_converted(src, out, f32_to_i16)
    }

    pub(crate) fn decode_frames_i32(
        &mut self,
        src: &mut dyn OpusPacketSource,
        out: &mut [i32],
    ) -> CodecResult<usize> {
        self.decode_converted(src, out, f32_to_i32)
    }

    pub(crate) fn decode_frames_f64(
        &mut self,
        src: &mut dyn OpusPacketSource,
        out: &mut [f64],
    ) -> CodecResult<usize> {
        self.decode_converted(src, out, |v| v as f64)
    }

    fn decode_converted<T>(
        &mut self,
        src: &mut dyn OpusPacketSource,
        out: &mut [T],
        conv: fn(f32) -> T,
    ) -> CodecResult<usize> {
        let ch = self.head.channels as usize;
        if ch == 0 || out.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out.len() / ch;
        let mut written = 0usize;
        while written < max_frames {
            if self.available_pcm_frames() == 0 && !self.fill_next_packet(src)? {
                break;
            }
            let take = self
                .available_pcm_frames()
                .min(max_frames.saturating_sub(written));
            let s0 = self.pcm_cursor.saturating_mul(ch);
            let d0 = written.saturating_mul(ch);
            let count = take.saturating_mul(ch);
            if let (Some(s), Some(d)) = (
                self.pcm_buf.get(s0..s0.saturating_add(count)),
                out.get_mut(d0..d0.saturating_add(count)),
            ) {
                for (dst, &val) in d.iter_mut().zip(s.iter()) {
                    *dst = conv(val);
                }
            }
            self.pcm_cursor = self.pcm_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    /// RFC 7845 §4.6: 80 ms（3,840 サンプル）プリロール収束付きサンプルフレーム精度シーク。
    pub(crate) fn seek_to_frame(
        &mut self,
        src: &mut dyn OpusSeekableSource,
        target_frame: u64,
    ) -> CodecResult<u64> {
        let clamped = self
            .total_frames
            .map_or(target_frame, |t| target_frame.min(t));
        if let Some(total) = self.total_frames
            && clamped >= total
        {
            self.pcm_buf.clear();
            self.pcm_cursor = 0;
            self.eof_reached = true;
            self.pos_frames = total;
            return Ok(total);
        }

        let target_raw = (self.head.pre_skip as u64)
            .checked_add(clamped)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::SeekOutOfRange))?;
        let seek_res = src.seek_to_granule(target_raw, OPUS_PREROLL_SAMPLES_48K)?;

        self.decoder.reset();
        self.pcm_buf.clear();
        self.pcm_cursor = 0;
        self.eof_reached = false;
        self.first_audio_page_checked = true;
        self.raw_decoded_frames = seek_res.base_granule;

        if seek_res.base_granule > target_raw {
            // 安全フォールバック：先頭からプリロール復号
            let _ = src.seek_to_granule(0, 0)?;
            self.raw_decoded_frames = 0;
        }

        // 目標位置まで内部復号・破棄してフィルタ状態を完全収束させる
        let skip_frames = target_raw.saturating_sub(self.raw_decoded_frames);
        self.pending_skip_raw = skip_frames;
        let _ = self.fill_next_packet(src)?;
        self.pos_frames = clamped;
        Ok(clamped)
    }
}
