use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecWriteSeek, write_zeros};
use crate::probe::{GUID_W64_RIFF, GUID_W64_WAVE};
use crate::traits::AudioEncoder;
use crate::types::{
    AudioStreamInfo, ContainerFormat, WavContainerMode, WavEncodeOptions, WaveSampleEncoding,
};
use crate::wav::adpcm_ima::{
    DEFAULT_IMA_ADPCM_SAMPLES_PER_BLOCK, ImaAdpcmEncoderState, compute_ima_block_align,
};
use crate::wav::adpcm_ms::{
    DEFAULT_MS_ADPCM_SAMPLES_PER_BLOCK, compute_ms_block_align, encode_ms_block,
};
use crate::wav::container::{
    GUID_W64_DATA, GUID_W64_FACT, GUID_W64_FMT, build_fmt_payload, w64_pad_len, write_ds64_payload,
};
use crate::wav::g711::{alaw_encode_i16, mulaw_encode_i16};
use crate::wav::pcm::{
    f32_to_i16, f32_to_i32, f64_to_i16, f64_to_i32, i16_to_i32, i32_to_i16, i32_to_i24_le,
    i32_to_u8_pcm, mask_valid_bits_i32, sanitize_f32, sanitize_f64,
};

fn build_validated_info(options: &WavEncodeOptions) -> CodecResult<AudioStreamInfo> {
    let quota = options.quota();
    let sample_rate = options.sample_rate();
    let channels = options.channels();
    quota.validate_sample_rate(sample_rate)?;
    quota.validate_channels(channels)?;

    let encoding = options.encoding();
    let bits_per_sample = encoding.bits_per_sample();
    let valid_bits = options.valid_bits_per_sample().unwrap_or(bits_per_sample);
    if valid_bits == 0 || valid_bits > bits_per_sample {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
    }

    let (block_align, samples_per_block) = match encoding {
        WaveSampleEncoding::ImaAdpcm => {
            let spb = options
                .adpcm_samples_per_block()
                .unwrap_or(DEFAULT_IMA_ADPCM_SAMPLES_PER_BLOCK);
            let ba = compute_ima_block_align(channels, spb)?;
            (ba, spb as u32)
        }
        WaveSampleEncoding::MsAdpcm => {
            let spb = options
                .adpcm_samples_per_block()
                .unwrap_or(DEFAULT_MS_ADPCM_SAMPLES_PER_BLOCK);
            let ba = compute_ms_block_align(channels, spb)?;
            (ba, spb as u32)
        }
        _ => {
            let bps = encoding.fixed_bytes_per_sample().unwrap_or(1) as u32;
            let ba = (channels as u32)
                .checked_mul(bps)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            (ba, 1)
        }
    };
    quota.validate_block_align(block_align)?;

    let is_extensible = options.is_extensible()
        || (encoding == WaveSampleEncoding::LpcmI32Le && valid_bits < 32)
        || (options.channel_mask().is_some() && !encoding.is_adpcm());
    let channel_mask = options
        .channel_mask()
        .unwrap_or_else(|| AudioStreamInfo::default_channel_mask(channels));
    let container = match options.container_mode() {
        WavContainerMode::Wav | WavContainerMode::AutoRf64 => ContainerFormat::Wav,
        WavContainerMode::Rf64 => ContainerFormat::Rf64,
        WavContainerMode::Wave64 => ContainerFormat::Wave64,
    };

    Ok(AudioStreamInfo {
        container,
        encoding,
        sample_rate,
        channels,
        bits_per_sample,
        valid_bits_per_sample: valid_bits,
        channel_mask,
        block_align,
        samples_per_block,
        total_frames: Some(0),
        data_byte_len: 0,
        is_extensible,
    })
}

/// WAV / RF64 / AutoRf64 / Wave64 ストリーミングエンコーダです。
pub struct WavEncoder<'a> {
    writer: Box<dyn CodecWriteSeek + 'a>,
    mode: WavContainerMode,
    info: AudioStreamInfo,
    max_frames: u64,
    written_frames: u64,
    data_bytes: u64,
    finalized: bool,
    // ヘッダ書き戻し位置
    ds64_or_junk_payload_pos: Option<u64>,
    fact_payload_pos: Option<u64>,
    data_size_pos: u64,
    data_start_pos: u64,
    // ADPCM 端数ブロックバッファ
    ima_state: Option<ImaAdpcmEncoderState>,
    adpcm_pending: Vec<i16>,
    adpcm_block_buf: Vec<u8>,
}

impl<'a> WavEncoder<'a> {
    /// シーク可能なライターへ WAV 系エンコーダを作成し、予約ヘッダを書き出します。
    pub fn create(
        mut writer: Box<dyn CodecWriteSeek + 'a>,
        options: &WavEncodeOptions,
    ) -> CodecResult<Self> {
        let info = build_validated_info(options)?;
        let mode = options.container_mode();
        let max_frames = options.quota().max_frames();
        let ima_state = if info.encoding == WaveSampleEncoding::ImaAdpcm {
            Some(ImaAdpcmEncoderState::create(
                info.channels,
                info.samples_per_block as u16,
            )?)
        } else {
            None
        };
        let adpcm_block_buf = if info.encoding.is_adpcm() {
            vec![0u8; info.block_align as usize]
        } else {
            Vec::new()
        };

        let mut ds64_or_junk_payload_pos = None;
        let mut fact_payload_pos = None;
        let data_size_pos;
        let data_start_pos;

        if mode == WavContainerMode::Wave64 {
            writer.write_all_bytes(&GUID_W64_RIFF)?;
            writer.write_all_bytes(&0u64.to_le_bytes())?;
            writer.write_all_bytes(&GUID_W64_WAVE)?;

            let fmt_payload = build_fmt_payload(&info);
            let fmt_size = 24u64.saturating_add(fmt_payload.len() as u64);
            writer.write_all_bytes(&GUID_W64_FMT)?;
            writer.write_all_bytes(&fmt_size.to_le_bytes())?;
            writer.write_all_bytes(&fmt_payload)?;
            write_zeros(writer.as_mut(), w64_pad_len(fmt_size))?;

            if info.encoding.requires_fact_chunk() || info.is_extensible {
                writer.write_all_bytes(&GUID_W64_FACT)?;
                writer.write_all_bytes(&32u64.to_le_bytes())?;
                fact_payload_pos = Some(writer.position()?);
                writer.write_all_bytes(&0u64.to_le_bytes())?;
            }

            writer.write_all_bytes(&GUID_W64_DATA)?;
            data_size_pos = writer.position()?;
            writer.write_all_bytes(&0u64.to_le_bytes())?;
            data_start_pos = writer.position()?;
        } else {
            match mode {
                WavContainerMode::Wav => {
                    writer.write_all_bytes(b"RIFF")?;
                    writer.write_all_bytes(&0u32.to_le_bytes())?;
                    writer.write_all_bytes(b"WAVE")?;
                }
                WavContainerMode::AutoRf64 => {
                    writer.write_all_bytes(b"RIFF")?;
                    writer.write_all_bytes(&0u32.to_le_bytes())?;
                    writer.write_all_bytes(b"WAVE")?;
                    writer.write_all_bytes(b"JUNK")?;
                    writer.write_all_bytes(&28u32.to_le_bytes())?;
                    ds64_or_junk_payload_pos = Some(writer.position()?);
                    write_ds64_payload(writer.as_mut(), 0, 0, 0)?;
                }
                WavContainerMode::Rf64 => {
                    writer.write_all_bytes(b"RF64")?;
                    writer.write_all_bytes(&u32::MAX.to_le_bytes())?;
                    writer.write_all_bytes(b"WAVE")?;
                    writer.write_all_bytes(b"ds64")?;
                    writer.write_all_bytes(&28u32.to_le_bytes())?;
                    ds64_or_junk_payload_pos = Some(writer.position()?);
                    write_ds64_payload(writer.as_mut(), 0, 0, 0)?;
                }
                WavContainerMode::Wave64 => {}
            }

            let fmt_payload = build_fmt_payload(&info);
            writer.write_all_bytes(b"fmt ")?;
            writer.write_all_bytes(&(fmt_payload.len() as u32).to_le_bytes())?;
            writer.write_all_bytes(&fmt_payload)?;
            if (fmt_payload.len() & 1) == 1 {
                write_zeros(writer.as_mut(), 1)?;
            }

            if info.encoding.requires_fact_chunk() || info.is_extensible {
                writer.write_all_bytes(b"fact")?;
                writer.write_all_bytes(&4u32.to_le_bytes())?;
                fact_payload_pos = Some(writer.position()?);
                writer.write_all_bytes(&0u32.to_le_bytes())?;
            }

            writer.write_all_bytes(b"data")?;
            data_size_pos = writer.position()?;
            writer.write_all_bytes(&0u32.to_le_bytes())?;
            data_start_pos = writer.position()?;
        }

        Ok(Self {
            writer,
            mode,
            info,
            max_frames,
            written_frames: 0,
            data_bytes: 0,
            finalized: false,
            ds64_or_junk_payload_pos,
            fact_payload_pos,
            data_size_pos,
            data_start_pos,
            ima_state,
            adpcm_pending: Vec::new(),
            adpcm_block_buf,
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
        Ok(())
    }

    fn flush_one_adpcm_block(&mut self) -> CodecResult<()> {
        let ch = self.info.channels as usize;
        let spb = self.info.samples_per_block as usize;
        let need_samples = spb.saturating_mul(ch);
        if self.adpcm_pending.len() < need_samples {
            self.adpcm_pending.resize(need_samples, 0);
        }
        let block_align = self.info.block_align as usize;
        match self.info.encoding {
            WaveSampleEncoding::ImaAdpcm => {
                if let Some(state) = self.ima_state.as_mut() {
                    state.encode_block(&self.adpcm_pending, &mut self.adpcm_block_buf)?;
                }
            }
            WaveSampleEncoding::MsAdpcm => {
                encode_ms_block(
                    &self.adpcm_pending,
                    ch,
                    spb,
                    block_align,
                    &mut self.adpcm_block_buf,
                )?;
            }
            _ => return Ok(()),
        }
        self.writer.write_all_bytes(&self.adpcm_block_buf)?;
        self.data_bytes = self
            .data_bytes
            .checked_add(block_align as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.adpcm_pending.clear();
        Ok(())
    }

    fn push_adpcm_i16(&mut self, samples: &[i16]) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        let frames = samples.len() / ch;
        self.check_add_frames(frames as u64)?;
        let need_samples = (self.info.samples_per_block as usize).saturating_mul(ch);
        let mut off = 0usize;
        while off < samples.len() {
            let space = need_samples.saturating_sub(self.adpcm_pending.len());
            let take = samples.len().saturating_sub(off).min(space);
            if let Some(src) = samples.get(off..off.saturating_add(take)) {
                self.adpcm_pending.extend_from_slice(src);
            }
            off = off.saturating_add(take);
            if self.adpcm_pending.len() == need_samples {
                self.flush_one_adpcm_block()?;
            }
        }
        self.written_frames = self.written_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    fn encode_linear_bytes_checked(&mut self, bytes: &[u8], frames: u64) -> CodecResult<()> {
        self.writer.write_all_bytes(bytes)?;
        self.data_bytes = self
            .data_bytes
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.written_frames = self.written_frames.saturating_add(frames);
        Ok(())
    }
}

impl AudioEncoder for WavEncoder<'_> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.info
    }

    fn written_frames(&self) -> u64 {
        self.written_frames
    }

    fn is_finalized(&self) -> bool {
        self.finalized
    }

    fn encode_frames_f32(&mut self, interleaved: &[f32]) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        self.check_add_frames(frames as u64)?;
        if self.info.encoding.is_adpcm() {
            let mut tmp = Vec::with_capacity(interleaved.len().min(1_024));
            for &s in interleaved {
                tmp.push(f32_to_i16(s));
            }
            return self.push_adpcm_i16(&tmp);
        }

        let valid_bits = self.info.valid_bits_per_sample;
        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(4).min(4_096));
        for &s in interleaved {
            match self.info.encoding {
                WaveSampleEncoding::LpcmU8 => buf.push(i32_to_u8_pcm(f32_to_i32(s))),
                WaveSampleEncoding::LpcmI16Le => {
                    buf.extend_from_slice(&f32_to_i16(s).to_le_bytes())
                }
                WaveSampleEncoding::LpcmI24Le => {
                    let v = mask_valid_bits_i32(f32_to_i32(s), valid_bits);
                    buf.extend_from_slice(&i32_to_i24_le(v));
                }
                WaveSampleEncoding::LpcmI32Le => {
                    let v = mask_valid_bits_i32(f32_to_i32(s), valid_bits);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                WaveSampleEncoding::IeeeFloat32Le => {
                    buf.extend_from_slice(&sanitize_f32(s).to_bits().to_le_bytes());
                }
                WaveSampleEncoding::IeeeFloat64Le => {
                    buf.extend_from_slice(&sanitize_f64(sanitize_f32(s) as f64).to_le_bytes());
                }
                WaveSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(f32_to_i16(s))),
                WaveSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(f32_to_i16(s))),
                WaveSampleEncoding::ImaAdpcm | WaveSampleEncoding::MsAdpcm => {}
            }
            if buf.len() >= 4_096 {
                self.writer.write_all_bytes(&buf)?;
                self.data_bytes = self.data_bytes.saturating_add(buf.len() as u64);
                buf.clear();
            }
        }
        if !buf.is_empty() {
            self.encode_linear_bytes_checked(&buf, frames as u64)?;
        } else {
            self.written_frames = self.written_frames.saturating_add(frames as u64);
        }
        Ok(frames)
    }

    fn encode_frames_i16(&mut self, interleaved: &[i16]) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        self.check_add_frames(frames as u64)?;
        if self.info.encoding.is_adpcm() {
            return self.push_adpcm_i16(interleaved);
        }

        let valid_bits = self.info.valid_bits_per_sample;
        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(2).min(4_096));
        for &s in interleaved {
            match self.info.encoding {
                WaveSampleEncoding::LpcmU8 => buf.push(i32_to_u8_pcm(i16_to_i32(s))),
                WaveSampleEncoding::LpcmI16Le => buf.extend_from_slice(&s.to_le_bytes()),
                WaveSampleEncoding::LpcmI24Le => {
                    buf.extend_from_slice(&i32_to_i24_le(mask_valid_bits_i32(
                        i16_to_i32(s),
                        valid_bits,
                    )));
                }
                WaveSampleEncoding::LpcmI32Le => {
                    buf.extend_from_slice(
                        &mask_valid_bits_i32(i16_to_i32(s), valid_bits).to_le_bytes(),
                    );
                }
                WaveSampleEncoding::IeeeFloat32Le => {
                    let f = if s == 0 {
                        0.0f32
                    } else {
                        (s as f32) * (1.0f32 / 32_768.0f32)
                    };
                    buf.extend_from_slice(&sanitize_f32(f).to_bits().to_le_bytes());
                }
                WaveSampleEncoding::IeeeFloat64Le => {
                    let f = if s == 0 {
                        0.0f64
                    } else {
                        (s as f64) * (1.0f64 / 32_768.0f64)
                    };
                    buf.extend_from_slice(&sanitize_f64(f).to_le_bytes());
                }
                WaveSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(s)),
                WaveSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(s)),
                WaveSampleEncoding::ImaAdpcm | WaveSampleEncoding::MsAdpcm => {}
            }
            if buf.len() >= 4_096 {
                self.writer.write_all_bytes(&buf)?;
                self.data_bytes = self.data_bytes.saturating_add(buf.len() as u64);
                buf.clear();
            }
        }
        if !buf.is_empty() {
            self.encode_linear_bytes_checked(&buf, frames as u64)?;
        } else {
            self.written_frames = self.written_frames.saturating_add(frames as u64);
        }
        Ok(frames)
    }

    fn encode_frames_i32(&mut self, interleaved: &[i32]) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        self.check_add_frames(frames as u64)?;
        if self.info.encoding.is_adpcm() {
            let mut tmp = Vec::with_capacity(interleaved.len().min(1_024));
            for &s in interleaved {
                tmp.push(i32_to_i16(s));
            }
            return self.push_adpcm_i16(&tmp);
        }

        let valid_bits = self.info.valid_bits_per_sample;
        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(4).min(4_096));
        for &s in interleaved {
            match self.info.encoding {
                WaveSampleEncoding::LpcmU8 => buf.push(i32_to_u8_pcm(s)),
                WaveSampleEncoding::LpcmI16Le => {
                    buf.extend_from_slice(&i32_to_i16(s).to_le_bytes())
                }
                WaveSampleEncoding::LpcmI24Le => {
                    buf.extend_from_slice(&i32_to_i24_le(mask_valid_bits_i32(s, valid_bits)));
                }
                WaveSampleEncoding::LpcmI32Le => {
                    buf.extend_from_slice(&mask_valid_bits_i32(s, valid_bits).to_le_bytes());
                }
                WaveSampleEncoding::IeeeFloat32Le => {
                    let f = if s == 0 {
                        0.0f32
                    } else {
                        ((s as f64) * (1.0f64 / 2_147_483_648.0f64)) as f32
                    };
                    buf.extend_from_slice(&sanitize_f32(f).to_bits().to_le_bytes());
                }
                WaveSampleEncoding::IeeeFloat64Le => {
                    let f = if s == 0 {
                        0.0f64
                    } else {
                        (s as f64) * (1.0f64 / 2_147_483_648.0f64)
                    };
                    buf.extend_from_slice(&sanitize_f64(f).to_le_bytes());
                }
                WaveSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(i32_to_i16(s))),
                WaveSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(i32_to_i16(s))),
                WaveSampleEncoding::ImaAdpcm | WaveSampleEncoding::MsAdpcm => {}
            }
            if buf.len() >= 4_096 {
                self.writer.write_all_bytes(&buf)?;
                self.data_bytes = self.data_bytes.saturating_add(buf.len() as u64);
                buf.clear();
            }
        }
        if !buf.is_empty() {
            self.encode_linear_bytes_checked(&buf, frames as u64)?;
        } else {
            self.written_frames = self.written_frames.saturating_add(frames as u64);
        }
        Ok(frames)
    }

    fn encode_frames_f64(&mut self, interleaved: &[f64]) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        self.check_add_frames(frames as u64)?;
        if self.info.encoding.is_adpcm() {
            let mut tmp = Vec::with_capacity(interleaved.len().min(1_024));
            for &s in interleaved {
                tmp.push(f64_to_i16(s));
            }
            return self.push_adpcm_i16(&tmp);
        }

        let valid_bits = self.info.valid_bits_per_sample;
        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(8).min(4_096));
        for &s in interleaved {
            match self.info.encoding {
                WaveSampleEncoding::LpcmU8 => buf.push(i32_to_u8_pcm(f64_to_i32(s))),
                WaveSampleEncoding::LpcmI16Le => {
                    buf.extend_from_slice(&f64_to_i16(s).to_le_bytes())
                }
                WaveSampleEncoding::LpcmI24Le => {
                    let v = mask_valid_bits_i32(f64_to_i32(s), valid_bits);
                    buf.extend_from_slice(&i32_to_i24_le(v));
                }
                WaveSampleEncoding::LpcmI32Le => {
                    let v = mask_valid_bits_i32(f64_to_i32(s), valid_bits);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                WaveSampleEncoding::IeeeFloat32Le => {
                    buf.extend_from_slice(
                        &sanitize_f32(sanitize_f64(s) as f32).to_bits().to_le_bytes(),
                    );
                }
                WaveSampleEncoding::IeeeFloat64Le => {
                    buf.extend_from_slice(&sanitize_f64(s).to_le_bytes());
                }
                WaveSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(f64_to_i16(s))),
                WaveSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(f64_to_i16(s))),
                WaveSampleEncoding::ImaAdpcm | WaveSampleEncoding::MsAdpcm => {}
            }
            if buf.len() >= 4_096 {
                self.writer.write_all_bytes(&buf)?;
                self.data_bytes = self.data_bytes.saturating_add(buf.len() as u64);
                buf.clear();
            }
        }
        if !buf.is_empty() {
            self.encode_linear_bytes_checked(&buf, frames as u64)?;
        } else {
            self.written_frames = self.written_frames.saturating_add(frames as u64);
        }
        Ok(frames)
    }

    fn encode_silence_frames(&mut self, frames: u64) -> CodecResult<u64> {
        self.ensure_open()?;
        if frames == 0 {
            return Ok(0);
        }
        self.check_add_frames(frames)?;
        if self.info.encoding.is_adpcm() {
            let ch = self.info.channels as usize;
            let max_batch = 1_024usize / ch;
            if max_batch == 0 {
                return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
            }
            let zeros = [0i16; 1_024];
            let mut rem = frames;
            while rem > 0 {
                let batch = rem.min(max_batch as u64) as usize;
                let samples = batch.saturating_mul(ch);
                if let Some(slice) = zeros.get(..samples) {
                    let _ = self.push_adpcm_i16(slice)?;
                }
                rem = rem.saturating_sub(batch as u64);
            }
            return Ok(frames);
        }

        match self.info.encoding {
            WaveSampleEncoding::LpcmI16Le
            | WaveSampleEncoding::LpcmI24Le
            | WaveSampleEncoding::LpcmI32Le
            | WaveSampleEncoding::IeeeFloat32Le
            | WaveSampleEncoding::IeeeFloat64Le => {
                let total_bytes = frames
                    .checked_mul(self.info.block_align as u64)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                self.writer.write_zero_bytes(total_bytes)?;
                self.data_bytes = self
                    .data_bytes
                    .checked_add(total_bytes)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                self.written_frames = self.written_frames.saturating_add(frames);
                Ok(frames)
            }
            _ => {
                let ch = self.info.channels as usize;
                let max_batch = 1_024usize / ch;
                if max_batch == 0 {
                    return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
                }
                let zeros = [0i16; 1_024];
                let mut rem = frames;
                while rem > 0 {
                    let batch = rem.min(max_batch as u64) as usize;
                    let samples = batch.saturating_mul(ch);
                    if let Some(slice) = zeros.get(..samples) {
                        let _ = self.encode_frames_i16(slice)?;
                    }
                    rem = rem.saturating_sub(batch as u64);
                }
                Ok(frames)
            }
        }
    }

    fn finalize(&mut self) -> CodecResult<AudioStreamInfo> {
        self.ensure_open()?;
        if self.info.encoding.is_adpcm() && !self.adpcm_pending.is_empty() {
            self.flush_one_adpcm_block()?;
        }

        let end_data_pos = self
            .data_start_pos
            .checked_add(self.data_bytes)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let _ = self.writer.seek_abs(end_data_pos)?;

        if self.mode == WavContainerMode::Wave64 {
            let data_chunk_size = 24u64
                .checked_add(self.data_bytes)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            let data_pad = w64_pad_len(data_chunk_size);
            write_zeros(self.writer.as_mut(), data_pad)?;
            let total_size = end_data_pos
                .checked_add(data_pad)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;

            let _ = self.writer.seek_abs(16)?;
            self.writer.write_all_bytes(&total_size.to_le_bytes())?;
            if let Some(fact_pos) = self.fact_payload_pos {
                let _ = self.writer.seek_abs(fact_pos)?;
                self.writer
                    .write_all_bytes(&self.written_frames.to_le_bytes())?;
            }
            let _ = self.writer.seek_abs(self.data_size_pos)?;
            self.writer
                .write_all_bytes(&data_chunk_size.to_le_bytes())?;
            self.writer.flush_bytes()?;
            self.info.container = ContainerFormat::Wave64;
        } else {
            let data_pad = if (self.data_bytes & 1) == 1 {
                1u64
            } else {
                0u64
            };
            write_zeros(self.writer.as_mut(), data_pad)?;
            let file_size = end_data_pos
                .checked_add(data_pad)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            let riff_size = file_size
                .checked_sub(8)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;

            let limit_u32 = u32::MAX as u64;
            let needs_rf64 = riff_size >= limit_u32
                || self.data_bytes >= limit_u32
                || self.written_frames >= limit_u32;

            match self.mode {
                WavContainerMode::Wav => {
                    if needs_rf64 {
                        return Err(CodecError::from_kind(CodecErrorKind::ContainerSizeOverflow));
                    }
                    let _ = self.writer.seek_abs(4)?;
                    self.writer
                        .write_all_bytes(&(riff_size as u32).to_le_bytes())?;
                    if let Some(fact_pos) = self.fact_payload_pos {
                        let _ = self.writer.seek_abs(fact_pos)?;
                        self.writer
                            .write_all_bytes(&(self.written_frames as u32).to_le_bytes())?;
                    }
                    let _ = self.writer.seek_abs(self.data_size_pos)?;
                    self.writer
                        .write_all_bytes(&(self.data_bytes as u32).to_le_bytes())?;
                    self.info.container = ContainerFormat::Wav;
                }
                WavContainerMode::AutoRf64 if !needs_rf64 => {
                    let _ = self.writer.seek_abs(4)?;
                    self.writer
                        .write_all_bytes(&(riff_size as u32).to_le_bytes())?;
                    if let Some(fact_pos) = self.fact_payload_pos {
                        let _ = self.writer.seek_abs(fact_pos)?;
                        self.writer
                            .write_all_bytes(&(self.written_frames as u32).to_le_bytes())?;
                    }
                    let _ = self.writer.seek_abs(self.data_size_pos)?;
                    self.writer
                        .write_all_bytes(&(self.data_bytes as u32).to_le_bytes())?;
                    self.info.container = ContainerFormat::Wav;
                }
                WavContainerMode::Rf64 | WavContainerMode::AutoRf64 => {
                    let _ = self.writer.seek_abs(0)?;
                    self.writer.write_all_bytes(b"RF64")?;
                    self.writer.write_all_bytes(&u32::MAX.to_le_bytes())?;
                    self.writer.write_all_bytes(b"WAVE")?;
                    self.writer.write_all_bytes(b"ds64")?;
                    self.writer.write_all_bytes(&28u32.to_le_bytes())?;
                    if let Some(ds64_pos) = self.ds64_or_junk_payload_pos {
                        let _ = self.writer.seek_abs(ds64_pos)?;
                        write_ds64_payload(
                            self.writer.as_mut(),
                            riff_size,
                            self.data_bytes,
                            self.written_frames,
                        )?;
                    }
                    if let Some(fact_pos) = self.fact_payload_pos {
                        let _ = self.writer.seek_abs(fact_pos)?;
                        let fact_u32 = self.written_frames.min(limit_u32) as u32;
                        self.writer.write_all_bytes(&fact_u32.to_le_bytes())?;
                    }
                    let _ = self.writer.seek_abs(self.data_size_pos)?;
                    self.writer.write_all_bytes(&u32::MAX.to_le_bytes())?;
                    self.info.container = ContainerFormat::Rf64;
                }
                WavContainerMode::Wave64 => {}
            }
            self.writer.flush_bytes()?;
        }

        self.info.total_frames = Some(self.written_frames);
        self.info.data_byte_len = self.data_bytes;
        self.finalized = true;
        Ok(self.info)
    }
}
