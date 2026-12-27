use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecRead, CodecReadSeek, CodecSeek};
use crate::pcm::{i16_to_f32, i16_to_f64, i16_to_i32};
use crate::qoa::header::{
    QOA_FRAME_HEADER_BYTES, QOA_FRAME_LEN, QOA_LMS_BYTES_PER_CHANNEL, QOA_SLICE_BYTES,
    QOA_SLICE_LEN, QoaFrameHeader, QoaFrameIndexEntry, parse_qoa_stream,
};
use crate::qoa::lms::QoaLms;
use crate::qoa::tables::qoa_dequant;
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::AudioStreamInfo;

struct QoaDecoderCore {
    info: AudioStreamInfo,
    data_offset: u64,
    header_samples: u32,
    total_frames: u64,
    full_frame_bytes: u16,
    quota: CodecQuota,
    streaming_index: Vec<QoaFrameIndexEntry>,

    pos_frames: u64,
    frame_loaded: bool,
    cur_frame_idx: u64,
    cur_frame_start_sample: u64,
    cur_frame_samples: usize,
    cur_frame_slices_per_ch: usize,
    cur_slice_idx: usize,
    slice_cursor: usize,
    slice_valid_frames: usize,

    lms: Vec<QoaLms>,
    frame_payload: Vec<u8>,
    slice_buf: Vec<i16>,
}

impl QoaDecoderCore {
    fn open(reader: &mut dyn CodecReadSeek, quota: &CodecQuota) -> CodecResult<Self> {
        let parsed = parse_qoa_stream(reader, quota)?;
        let ch = parsed.info.channels as usize;
        let max_payload = (parsed.full_frame_bytes as usize).saturating_sub(QOA_FRAME_HEADER_BYTES);
        let slice_samples = ch
            .checked_mul(QOA_SLICE_LEN)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        let alloc_bytes = max_payload
            .checked_add(slice_samples.saturating_mul(2))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        quota.validate_decode_alloc_bytes(alloc_bytes)?;

        let total_frames = parsed.info.total_frames.unwrap_or(0);
        Ok(Self {
            info: parsed.info,
            data_offset: parsed.data_offset,
            header_samples: parsed.header_samples,
            total_frames,
            full_frame_bytes: parsed.full_frame_bytes,
            quota: *quota,
            streaming_index: parsed.streaming_index,
            pos_frames: 0,
            frame_loaded: false,
            cur_frame_idx: 0,
            cur_frame_start_sample: 0,
            cur_frame_samples: 0,
            cur_frame_slices_per_ch: 0,
            cur_slice_idx: 0,
            slice_cursor: 0,
            slice_valid_frames: 0,
            lms: vec![QoaLms::new(); ch],
            frame_payload: vec![0u8; max_payload],
            slice_buf: vec![0i16; slice_samples],
        })
    }

    fn load_frame_at(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        frame_idx: u64,
        byte_offset: u64,
        frame_start_sample: u64,
        expected_fsamples: Option<u16>,
    ) -> CodecResult<()> {
        let _ = reader.seek_abs(byte_offset)?;
        let mut hdr_buf = [0u8; 8];
        reader.read_exact_bytes(&mut hdr_buf)?;
        let fh = QoaFrameHeader::parse_bytes(&hdr_buf, &self.quota)?;

        if (fh.channels as u16) != self.info.channels || fh.sample_rate != self.info.sample_rate {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "QOA フレーム途中でチャンネル数またはサンプルレートが変化しました",
            ));
        }
        if let Some(exp) = expected_fsamples
            && fh.fsamples != exp
        {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "QOA フレーム内サンプル数が期待値と一致しません",
            ));
        }

        let payload_len = (fh.fsize as usize).saturating_sub(QOA_FRAME_HEADER_BYTES);
        let Some(payload) = self.frame_payload.get_mut(..payload_len) else {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
        };
        reader.read_exact_bytes(payload)?;

        let ch = self.info.channels as usize;
        let lms_total_bytes = ch.saturating_mul(QOA_LMS_BYTES_PER_CHANNEL);
        if payload_len < lms_total_bytes {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
        }
        for (c, state) in self.lms.iter_mut().enumerate() {
            let off = c.saturating_mul(QOA_LMS_BYTES_PER_CHANNEL);
            let end = off.saturating_add(QOA_LMS_BYTES_PER_CHANNEL);
            let lms_bytes = payload
                .get(off..end)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            *state = QoaLms::from_be_bytes(lms_bytes)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        }

        let fsamples = fh.fsamples as usize;
        self.frame_loaded = true;
        self.cur_frame_idx = frame_idx;
        self.cur_frame_start_sample = frame_start_sample;
        self.cur_frame_samples = fsamples;
        self.cur_frame_slices_per_ch = fsamples.div_ceil(QOA_SLICE_LEN);
        self.cur_slice_idx = 0;
        self.slice_cursor = 0;
        self.slice_valid_frames = 0;
        Ok(())
    }

    fn expected_static_frame(&self, frame_idx: u64) -> CodecResult<(u64, u64, u16)> {
        let frame_len_u64 = QOA_FRAME_LEN as u64;
        let num_frames = self.total_frames.div_ceil(frame_len_u64);
        if frame_idx >= num_frames {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        let start_sample = frame_idx
            .checked_mul(frame_len_u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let byte_off = frame_idx
            .checked_mul(self.full_frame_bytes as u64)
            .and_then(|v| self.data_offset.checked_add(v))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let rem = self.total_frames.saturating_sub(start_sample);
        let exp_fsamples = rem.min(frame_len_u64) as u16;
        Ok((byte_off, start_sample, exp_fsamples))
    }

    fn load_frame_by_idx(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        frame_idx: u64,
    ) -> CodecResult<()> {
        if self.header_samples > 0 {
            let (byte_off, start_sample, exp_fsamples) = self.expected_static_frame(frame_idx)?;
            self.load_frame_at(
                reader,
                frame_idx,
                byte_off,
                start_sample,
                Some(exp_fsamples),
            )
        } else {
            let idx_usize = usize::try_from(frame_idx)
                .map_err(|_| CodecError::from_kind(CodecErrorKind::SeekOutOfRange))?;
            let entry = self
                .streaming_index
                .get(idx_usize)
                .copied()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            self.load_frame_at(
                reader,
                frame_idx,
                entry.byte_offset,
                entry.start_frame,
                Some(entry.sample_frames),
            )
        }
    }

    fn decode_next_slice(&mut self) -> CodecResult<usize> {
        let slice_idx = self.cur_slice_idx;
        if slice_idx >= self.cur_frame_slices_per_ch {
            return Ok(0);
        }
        let ch = self.info.channels as usize;
        let sample_start = slice_idx.saturating_mul(QOA_SLICE_LEN);
        let valid_frames = self
            .cur_frame_samples
            .saturating_sub(sample_start)
            .min(QOA_SLICE_LEN);

        let lms_total_bytes = ch.saturating_mul(QOA_LMS_BYTES_PER_CHANNEL);
        let slices_base = lms_total_bytes
            .saturating_add(slice_idx.saturating_mul(ch).saturating_mul(QOA_SLICE_BYTES));

        for c in 0..ch {
            let off = slices_base.saturating_add(c.saturating_mul(QOA_SLICE_BYTES));
            let end = off.saturating_add(QOA_SLICE_BYTES);
            let slice_bytes = self
                .frame_payload
                .get(off..end)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            let arr = <[u8; 8]>::try_from(slice_bytes)
                .map_err(|_| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            let slice = u64::from_be_bytes(arr);
            let sf_quant = ((slice >> 60) & 0x0F) as usize;
            let state = self
                .lms
                .get_mut(c)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;

            for s in 0..valid_frames {
                let shift = 57usize.saturating_sub(s.saturating_mul(3));
                let qr = ((slice >> shift) & 0x07) as usize;
                let predicted = state.predict();
                let dequantized = qoa_dequant(sf_quant, qr);
                let reconstructed = QoaLms::reconstruct(predicted, dequantized);
                state.update(reconstructed, dequantized);
                let dst_idx = s.saturating_mul(ch).saturating_add(c);
                if let Some(dst) = self.slice_buf.get_mut(dst_idx) {
                    *dst = reconstructed;
                }
            }
        }

        self.cur_slice_idx = slice_idx.saturating_add(1);
        self.slice_cursor = 0;
        self.slice_valid_frames = valid_frames;
        Ok(valid_frames)
    }

    fn ensure_slice_ready(&mut self, reader: &mut dyn CodecReadSeek) -> CodecResult<usize> {
        if self.pos_frames >= self.total_frames {
            return Ok(0);
        }
        if !self.frame_loaded {
            self.load_frame_by_idx(reader, self.cur_frame_idx)?;
        }
        loop {
            let avail = self.slice_valid_frames.saturating_sub(self.slice_cursor);
            if avail > 0 {
                return Ok(avail);
            }
            let decoded = self.decode_next_slice()?;
            if decoded > 0 {
                return Ok(decoded);
            }
            let next_idx = self.cur_frame_idx.saturating_add(1);
            self.load_frame_by_idx(reader, next_idx)?;
        }
    }

    fn seek_to_frame(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        target_frame: u64,
    ) -> CodecResult<u64> {
        let clamped = target_frame.min(self.total_frames);
        if clamped == self.total_frames {
            self.pos_frames = clamped;
            self.frame_loaded = false;
            self.slice_cursor = 0;
            self.slice_valid_frames = 0;
            return Ok(clamped);
        }

        let (frame_idx, frame_start_sample) = if self.header_samples > 0 {
            let frame_len_u64 = QOA_FRAME_LEN as u64;
            let idx = clamped / frame_len_u64;
            (idx, idx.saturating_mul(frame_len_u64))
        } else {
            let pos = self
                .streaming_index
                .partition_point(|entry| entry.start_frame <= clamped);
            let idx = pos.saturating_sub(1);
            let entry = self
                .streaming_index
                .get(idx)
                .copied()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::SeekOutOfRange))?;
            (idx as u64, entry.start_frame)
        };

        self.load_frame_by_idx(reader, frame_idx)?;
        let mut to_skip = clamped.saturating_sub(frame_start_sample) as usize;
        while to_skip > 0 {
            let decoded = self.decode_next_slice()?;
            if decoded == 0 {
                return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
            }
            if to_skip < decoded {
                self.slice_cursor = to_skip;
                to_skip = 0;
            } else {
                to_skip = to_skip.saturating_sub(decoded);
                self.slice_cursor = decoded;
            }
        }
        self.pos_frames = clamped;
        Ok(clamped)
    }

    fn decode_frames_i16(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i16],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_req = out_interleaved.len() / ch;
        let target = self
            .total_frames
            .saturating_sub(self.pos_frames)
            .min(max_req as u64) as usize;
        let mut written = 0usize;
        while written < target {
            let avail = self.ensure_slice_ready(reader)?;
            if avail == 0 {
                break;
            }
            let take = avail.min(target.saturating_sub(written));
            let src_start = self.slice_cursor.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = written.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.slice_buf.get(src_start..src_end),
                out_interleaved.get_mut(dst_start..dst_end),
            ) {
                dst.copy_from_slice(src);
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.slice_cursor = self.slice_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    fn decode_frames_f32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [f32],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_req = out_interleaved.len() / ch;
        let target = self
            .total_frames
            .saturating_sub(self.pos_frames)
            .min(max_req as u64) as usize;
        let mut written = 0usize;
        while written < target {
            let avail = self.ensure_slice_ready(reader)?;
            if avail == 0 {
                break;
            }
            let take = avail.min(target.saturating_sub(written));
            let src_start = self.slice_cursor.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = written.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.slice_buf.get(src_start..src_end),
                out_interleaved.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = i16_to_f32(s);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.slice_cursor = self.slice_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    fn decode_frames_i32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_req = out_interleaved.len() / ch;
        let target = self
            .total_frames
            .saturating_sub(self.pos_frames)
            .min(max_req as u64) as usize;
        let mut written = 0usize;
        while written < target {
            let avail = self.ensure_slice_ready(reader)?;
            if avail == 0 {
                break;
            }
            let take = avail.min(target.saturating_sub(written));
            let src_start = self.slice_cursor.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = written.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.slice_buf.get(src_start..src_end),
                out_interleaved.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = i16_to_i32(s);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.slice_cursor = self.slice_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    fn decode_frames_f64(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [f64],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_req = out_interleaved.len() / ch;
        let target = self
            .total_frames
            .saturating_sub(self.pos_frames)
            .min(max_req as u64) as usize;
        let mut written = 0usize;
        while written < target {
            let avail = self.ensure_slice_ready(reader)?;
            if avail == 0 {
                break;
            }
            let take = avail.min(target.saturating_sub(written));
            let src_start = self.slice_cursor.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = written.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.slice_buf.get(src_start..src_end),
                out_interleaved.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = i16_to_f64(s);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.slice_cursor = self.slice_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }
}

/// QOA（Quite OK Audio Format v1.1）ストリーミングデコーダです。
pub struct QoaDecoder<R> {
    reader: R,
    core: QoaDecoderCore,
}

impl<R: CodecRead + CodecSeek> QoaDecoder<R> {
    /// シーク可能なストリームから QOA デコーダを開きます。
    pub fn open(mut reader: R, quota: &CodecQuota) -> CodecResult<Self> {
        let core = QoaDecoderCore::open(&mut reader, quota)?;
        Ok(Self { reader, core })
    }

    /// ファイルヘッダの `samples == 0`（ストリーミングモード）であるかを返します。
    pub const fn is_streaming_header(&self) -> bool {
        self.core.header_samples == 0
    }

    /// ファイルヘッダに記録されていた生の `samples` フィールド値を返します。
    pub const fn raw_header_samples(&self) -> u32 {
        self.core.header_samples
    }

    /// 内部のリーダーを取り出します。
    pub fn into_inner(self) -> R {
        self.reader
    }
}

impl<R: CodecRead + CodecSeek> AudioDecoder for QoaDecoder<R> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.core.info
    }

    fn position_frames(&self) -> u64 {
        self.core.pos_frames
    }

    fn remaining_frames(&self) -> Option<u64> {
        Some(self.core.total_frames.saturating_sub(self.core.pos_frames))
    }

    fn is_finished(&self) -> bool {
        self.core.pos_frames >= self.core.total_frames
    }

    fn decode_frames_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        self.core
            .decode_frames_f32(&mut self.reader, out_interleaved)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        self.core
            .decode_frames_i16(&mut self.reader, out_interleaved)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core
            .decode_frames_i32(&mut self.reader, out_interleaved)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        self.core
            .decode_frames_f64(&mut self.reader, out_interleaved)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        self.core.seek_to_frame(&mut self.reader, target_frame)
    }
}
