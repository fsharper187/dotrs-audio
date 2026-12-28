//! Xiph.Org Vorbis I 非ジェネリック Ogg Vorbis エンコードコア（1 ブロック先読み・Granule / EOS 制御）です。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecWrite;
use crate::ogg::{OggMuxOptions, OggMuxer};
use crate::pcm::{i16_to_f32, i32_to_f32, sanitize_f32};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};
use crate::vorbis::bitwriter::VorbisBitWriter;
use crate::vorbis::comment::VorbisComment;
use crate::vorbis::enc_codebooks::{CB_FLOOR1_DELTA, EncCodebook, VORBIS_ENC_CODEBOOK_COUNT};
use crate::vorbis::enc_types::VorbisEncodeOptions;
use crate::vorbis::floor1_enc::Floor1Encoder;
use crate::vorbis::header::VorbisIdentHeader;
use crate::vorbis::headers_enc::{build_comment_packet, build_ident_packet, build_setup_packet};
use crate::vorbis::imdct::VorbisWindow;
use crate::vorbis::mdct_enc::{VorbisMdct, apply_vorbis_hybrid_window, detect_transient_in_window};
use crate::vorbis::residue_enc::{ResidueEncoder, encode_residue_packet};

pub(crate) trait OggPacketSink {
    fn write_audio_packet(
        &mut self,
        payload: &[u8],
        granule_position: i64,
        is_eos: bool,
    ) -> CodecResult<()>;
}

impl<W: CodecWrite> OggPacketSink for OggMuxer<W> {
    fn write_audio_packet(
        &mut self,
        payload: &[u8],
        granule_position: i64,
        is_eos: bool,
    ) -> CodecResult<()> {
        self.write_packet(payload, granule_position, is_eos)
    }
}

/// 非ジェネリック Ogg Vorbis I ストリーミングエンコードコアです。
pub(crate) struct OggVorbisEncoderCore {
    pub(crate) info: AudioStreamInfo,
    pub(crate) ident: VorbisIdentHeader,
    pub(crate) comments: VorbisComment,
    pub(crate) written_frames: u64,
    pub(crate) short_blocks_emitted: u64,
    pub(crate) long_blocks_emitted: u64,
    pub(crate) finalized: bool,

    channels: usize,
    quality: f32,
    is_hybrid: bool,
    blocksize_0: usize,
    blocksize_1: usize,
    quota: CodecQuota,

    codebooks: [EncCodebook; VORBIS_ENC_CODEBOOK_COUNT],
    window: VorbisWindow,
    mdct_0: VorbisMdct,
    mdct_1: VorbisMdct,
    floor_short: Floor1Encoder,
    floor_long: Floor1Encoder,
    res_short: ResidueEncoder,
    res_long: ResidueEncoder,

    // チャンネル別ローリング入力バッファ（buf_start_frame から開始）
    ch_bufs: Vec<Vec<f32>>,
    buf_start_frame: u64,

    // ブロック進行ステート
    started: bool,
    prev_is_long: bool,
    curr_is_long: bool,
    prev_center: u64,
    pending_packet: Option<(Vec<u8>, u64)>,

    // 再利用スクラッチバッファ
    bw: VorbisBitWriter,
    time_scratch: Vec<f32>,
    win_scratch: Vec<f32>,
    work_re: Vec<f32>,
    work_im: Vec<f32>,
    work_c: Vec<f32>,
    specs: Vec<Vec<f32>>,
    floors: Vec<Vec<f32>>,
    floor_used: Vec<bool>,
    floor_db: Vec<u8>,
    pkt_scratch: Vec<u8>,
}

impl OggVorbisEncoderCore {
    pub(crate) fn create(
        writer: &mut dyn CodecWrite,
        sample_rate: u32,
        channels: u16,
        options: &VorbisEncodeOptions,
    ) -> CodecResult<(Self, OggMuxOptions, u32, u64, u64, u64)> {
        let (bs0, bs1, is_hybrid, nominal_bps) =
            options.validate_and_resolve(sample_rate, channels)?;
        let ch = channels as usize;
        let ch_u8 = channels as u8;
        let quota = options.quota();
        let half0 = (bs0 / 2) as usize;
        let half1 = (bs1 / 2) as usize;
        let m1 = (bs1 / 4) as usize;

        let codebooks = crate::vorbis::enc_codebooks::build_encoder_codebooks()?;
        let floor_short = Floor1Encoder::create(half0, sample_rate)?;
        let floor_long = Floor1Encoder::create(half1, sample_rate)?;
        let res_short = ResidueEncoder::new(ch, half0);
        let res_long = ResidueEncoder::new(ch, half1);

        let (ident_pkt, ident) = build_ident_packet(ch_u8, sample_rate, bs0, bs1, nominal_bps);
        let (comment_pkt, comments) = build_comment_packet(options)?;
        let setup_pkt = build_setup_packet(
            ch_u8,
            is_hybrid,
            &codebooks,
            &floor_short,
            &floor_long,
            &res_short,
            &res_long,
        );

        let mux_opts = OggMuxOptions::new()
            .with_stream_serial(options.serial_number())
            .with_max_page_payload_bytes(options.max_page_payload_bytes())
            .with_quota(quota);

        // Xiph Vorbis I Appendix A.2:
        // Packet 1 は BOS 単独ページ、Packet 2 + Packet 3 はヘッダページへ格納し直後に必ずフラッシュ
        let (hdr_pages, hdr_packets, hdr_bytes) = {
            let mut tmp_mux = OggMuxer::new(&mut *writer, mux_opts);
            tmp_mux.write_bos_packet(&ident_pkt, 0)?;
            tmp_mux.write_packet(&comment_pkt, 0, false)?;
            tmp_mux.write_header_packet(&setup_pkt)?;
            (
                tmp_mux.pages_written(),
                tmp_mux.packets_written(),
                tmp_mux.bytes_written(),
            )
        };

        let mdct_0 = VorbisMdct::create(bs0 as usize)?;
        let mdct_1 = VorbisMdct::create(bs1 as usize)?;
        let window = VorbisWindow::new(bs0, bs1);

        let info = AudioStreamInfo {
            container: ContainerFormat::Ogg,
            encoding: WaveSampleEncoding::Vorbis,
            sample_rate,
            channels,
            bits_per_sample: 32,
            valid_bits_per_sample: 32,
            channel_mask: AudioStreamInfo::default_channel_mask(channels),
            block_align: 0,
            samples_per_block: bs1 as u32,
            total_frames: None,
            data_byte_len: 0,
            is_extensible: false,
        };

        let core = Self {
            info,
            ident,
            comments,
            written_frames: 0,
            short_blocks_emitted: 0,
            long_blocks_emitted: 0,
            finalized: false,
            channels: ch,
            quality: options.quality(),
            is_hybrid,
            blocksize_0: bs0 as usize,
            blocksize_1: bs1 as usize,
            quota,
            codebooks,
            window,
            mdct_0,
            mdct_1,
            floor_short,
            floor_long,
            res_short,
            res_long,
            ch_bufs: vec![Vec::with_capacity((bs1 as usize).saturating_mul(2)); ch],
            buf_start_frame: 0,
            started: false,
            prev_is_long: false,
            curr_is_long: false,
            prev_center: 0,
            pending_packet: None,
            bw: VorbisBitWriter::with_capacity(512),
            time_scratch: vec![0.0f32; bs1 as usize],
            win_scratch: vec![0.0f32; bs1 as usize],
            work_re: vec![0.0f32; m1],
            work_im: vec![0.0f32; m1],
            work_c: vec![0.0f32; half1],
            specs: vec![vec![0.0f32; half1]; ch],
            floors: vec![vec![0.0f32; half1]; ch],
            floor_used: vec![false; ch],
            floor_db: vec![0u8; half1],
            pkt_scratch: Vec::with_capacity(512),
        };

        Ok((
            core,
            mux_opts,
            hdr_pages as u32,
            hdr_pages,
            hdr_packets,
            hdr_bytes,
        ))
    }

    fn block_len(&self, is_long: bool) -> usize {
        if is_long {
            self.blocksize_1
        } else {
            self.blocksize_0
        }
    }

    fn read_sample_padded(&self, ch_idx: usize, signed_frame: i64) -> f32 {
        if signed_frame < 0 {
            return 0.0f32;
        }
        let f = signed_frame as u64;
        if f < self.buf_start_frame || f >= self.written_frames {
            return 0.0f32;
        }
        let rel = (f.saturating_sub(self.buf_start_frame)) as usize;
        self.ch_bufs
            .get(ch_idx)
            .and_then(|v| v.get(rel))
            .copied()
            .unwrap_or(0.0f32)
    }

    fn decide_next_is_long(&self, curr_center: u64, flush: bool) -> bool {
        if !self.is_hybrid {
            return false;
        }
        if flush && curr_center >= self.written_frames {
            return false;
        }
        // curr_center から blocksize_1 分の先読み区間に急峻な過渡があれば短ブロックを選択
        let start_rel = curr_center.saturating_sub(self.buf_start_frame) as usize;
        let avail = self
            .ch_bufs
            .first()
            .map(|v| v.len().saturating_sub(start_rel))
            .unwrap_or(0);
        let look_len = avail.min(self.blocksize_1);
        if look_len < 128 {
            return true;
        }
        let mut slices: Vec<&[f32]> = Vec::with_capacity(self.channels);
        for c in 0..self.channels {
            if let Some(s) = self
                .ch_bufs
                .get(c)
                .and_then(|v| v.get(start_rel..start_rel.saturating_add(look_len)))
            {
                slices.push(s);
            }
        }
        !detect_transient_in_window(&slices, look_len)
    }

    fn trim_consumed_buffer(&mut self) {
        let keep_from = self.prev_center.saturating_sub(self.blocksize_1 as u64);
        if keep_from > self.buf_start_frame.saturating_add(self.blocksize_1 as u64) {
            let drop_count = keep_from.saturating_sub(self.buf_start_frame) as usize;
            for ch_vec in &mut self.ch_bufs {
                if drop_count <= ch_vec.len() {
                    let _ = ch_vec.drain(..drop_count);
                }
            }
            self.buf_start_frame = keep_from;
        }
    }

    fn encode_single_block(
        &mut self,
        center: u64,
        is_long: bool,
        prev_long: bool,
        next_long: bool,
    ) -> CodecResult<()> {
        let n = self.block_len(is_long);
        let half_n = n / 2;
        let start_frame = (center as i64).saturating_sub(half_n as i64);

        // 1. 窓掛け ＋ 順方向 MDCT
        for c in 0..self.channels {
            for i in 0..n {
                let s = self.read_sample_padded(c, start_frame.saturating_add(i as i64));
                if let Some(dst) = self.time_scratch.get_mut(i) {
                    *dst = s;
                }
            }
            if let (Some(t_in), Some(w_out)) =
                (self.time_scratch.get(..n), self.win_scratch.get_mut(..n))
            {
                apply_vorbis_hybrid_window(
                    &self.window,
                    is_long,
                    prev_long,
                    next_long,
                    t_in,
                    w_out,
                );
            }
            let engine = if is_long { &self.mdct_1 } else { &self.mdct_0 };
            if let (Some(w_in), Some(sp_out)) = (
                self.win_scratch.get(..n),
                self.specs.get_mut(c).and_then(|v| v.get_mut(..half_n)),
            ) {
                engine.transform(
                    w_in,
                    &mut self.work_re,
                    &mut self.work_im,
                    &mut self.work_c,
                    sp_out,
                );
            }
        }

        // 2. パケットヘッダ出力
        self.bw.clear();
        self.bw.write_bit(0); // audio packet type
        if self.is_hybrid {
            self.bw.write_bit(u8::from(is_long));
            if is_long {
                self.bw.write_bit(u8::from(prev_long));
                self.bw.write_bit(u8::from(next_long));
            }
        }

        // 3. Floor 1 包絡フィッティング・符号化・同一曲線再合成
        let floor_enc = if is_long {
            &self.floor_long
        } else {
            &self.floor_short
        };
        let Some(cb_delta) = self.codebooks.get(CB_FLOOR1_DELTA) else {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
        };
        for c in 0..self.channels {
            let sp = self
                .specs
                .get(c)
                .and_then(|v| v.get(..half_n))
                .unwrap_or(&[]);
            let Some(fl_out) = self.floors.get_mut(c).and_then(|v| v.get_mut(..half_n)) else {
                continue;
            };
            let Some(db_sc) = self.floor_db.get_mut(..half_n) else {
                continue;
            };
            let used = floor_enc.fit_and_encode(&mut self.bw, cb_delta, sp, fl_out, db_sc)?;
            if let Some(flag) = self.floor_used.get_mut(c) {
                *flag = used;
            }
        }

        // 4. Floor 除算・ステレオ結合・多段 2D Lattice VQ Residue 符号化
        let res_cfg = if is_long {
            &self.res_long
        } else {
            &self.res_short
        };
        encode_residue_packet(
            &mut self.bw,
            &self.codebooks,
            res_cfg,
            self.channels,
            half_n,
            self.quality,
            &self.specs,
            &self.floors,
            &self.floor_used,
        )?;

        self.bw.finish_into(&mut self.pkt_scratch);
        if is_long {
            self.long_blocks_emitted = self.long_blocks_emitted.saturating_add(1);
        } else {
            self.short_blocks_emitted = self.short_blocks_emitted.saturating_add(1);
        }
        Ok(())
    }

    fn emit_next_block(&mut self, sink: &mut dyn OggPacketSink, flush: bool) -> CodecResult<u64> {
        if !self.started {
            // 第 0 パケット: 中心時刻 0（ハイブリッド時は短ブロック開始）
            let is_long = false;
            let next_long = self.decide_next_is_long(0, flush);
            self.encode_single_block(0, is_long, false, next_long)?;
            let pkt = (self.pkt_scratch.clone(), 0u64);
            self.pending_packet = Some(pkt);
            self.started = true;
            self.prev_is_long = is_long;
            self.curr_is_long = next_long;
            self.prev_center = 0;
            return Ok(0);
        }

        let is_long = self.curr_is_long;
        let prev_n = self.block_len(self.prev_is_long) as u64;
        let curr_n = self.block_len(is_long) as u64;
        let center = self
            .prev_center
            .saturating_add((prev_n.saturating_add(curr_n)) / 4);
        let next_long = self.decide_next_is_long(center, flush);

        self.encode_single_block(center, is_long, self.prev_is_long, next_long)?;
        let new_pkt = (self.pkt_scratch.clone(), center);
        if let Some((prev_bytes, prev_g)) = self.pending_packet.replace(new_pkt) {
            sink.write_audio_packet(&prev_bytes, prev_g as i64, false)?;
        }

        self.prev_is_long = is_long;
        self.curr_is_long = next_long;
        self.prev_center = center;
        self.trim_consumed_buffer();
        Ok(center)
    }

    fn pump_ready_blocks(&mut self, sink: &mut dyn OggPacketSink) -> CodecResult<()> {
        let lookahead = (self.blocksize_1 as u64).saturating_mul(2);
        loop {
            if !self.started {
                if self.written_frames < lookahead {
                    break;
                }
                let _ = self.emit_next_block(sink, false)?;
                continue;
            }
            let prev_n = self.block_len(self.prev_is_long) as u64;
            let curr_n = self.block_len(self.curr_is_long) as u64;
            let next_center = self
                .prev_center
                .saturating_add((prev_n.saturating_add(curr_n)) / 4);
            let need_end = next_center.saturating_add(lookahead);
            if self.written_frames < need_end {
                break;
            }
            let _ = self.emit_next_block(sink, false)?;
        }
        Ok(())
    }

    pub(crate) fn encode_frames_f32(
        &mut self,
        sink: &mut dyn OggPacketSink,
        interleaved: &[f32],
    ) -> CodecResult<usize> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        let ch = self.channels;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        let next_total = self
            .written_frames
            .checked_add(frames as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.quota.validate_frames(next_total)?;

        for frame in interleaved.chunks_exact(ch) {
            for (c, &s) in frame.iter().enumerate() {
                if let Some(ch_vec) = self.ch_bufs.get_mut(c) {
                    ch_vec.push(sanitize_f32(s));
                }
            }
        }
        self.written_frames = next_total;
        self.pump_ready_blocks(sink)?;
        Ok(frames)
    }

    pub(crate) fn encode_frames_i16(
        &mut self,
        sink: &mut dyn OggPacketSink,
        interleaved: &[i16],
    ) -> CodecResult<usize> {
        let mut tmp = Vec::with_capacity(interleaved.len());
        for &s in interleaved {
            tmp.push(i16_to_f32(s));
        }
        self.encode_frames_f32(sink, &tmp)
    }

    pub(crate) fn encode_frames_i32(
        &mut self,
        sink: &mut dyn OggPacketSink,
        interleaved: &[i32],
    ) -> CodecResult<usize> {
        let mut tmp = Vec::with_capacity(interleaved.len());
        for &s in interleaved {
            tmp.push(i32_to_f32(s));
        }
        self.encode_frames_f32(sink, &tmp)
    }

    pub(crate) fn encode_frames_f64(
        &mut self,
        sink: &mut dyn OggPacketSink,
        interleaved: &[f64],
    ) -> CodecResult<usize> {
        let mut tmp = Vec::with_capacity(interleaved.len());
        for &s in interleaved {
            tmp.push(sanitize_f32(s as f32));
        }
        self.encode_frames_f32(sink, &tmp)
    }

    pub(crate) fn finalize(
        &mut self,
        sink: &mut dyn OggPacketSink,
    ) -> CodecResult<AudioStreamInfo> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        if self.written_frames == 0 {
            // 空ストリーム: 無音先頭 1 パケット (EOS, granule = 0)
            self.encode_single_block(0, false, false, false)?;
            sink.write_audio_packet(&self.pkt_scratch, 0, true)?;
            self.info.total_frames = Some(0);
            self.finalized = true;
            return Ok(self.info);
        }

        if !self.started {
            let _ = self.emit_next_block(sink, true)?;
        }
        while self.prev_center < self.written_frames {
            let _ = self.emit_next_block(sink, true)?;
        }
        if let Some((last_bytes, _)) = self.pending_packet.take() {
            sink.write_audio_packet(&last_bytes, self.written_frames as i64, true)?;
        }

        self.info.total_frames = Some(self.written_frames);
        self.finalized = true;
        Ok(self.info)
    }
}
