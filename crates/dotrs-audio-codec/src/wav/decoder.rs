use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecReadSeek;
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::{AudioStreamInfo, WaveSampleEncoding};
use crate::wav::adpcm_ima::decode_ima_block;
use crate::wav::adpcm_ms::decode_ms_block;
use crate::wav::container::parse_wav_container;
use crate::wav::g711::{alaw_decode_i16, mulaw_decode_i16};
use crate::wav::pcm::{
    f32_to_i16, f32_to_i32, f64_to_i16, f64_to_i32, i16_to_f32, i16_to_f64, i16_to_i32,
    i24_le_to_i32, i32_to_f32, i32_to_f64, i32_to_i16, mask_valid_bits_i32, sanitize_f32,
    sanitize_f64, u8_pcm_to_f32, u8_pcm_to_f64, u8_pcm_to_i32,
};

/// WAV / RF64 / BW64 / Wave64 統合ストリーミングデコーダです。
pub struct WavDecoder<'a> {
    reader: Box<dyn CodecReadSeek + 'a>,
    info: AudioStreamInfo,
    data_offset: u64,
    total_frames: u64,
    pos_frames: u64,
    ms_coeffs: Vec<(i16, i16)>,
    // 1 ブロック分のみのワークバッファ（巨大確保を構造的に防止）
    raw_block_buf: Vec<u8>,
    adpcm_decoded: Vec<i16>,
    cached_block_idx: Option<u64>,
    cached_block_frames: usize,
}

impl<'a> WavDecoder<'a> {
    /// シーク可能なストリームから WAV 系デコーダを開きます。
    pub fn open(mut reader: Box<dyn CodecReadSeek + 'a>, quota: &CodecQuota) -> CodecResult<Self> {
        let parsed = parse_wav_container(reader.as_mut(), quota)?;
        let _ = reader.seek_abs(parsed.data_offset)?;
        let info = parsed.info;
        let total_frames = info.total_frames.unwrap_or(0);
        let (raw_block_buf, adpcm_decoded) = if info.encoding.is_adpcm() {
            let spb = info.samples_per_block as usize;
            let ch = info.channels as usize;
            let pcm_len = spb
                .checked_mul(ch)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
            let pcm_bytes = pcm_len
                .checked_mul(2)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
            quota.validate_decode_alloc_bytes(pcm_bytes)?;
            (vec![0u8; info.block_align as usize], vec![0i16; pcm_len])
        } else {
            (vec![0u8; info.block_align as usize], Vec::new())
        };

        Ok(Self {
            reader,
            info,
            data_offset: parsed.data_offset,
            total_frames,
            pos_frames: 0,
            ms_coeffs: parsed.ms_coeffs,
            raw_block_buf,
            adpcm_decoded,
            cached_block_idx: None,
            cached_block_frames: 0,
        })
    }

    fn load_adpcm_block(&mut self, block_idx: u64) -> CodecResult<()> {
        if self.cached_block_idx == Some(block_idx) {
            return Ok(());
        }
        let block_align = self.info.block_align as u64;
        let byte_off = block_idx
            .checked_mul(block_align)
            .and_then(|v| self.data_offset.checked_add(v))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let _ = self.reader.seek_abs(byte_off)?;
        self.reader.read_exact_bytes(&mut self.raw_block_buf)?;

        let ch = self.info.channels as usize;
        let spb = self.info.samples_per_block as usize;
        match self.info.encoding {
            WaveSampleEncoding::ImaAdpcm => {
                decode_ima_block(&self.raw_block_buf, ch, spb, &mut self.adpcm_decoded)?;
            }
            WaveSampleEncoding::MsAdpcm => {
                decode_ms_block(
                    &self.raw_block_buf,
                    ch,
                    spb,
                    &self.ms_coeffs,
                    &mut self.adpcm_decoded,
                )?;
            }
            _ => return Err(CodecError::from_kind(CodecErrorKind::UnsupportedEncoding)),
        }
        self.cached_block_idx = Some(block_idx);
        self.cached_block_frames = spb;
        Ok(())
    }

    fn ensure_linear_position(&mut self) -> CodecResult<()> {
        let block_align = self.info.block_align as u64;
        let expected = self
            .pos_frames
            .checked_mul(block_align)
            .and_then(|v| self.data_offset.checked_add(v))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if self.reader.position()? != expected {
            let _ = self.reader.seek_abs(expected)?;
        }
        Ok(())
    }

    fn decode_linear_step(&mut self, max_frames: usize) -> CodecResult<usize> {
        let rem = self.total_frames.saturating_sub(self.pos_frames);
        let frames = (rem.min(max_frames as u64)) as usize;
        if frames == 0 {
            return Ok(0);
        }
        self.ensure_linear_position()?;
        Ok(frames)
    }

    fn read_next_linear_frame(&mut self) -> CodecResult<()> {
        self.reader.read_exact_bytes(&mut self.raw_block_buf)
    }

    fn decode_linear_sample_f32(&self, ch: usize) -> f32 {
        let valid_bits = self.info.valid_bits_per_sample;
        match self.info.encoding {
            WaveSampleEncoding::LpcmU8 => {
                u8_pcm_to_f32(self.raw_block_buf.get(ch).copied().unwrap_or(128))
            }
            WaveSampleEncoding::LpcmI16Le => {
                let off = ch.saturating_mul(2);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                i16_to_f32(i16::from_le_bytes([b0, b1]))
            }
            WaveSampleEncoding::LpcmI24Le => {
                let off = ch.saturating_mul(3);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                let b2 = self
                    .raw_block_buf
                    .get(off.saturating_add(2))
                    .copied()
                    .unwrap_or(0);
                i32_to_f32(mask_valid_bits_i32(i24_le_to_i32([b0, b1, b2]), valid_bits))
            }
            WaveSampleEncoding::LpcmI32Le => {
                let off = ch.saturating_mul(4);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                let b2 = self
                    .raw_block_buf
                    .get(off.saturating_add(2))
                    .copied()
                    .unwrap_or(0);
                let b3 = self
                    .raw_block_buf
                    .get(off.saturating_add(3))
                    .copied()
                    .unwrap_or(0);
                i32_to_f32(mask_valid_bits_i32(
                    i32::from_le_bytes([b0, b1, b2, b3]),
                    valid_bits,
                ))
            }
            WaveSampleEncoding::IeeeFloat32Le => {
                let off = ch.saturating_mul(4);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                let b2 = self
                    .raw_block_buf
                    .get(off.saturating_add(2))
                    .copied()
                    .unwrap_or(0);
                let b3 = self
                    .raw_block_buf
                    .get(off.saturating_add(3))
                    .copied()
                    .unwrap_or(0);
                sanitize_f32(f32::from_le_bytes([b0, b1, b2, b3]))
            }
            WaveSampleEncoding::IeeeFloat64Le => {
                let off = ch.saturating_mul(8);
                let sub = self
                    .raw_block_buf
                    .get(off..off.saturating_add(8))
                    .unwrap_or(&[]);
                let arr = <[u8; 8]>::try_from(sub).unwrap_or([0u8; 8]);
                sanitize_f32(sanitize_f64(f64::from_le_bytes(arr)) as f32)
            }
            WaveSampleEncoding::G711ALaw => i16_to_f32(alaw_decode_i16(
                self.raw_block_buf.get(ch).copied().unwrap_or(0xD5),
            )),
            WaveSampleEncoding::G711MuLaw => i16_to_f32(mulaw_decode_i16(
                self.raw_block_buf.get(ch).copied().unwrap_or(0xFF),
            )),
            WaveSampleEncoding::ImaAdpcm | WaveSampleEncoding::MsAdpcm => 0.0,
        }
    }

    fn decode_linear_sample_f64(&self, ch: usize) -> f64 {
        let valid_bits = self.info.valid_bits_per_sample;
        match self.info.encoding {
            WaveSampleEncoding::LpcmU8 => {
                u8_pcm_to_f64(self.raw_block_buf.get(ch).copied().unwrap_or(128))
            }
            WaveSampleEncoding::LpcmI16Le => {
                let off = ch.saturating_mul(2);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                i16_to_f64(i16::from_le_bytes([b0, b1]))
            }
            WaveSampleEncoding::LpcmI24Le => {
                let off = ch.saturating_mul(3);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                let b2 = self
                    .raw_block_buf
                    .get(off.saturating_add(2))
                    .copied()
                    .unwrap_or(0);
                i32_to_f64(mask_valid_bits_i32(i24_le_to_i32([b0, b1, b2]), valid_bits))
            }
            WaveSampleEncoding::LpcmI32Le => {
                let off = ch.saturating_mul(4);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                let b2 = self
                    .raw_block_buf
                    .get(off.saturating_add(2))
                    .copied()
                    .unwrap_or(0);
                let b3 = self
                    .raw_block_buf
                    .get(off.saturating_add(3))
                    .copied()
                    .unwrap_or(0);
                i32_to_f64(mask_valid_bits_i32(
                    i32::from_le_bytes([b0, b1, b2, b3]),
                    valid_bits,
                ))
            }
            WaveSampleEncoding::IeeeFloat32Le => {
                let off = ch.saturating_mul(4);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                let b2 = self
                    .raw_block_buf
                    .get(off.saturating_add(2))
                    .copied()
                    .unwrap_or(0);
                let b3 = self
                    .raw_block_buf
                    .get(off.saturating_add(3))
                    .copied()
                    .unwrap_or(0);
                sanitize_f64(sanitize_f32(f32::from_le_bytes([b0, b1, b2, b3])) as f64)
            }
            WaveSampleEncoding::IeeeFloat64Le => {
                let off = ch.saturating_mul(8);
                let sub = self
                    .raw_block_buf
                    .get(off..off.saturating_add(8))
                    .unwrap_or(&[]);
                let arr = <[u8; 8]>::try_from(sub).unwrap_or([0u8; 8]);
                sanitize_f64(f64::from_le_bytes(arr))
            }
            WaveSampleEncoding::G711ALaw => i16_to_f64(alaw_decode_i16(
                self.raw_block_buf.get(ch).copied().unwrap_or(0xD5),
            )),
            WaveSampleEncoding::G711MuLaw => i16_to_f64(mulaw_decode_i16(
                self.raw_block_buf.get(ch).copied().unwrap_or(0xFF),
            )),
            WaveSampleEncoding::ImaAdpcm | WaveSampleEncoding::MsAdpcm => 0.0,
        }
    }

    fn decode_linear_sample_i32(&self, ch: usize) -> i32 {
        let valid_bits = self.info.valid_bits_per_sample;
        match self.info.encoding {
            WaveSampleEncoding::LpcmU8 => {
                u8_pcm_to_i32(self.raw_block_buf.get(ch).copied().unwrap_or(128))
            }
            WaveSampleEncoding::LpcmI16Le => {
                let off = ch.saturating_mul(2);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                i16_to_i32(i16::from_le_bytes([b0, b1]))
            }
            WaveSampleEncoding::LpcmI24Le => {
                let off = ch.saturating_mul(3);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                let b2 = self
                    .raw_block_buf
                    .get(off.saturating_add(2))
                    .copied()
                    .unwrap_or(0);
                mask_valid_bits_i32(i24_le_to_i32([b0, b1, b2]), valid_bits)
            }
            WaveSampleEncoding::LpcmI32Le => {
                let off = ch.saturating_mul(4);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                let b2 = self
                    .raw_block_buf
                    .get(off.saturating_add(2))
                    .copied()
                    .unwrap_or(0);
                let b3 = self
                    .raw_block_buf
                    .get(off.saturating_add(3))
                    .copied()
                    .unwrap_or(0);
                mask_valid_bits_i32(i32::from_le_bytes([b0, b1, b2, b3]), valid_bits)
            }
            WaveSampleEncoding::IeeeFloat32Le => f32_to_i32(self.decode_linear_sample_f32(ch)),
            WaveSampleEncoding::IeeeFloat64Le => f64_to_i32(self.decode_linear_sample_f64(ch)),
            WaveSampleEncoding::G711ALaw => i16_to_i32(alaw_decode_i16(
                self.raw_block_buf.get(ch).copied().unwrap_or(0xD5),
            )),
            WaveSampleEncoding::G711MuLaw => i16_to_i32(mulaw_decode_i16(
                self.raw_block_buf.get(ch).copied().unwrap_or(0xFF),
            )),
            WaveSampleEncoding::ImaAdpcm | WaveSampleEncoding::MsAdpcm => 0,
        }
    }

    fn decode_linear_sample_i16(&self, ch: usize) -> i16 {
        match self.info.encoding {
            WaveSampleEncoding::LpcmI16Le => {
                let off = ch.saturating_mul(2);
                let b0 = self.raw_block_buf.get(off).copied().unwrap_or(0);
                let b1 = self
                    .raw_block_buf
                    .get(off.saturating_add(1))
                    .copied()
                    .unwrap_or(0);
                i16::from_le_bytes([b0, b1])
            }
            WaveSampleEncoding::G711ALaw => {
                alaw_decode_i16(self.raw_block_buf.get(ch).copied().unwrap_or(0xD5))
            }
            WaveSampleEncoding::G711MuLaw => {
                mulaw_decode_i16(self.raw_block_buf.get(ch).copied().unwrap_or(0xFF))
            }
            WaveSampleEncoding::IeeeFloat32Le => f32_to_i16(self.decode_linear_sample_f32(ch)),
            WaveSampleEncoding::IeeeFloat64Le => f64_to_i16(self.decode_linear_sample_f64(ch)),
            _ => i32_to_i16(self.decode_linear_sample_i32(ch)),
        }
    }
}

impl AudioDecoder for WavDecoder<'_> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.info
    }

    fn position_frames(&self) -> u64 {
        self.pos_frames
    }

    fn remaining_frames(&self) -> Option<u64> {
        Some(self.total_frames.saturating_sub(self.pos_frames))
    }

    fn is_finished(&self) -> bool {
        self.pos_frames >= self.total_frames
    }

    fn decode_frames_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let rem = self.total_frames.saturating_sub(self.pos_frames);
        let target = rem.min(max_frames as u64) as usize;
        if target == 0 {
            return Ok(0);
        }

        if self.info.encoding.is_adpcm() {
            let spb = self.info.samples_per_block as u64;
            let mut written = 0usize;
            while written < target {
                let block_idx = self.pos_frames / spb;
                let frame_in_block = (self.pos_frames % spb) as usize;
                self.load_adpcm_block(block_idx)?;
                let avail = self.cached_block_frames.saturating_sub(frame_in_block);
                let take = target.saturating_sub(written).min(avail);
                let src_start = frame_in_block.saturating_mul(ch);
                let dst_start = written.saturating_mul(ch);
                let count = take.saturating_mul(ch);
                if let (Some(src), Some(dst)) = (
                    self.adpcm_decoded
                        .get(src_start..src_start.saturating_add(count)),
                    out_interleaved.get_mut(dst_start..dst_start.saturating_add(count)),
                ) {
                    for (d, &s) in dst.iter_mut().zip(src.iter()) {
                        *d = i16_to_f32(s);
                    }
                }
                written = written.saturating_add(take);
                self.pos_frames = self.pos_frames.saturating_add(take as u64);
            }
            return Ok(written);
        }

        let frames = self.decode_linear_step(target)?;
        for f in 0..frames {
            self.read_next_linear_frame()?;
            let dst_base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_linear_sample_f32(c);
                if let Some(dst) = out_interleaved.get_mut(dst_base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
        }
        Ok(frames)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let rem = self.total_frames.saturating_sub(self.pos_frames);
        let target = rem.min(max_frames as u64) as usize;
        if target == 0 {
            return Ok(0);
        }

        if self.info.encoding.is_adpcm() {
            let spb = self.info.samples_per_block as u64;
            let mut written = 0usize;
            while written < target {
                let block_idx = self.pos_frames / spb;
                let frame_in_block = (self.pos_frames % spb) as usize;
                self.load_adpcm_block(block_idx)?;
                let avail = self.cached_block_frames.saturating_sub(frame_in_block);
                let take = target.saturating_sub(written).min(avail);
                let src_start = frame_in_block.saturating_mul(ch);
                let dst_start = written.saturating_mul(ch);
                let count = take.saturating_mul(ch);
                if let (Some(src), Some(dst)) = (
                    self.adpcm_decoded
                        .get(src_start..src_start.saturating_add(count)),
                    out_interleaved.get_mut(dst_start..dst_start.saturating_add(count)),
                ) {
                    dst.copy_from_slice(src);
                }
                written = written.saturating_add(take);
                self.pos_frames = self.pos_frames.saturating_add(take as u64);
            }
            return Ok(written);
        }

        let frames = self.decode_linear_step(target)?;
        for f in 0..frames {
            self.read_next_linear_frame()?;
            let dst_base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_linear_sample_i16(c);
                if let Some(dst) = out_interleaved.get_mut(dst_base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
        }
        Ok(frames)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let rem = self.total_frames.saturating_sub(self.pos_frames);
        let target = rem.min(max_frames as u64) as usize;
        if target == 0 {
            return Ok(0);
        }

        if self.info.encoding.is_adpcm() {
            let spb = self.info.samples_per_block as u64;
            let mut written = 0usize;
            while written < target {
                let block_idx = self.pos_frames / spb;
                let frame_in_block = (self.pos_frames % spb) as usize;
                self.load_adpcm_block(block_idx)?;
                let avail = self.cached_block_frames.saturating_sub(frame_in_block);
                let take = target.saturating_sub(written).min(avail);
                let src_start = frame_in_block.saturating_mul(ch);
                let dst_start = written.saturating_mul(ch);
                let count = take.saturating_mul(ch);
                if let (Some(src), Some(dst)) = (
                    self.adpcm_decoded
                        .get(src_start..src_start.saturating_add(count)),
                    out_interleaved.get_mut(dst_start..dst_start.saturating_add(count)),
                ) {
                    for (d, &s) in dst.iter_mut().zip(src.iter()) {
                        *d = i16_to_i32(s);
                    }
                }
                written = written.saturating_add(take);
                self.pos_frames = self.pos_frames.saturating_add(take as u64);
            }
            return Ok(written);
        }

        let frames = self.decode_linear_step(target)?;
        for f in 0..frames {
            self.read_next_linear_frame()?;
            let dst_base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_linear_sample_i32(c);
                if let Some(dst) = out_interleaved.get_mut(dst_base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
        }
        Ok(frames)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let rem = self.total_frames.saturating_sub(self.pos_frames);
        let target = rem.min(max_frames as u64) as usize;
        if target == 0 {
            return Ok(0);
        }

        if self.info.encoding.is_adpcm() {
            let spb = self.info.samples_per_block as u64;
            let mut written = 0usize;
            while written < target {
                let block_idx = self.pos_frames / spb;
                let frame_in_block = (self.pos_frames % spb) as usize;
                self.load_adpcm_block(block_idx)?;
                let avail = self.cached_block_frames.saturating_sub(frame_in_block);
                let take = target.saturating_sub(written).min(avail);
                let src_start = frame_in_block.saturating_mul(ch);
                let dst_start = written.saturating_mul(ch);
                let count = take.saturating_mul(ch);
                if let (Some(src), Some(dst)) = (
                    self.adpcm_decoded
                        .get(src_start..src_start.saturating_add(count)),
                    out_interleaved.get_mut(dst_start..dst_start.saturating_add(count)),
                ) {
                    for (d, &s) in dst.iter_mut().zip(src.iter()) {
                        *d = i16_to_f64(s);
                    }
                }
                written = written.saturating_add(take);
                self.pos_frames = self.pos_frames.saturating_add(take as u64);
            }
            return Ok(written);
        }

        let frames = self.decode_linear_step(target)?;
        for f in 0..frames {
            self.read_next_linear_frame()?;
            let dst_base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_linear_sample_f64(c);
                if let Some(dst) = out_interleaved.get_mut(dst_base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
        }
        Ok(frames)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        let clamped = target_frame.min(self.total_frames);
        if self.info.encoding.is_adpcm() {
            let spb = self.info.samples_per_block as u64;
            if clamped < self.total_frames {
                let block_idx = clamped / spb;
                self.load_adpcm_block(block_idx)?;
            }
            self.pos_frames = clamped;
            return Ok(clamped);
        }

        let block_align = self.info.block_align as u64;
        let byte_off = clamped
            .checked_mul(block_align)
            .and_then(|v| self.data_offset.checked_add(v))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let _ = self.reader.seek_abs(byte_off)?;
        self.pos_frames = clamped;
        Ok(clamped)
    }
}
