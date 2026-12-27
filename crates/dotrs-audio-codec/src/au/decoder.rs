use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::au::header::parse_au_header;
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::g711::{alaw_decode_i16, mulaw_decode_i16};
use crate::io::CodecReadSeek;
use crate::pcm::{
    f32_to_i16, f32_to_i32, f64_to_i16, f64_to_i32, i8_pcm_to_f32, i8_pcm_to_f64, i8_pcm_to_i32,
    i16_to_f32, i16_to_f64, i16_to_i32, i24_be_to_i32, i32_to_f32, i32_to_f64, i32_to_i16,
    sanitize_f32, sanitize_f64,
};
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::{AuSampleEncoding, AudioStreamInfo};

/// Sun Microsystems / NeXT `.au` / `.snd` ストリーミングデコーダです。
pub struct AuDecoder<'a> {
    reader: Box<dyn CodecReadSeek + 'a>,
    info: AudioStreamInfo,
    au_encoding: AuSampleEncoding,
    raw_data_size: u32,
    data_offset: u64,
    total_frames: Option<u64>,
    max_frames: u64,
    pos_frames: u64,
    eof_reached: bool,
    annotation: Vec<u8>,
    frame_buf: Vec<u8>,
}

impl<'a> AuDecoder<'a> {
    /// シーク可能なストリームから AU / SND デコーダを開きます。
    pub fn open(mut reader: Box<dyn CodecReadSeek + 'a>, quota: &CodecQuota) -> CodecResult<Self> {
        let parsed = parse_au_header(reader.as_mut(), quota)?;
        let _ = reader.seek_abs(parsed.data_offset)?;
        let frame_buf = vec![0u8; parsed.info.block_align as usize];
        let eof_reached = parsed.info.total_frames == Some(0);
        Ok(Self {
            reader,
            info: parsed.info,
            au_encoding: parsed.au_encoding,
            raw_data_size: parsed.raw_data_size,
            data_offset: parsed.data_offset,
            total_frames: parsed.info.total_frames,
            max_frames: quota.max_frames(),
            pos_frames: 0,
            eof_reached,
            annotation: parsed.annotation,
            frame_buf,
        })
    }

    /// ヘッダのアノテーションバイト列（末尾 NUL パディング除去済み）を返します。
    pub fn annotation_bytes(&self) -> &[u8] {
        &self.annotation
    }

    /// ヘッダのアノテーションを UTF-8 文字列として返します（非 UTF-8 時は `None`）。
    pub fn annotation_str(&self) -> Option<&str> {
        core::str::from_utf8(&self.annotation).ok()
    }

    /// AU 固有のサンプル符号化種別を返します。
    pub const fn au_encoding(&self) -> AuSampleEncoding {
        self.au_encoding
    }

    /// ヘッダに格納されていた生の `data_size` 値（未定時は `AU_UNKNOWN_SIZE`）を返します。
    pub const fn raw_data_size(&self) -> u32 {
        self.raw_data_size
    }

    fn ensure_position(&mut self) -> CodecResult<()> {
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

    fn prepare_target(&self, out_len: usize) -> CodecResult<(usize, usize)> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_len % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_req = out_len / ch;
        let target = match self.total_frames {
            Some(total) => total.saturating_sub(self.pos_frames).min(max_req as u64) as usize,
            None => {
                if self.eof_reached {
                    0
                } else {
                    max_req
                }
            }
        };
        Ok((ch, target))
    }

    fn read_next_frame(&mut self) -> CodecResult<bool> {
        if self.total_frames.is_some() {
            self.reader.read_exact_bytes(&mut self.frame_buf)?;
            return Ok(true);
        }
        let first_n = self.reader.read_up_to(&mut self.frame_buf)?;
        if first_n == 0 {
            self.eof_reached = true;
            return Ok(false);
        }
        if first_n < self.frame_buf.len() {
            let Some(rest) = self.frame_buf.get_mut(first_n..) else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            };
            self.reader.read_exact_bytes(rest)?;
        }
        let next_frames = self
            .pos_frames
            .checked_add(1)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if next_frames > self.max_frames {
            return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
        }
        Ok(true)
    }

    fn read_bytes2(&self, ch: usize) -> [u8; 2] {
        let off = ch.saturating_mul(2);
        let b0 = self.frame_buf.get(off).copied().unwrap_or(0);
        let b1 = self
            .frame_buf
            .get(off.saturating_add(1))
            .copied()
            .unwrap_or(0);
        [b0, b1]
    }

    fn read_bytes3(&self, ch: usize) -> [u8; 3] {
        let off = ch.saturating_mul(3);
        let b0 = self.frame_buf.get(off).copied().unwrap_or(0);
        let b1 = self
            .frame_buf
            .get(off.saturating_add(1))
            .copied()
            .unwrap_or(0);
        let b2 = self
            .frame_buf
            .get(off.saturating_add(2))
            .copied()
            .unwrap_or(0);
        [b0, b1, b2]
    }

    fn read_bytes4(&self, ch: usize) -> [u8; 4] {
        let off = ch.saturating_mul(4);
        let sub = self
            .frame_buf
            .get(off..off.saturating_add(4))
            .unwrap_or(&[]);
        <[u8; 4]>::try_from(sub).unwrap_or([0u8; 4])
    }

    fn read_bytes8(&self, ch: usize) -> [u8; 8] {
        let off = ch.saturating_mul(8);
        let sub = self
            .frame_buf
            .get(off..off.saturating_add(8))
            .unwrap_or(&[]);
        <[u8; 8]>::try_from(sub).unwrap_or([0u8; 8])
    }

    fn decode_sample_f32(&self, ch: usize) -> f32 {
        match self.au_encoding {
            AuSampleEncoding::G711MuLaw => i16_to_f32(mulaw_decode_i16(
                self.frame_buf.get(ch).copied().unwrap_or(0xFF),
            )),
            AuSampleEncoding::LpcmI8 => {
                i8_pcm_to_f32(self.frame_buf.get(ch).copied().unwrap_or(0) as i8)
            }
            AuSampleEncoding::LpcmI16Be => i16_to_f32(i16::from_be_bytes(self.read_bytes2(ch))),
            AuSampleEncoding::LpcmI24Be => i32_to_f32(i24_be_to_i32(self.read_bytes3(ch))),
            AuSampleEncoding::LpcmI32Be => i32_to_f32(i32::from_be_bytes(self.read_bytes4(ch))),
            AuSampleEncoding::IeeeFloat32Be => {
                sanitize_f32(f32::from_be_bytes(self.read_bytes4(ch)))
            }
            AuSampleEncoding::IeeeFloat64Be => {
                sanitize_f32(sanitize_f64(f64::from_be_bytes(self.read_bytes8(ch))) as f32)
            }
            AuSampleEncoding::G711ALaw => i16_to_f32(alaw_decode_i16(
                self.frame_buf.get(ch).copied().unwrap_or(0xD5),
            )),
        }
    }

    fn decode_sample_f64(&self, ch: usize) -> f64 {
        match self.au_encoding {
            AuSampleEncoding::G711MuLaw => i16_to_f64(mulaw_decode_i16(
                self.frame_buf.get(ch).copied().unwrap_or(0xFF),
            )),
            AuSampleEncoding::LpcmI8 => {
                i8_pcm_to_f64(self.frame_buf.get(ch).copied().unwrap_or(0) as i8)
            }
            AuSampleEncoding::LpcmI16Be => i16_to_f64(i16::from_be_bytes(self.read_bytes2(ch))),
            AuSampleEncoding::LpcmI24Be => i32_to_f64(i24_be_to_i32(self.read_bytes3(ch))),
            AuSampleEncoding::LpcmI32Be => i32_to_f64(i32::from_be_bytes(self.read_bytes4(ch))),
            AuSampleEncoding::IeeeFloat32Be => {
                sanitize_f64(sanitize_f32(f32::from_be_bytes(self.read_bytes4(ch))) as f64)
            }
            AuSampleEncoding::IeeeFloat64Be => {
                sanitize_f64(f64::from_be_bytes(self.read_bytes8(ch)))
            }
            AuSampleEncoding::G711ALaw => i16_to_f64(alaw_decode_i16(
                self.frame_buf.get(ch).copied().unwrap_or(0xD5),
            )),
        }
    }

    fn decode_sample_i32(&self, ch: usize) -> i32 {
        match self.au_encoding {
            AuSampleEncoding::G711MuLaw => i16_to_i32(mulaw_decode_i16(
                self.frame_buf.get(ch).copied().unwrap_or(0xFF),
            )),
            AuSampleEncoding::LpcmI8 => {
                i8_pcm_to_i32(self.frame_buf.get(ch).copied().unwrap_or(0) as i8)
            }
            AuSampleEncoding::LpcmI16Be => i16_to_i32(i16::from_be_bytes(self.read_bytes2(ch))),
            AuSampleEncoding::LpcmI24Be => i24_be_to_i32(self.read_bytes3(ch)),
            AuSampleEncoding::LpcmI32Be => i32::from_be_bytes(self.read_bytes4(ch)),
            AuSampleEncoding::IeeeFloat32Be => f32_to_i32(self.decode_sample_f32(ch)),
            AuSampleEncoding::IeeeFloat64Be => f64_to_i32(self.decode_sample_f64(ch)),
            AuSampleEncoding::G711ALaw => i16_to_i32(alaw_decode_i16(
                self.frame_buf.get(ch).copied().unwrap_or(0xD5),
            )),
        }
    }

    fn decode_sample_i16(&self, ch: usize) -> i16 {
        match self.au_encoding {
            AuSampleEncoding::G711MuLaw => {
                mulaw_decode_i16(self.frame_buf.get(ch).copied().unwrap_or(0xFF))
            }
            AuSampleEncoding::G711ALaw => {
                alaw_decode_i16(self.frame_buf.get(ch).copied().unwrap_or(0xD5))
            }
            AuSampleEncoding::LpcmI16Be => i16::from_be_bytes(self.read_bytes2(ch)),
            AuSampleEncoding::IeeeFloat32Be => f32_to_i16(self.decode_sample_f32(ch)),
            AuSampleEncoding::IeeeFloat64Be => f64_to_i16(self.decode_sample_f64(ch)),
            _ => i32_to_i16(self.decode_sample_i32(ch)),
        }
    }
}

impl AudioDecoder for AuDecoder<'_> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.info
    }

    fn position_frames(&self) -> u64 {
        self.pos_frames
    }

    fn remaining_frames(&self) -> Option<u64> {
        self.total_frames
            .map(|total| total.saturating_sub(self.pos_frames))
    }

    fn is_finished(&self) -> bool {
        match self.total_frames {
            Some(total) => self.pos_frames >= total,
            None => self.eof_reached,
        }
    }

    fn decode_frames_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        let (ch, target) = self.prepare_target(out_interleaved.len())?;
        if target == 0 {
            return Ok(0);
        }
        self.ensure_position()?;
        let mut written = 0usize;
        for f in 0..target {
            if !self.read_next_frame()? {
                break;
            }
            let base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_sample_f32(c);
                if let Some(dst) = out_interleaved.get_mut(base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
            written = written.saturating_add(1);
        }
        Ok(written)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        let (ch, target) = self.prepare_target(out_interleaved.len())?;
        if target == 0 {
            return Ok(0);
        }
        self.ensure_position()?;
        let mut written = 0usize;
        for f in 0..target {
            if !self.read_next_frame()? {
                break;
            }
            let base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_sample_i16(c);
                if let Some(dst) = out_interleaved.get_mut(base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
            written = written.saturating_add(1);
        }
        Ok(written)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        let (ch, target) = self.prepare_target(out_interleaved.len())?;
        if target == 0 {
            return Ok(0);
        }
        self.ensure_position()?;
        let mut written = 0usize;
        for f in 0..target {
            if !self.read_next_frame()? {
                break;
            }
            let base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_sample_i32(c);
                if let Some(dst) = out_interleaved.get_mut(base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
            written = written.saturating_add(1);
        }
        Ok(written)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        let (ch, target) = self.prepare_target(out_interleaved.len())?;
        if target == 0 {
            return Ok(0);
        }
        self.ensure_position()?;
        let mut written = 0usize;
        for f in 0..target {
            if !self.read_next_frame()? {
                break;
            }
            let base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_sample_f64(c);
                if let Some(dst) = out_interleaved.get_mut(base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
            written = written.saturating_add(1);
        }
        Ok(written)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        let clamped = match self.total_frames {
            Some(total) => target_frame.min(total),
            None => target_frame,
        };
        let block_align = self.info.block_align as u64;
        let byte_off = clamped
            .checked_mul(block_align)
            .and_then(|v| self.data_offset.checked_add(v))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let _ = self.reader.seek_abs(byte_off)?;
        self.pos_frames = clamped;
        self.eof_reached = self.total_frames == Some(clamped);
        Ok(clamped)
    }
}
