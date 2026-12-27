//! 非ジェネリック MP3 復号コア・ギャップレス切り出し・0 ULP シークです。

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecRead, CodecReadSeek, SliceReader};
use crate::mp3::bitreader::Mp3BitReservoir;
use crate::mp3::decoder_sync::{
    build_stream_info, find_first_sync_seekable, index_mp3_frames, read_exact_at,
    read_indexed_frame,
};
use crate::mp3::frame_decode::decode_mp3_frame_into_pcm;
use crate::mp3::header::{
    MP3_HEADER_BYTES, Mp3FrameHeader, find_first_sync_in_slice, is_trailing_tag_prefix,
    read_header_array,
};
use crate::mp3::side_info::ScaleFactors;
use crate::mp3::synth::Mp3ChannelSynthState;
use crate::mp3::synth_tables::Mp3SynthTables;
use crate::mp3::tables::sample_rate_table_index;
use crate::mp3::tags::{
    ItunSmpbInfo, Mp3GaplessInfo, find_trailing_tag_end, parse_vbr_header_frame, skip_leading_id3v2,
};
use crate::pcm::{f32_to_i16, f32_to_i32, sanitize_f32};
use crate::quota::CodecQuota;
use crate::types::AudioStreamInfo;

const MAX_MP3_FRAME_BYTES: usize = 2_048;
const RESERVOIR_WARMUP_BYTES: usize = 512;

/// MP3 デコーダの設定オプションです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mp3DecodeOptions {
    gapless_trim: bool,
    quota: CodecQuota,
}

impl Default for Mp3DecodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl Mp3DecodeOptions {
    /// 既定設定（ギャップレストリム有効・既定クォータ）を構築します。
    pub const fn new() -> Self {
        Self {
            gapless_trim: true,
            quota: CodecQuota::new(),
        }
    }

    /// ギャップレス遅延／パディング自動トリムの有効・無効を設定します（既定 `true`）。
    pub const fn with_gapless_trim(mut self, gapless_trim: bool) -> Self {
        self.gapless_trim = gapless_trim;
        self
    }

    /// コーデックリソース上限クォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// ギャップレス自動トリム設定を返します。
    pub const fn gapless_trim(&self) -> bool {
        self.gapless_trim
    }

    /// 設定されているクォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}

/// シーク索引に保持する 1 音声フレーム分の軽量メタデータです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mp3FrameIndexEntry {
    pub offset: u64,
    pub frame_bytes: u16,
    pub main_data_bytes: u16,
}

fn merge_itun_and_compute_trim(gapless: &mut Mp3GaplessInfo, itun_smpb: Option<ItunSmpbInfo>) {
    if let Some(itun) = itun_smpb
        && (!gapless.has_gapless_tag
            || (gapless.encoder_delay == 0 && gapless.encoder_padding == 0))
    {
        gapless.has_gapless_tag = true;
        gapless.encoder_delay = itun.encoder_delay;
        gapless.encoder_padding = itun.encoder_padding;
        gapless.valid_pcm_frames = itun.valid_pcm_frames;
    }
    gapless.compute_trim();
}

/// 非ジェネリック MP3 Layer III 復号コアです。
pub struct Mp3DecoderCore {
    pub info: AudioStreamInfo,
    pub header: Mp3FrameHeader,
    pub gapless_info: Mp3GaplessInfo,
    pub options: Mp3DecodeOptions,
    pub total_frames: Option<u64>,
    pub pos_frames: u64,
    pub eof_reached: bool,

    sr_idx: usize,
    seekable: bool,
    frame_index: Vec<Mp3FrameIndexEntry>,
    next_frame_idx: usize,
    raw_frames_decoded: u64,

    stream_buf: Vec<u8>,
    stream_pos: usize,
    stream_eof: bool,

    tables: Box<Mp3SynthTables>,
    reservoir: Box<Mp3BitReservoir>,
    synth: [Box<Mp3ChannelSynthState>; 2],
    scfsi_sf: [ScaleFactors; 2],
    scratch_sb: Box<[[f32; 32]; 18]>,
    frame_scratch: Box<[u8; MAX_MP3_FRAME_BYTES]>,

    pcm_buf: Box<[f32; 2_304]>,
    pcm_len_frames: usize,
    pcm_cursor_frame: usize,
}

impl Mp3DecoderCore {
    fn create_base(
        header: Mp3FrameHeader,
        options: Mp3DecodeOptions,
        gapless_info: Mp3GaplessInfo,
        seekable: bool,
        frame_index: Vec<Mp3FrameIndexEntry>,
        total_frames: Option<u64>,
        data_len: u64,
    ) -> CodecResult<Self> {
        options.quota().validate_sample_rate(header.sample_rate)?;
        options.quota().validate_channels(header.channels())?;
        let sr_idx =
            sample_rate_table_index(header.version, header.sample_rate).ok_or_else(|| {
                CodecError::new(
                    CodecErrorKind::InvalidSampleRate,
                    "未対応の MP3 サンプルレートです",
                )
            })?;
        Ok(Self {
            info: build_stream_info(&header, total_frames, data_len),
            header,
            gapless_info,
            options,
            total_frames,
            pos_frames: 0,
            eof_reached: total_frames == Some(0),
            sr_idx,
            seekable,
            frame_index,
            next_frame_idx: 0,
            raw_frames_decoded: 0,
            stream_buf: Vec::new(),
            stream_pos: 0,
            stream_eof: false,
            tables: Mp3SynthTables::build(),
            reservoir: Box::new(Mp3BitReservoir::new()),
            synth: [
                Box::new(Mp3ChannelSynthState::new()),
                Box::new(Mp3ChannelSynthState::new()),
            ],
            scfsi_sf: [ScaleFactors::zeroed(), ScaleFactors::zeroed()],
            scratch_sb: Box::new([[0.0f32; 32]; 18]),
            frame_scratch: Box::new([0u8; MAX_MP3_FRAME_BYTES]),
            pcm_buf: Box::new([0.0f32; 2_304]),
            pcm_len_frames: 0,
            pcm_cursor_frame: 0,
        })
    }

    /// シーク可能なストリームからフレーム索引とギャップレス情報を構築して開きます。
    pub fn open_seekable(
        reader: &mut dyn CodecReadSeek,
        options: &Mp3DecodeOptions,
    ) -> CodecResult<Self> {
        let quota = options.quota();
        let stream_len = reader
            .stream_len()?
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::SeekUnsupported))?;
        quota.validate_stream_bytes(stream_len)?;
        if stream_len == 0 {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }

        let id3 = skip_leading_id3v2(reader, stream_len, &quota)?;
        let audio_end = find_trailing_tag_end(reader, id3.audio_start_offset, stream_len)?;
        let (first_pos, first_hdr) =
            find_first_sync_seekable(reader, id3.audio_start_offset, audio_end, &quota)?;

        let mut gapless = Mp3GaplessInfo::empty();
        let mut first_buf = [0u8; MAX_MP3_FRAME_BYTES];
        let mut scan_pos = first_pos;
        if let Some(dst) = first_buf.get_mut(..first_hdr.frame_bytes)
            && read_exact_at(reader, first_pos, dst)? == first_hdr.frame_bytes
            && let Some(vbr) = parse_vbr_header_frame(&first_hdr, dst)
        {
            gapless.vbr_header = vbr.kind;
            gapless.vbr_frames = vbr.vbr_frames;
            gapless.vbr_bytes = vbr.vbr_bytes;
            if vbr.has_lame_tag {
                gapless.has_gapless_tag = true;
                gapless.encoder_delay = vbr.encoder_delay;
                gapless.encoder_padding = vbr.encoder_padding;
            }
            scan_pos = first_pos.saturating_add(first_hdr.frame_bytes as u64);
        }
        merge_itun_and_compute_trim(&mut gapless, id3.itun_smpb);

        let (audio_header, index, raw_pcm_frames) =
            index_mp3_frames(reader, scan_pos, audio_end, first_hdr, &quota)?;

        if gapless.has_gapless_tag && gapless.valid_pcm_frames.is_none() {
            let trimmed = gapless.effective_total_frames(raw_pcm_frames, true);
            gapless.valid_pcm_frames = Some(trimmed);
        }
        let total_frames = gapless.effective_total_frames(raw_pcm_frames, options.gapless_trim());
        let data_len = audio_end.saturating_sub(scan_pos);
        Self::create_base(
            audio_header,
            *options,
            gapless,
            true,
            index,
            Some(total_frames),
            data_len,
        )
    }

    /// シーク非対応の順次読み取りストリームからデコーダを開きます。
    pub fn open_streaming(
        reader: &mut dyn CodecRead,
        options: &Mp3DecodeOptions,
    ) -> CodecResult<Self> {
        let quota = options.quota();
        let mut init_buf = Vec::new();
        let mut temp = [0u8; 4_096];
        let target_initial = 65_536usize.min(quota.max_metadata_bytes().saturating_add(8_192));
        let mut stream_eof = false;

        while init_buf.len() < target_initial {
            let want = temp
                .len()
                .min(target_initial.saturating_sub(init_buf.len()));
            let Some(dst) = temp.get_mut(..want) else {
                break;
            };
            let n = reader.read_up_to(dst)?;
            if n == 0 {
                stream_eof = true;
                break;
            }
            if let Some(got) = dst.get(..n) {
                init_buf.extend_from_slice(got);
            }
        }

        let mut slice_reader = SliceReader::new(&init_buf);
        let id3 = skip_leading_id3v2(&mut slice_reader, init_buf.len() as u64, &quota)?;
        let (first_pos, first_hdr) = find_first_sync_in_slice(
            &init_buf,
            id3.audio_start_offset as usize,
            init_buf.len(),
            quota.max_metadata_bytes(),
        )?;

        let mut gapless = Mp3GaplessInfo::empty();
        let mut stream_pos = first_pos;
        if let Some(first_frame) =
            init_buf.get(first_pos..first_pos.saturating_add(first_hdr.frame_bytes))
            && let Some(vbr) = parse_vbr_header_frame(&first_hdr, first_frame)
        {
            gapless.vbr_header = vbr.kind;
            gapless.vbr_frames = vbr.vbr_frames;
            gapless.vbr_bytes = vbr.vbr_bytes;
            if vbr.has_lame_tag {
                gapless.has_gapless_tag = true;
                gapless.encoder_delay = vbr.encoder_delay;
                gapless.encoder_padding = vbr.encoder_padding;
            }
            stream_pos = first_pos.saturating_add(first_hdr.frame_bytes);
        }
        merge_itun_and_compute_trim(&mut gapless, id3.itun_smpb);

        let total_frames = gapless.vbr_frames.map(|f| {
            let raw = u64::from(f).saturating_mul(u64::from(first_hdr.samples_per_frame()));
            gapless.effective_total_frames(raw, options.gapless_trim())
        });

        let mut core = Self::create_base(
            first_hdr,
            *options,
            gapless,
            false,
            Vec::new(),
            total_frames,
            0,
        )?;
        core.stream_buf = init_buf;
        core.stream_pos = stream_pos;
        core.stream_eof = stream_eof;
        Ok(core)
    }

    /// 内部バッファ内に残っている未消費 PCM フレーム数を返します。
    pub const fn available_pcm_frames(&self) -> usize {
        self.pcm_len_frames.saturating_sub(self.pcm_cursor_frame)
    }

    /// シーク可能なストリーム上の音声フレーム数を返します。
    pub fn indexed_frame_count(&self) -> usize {
        self.frame_index.len()
    }

    fn reset_dsp_state(&mut self) {
        self.reservoir.clear();
        for st in &mut self.synth {
            st.reset();
        }
        for sf in &mut self.scfsi_sf {
            sf.clear_all();
        }
        self.pcm_len_frames = 0;
        self.pcm_cursor_frame = 0;
    }

    fn decode_current_scratch(
        &mut self,
        header: &Mp3FrameHeader,
        frame_len: usize,
    ) -> CodecResult<()> {
        let Some(frame_bytes) = self.frame_scratch.get(..frame_len) else {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
        };
        decode_mp3_frame_into_pcm(
            header,
            self.sr_idx,
            frame_bytes,
            &self.tables,
            &mut self.reservoir,
            &mut self.synth,
            &mut self.scfsi_sf,
            &mut self.scratch_sb,
            &mut self.pcm_buf,
        )
    }

    fn apply_gapless_window_to_buf(&mut self, raw_start: u64, spf: usize) {
        let channels = self.header.channels() as usize;
        let lead_in = if self.options.gapless_trim() && self.gapless_info.has_gapless_tag {
            u64::from(self.gapless_info.lead_in_trim_frames)
        } else {
            0u64
        };
        let logical_end = self
            .total_frames
            .map(|t| lead_in.saturating_add(t))
            .unwrap_or(u64::MAX);
        let clip_start = raw_start.max(lead_in);
        let clip_end = raw_start.saturating_add(spf as u64).min(logical_end);
        if clip_start >= clip_end {
            self.pcm_len_frames = 0;
            self.pcm_cursor_frame = 0;
            return;
        }
        let skip_head = clip_start.saturating_sub(raw_start) as usize;
        let valid_frames = clip_end.saturating_sub(clip_start) as usize;
        if skip_head > 0 {
            let src_start = skip_head.saturating_mul(channels);
            let src_end = skip_head
                .saturating_add(valid_frames)
                .saturating_mul(channels);
            self.pcm_buf.copy_within(src_start..src_end, 0);
        }
        self.pcm_len_frames = valid_frames;
        self.pcm_cursor_frame = 0;
    }

    fn load_next_frame_seekable(&mut self, reader: &mut dyn CodecReadSeek) -> CodecResult<bool> {
        let spf = self.header.samples_per_frame() as usize;
        loop {
            let Some(&entry) = self.frame_index.get(self.next_frame_idx) else {
                self.eof_reached = true;
                return Ok(false);
            };
            let (hdr, frame_len) = read_indexed_frame(reader, &entry, self.frame_scratch.as_mut())?;
            if !self.header.is_compatible_audio(&hdr) {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "MP3 ストリーム途中でフォーマットが変化しました",
                ));
            }
            let raw_start = (self.next_frame_idx as u64).saturating_mul(spf as u64);
            self.next_frame_idx = self.next_frame_idx.saturating_add(1);
            self.decode_current_scratch(&hdr, frame_len)?;
            self.raw_frames_decoded = self.raw_frames_decoded.saturating_add(spf as u64);
            self.apply_gapless_window_to_buf(raw_start, spf);
            if self.pcm_len_frames > 0 {
                return Ok(true);
            }
            if let Some(total) = self.total_frames
                && self.pos_frames >= total
            {
                self.eof_reached = true;
                return Ok(false);
            }
        }
    }

    fn refill_streaming_buf(&mut self, reader: &mut dyn CodecRead) -> CodecResult<()> {
        if self.stream_eof {
            return Ok(());
        }
        if self.stream_pos > 0 {
            let buf_len = self.stream_buf.len();
            let rem = buf_len.saturating_sub(self.stream_pos);
            self.stream_buf.copy_within(self.stream_pos..buf_len, 0);
            self.stream_buf.truncate(rem);
            self.stream_pos = 0;
        }
        let mut temp = [0u8; 4_096];
        while self.stream_buf.len() < 8_192 {
            let n = reader.read_up_to(&mut temp)?;
            if n == 0 {
                self.stream_eof = true;
                break;
            }
            if let Some(got) = temp.get(..n) {
                self.stream_buf.extend_from_slice(got);
            }
        }
        Ok(())
    }

    fn load_next_frame_streaming(&mut self, reader: &mut dyn CodecRead) -> CodecResult<bool> {
        let spf = self.header.samples_per_frame() as usize;
        loop {
            if self.stream_buf.len().saturating_sub(self.stream_pos) < MAX_MP3_FRAME_BYTES {
                self.refill_streaming_buf(reader)?;
            }
            let Some(tail) = self.stream_buf.get(self.stream_pos..) else {
                self.eof_reached = true;
                return Ok(false);
            };
            if tail.len() < MP3_HEADER_BYTES || is_trailing_tag_prefix(tail) {
                self.eof_reached = true;
                return Ok(false);
            }
            let Some(hdr_arr) = read_header_array(tail, 0) else {
                self.eof_reached = true;
                return Ok(false);
            };
            let Some(hdr) = Mp3FrameHeader::parse_layer3(&hdr_arr) else {
                self.eof_reached = true;
                return Ok(false);
            };
            if !self.header.is_compatible_audio(&hdr) {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "MP3 ストリーム途中でフォーマットが変化しました",
                ));
            }
            if tail.len() < hdr.frame_bytes {
                self.eof_reached = true;
                return Ok(false);
            }
            let frame_len = hdr.frame_bytes;
            if let (Some(src), Some(dst)) = (
                tail.get(..frame_len),
                self.frame_scratch.get_mut(..frame_len),
            ) {
                dst.copy_from_slice(src);
            }
            self.stream_pos = self.stream_pos.saturating_add(frame_len);
            let raw_start = self.raw_frames_decoded;
            self.decode_current_scratch(&hdr, frame_len)?;
            self.raw_frames_decoded = self.raw_frames_decoded.saturating_add(spf as u64);
            self.apply_gapless_window_to_buf(raw_start, spf);
            if self.pcm_len_frames > 0 {
                return Ok(true);
            }
            if let Some(total) = self.total_frames
                && self.pos_frames >= total
            {
                self.eof_reached = true;
                return Ok(false);
            }
        }
    }

    fn drain_f32(&mut self, out: &mut [f32]) -> usize {
        let ch = self.header.channels() as usize;
        let take = (out.len() / ch).min(self.available_pcm_frames());
        let sample_count = take.saturating_mul(ch);
        let src_start = self.pcm_cursor_frame.saturating_mul(ch);
        if let (Some(src), Some(dst)) = (
            self.pcm_buf
                .get(src_start..src_start.saturating_add(sample_count)),
            out.get_mut(..sample_count),
        ) {
            for (d, &s) in dst.iter_mut().zip(src.iter()) {
                *d = sanitize_f32(s);
            }
        }
        self.pcm_cursor_frame = self.pcm_cursor_frame.saturating_add(take);
        self.pos_frames = self.pos_frames.saturating_add(take as u64);
        take
    }

    /// シーク可能ストリームから `f32` フレームを復号します。
    pub fn decode_frames_f32_seekable(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out: &mut [f32],
    ) -> CodecResult<usize> {
        let ch = self.header.channels() as usize;
        if ch == 0 || !out.len().is_multiple_of(ch) {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut written = 0usize;
        while written.saturating_mul(ch) < out.len() {
            if self.available_pcm_frames() == 0
                && (self.eof_reached || !self.load_next_frame_seekable(reader)?)
            {
                break;
            }
            let Some(dst) = out.get_mut(written.saturating_mul(ch)..) else {
                break;
            };
            let n = self.drain_f32(dst);
            if n == 0 {
                break;
            }
            written = written.saturating_add(n);
        }
        Ok(written)
    }

    /// シーク非対応ストリームから `f32` フレームを復号します。
    pub fn decode_frames_f32_streaming(
        &mut self,
        reader: &mut dyn CodecRead,
        out: &mut [f32],
    ) -> CodecResult<usize> {
        let ch = self.header.channels() as usize;
        if ch == 0 || !out.len().is_multiple_of(ch) {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut written = 0usize;
        while written.saturating_mul(ch) < out.len() {
            if self.available_pcm_frames() == 0
                && (self.eof_reached || !self.load_next_frame_streaming(reader)?)
            {
                break;
            }
            let Some(dst) = out.get_mut(written.saturating_mul(ch)..) else {
                break;
            };
            let n = self.drain_f32(dst);
            if n == 0 {
                break;
            }
            written = written.saturating_add(n);
        }
        Ok(written)
    }

    fn decode_converted<T: Copy>(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out: &mut [T],
        convert: fn(f32) -> T,
    ) -> CodecResult<usize> {
        let ch = self.header.channels() as usize;
        if ch == 0 || !out.len().is_multiple_of(ch) {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = [0.0f32; 1_024];
        let batch_frames = tmp.len() / ch;
        let mut written = 0usize;
        let target_frames = out.len() / ch;
        while written < target_frames {
            let want_samples = (target_frames.saturating_sub(written))
                .min(batch_frames)
                .saturating_mul(ch);
            let Some(fbuf) = tmp.get_mut(..want_samples) else {
                break;
            };
            let n = self.decode_frames_f32_seekable(reader, fbuf)?;
            if n == 0 {
                break;
            }
            let got_samples = n.saturating_mul(ch);
            let dst_off = written.saturating_mul(ch);
            if let (Some(src), Some(dst)) = (
                fbuf.get(..got_samples),
                out.get_mut(dst_off..dst_off.saturating_add(got_samples)),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = convert(s);
                }
            }
            written = written.saturating_add(n);
        }
        Ok(written)
    }

    /// シーク可能ストリームから `i16` フレームを復号します。
    pub fn decode_frames_i16_seekable(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out: &mut [i16],
    ) -> CodecResult<usize> {
        self.decode_converted(reader, out, f32_to_i16)
    }

    /// シーク可能ストリームから左詰め `i32` フレームを復号します。
    pub fn decode_frames_i32_seekable(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out: &mut [i32],
    ) -> CodecResult<usize> {
        self.decode_converted(reader, out, f32_to_i32)
    }

    /// シーク可能ストリームから `f64` フレームを復号します。
    pub fn decode_frames_f64_seekable(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out: &mut [f64],
    ) -> CodecResult<usize> {
        fn to_f64(s: f32) -> f64 {
            sanitize_f32(s) as f64
        }
        self.decode_converted(reader, out, to_f64)
    }

    /// 0 ULP 完全一致のサンプルフレーム精度シークを実行します。
    pub fn seek_to_frame(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        target_frame: u64,
    ) -> CodecResult<u64> {
        if !self.seekable {
            return Err(CodecError::from_kind(CodecErrorKind::SeekUnsupported));
        }
        let total = self.total_frames.unwrap_or(0);
        let clamped = target_frame.min(total);
        self.reset_dsp_state();
        self.eof_reached = false;
        if clamped >= total {
            self.eof_reached = true;
            self.next_frame_idx = self.frame_index.len();
            self.pos_frames = total;
            self.raw_frames_decoded = (self.frame_index.len() as u64)
                .saturating_mul(u64::from(self.header.samples_per_frame()));
            return Ok(total);
        }

        let lead_in = if self.options.gapless_trim() && self.gapless_info.has_gapless_tag {
            u64::from(self.gapless_info.lead_in_trim_frames)
        } else {
            0u64
        };
        let raw_target = clamped.saturating_add(lead_in);
        let spf = self.header.samples_per_frame() as u64;
        let target_idx = (raw_target / spf) as usize;
        let dec_start = target_idx.saturating_sub(2);

        let mut res_start = dec_start;
        let mut accum = 0usize;
        while res_start > 0 && accum < RESERVOIR_WARMUP_BYTES {
            res_start = res_start.saturating_sub(1);
            if let Some(entry) = self.frame_index.get(res_start) {
                accum = accum.saturating_add(entry.main_data_bytes as usize);
            }
        }

        // 段階 1: BitReservoir のみ事前充填
        for idx in res_start..dec_start {
            let Some(&entry) = self.frame_index.get(idx) else {
                break;
            };
            let (hdr, frame_len) = read_indexed_frame(reader, &entry, self.frame_scratch.as_mut())?;
            if let Some(main_slice) = self.frame_scratch.get(hdr.main_data_offset()..frame_len) {
                self.reservoir.push_main_data(main_slice);
            }
        }

        // 段階 2: 直前最大 2 フレームを通常復号（出力破棄）して IMDCT / ポリフェーズ状態を完全収束
        for idx in dec_start..target_idx {
            let Some(&entry) = self.frame_index.get(idx) else {
                break;
            };
            let (hdr, frame_len) = read_indexed_frame(reader, &entry, self.frame_scratch.as_mut())?;
            self.decode_current_scratch(&hdr, frame_len)?;
        }

        let Some(&target_entry) = self.frame_index.get(target_idx) else {
            self.eof_reached = true;
            self.pos_frames = total;
            return Ok(total);
        };
        let (hdr, frame_len) =
            read_indexed_frame(reader, &target_entry, self.frame_scratch.as_mut())?;
        self.decode_current_scratch(&hdr, frame_len)?;
        let raw_start = (target_idx as u64).saturating_mul(spf);
        let clip_start = raw_start.max(lead_in);
        self.apply_gapless_window_to_buf(raw_start, spf as usize);
        let cursor = raw_target.saturating_sub(clip_start) as usize;
        self.pcm_cursor_frame = cursor.min(self.pcm_len_frames);
        self.next_frame_idx = target_idx.saturating_add(1);
        self.raw_frames_decoded = raw_start.saturating_add(spf);
        self.pos_frames = clamped;
        Ok(clamped)
    }
}
