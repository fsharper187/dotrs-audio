use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecSeek, CodecWrite, write_u32_be};
use crate::pcm::{f32_to_i16, f64_to_i16, i32_to_i16};
use crate::qoa::header::{
    QOA_FRAME_HEADER_BYTES, QOA_FRAME_LEN, QOA_LMS_BYTES_PER_CHANNEL, QOA_MAGIC, QOA_MAX_CHANNELS,
    QOA_MAX_SAMPLE_RATE, QOA_SLICE_BYTES, QOA_SLICE_LEN, QoaFrameHeader, expected_qoa_frame_bytes,
    full_qoa_frame_bytes,
};
use crate::qoa::lms::QoaLms;
use crate::qoa::tables::{qoa_dequant_row, qoa_div, qoa_quant};
use crate::quota::CodecQuota;
use crate::traits::AudioEncoder;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// QOA（Quite OK Audio Format v1.1）エンコード設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QoaEncodeOptions {
    sample_rate: u32,
    channels: u16,
    streaming: bool,
    quota: CodecQuota,
}

impl QoaEncodeOptions {
    /// 指定のサンプルレート・チャンネル数で既定エンコード設定（静的ファイルモード）を構築します。
    pub const fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
            streaming: false,
            quota: CodecQuota::new(),
        }
    }

    /// サンプルレート（Hz）を設定します。
    pub const fn with_sample_rate(mut self, sample_rate: u32) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// チャンネル数を設定します。
    pub const fn with_channels(mut self, channels: u16) -> Self {
        self.channels = channels;
        self
    }

    /// ストリーミングヘッダモード（`file_header.samples = 0`・シークバック不要）を設定します。
    pub const fn with_streaming(mut self, streaming: bool) -> Self {
        self.streaming = streaming;
        self
    }

    /// 検証・メモリ上限クォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// ストリーミングヘッダモードが有効かを返します。
    pub const fn is_streaming(&self) -> bool {
        self.streaming
    }

    /// 適用中のコーデッククォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}

fn search_best_slice(
    pending_pcm: &[i16],
    ch_count: usize,
    ch_idx: usize,
    sample_start: usize,
    slice_len: usize,
    lms: &QoaLms,
    prev_sf: usize,
) -> (u64, QoaLms, usize) {
    let mut best_rank = u64::MAX;
    let mut best_slice = 0u64;
    let mut best_lms = *lms;
    let mut best_sf = prev_sf & 0x0F;

    for s_offset in 0..16usize {
        let sf_quant = (prev_sf.wrapping_add(s_offset)) & 0x0F;
        let dequant_row = qoa_dequant_row(sf_quant);
        let mut trial_lms = *lms;
        let mut current_rank = 0u64;
        let mut slice_bits = sf_quant as u64;
        let mut pruned = false;

        for s in 0..slice_len {
            let pcm_idx = sample_start
                .saturating_add(s)
                .saturating_mul(ch_count)
                .saturating_add(ch_idx);
            let sample = pending_pcm.get(pcm_idx).copied().unwrap_or(0);
            let predicted = trial_lms.predict();
            let residual = (sample as i32).saturating_sub(predicted);
            let scaled = qoa_div(residual, sf_quant).clamp(-8, 8);
            let qr = qoa_quant(scaled);
            let dequantized = dequant_row.get(qr as usize).copied().unwrap_or(0);
            let reconstructed = QoaLms::reconstruct(predicted, dequantized);

            let err = (sample as i64) - (reconstructed as i64);
            let err_sq = (err * err) as u64;
            let penalty = trial_lms.weights_penalty();
            current_rank = current_rank.saturating_add(err_sq).saturating_add(penalty);
            if current_rank >= best_rank {
                pruned = true;
                break;
            }

            trial_lms.update(reconstructed, dequantized);
            slice_bits = (slice_bits << 3) | (qr as u64);
        }

        if !pruned {
            let unused = QOA_SLICE_LEN.saturating_sub(slice_len);
            if unused > 0 {
                slice_bits <<= unused.saturating_mul(3);
            }
            best_rank = current_rank;
            best_slice = slice_bits;
            best_lms = trial_lms;
            best_sf = sf_quant;
            if best_rank == 0 {
                break;
            }
        }
    }

    (best_slice, best_lms, best_sf)
}

struct QoaEncoderCore {
    info: AudioStreamInfo,
    streaming: bool,
    header_samples_pos: u64,
    max_frames: u64,
    written_frames: u64,
    data_bytes: u64,
    finalized: bool,

    lms: Vec<QoaLms>,
    prev_sf: Vec<usize>,
    pending_pcm: Vec<i16>,
    pending_frames: usize,
    frame_out: Vec<u8>,
}

impl QoaEncoderCore {
    fn create(
        writer: &mut dyn CodecWrite,
        header_samples_pos: u64,
        options: &QoaEncodeOptions,
    ) -> CodecResult<Self> {
        let quota = options.quota();
        let sample_rate = options.sample_rate();
        let channels = options.channels();
        if channels == 0 || (channels > (QOA_MAX_CHANNELS as u16)) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidChannelCount,
                "QOA チャンネル数は 1..=31 の範囲である必要があります",
            ));
        }
        quota.validate_channels(channels)?;
        if sample_rate == 0 || sample_rate > QOA_MAX_SAMPLE_RATE {
            return Err(CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "QOA サンプルレートは 1..=16777215 の範囲である必要があります",
            ));
        }
        quota.validate_sample_rate(sample_rate)?;

        let ch_u8 = channels as u8;
        let full_bytes = full_qoa_frame_bytes(ch_u8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        let ch_usize = channels as usize;
        let pending_cap = ch_usize
            .checked_mul(QOA_FRAME_LEN)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;

        writer.write_all_bytes(&QOA_MAGIC)?;
        write_u32_be(writer, 0)?;

        let info = AudioStreamInfo {
            container: ContainerFormat::Qoa,
            encoding: WaveSampleEncoding::Qoa,
            sample_rate,
            channels,
            bits_per_sample: 16,
            valid_bits_per_sample: 16,
            channel_mask: AudioStreamInfo::default_channel_mask(channels),
            block_align: full_bytes as u32,
            samples_per_block: QOA_FRAME_LEN as u32,
            total_frames: Some(0),
            data_byte_len: 0,
            is_extensible: false,
        };

        Ok(Self {
            info,
            streaming: options.is_streaming(),
            header_samples_pos,
            max_frames: quota.max_frames(),
            written_frames: 0,
            data_bytes: 0,
            finalized: false,
            lms: vec![QoaLms::new(); ch_usize],
            prev_sf: vec![0usize; ch_usize],
            pending_pcm: vec![0i16; pending_cap],
            pending_frames: 0,
            frame_out: Vec::with_capacity(full_bytes as usize),
        })
    }

    fn ensure_open(&self) -> CodecResult<()> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        Ok(())
    }

    fn check_add_frames(&self, frames: u64) -> CodecResult<()> {
        let next = self
            .written_frames
            .checked_add(frames)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if next > self.max_frames {
            return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
        }
        if !self.streaming && next > (u32::MAX as u64) {
            return Err(CodecError::new(
                CodecErrorKind::ContainerSizeOverflow,
                "QOA 静的ヘッダの総サンプル数が u32 上限を超過しました",
            ));
        }
        Ok(())
    }

    fn flush_pending_frame(&mut self, writer: &mut dyn CodecWrite) -> CodecResult<()> {
        if self.pending_frames == 0 {
            return Ok(());
        }
        let ch = self.info.channels as usize;
        let fsamples = self.pending_frames as u16;
        let fsize = expected_qoa_frame_bytes(self.info.channels as u8, fsamples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let fh = QoaFrameHeader {
            channels: self.info.channels as u8,
            sample_rate: self.info.sample_rate,
            fsamples,
            fsize,
        };

        self.frame_out.clear();
        self.frame_out.extend_from_slice(&fh.encode_bytes());

        // フレーム先頭で LMS 状態を i16 範囲へ正規化・リセットし、書き出し値と内部状態を完全同期させる
        for state in &mut self.lms {
            let (h_i16, w_i16) = state.prepare_for_frame_header();
            self.frame_out
                .extend_from_slice(&QoaLms::to_be_bytes_from_arrays(h_i16, w_i16));
        }

        let slices_per_ch = self.pending_frames.div_ceil(QOA_SLICE_LEN);
        for slice_idx in 0..slices_per_ch {
            let sample_start = slice_idx.saturating_mul(QOA_SLICE_LEN);
            let slice_len = self
                .pending_frames
                .saturating_sub(sample_start)
                .min(QOA_SLICE_LEN);
            for c in 0..ch {
                let Some(state) = self.lms.get_mut(c) else {
                    return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
                };
                let prev_sf = self.prev_sf.get(c).copied().unwrap_or(0);
                let (best_slice, best_lms, best_sf) = search_best_slice(
                    &self.pending_pcm,
                    ch,
                    c,
                    sample_start,
                    slice_len,
                    state,
                    prev_sf,
                );
                *state = best_lms;
                if let Some(sf_slot) = self.prev_sf.get_mut(c) {
                    *sf_slot = best_sf;
                }
                self.frame_out.extend_from_slice(&best_slice.to_be_bytes());
            }
        }

        let expected_len = QOA_FRAME_HEADER_BYTES
            .saturating_add(ch.saturating_mul(QOA_LMS_BYTES_PER_CHANNEL))
            .saturating_add(
                slices_per_ch
                    .saturating_mul(ch)
                    .saturating_mul(QOA_SLICE_BYTES),
            );
        if self.frame_out.len() != expected_len {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        }

        writer.write_all_bytes(&self.frame_out)?;
        self.data_bytes = self
            .data_bytes
            .checked_add(self.frame_out.len() as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.pending_frames = 0;
        Ok(())
    }

    fn encode_frames_i16(
        &mut self,
        writer: &mut dyn CodecWrite,
        interleaved: &[i16],
    ) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        self.check_add_frames(frames as u64)?;

        let mut consumed = 0usize;
        while consumed < frames {
            let space = QOA_FRAME_LEN.saturating_sub(self.pending_frames);
            let take = space.min(frames.saturating_sub(consumed));
            let src_start = consumed.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = self.pending_frames.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                interleaved.get(src_start..src_end),
                self.pending_pcm.get_mut(dst_start..dst_end),
            ) {
                dst.copy_from_slice(src);
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.pending_frames = self.pending_frames.saturating_add(take);
            consumed = consumed.saturating_add(take);
            if self.pending_frames == QOA_FRAME_LEN {
                self.flush_pending_frame(writer)?;
            }
        }
        self.written_frames = self.written_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    fn encode_frames_f32(
        &mut self,
        writer: &mut dyn CodecWrite,
        interleaved: &[f32],
    ) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        self.check_add_frames(frames as u64)?;

        let mut consumed = 0usize;
        while consumed < frames {
            let space = QOA_FRAME_LEN.saturating_sub(self.pending_frames);
            let take = space.min(frames.saturating_sub(consumed));
            let src_start = consumed.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = self.pending_frames.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                interleaved.get(src_start..src_end),
                self.pending_pcm.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = f32_to_i16(s);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.pending_frames = self.pending_frames.saturating_add(take);
            consumed = consumed.saturating_add(take);
            if self.pending_frames == QOA_FRAME_LEN {
                self.flush_pending_frame(writer)?;
            }
        }
        self.written_frames = self.written_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    fn encode_frames_i32(
        &mut self,
        writer: &mut dyn CodecWrite,
        interleaved: &[i32],
    ) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        self.check_add_frames(frames as u64)?;

        let mut consumed = 0usize;
        while consumed < frames {
            let space = QOA_FRAME_LEN.saturating_sub(self.pending_frames);
            let take = space.min(frames.saturating_sub(consumed));
            let src_start = consumed.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = self.pending_frames.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                interleaved.get(src_start..src_end),
                self.pending_pcm.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = i32_to_i16(s);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.pending_frames = self.pending_frames.saturating_add(take);
            consumed = consumed.saturating_add(take);
            if self.pending_frames == QOA_FRAME_LEN {
                self.flush_pending_frame(writer)?;
            }
        }
        self.written_frames = self.written_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    fn encode_frames_f64(
        &mut self,
        writer: &mut dyn CodecWrite,
        interleaved: &[f64],
    ) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        self.check_add_frames(frames as u64)?;

        let mut consumed = 0usize;
        while consumed < frames {
            let space = QOA_FRAME_LEN.saturating_sub(self.pending_frames);
            let take = space.min(frames.saturating_sub(consumed));
            let src_start = consumed.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = self.pending_frames.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                interleaved.get(src_start..src_end),
                self.pending_pcm.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = f64_to_i16(s);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.pending_frames = self.pending_frames.saturating_add(take);
            consumed = consumed.saturating_add(take);
            if self.pending_frames == QOA_FRAME_LEN {
                self.flush_pending_frame(writer)?;
            }
        }
        self.written_frames = self.written_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    fn finalize_common(&mut self, writer: &mut dyn CodecWrite) -> CodecResult<()> {
        self.ensure_open()?;
        if self.written_frames == 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidDataLength,
                "QOA 形式は最低 1 サンプルフレーム以上が必要です",
            ));
        }
        self.flush_pending_frame(writer)?;
        Ok(())
    }
}

/// QOA（Quite OK Audio Format v1.1）ストリーミングエンコーダです。
pub struct QoaEncoder<W> {
    writer: W,
    core: QoaEncoderCore,
}

impl<W: CodecWrite + CodecSeek> QoaEncoder<W> {
    /// シーク可能なライターへ QOA エンコーダを作成し、ファイルヘッダ（8 バイト）を書き出します。
    pub fn create(mut writer: W, options: &QoaEncodeOptions) -> CodecResult<Self> {
        let start_pos = writer.position()?;
        let header_samples_pos = start_pos
            .checked_add(4)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let core = QoaEncoderCore::create(&mut writer, header_samples_pos, options)?;
        Ok(Self { writer, core })
    }

    /// 内部のライターを取り出します。
    pub fn into_inner(self) -> W {
        self.writer
    }
}

impl<W: CodecWrite + CodecSeek> AudioEncoder for QoaEncoder<W> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.core.info
    }

    fn written_frames(&self) -> u64 {
        self.core.written_frames
    }

    fn is_finalized(&self) -> bool {
        self.core.finalized
    }

    fn encode_frames_f32(&mut self, interleaved: &[f32]) -> CodecResult<usize> {
        self.core.encode_frames_f32(&mut self.writer, interleaved)
    }

    fn encode_frames_i16(&mut self, interleaved: &[i16]) -> CodecResult<usize> {
        self.core.encode_frames_i16(&mut self.writer, interleaved)
    }

    fn encode_frames_i32(&mut self, interleaved: &[i32]) -> CodecResult<usize> {
        self.core.encode_frames_i32(&mut self.writer, interleaved)
    }

    fn encode_frames_f64(&mut self, interleaved: &[f64]) -> CodecResult<usize> {
        self.core.encode_frames_f64(&mut self.writer, interleaved)
    }

    fn finalize(&mut self) -> CodecResult<AudioStreamInfo> {
        self.core.finalize_common(&mut self.writer)?;
        if !self.core.streaming {
            let total_u32 = u32::try_from(self.core.written_frames)
                .map_err(|_| CodecError::from_kind(CodecErrorKind::ContainerSizeOverflow))?;
            let end_pos = self.writer.position()?;
            let _ = self.writer.seek_abs(self.core.header_samples_pos)?;
            write_u32_be(&mut self.writer, total_u32)?;
            let _ = self.writer.seek_abs(end_pos)?;
        }
        self.writer.flush_bytes()?;

        self.core.info.total_frames = Some(self.core.written_frames);
        self.core.info.data_byte_len = self.core.data_bytes;
        self.core.finalized = true;
        Ok(self.core.info)
    }
}
