use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::aiff::container::parse_aiff_container;
use crate::aiff::ima4::{IMA4_SAMPLES_PER_PACKET, decode_ima4_packet};
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::g711::{alaw_decode_i16, mulaw_decode_i16};
use crate::io::CodecReadSeek;
use crate::pcm::{
    f32_to_i16, f32_to_i32, f64_to_i16, f64_to_i32, i8_pcm_to_f32, i8_pcm_to_f64, i8_pcm_to_i32,
    i16_to_f32, i16_to_f64, i16_to_i32, i24_be_to_i32, i24_le_to_i32, i32_to_f32, i32_to_f64,
    i32_to_i16, sanitize_f32, sanitize_f64, u8_pcm_to_f32, u8_pcm_to_f64, u8_pcm_to_i32,
};
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::{AiffSampleEncoding, AudioStreamInfo};

/// AIFF / AIFF-C ストリーミングデコーダです。
pub struct AiffDecoder<'a> {
    reader: Box<dyn CodecReadSeek + 'a>,
    info: AudioStreamInfo,
    aiff_encoding: AiffSampleEncoding,
    compression_type: Option<[u8; 4]>,
    fver_version: Option<u32>,
    ssnd_offset_field: u32,
    ssnd_block_size: u32,
    data_offset: u64,
    total_frames: u64,
    pos_frames: u64,
    raw_buf: Vec<u8>,
    ima4_decoded: Vec<i16>,
    cached_packet_idx: Option<u64>,
}

impl<'a> AiffDecoder<'a> {
    /// シーク可能なストリームから AIFF / AIFF-C デコーダを開きます。
    pub fn open(mut reader: Box<dyn CodecReadSeek + 'a>, quota: &CodecQuota) -> CodecResult<Self> {
        let parsed = parse_aiff_container(reader.as_mut(), quota)?;
        let info = parsed.info;
        let total_frames = info.total_frames.unwrap_or(0);
        if total_frames > 0 {
            let _ = reader.seek_abs(parsed.data_offset)?;
        }

        let (raw_buf, ima4_decoded) = if parsed.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            let ch = info.channels as usize;
            let pcm_len = IMA4_SAMPLES_PER_PACKET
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
            aiff_encoding: parsed.aiff_encoding,
            compression_type: parsed.compression_type,
            fver_version: parsed.fver_version,
            ssnd_offset_field: parsed.ssnd_offset_field,
            ssnd_block_size: parsed.ssnd_block_size,
            data_offset: parsed.data_offset,
            total_frames,
            pos_frames: 0,
            raw_buf,
            ima4_decoded,
            cached_packet_idx: None,
        })
    }

    /// AIFF / AIFF-C のサンプル符号化種別を返します。
    pub const fn aiff_encoding(&self) -> AiffSampleEncoding {
        self.aiff_encoding
    }

    /// `AIFC` の圧縮タイプ FourCC を返します（標準 `AIFF` は `None`）。
    pub const fn compression_type(&self) -> Option<[u8; 4]> {
        self.compression_type
    }

    /// `FVER` チャンクが存在する場合、そのバージョン値を返します。
    pub const fn fver_version(&self) -> Option<u32> {
        self.fver_version
    }

    /// `SSND` ヘッダの `offset` フィールド値を返します。
    pub const fn ssnd_offset(&self) -> u32 {
        self.ssnd_offset_field
    }

    /// `SSND` ヘッダの `blockSize` フィールド値を返します。
    pub const fn ssnd_block_size(&self) -> u32 {
        self.ssnd_block_size
    }

    fn load_ima4_packet(&mut self, packet_idx: u64) -> CodecResult<()> {
        if self.cached_packet_idx == Some(packet_idx) {
            return Ok(());
        }
        let block_align = self.info.block_align as u64;
        let byte_off = packet_idx
            .checked_mul(block_align)
            .and_then(|v| self.data_offset.checked_add(v))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let _ = self.reader.seek_abs(byte_off)?;
        self.reader.read_exact_bytes(&mut self.raw_buf)?;
        decode_ima4_packet(
            &self.raw_buf,
            self.info.channels as usize,
            &mut self.ima4_decoded,
        )?;
        self.cached_packet_idx = Some(packet_idx);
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

    fn read_bytes2(&self, ch: usize) -> [u8; 2] {
        let off = ch.saturating_mul(2);
        let b0 = self.raw_buf.get(off).copied().unwrap_or(0);
        let b1 = self
            .raw_buf
            .get(off.saturating_add(1))
            .copied()
            .unwrap_or(0);
        [b0, b1]
    }

    fn read_bytes3(&self, ch: usize) -> [u8; 3] {
        let off = ch.saturating_mul(3);
        let b0 = self.raw_buf.get(off).copied().unwrap_or(0);
        let b1 = self
            .raw_buf
            .get(off.saturating_add(1))
            .copied()
            .unwrap_or(0);
        let b2 = self
            .raw_buf
            .get(off.saturating_add(2))
            .copied()
            .unwrap_or(0);
        [b0, b1, b2]
    }

    fn read_bytes4(&self, ch: usize) -> [u8; 4] {
        let off = ch.saturating_mul(4);
        let sub = self.raw_buf.get(off..off.saturating_add(4)).unwrap_or(&[]);
        <[u8; 4]>::try_from(sub).unwrap_or([0u8; 4])
    }

    fn read_bytes8(&self, ch: usize) -> [u8; 8] {
        let off = ch.saturating_mul(8);
        let sub = self.raw_buf.get(off..off.saturating_add(8)).unwrap_or(&[]);
        <[u8; 8]>::try_from(sub).unwrap_or([0u8; 8])
    }

    fn decode_linear_sample_f32(&self, ch: usize) -> f32 {
        match self.aiff_encoding {
            AiffSampleEncoding::LpcmI8 => {
                i8_pcm_to_f32(self.raw_buf.get(ch).copied().unwrap_or(0) as i8)
            }
            AiffSampleEncoding::LpcmU8 => {
                u8_pcm_to_f32(self.raw_buf.get(ch).copied().unwrap_or(128))
            }
            AiffSampleEncoding::LpcmI16Be => i16_to_f32(i16::from_be_bytes(self.read_bytes2(ch))),
            AiffSampleEncoding::LpcmI16Le => i16_to_f32(i16::from_le_bytes(self.read_bytes2(ch))),
            AiffSampleEncoding::LpcmI24Be => i32_to_f32(i24_be_to_i32(self.read_bytes3(ch))),
            AiffSampleEncoding::LpcmI24Le => i32_to_f32(i24_le_to_i32(self.read_bytes3(ch))),
            AiffSampleEncoding::LpcmI32Be => i32_to_f32(i32::from_be_bytes(self.read_bytes4(ch))),
            AiffSampleEncoding::LpcmI32Le => i32_to_f32(i32::from_le_bytes(self.read_bytes4(ch))),
            AiffSampleEncoding::IeeeFloat32Be => {
                sanitize_f32(f32::from_be_bytes(self.read_bytes4(ch)))
            }
            AiffSampleEncoding::IeeeFloat64Be => {
                sanitize_f32(sanitize_f64(f64::from_be_bytes(self.read_bytes8(ch))) as f32)
            }
            AiffSampleEncoding::G711ALaw => i16_to_f32(alaw_decode_i16(
                self.raw_buf.get(ch).copied().unwrap_or(0xD5),
            )),
            AiffSampleEncoding::G711MuLaw => i16_to_f32(mulaw_decode_i16(
                self.raw_buf.get(ch).copied().unwrap_or(0xFF),
            )),
            AiffSampleEncoding::Ima4Adpcm => 0.0,
        }
    }

    fn decode_linear_sample_f64(&self, ch: usize) -> f64 {
        match self.aiff_encoding {
            AiffSampleEncoding::LpcmI8 => {
                i8_pcm_to_f64(self.raw_buf.get(ch).copied().unwrap_or(0) as i8)
            }
            AiffSampleEncoding::LpcmU8 => {
                u8_pcm_to_f64(self.raw_buf.get(ch).copied().unwrap_or(128))
            }
            AiffSampleEncoding::LpcmI16Be => i16_to_f64(i16::from_be_bytes(self.read_bytes2(ch))),
            AiffSampleEncoding::LpcmI16Le => i16_to_f64(i16::from_le_bytes(self.read_bytes2(ch))),
            AiffSampleEncoding::LpcmI24Be => i32_to_f64(i24_be_to_i32(self.read_bytes3(ch))),
            AiffSampleEncoding::LpcmI24Le => i32_to_f64(i24_le_to_i32(self.read_bytes3(ch))),
            AiffSampleEncoding::LpcmI32Be => i32_to_f64(i32::from_be_bytes(self.read_bytes4(ch))),
            AiffSampleEncoding::LpcmI32Le => i32_to_f64(i32::from_le_bytes(self.read_bytes4(ch))),
            AiffSampleEncoding::IeeeFloat32Be => {
                sanitize_f64(sanitize_f32(f32::from_be_bytes(self.read_bytes4(ch))) as f64)
            }
            AiffSampleEncoding::IeeeFloat64Be => {
                sanitize_f64(f64::from_be_bytes(self.read_bytes8(ch)))
            }
            AiffSampleEncoding::G711ALaw => i16_to_f64(alaw_decode_i16(
                self.raw_buf.get(ch).copied().unwrap_or(0xD5),
            )),
            AiffSampleEncoding::G711MuLaw => i16_to_f64(mulaw_decode_i16(
                self.raw_buf.get(ch).copied().unwrap_or(0xFF),
            )),
            AiffSampleEncoding::Ima4Adpcm => 0.0,
        }
    }

    fn decode_linear_sample_i32(&self, ch: usize) -> i32 {
        match self.aiff_encoding {
            AiffSampleEncoding::LpcmI8 => {
                i8_pcm_to_i32(self.raw_buf.get(ch).copied().unwrap_or(0) as i8)
            }
            AiffSampleEncoding::LpcmU8 => {
                u8_pcm_to_i32(self.raw_buf.get(ch).copied().unwrap_or(128))
            }
            AiffSampleEncoding::LpcmI16Be => i16_to_i32(i16::from_be_bytes(self.read_bytes2(ch))),
            AiffSampleEncoding::LpcmI16Le => i16_to_i32(i16::from_le_bytes(self.read_bytes2(ch))),
            AiffSampleEncoding::LpcmI24Be => i24_be_to_i32(self.read_bytes3(ch)),
            AiffSampleEncoding::LpcmI24Le => i24_le_to_i32(self.read_bytes3(ch)),
            AiffSampleEncoding::LpcmI32Be => i32::from_be_bytes(self.read_bytes4(ch)),
            AiffSampleEncoding::LpcmI32Le => i32::from_le_bytes(self.read_bytes4(ch)),
            AiffSampleEncoding::IeeeFloat32Be => f32_to_i32(self.decode_linear_sample_f32(ch)),
            AiffSampleEncoding::IeeeFloat64Be => f64_to_i32(self.decode_linear_sample_f64(ch)),
            AiffSampleEncoding::G711ALaw => i16_to_i32(alaw_decode_i16(
                self.raw_buf.get(ch).copied().unwrap_or(0xD5),
            )),
            AiffSampleEncoding::G711MuLaw => i16_to_i32(mulaw_decode_i16(
                self.raw_buf.get(ch).copied().unwrap_or(0xFF),
            )),
            AiffSampleEncoding::Ima4Adpcm => 0,
        }
    }

    fn decode_linear_sample_i16(&self, ch: usize) -> i16 {
        match self.aiff_encoding {
            AiffSampleEncoding::LpcmI16Be => i16::from_be_bytes(self.read_bytes2(ch)),
            AiffSampleEncoding::LpcmI16Le => i16::from_le_bytes(self.read_bytes2(ch)),
            AiffSampleEncoding::G711ALaw => {
                alaw_decode_i16(self.raw_buf.get(ch).copied().unwrap_or(0xD5))
            }
            AiffSampleEncoding::G711MuLaw => {
                mulaw_decode_i16(self.raw_buf.get(ch).copied().unwrap_or(0xFF))
            }
            AiffSampleEncoding::IeeeFloat32Be => f32_to_i16(self.decode_linear_sample_f32(ch)),
            AiffSampleEncoding::IeeeFloat64Be => f64_to_i16(self.decode_linear_sample_f64(ch)),
            _ => i32_to_i16(self.decode_linear_sample_i32(ch)),
        }
    }

    fn prepare_target(&self, out_len: usize) -> CodecResult<(usize, usize)> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_len % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_len / ch;
        let rem = self.total_frames.saturating_sub(self.pos_frames);
        let target = rem.min(max_frames as u64) as usize;
        Ok((ch, target))
    }

    fn decode_ima4_slice<T: Copy>(
        &mut self,
        ch: usize,
        target: usize,
        out_interleaved: &mut [T],
        convert: fn(i16) -> T,
    ) -> CodecResult<usize> {
        let spb = IMA4_SAMPLES_PER_PACKET as u64;
        let mut written = 0usize;
        while written < target {
            let packet_idx = self.pos_frames / spb;
            let frame_in_pkt = (self.pos_frames % spb) as usize;
            self.load_ima4_packet(packet_idx)?;
            let avail = IMA4_SAMPLES_PER_PACKET.saturating_sub(frame_in_pkt);
            let take = target.saturating_sub(written).min(avail);
            let src_start = frame_in_pkt.saturating_mul(ch);
            let dst_start = written.saturating_mul(ch);
            let count = take.saturating_mul(ch);
            if let (Some(src), Some(dst)) = (
                self.ima4_decoded
                    .get(src_start..src_start.saturating_add(count)),
                out_interleaved.get_mut(dst_start..dst_start.saturating_add(count)),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = convert(s);
                }
            }
            written = written.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
        }
        Ok(written)
    }
}

fn identity_i16(s: i16) -> i16 {
    s
}

impl AudioDecoder for AiffDecoder<'_> {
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
        let (ch, target) = self.prepare_target(out_interleaved.len())?;
        if target == 0 {
            return Ok(0);
        }
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            return self.decode_ima4_slice(ch, target, out_interleaved, i16_to_f32);
        }
        self.ensure_linear_position()?;
        for f in 0..target {
            self.reader.read_exact_bytes(&mut self.raw_buf)?;
            let base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_linear_sample_f32(c);
                if let Some(dst) = out_interleaved.get_mut(base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
        }
        Ok(target)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        let (ch, target) = self.prepare_target(out_interleaved.len())?;
        if target == 0 {
            return Ok(0);
        }
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            return self.decode_ima4_slice(ch, target, out_interleaved, identity_i16);
        }
        self.ensure_linear_position()?;
        for f in 0..target {
            self.reader.read_exact_bytes(&mut self.raw_buf)?;
            let base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_linear_sample_i16(c);
                if let Some(dst) = out_interleaved.get_mut(base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
        }
        Ok(target)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        let (ch, target) = self.prepare_target(out_interleaved.len())?;
        if target == 0 {
            return Ok(0);
        }
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            return self.decode_ima4_slice(ch, target, out_interleaved, i16_to_i32);
        }
        self.ensure_linear_position()?;
        for f in 0..target {
            self.reader.read_exact_bytes(&mut self.raw_buf)?;
            let base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_linear_sample_i32(c);
                if let Some(dst) = out_interleaved.get_mut(base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
        }
        Ok(target)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        let (ch, target) = self.prepare_target(out_interleaved.len())?;
        if target == 0 {
            return Ok(0);
        }
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            return self.decode_ima4_slice(ch, target, out_interleaved, i16_to_f64);
        }
        self.ensure_linear_position()?;
        for f in 0..target {
            self.reader.read_exact_bytes(&mut self.raw_buf)?;
            let base = f.saturating_mul(ch);
            for c in 0..ch {
                let val = self.decode_linear_sample_f64(c);
                if let Some(dst) = out_interleaved.get_mut(base.saturating_add(c)) {
                    *dst = val;
                }
            }
            self.pos_frames = self.pos_frames.saturating_add(1);
        }
        Ok(target)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        let clamped = target_frame.min(self.total_frames);
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            let spb = IMA4_SAMPLES_PER_PACKET as u64;
            if clamped < self.total_frames {
                self.load_ima4_packet(clamped / spb)?;
            }
            self.pos_frames = clamped;
            return Ok(clamped);
        }
        if self.total_frames == 0 {
            self.pos_frames = 0;
            return Ok(0);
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
