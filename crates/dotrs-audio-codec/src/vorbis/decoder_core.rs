//! Vorbis I 非ジェネリック復号コア（`VorbisDecoder<R>` 単相化膨張防止用内部モジュール）です。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecRead, CodecSeek};
use crate::ogg::{OggDemuxOptions, OggDemuxer, OggPacket, OggSeekResult};
use crate::pcm::{f32_to_i16, f32_to_i32};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};
use crate::vorbis::bitreader::{VorbisBitReader, vorbis_ilog};
use crate::vorbis::comment::VorbisComment;
use crate::vorbis::header::{VorbisIdentHeader, VorbisSetup};
use crate::vorbis::imdct::{VorbisImdct, VorbisOverlapState, VorbisWindow};
use crate::vorbis::mapping::VorbisDecodeScratch;

/// `VorbisDecoder` の動作オプションです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VorbisDecodeOptions {
    pub(crate) quota: CodecQuota,
    pub(crate) allow_chained_streams: bool,
    pub(crate) resync_corrupt_pages: bool,
}

impl Default for VorbisDecodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl VorbisDecodeOptions {
    /// 既定オプション（既定クォータ・連鎖ストリーム許可）を構築します。
    pub const fn new() -> Self {
        Self {
            quota: CodecQuota::new(),
            allow_chained_streams: true,
            resync_corrupt_pages: false,
        }
    }

    /// コーデッククォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// 連鎖論理ストリーム（Chained Ogg Vorbis）の継続復号を設定します。
    pub const fn with_allow_chained_streams(mut self, allow: bool) -> Self {
        self.allow_chained_streams = allow;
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

    /// 連鎖ストリーム継続が有効かを返します。
    pub const fn allow_chained_streams(&self) -> bool {
        self.allow_chained_streams
    }

    /// 再同期が有効かを返します。
    pub const fn resync_corrupt_pages(&self) -> bool {
        self.resync_corrupt_pages
    }

    pub(crate) fn to_ogg_options(self) -> OggDemuxOptions {
        OggDemuxOptions::new()
            .with_allow_chained_streams(self.allow_chained_streams)
            .with_resync_corrupt_pages(self.resync_corrupt_pages)
            .with_quota(self.quota)
    }
}

pub(crate) trait PacketSource {
    fn next_packet(&mut self) -> CodecResult<Option<OggPacket>>;
}

pub(crate) trait SeekablePacketSource: PacketSource {
    fn seek_to_granule(&mut self, target: u64, preroll: u64) -> CodecResult<OggSeekResult>;
    fn total_granules(&mut self) -> CodecResult<Option<u64>>;
    fn has_stream_len(&mut self) -> CodecResult<bool>;
    fn mark_audio_start_after_headers(&mut self);
}

impl<R: CodecRead> PacketSource for OggDemuxer<R> {
    fn next_packet(&mut self) -> CodecResult<Option<OggPacket>> {
        OggDemuxer::next_packet(self)
    }
}

impl<R: CodecRead + CodecSeek> SeekablePacketSource for OggDemuxer<R> {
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

fn read_mode_blocksize(
    packet_data: &[u8],
    ident: &VorbisIdentHeader,
    setup: &VorbisSetup,
) -> Option<u16> {
    let mut br = VorbisBitReader::new(packet_data);
    if br.read_bit()? != 0 {
        return None;
    }
    let mode_bits = vorbis_ilog((setup.modes.len() as i64).saturating_sub(1));
    let mode_idx = br.read_bits(mode_bits)? as usize;
    let mode = setup.modes.get(mode_idx)?;
    if mode.blockflag {
        let _prev_flag = br.read_bit()?;
        let _next_flag = br.read_bit()?;
        Some(ident.blocksize_1)
    } else {
        Some(ident.blocksize_0)
    }
}

fn build_stream_info(ident: &VorbisIdentHeader, total_frames: Option<u64>) -> AudioStreamInfo {
    let ch = ident.channels as u16;
    AudioStreamInfo {
        container: ContainerFormat::Ogg,
        encoding: WaveSampleEncoding::Vorbis,
        sample_rate: ident.sample_rate,
        channels: ch,
        bits_per_sample: 32,
        valid_bits_per_sample: 32,
        channel_mask: AudioStreamInfo::default_channel_mask(ch),
        block_align: 0,
        samples_per_block: ident.blocksize_1 as u32,
        total_frames,
        data_byte_len: 0,
        is_extensible: false,
    }
}

fn parse_three_headers(
    src: &mut dyn PacketSource,
    first_bos: Option<OggPacket>,
    quota: &CodecQuota,
) -> CodecResult<(VorbisIdentHeader, VorbisComment, VorbisSetup)> {
    let pkt1 = match first_bos {
        Some(p) => p,
        None => src.next_packet()?.ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::UnexpectedEof,
                "Vorbis Identification パケットが存在しません",
            )
        })?,
    };
    let ident = VorbisIdentHeader::parse_packet(&pkt1.data, quota)?;
    let pkt2 = src.next_packet()?.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::UnexpectedEof,
            "Vorbis Comment パケットが存在しません",
        )
    })?;
    let comments = VorbisComment::parse_packet(&pkt2.data, quota)?;
    let pkt3 = src.next_packet()?.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::UnexpectedEof,
            "Vorbis Setup パケットが存在しません",
        )
    })?;
    let setup = VorbisSetup::parse_packet(&pkt3.data, &ident, quota)?;
    Ok((ident, comments, setup))
}

pub(crate) struct VorbisDecoderCore {
    pub(crate) info: AudioStreamInfo,
    pub(crate) ident: VorbisIdentHeader,
    pub(crate) comments: VorbisComment,
    setup: VorbisSetup,
    options: VorbisDecodeOptions,
    imdct_0: VorbisImdct,
    imdct_1: VorbisImdct,
    window: VorbisWindow,
    overlap: VorbisOverlapState,
    scratch: VorbisDecodeScratch,
    work_re: Vec<f32>,
    work_im: Vec<f32>,
    work_c: Vec<f32>,
    imdct_out: Vec<Vec<f32>>,

    initial_trim_frames: u64,
    pub(crate) total_frames: Option<u64>,
    pub(crate) pos_frames: u64,
    link_raw_produced: u64,
    pending_skip_frames: u64,
    current_link_eos: bool,
    pub(crate) eof_reached: bool,

    pcm_buf: Vec<f32>,
    pcm_cursor: usize,
}

impl VorbisDecoderCore {
    fn from_headers(
        ident: VorbisIdentHeader,
        comments: VorbisComment,
        setup: VorbisSetup,
        options: VorbisDecodeOptions,
    ) -> CodecResult<Self> {
        let ch = ident.channels as usize;
        let max_n = ident.blocksize_1 as usize;
        let max_half = max_n / 2;
        let max_m = max_n / 4;
        let imdct_0 = VorbisImdct::create(ident.blocksize_0 as usize)?;
        let imdct_1 = VorbisImdct::create(ident.blocksize_1 as usize)?;
        Ok(Self {
            info: build_stream_info(&ident, None),
            ident,
            comments,
            setup,
            options,
            imdct_0,
            imdct_1,
            window: VorbisWindow::new(ident.blocksize_0, ident.blocksize_1),
            overlap: VorbisOverlapState::new(ch, ident.blocksize_1),
            scratch: VorbisDecodeScratch::new(ch, max_half),
            work_re: vec![0.0f32; max_m],
            work_im: vec![0.0f32; max_m],
            work_c: vec![0.0f32; max_half],
            imdct_out: vec![vec![0.0f32; max_n]; ch],
            initial_trim_frames: 0,
            total_frames: None,
            pos_frames: 0,
            link_raw_produced: 0,
            pending_skip_frames: 0,
            current_link_eos: false,
            eof_reached: false,
            pcm_buf: Vec::with_capacity(max_n.saturating_mul(ch)),
            pcm_cursor: 0,
        })
    }

    pub(crate) fn open_streaming(
        src: &mut dyn PacketSource,
        options: &VorbisDecodeOptions,
    ) -> CodecResult<Self> {
        let (ident, comments, setup) = parse_three_headers(src, None, &options.quota)?;
        Self::from_headers(ident, comments, setup, *options)
    }

    pub(crate) fn open_seekable(
        src: &mut dyn SeekablePacketSource,
        options: &VorbisDecodeOptions,
    ) -> CodecResult<Self> {
        let (ident, comments, setup) = parse_three_headers(src, None, &options.quota)?;
        src.mark_audio_start_after_headers();
        let mut core = Self::from_headers(ident, comments, setup, *options)?;
        if src.has_stream_len()? {
            let mut prev_bs: Option<u16> = None;
            let mut produced_raw = 0u64;
            for _ in 0..64 {
                let Some(pkt) = src.next_packet()? else {
                    break;
                };
                if let Some(bs) = read_mode_blocksize(&pkt.data, &core.ident, &core.setup) {
                    if let Some(p) = prev_bs {
                        produced_raw =
                            produced_raw.saturating_add(((p as u64).saturating_add(bs as u64)) / 4);
                    }
                    prev_bs = Some(bs);
                    if produced_raw > 0 && pkt.granule_position >= 0 {
                        let g = pkt.granule_position as u64;
                        if !pkt.is_eos && g < produced_raw {
                            core.initial_trim_frames = produced_raw.saturating_sub(g);
                        }
                        break;
                    }
                }
                if pkt.is_eos {
                    break;
                }
            }
            if let Some(end_g) = src.total_granules()? {
                core.total_frames = Some(end_g);
                core.info.total_frames = Some(end_g);
            }
            let _ = src.seek_to_granule(0, 0)?;
            core.pending_skip_frames = core.initial_trim_frames;
        }
        Ok(core)
    }

    fn apply_chained_bos(
        &mut self,
        src: &mut dyn PacketSource,
        bos_pkt: OggPacket,
    ) -> CodecResult<()> {
        let (next_ident, next_comments, next_setup) =
            parse_three_headers(src, Some(bos_pkt), &self.options.quota)?;
        if next_ident.sample_rate != self.ident.sample_rate
            || next_ident.channels != self.ident.channels
        {
            return Err(CodecError::new(
                CodecErrorKind::UnsupportedEncoding,
                "連鎖 Ogg Vorbis ストリームのサンプルレートまたはチャネル数が一致しません",
            ));
        }
        let ch = next_ident.channels as usize;
        let max_n = next_ident.blocksize_1 as usize;
        let max_half = max_n / 2;
        let max_m = max_n / 4;
        self.imdct_0 = VorbisImdct::create(next_ident.blocksize_0 as usize)?;
        self.imdct_1 = VorbisImdct::create(next_ident.blocksize_1 as usize)?;
        self.window = VorbisWindow::new(next_ident.blocksize_0, next_ident.blocksize_1);
        self.overlap = VorbisOverlapState::new(ch, next_ident.blocksize_1);
        self.scratch = VorbisDecodeScratch::new(ch, max_half);
        self.work_re.resize(max_m, 0.0f32);
        self.work_im.resize(max_m, 0.0f32);
        self.work_c.resize(max_half, 0.0f32);
        self.imdct_out = vec![vec![0.0f32; max_n]; ch];
        self.ident = next_ident;
        self.comments = next_comments;
        self.setup = next_setup;
        self.info.samples_per_block = next_ident.blocksize_1 as u32;
        self.link_raw_produced = 0;
        self.pending_skip_frames = 0;
        self.current_link_eos = false;
        Ok(())
    }

    fn decode_audio_packet_to_buf(
        &mut self,
        packet_data: &[u8],
        out_buf: &mut Vec<f32>,
    ) -> CodecResult<usize> {
        let mut br = VorbisBitReader::new(packet_data);
        let Some(pkt_type) = br.read_bit() else {
            return Ok(0);
        };
        if pkt_type != 0 {
            return Ok(0);
        }
        let mode_bits = vorbis_ilog((self.setup.modes.len() as i64).saturating_sub(1));
        let mode_idx = br
            .read_bits(mode_bits)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?
            as usize;
        let mode = self
            .setup
            .modes
            .get(mode_idx)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        let is_long = mode.blockflag;
        if is_long {
            let _prev_win = br
                .read_bit()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            let _next_win = br
                .read_bit()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        }

        let blocksize = if is_long {
            self.ident.blocksize_1
        } else {
            self.ident.blocksize_0
        };
        let n = blocksize as usize;
        let half_n = n / 2;
        let ch = self.ident.channels as usize;
        let mapping = self
            .setup
            .mappings
            .get(mode.mapping as usize)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;

        mapping.decode_spectrum(
            &mut br,
            &self.setup.codebooks,
            &self.setup.floors,
            &self.setup.residues,
            ch,
            half_n,
            is_long,
            &mut self.scratch,
        )?;

        let imdct = if is_long {
            &self.imdct_1
        } else {
            &self.imdct_0
        };
        for c in 0..ch {
            let spec = self
                .scratch
                .residue_bufs
                .get(c)
                .and_then(|v| v.get(..half_n))
                .unwrap_or(&[]);
            if let Some(dst_y) = self.imdct_out.get_mut(c).and_then(|v| v.get_mut(..n)) {
                imdct.transform(
                    spec,
                    &mut self.work_re,
                    &mut self.work_im,
                    &mut self.work_c,
                    dst_y,
                );
            }
        }

        Ok(self
            .overlap
            .overlap_add(&self.window, blocksize, &self.imdct_out, out_buf))
    }

    pub(crate) fn available_pcm_frames(&self) -> usize {
        let ch = self.ident.channels as usize;
        if ch == 0 {
            0
        } else {
            (self.pcm_buf.len() / ch).saturating_sub(self.pcm_cursor)
        }
    }

    fn fill_next_packet(&mut self, src: &mut dyn PacketSource) -> CodecResult<bool> {
        let ch = self.ident.channels as usize;
        loop {
            if self.eof_reached {
                return Ok(false);
            }
            let Some(pkt) = src.next_packet()? else {
                self.eof_reached = true;
                return Ok(false);
            };
            if self.current_link_eos {
                if self.options.allow_chained_streams && pkt.is_bos {
                    self.apply_chained_bos(src, pkt)?;
                    continue;
                }
                self.eof_reached = true;
                return Ok(false);
            }

            let mut pcm_tmp = core::mem::take(&mut self.pcm_buf);
            pcm_tmp.clear();
            self.pcm_cursor = 0;
            let res = self.decode_audio_packet_to_buf(&pkt.data, &mut pcm_tmp);
            self.pcm_buf = pcm_tmp;
            let produced = res?;
            self.link_raw_produced = self.link_raw_produced.saturating_add(produced as u64);

            let mut valid_frames = produced;
            if pkt.is_eos {
                if pkt.granule_position >= 0 {
                    let eos_raw =
                        (pkt.granule_position as u64).saturating_add(self.initial_trim_frames);
                    if self.link_raw_produced > eos_raw {
                        let excess = (self.link_raw_produced.saturating_sub(eos_raw))
                            .min(valid_frames as u64) as usize;
                        valid_frames = valid_frames.saturating_sub(excess);
                        self.pcm_buf.truncate(valid_frames.saturating_mul(ch));
                        self.link_raw_produced = eos_raw;
                    }
                }
                self.current_link_eos = true;
                if !self.options.allow_chained_streams {
                    self.eof_reached = true;
                }
            }

            if valid_frames == 0 {
                continue;
            }
            if self.pending_skip_frames > 0 {
                let skip = (valid_frames as u64).min(self.pending_skip_frames) as usize;
                self.pcm_cursor = self.pcm_cursor.saturating_add(skip);
                self.pending_skip_frames = self.pending_skip_frames.saturating_sub(skip as u64);
                if self.pcm_cursor >= valid_frames {
                    continue;
                }
            }
            return Ok(true);
        }
    }

    pub(crate) fn decode_frames_f32(
        &mut self,
        src: &mut dyn PacketSource,
        out_interleaved: &mut [f32],
    ) -> CodecResult<usize> {
        let ch = self.ident.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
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
                out_interleaved.get_mut(d0..d0.saturating_add(count)),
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
        src: &mut dyn PacketSource,
        out: &mut [i16],
    ) -> CodecResult<usize> {
        self.decode_converted(src, out, f32_to_i16)
    }

    pub(crate) fn decode_frames_i32(
        &mut self,
        src: &mut dyn PacketSource,
        out: &mut [i32],
    ) -> CodecResult<usize> {
        self.decode_converted(src, out, f32_to_i32)
    }

    pub(crate) fn decode_frames_f64(
        &mut self,
        src: &mut dyn PacketSource,
        out: &mut [f64],
    ) -> CodecResult<usize> {
        self.decode_converted(src, out, |v| v as f64)
    }

    fn decode_converted<T>(
        &mut self,
        src: &mut dyn PacketSource,
        out: &mut [T],
        conv: fn(f32) -> T,
    ) -> CodecResult<usize> {
        let ch = self.ident.channels as usize;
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

    fn seek_from_audio_start(
        &mut self,
        src: &mut dyn SeekablePacketSource,
        target_granule: u64,
        clamped: u64,
    ) -> CodecResult<u64> {
        let _ = src.seek_to_granule(0, 0)?;
        self.overlap.reset();
        self.pcm_buf.clear();
        self.pcm_cursor = 0;
        self.link_raw_produced = 0;
        self.pending_skip_frames = 0;
        self.current_link_eos = false;
        self.eof_reached = false;
        if target_granule == 0 {
            self.pos_frames = 0;
            return Ok(0);
        }
        let ch = (self.ident.channels as usize).max(1);
        while self.link_raw_produced <= target_granule {
            if !self.fill_next_packet(src)? {
                break;
            }
            let avail = self.available_pcm_frames() as u64;
            let buf_start_g = self.link_raw_produced.saturating_sub(avail);
            if target_granule >= buf_start_g && target_granule < self.link_raw_produced {
                self.pcm_cursor = self
                    .pcm_cursor
                    .saturating_add(target_granule.saturating_sub(buf_start_g) as usize);
                self.pos_frames = clamped;
                return Ok(clamped);
            }
            self.pcm_cursor = self.pcm_buf.len() / ch;
        }
        self.pos_frames = self
            .link_raw_produced
            .saturating_sub(self.initial_trim_frames);
        Ok(self.pos_frames)
    }

    pub(crate) fn seek_to_frame(
        &mut self,
        src: &mut dyn SeekablePacketSource,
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
            self.current_link_eos = true;
            self.pos_frames = total;
            return Ok(total);
        }
        let target_granule = clamped;
        let target_raw = clamped.saturating_add(self.initial_trim_frames);
        if clamped == 0 {
            return self.seek_from_audio_start(src, target_raw, 0);
        }
        let preroll = (self.ident.blocksize_1 as u64).saturating_mul(4);
        let seek_res = src.seek_to_granule(target_granule, preroll)?;
        if seek_res.base_granule == 0 {
            return self.seek_from_audio_start(src, target_raw, clamped);
        }
        self.overlap.reset();
        self.pcm_buf.clear();
        self.pcm_cursor = 0;
        self.current_link_eos = false;
        self.eof_reached = false;
        self.pending_skip_frames = 0;

        let ch = (self.ident.channels as usize).max(1);
        let mut anchor_buf: Vec<f32> = Vec::new();
        let mut anchor_granule: Option<u64> = None;
        let mut anchor_eos = false;
        loop {
            let Some(pkt) = src.next_packet()? else {
                break;
            };
            let _ = self.decode_audio_packet_to_buf(&pkt.data, &mut anchor_buf)?;
            if pkt.granule_position >= 0 {
                anchor_granule = Some(pkt.granule_position as u64);
                anchor_eos = pkt.is_eos;
                break;
            }
            if pkt.is_eos {
                anchor_eos = true;
                break;
            }
        }
        let Some(g_anchor) = anchor_granule else {
            return self.seek_from_audio_start(src, target_raw, clamped);
        };
        if anchor_eos {
            return self.seek_from_audio_start(src, target_raw, clamped);
        }
        let g_anchor_raw = g_anchor.saturating_add(self.initial_trim_frames);
        let g_start_raw = g_anchor_raw.saturating_sub((anchor_buf.len() / ch) as u64);
        if g_start_raw > target_raw {
            return self.seek_from_audio_start(src, target_raw, clamped);
        }
        self.link_raw_produced = g_anchor_raw;
        self.current_link_eos = false;
        if target_raw < g_anchor_raw {
            self.pcm_buf = anchor_buf;
            self.pcm_cursor = target_raw.saturating_sub(g_start_raw) as usize;
            self.pos_frames = clamped;
            return Ok(clamped);
        }
        while self.link_raw_produced <= target_raw {
            if !self.fill_next_packet(src)? {
                break;
            }
            let avail = self.available_pcm_frames() as u64;
            let buf_start_raw = self.link_raw_produced.saturating_sub(avail);
            if target_raw >= buf_start_raw && target_raw < self.link_raw_produced {
                self.pcm_cursor = self
                    .pcm_cursor
                    .saturating_add(target_raw.saturating_sub(buf_start_raw) as usize);
                self.pos_frames = clamped;
                return Ok(clamped);
            }
            self.pcm_cursor = self.pcm_buf.len() / ch;
        }
        self.pos_frames = self
            .link_raw_produced
            .saturating_sub(self.initial_trim_frames);
        Ok(self.pos_frames)
    }
}
