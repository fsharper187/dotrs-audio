use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::au::header::{AU_HEADER_MIN_BYTES, AU_MAGIC, AU_UNKNOWN_SIZE};
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::g711::{alaw_encode_i16, mulaw_encode_i16};
use crate::io::{CodecWriteSeek, write_zeros};
use crate::pcm::{
    f32_to_i16, f32_to_i32, f64_to_i16, f64_to_i32, i16_to_i32, i32_to_i8_pcm, i32_to_i16,
    i32_to_i24_be, sanitize_f32, sanitize_f64,
};
use crate::quota::CodecQuota;
use crate::traits::AudioEncoder;
use crate::types::{AuSampleEncoding, AudioStreamInfo, ContainerFormat};

/// Sun Microsystems / NeXT `.au` / `.snd` エンコード設定です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuEncodeOptions {
    encoding: AuSampleEncoding,
    sample_rate: u32,
    channels: u16,
    annotation: Vec<u8>,
    quota: CodecQuota,
}

impl AuEncodeOptions {
    /// 指定のサンプルレート・チャンネル数・符号化形式で既定エンコード設定を構築します。
    pub const fn new(sample_rate: u32, channels: u16, encoding: AuSampleEncoding) -> Self {
        Self {
            encoding,
            sample_rate,
            channels,
            annotation: Vec::new(),
            quota: CodecQuota::new(),
        }
    }

    /// UTF-8 アノテーション文字列を設定します。
    pub fn with_annotation(mut self, annotation: &str) -> Self {
        self.annotation.clear();
        self.annotation.extend_from_slice(annotation.as_bytes());
        self
    }

    /// 任意バイト列のアノテーションを設定します。
    pub fn with_annotation_bytes(mut self, annotation: &[u8]) -> Self {
        self.annotation.clear();
        self.annotation.extend_from_slice(annotation);
        self
    }

    /// サンプル符号化形式を設定します。
    pub const fn with_encoding(mut self, encoding: AuSampleEncoding) -> Self {
        self.encoding = encoding;
        self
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

    /// 検証・メモリ上限クォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// サンプル符号化形式を返します。
    pub const fn encoding(&self) -> AuSampleEncoding {
        self.encoding
    }

    /// サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 設定されているアノテーションバイト列を返します。
    pub fn annotation_bytes(&self) -> &[u8] {
        &self.annotation
    }

    /// 適用中のコーデッククォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}

fn push_sample_i32(buf: &mut Vec<u8>, enc: AuSampleEncoding, sample: i32) {
    match enc {
        AuSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(i32_to_i16(sample))),
        AuSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(i32_to_i16(sample))),
        AuSampleEncoding::LpcmI8 => buf.push(i32_to_i8_pcm(sample) as u8),
        AuSampleEncoding::LpcmI16Be => buf.extend_from_slice(&i32_to_i16(sample).to_be_bytes()),
        AuSampleEncoding::LpcmI24Be => buf.extend_from_slice(&i32_to_i24_be(sample)),
        AuSampleEncoding::LpcmI32Be => buf.extend_from_slice(&sample.to_be_bytes()),
        AuSampleEncoding::IeeeFloat32Be => {
            let f = if sample == 0 {
                0.0f32
            } else {
                ((sample as f64) * (1.0f64 / 2_147_483_648.0f64)) as f32
            };
            buf.extend_from_slice(&sanitize_f32(f).to_bits().to_be_bytes());
        }
        AuSampleEncoding::IeeeFloat64Be => {
            let f = if sample == 0 {
                0.0f64
            } else {
                (sample as f64) * (1.0f64 / 2_147_483_648.0f64)
            };
            buf.extend_from_slice(&sanitize_f64(f).to_bits().to_be_bytes());
        }
    }
}

/// Sun Microsystems / NeXT `.au` / `.snd` ストリーミングエンコーダです。
pub struct AuEncoder<'a> {
    writer: Box<dyn CodecWriteSeek + 'a>,
    info: AudioStreamInfo,
    au_encoding: AuSampleEncoding,
    max_frames: u64,
    written_frames: u64,
    data_bytes: u64,
    finalized: bool,
}

impl<'a> AuEncoder<'a> {
    /// シーク可能なライターへ AU / SND エンコーダを作成し、ヘッダを書き出します。
    pub fn create(
        mut writer: Box<dyn CodecWriteSeek + 'a>,
        options: &AuEncodeOptions,
    ) -> CodecResult<Self> {
        let quota = options.quota();
        quota.validate_sample_rate(options.sample_rate())?;
        quota.validate_channels(options.channels())?;

        let enc = options.encoding();
        let block_align = (options.channels() as u32)
            .checked_mul(enc.bytes_per_sample())
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_block_align(block_align)?;

        let annot = options.annotation_bytes();
        let (padded_annot_len, pad_bytes) = if annot.is_empty() {
            (0u64, 0u64)
        } else {
            let with_nul = (annot.len() as u64)
                .checked_add(1)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            let rem = with_nul % 8;
            let padded = if rem == 0 {
                with_nul
            } else {
                with_nul
                    .checked_add(8 - rem)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?
            };
            quota.validate_metadata_bytes(padded)?;
            (padded, padded.saturating_sub(annot.len() as u64))
        };

        let data_offset_u64 = (AU_HEADER_MIN_BYTES as u64)
            .checked_add(padded_annot_len)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let data_offset = u32::try_from(data_offset_u64)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::ContainerSizeOverflow))?;

        writer.write_all_bytes(&AU_MAGIC.to_be_bytes())?;
        writer.write_all_bytes(&data_offset.to_be_bytes())?;
        writer.write_all_bytes(&AU_UNKNOWN_SIZE.to_be_bytes())?;
        writer.write_all_bytes(&enc.code().to_be_bytes())?;
        writer.write_all_bytes(&options.sample_rate().to_be_bytes())?;
        writer.write_all_bytes(&(options.channels() as u32).to_be_bytes())?;
        if !annot.is_empty() {
            writer.write_all_bytes(annot)?;
            write_zeros(writer.as_mut(), pad_bytes)?;
        }

        let info = AudioStreamInfo {
            container: ContainerFormat::Au,
            encoding: enc.to_wave_encoding(),
            sample_rate: options.sample_rate(),
            channels: options.channels(),
            bits_per_sample: enc.bits_per_sample(),
            valid_bits_per_sample: enc.bits_per_sample(),
            channel_mask: AudioStreamInfo::default_channel_mask(options.channels()),
            block_align,
            samples_per_block: 1,
            total_frames: Some(0),
            data_byte_len: 0,
            is_extensible: false,
        };

        Ok(Self {
            writer,
            info,
            au_encoding: enc,
            max_frames: quota.max_frames(),
            written_frames: 0,
            data_bytes: 0,
            finalized: false,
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

    fn flush_buf(&mut self, buf: &mut Vec<u8>) -> CodecResult<()> {
        if !buf.is_empty() {
            self.writer.write_all_bytes(buf)?;
            self.data_bytes = self
                .data_bytes
                .checked_add(buf.len() as u64)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            buf.clear();
        }
        Ok(())
    }
}

impl AudioEncoder for AuEncoder<'_> {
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
        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(4).min(4_096));
        for &s in interleaved {
            match self.au_encoding {
                AuSampleEncoding::IeeeFloat32Be => {
                    buf.extend_from_slice(&sanitize_f32(s).to_bits().to_be_bytes());
                }
                AuSampleEncoding::IeeeFloat64Be => {
                    buf.extend_from_slice(
                        &sanitize_f64(sanitize_f32(s) as f64).to_bits().to_be_bytes(),
                    );
                }
                AuSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(f32_to_i16(s))),
                AuSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(f32_to_i16(s))),
                AuSampleEncoding::LpcmI16Be => buf.extend_from_slice(&f32_to_i16(s).to_be_bytes()),
                _ => push_sample_i32(&mut buf, self.au_encoding, f32_to_i32(s)),
            }
            if buf.len() >= 4_096 {
                self.flush_buf(&mut buf)?;
            }
        }
        self.flush_buf(&mut buf)?;
        self.written_frames = self.written_frames.saturating_add(frames as u64);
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
        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(2).min(4_096));
        for &s in interleaved {
            match self.au_encoding {
                AuSampleEncoding::LpcmI16Be => buf.extend_from_slice(&s.to_be_bytes()),
                AuSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(s)),
                AuSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(s)),
                _ => push_sample_i32(&mut buf, self.au_encoding, i16_to_i32(s)),
            }
            if buf.len() >= 4_096 {
                self.flush_buf(&mut buf)?;
            }
        }
        self.flush_buf(&mut buf)?;
        self.written_frames = self.written_frames.saturating_add(frames as u64);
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
        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(4).min(4_096));
        for &s in interleaved {
            push_sample_i32(&mut buf, self.au_encoding, s);
            if buf.len() >= 4_096 {
                self.flush_buf(&mut buf)?;
            }
        }
        self.flush_buf(&mut buf)?;
        self.written_frames = self.written_frames.saturating_add(frames as u64);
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
        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(8).min(4_096));
        for &s in interleaved {
            match self.au_encoding {
                AuSampleEncoding::IeeeFloat32Be => {
                    buf.extend_from_slice(
                        &sanitize_f32(sanitize_f64(s) as f32).to_bits().to_be_bytes(),
                    );
                }
                AuSampleEncoding::IeeeFloat64Be => {
                    buf.extend_from_slice(&sanitize_f64(s).to_bits().to_be_bytes());
                }
                AuSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(f64_to_i16(s))),
                AuSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(f64_to_i16(s))),
                AuSampleEncoding::LpcmI16Be => buf.extend_from_slice(&f64_to_i16(s).to_be_bytes()),
                _ => push_sample_i32(&mut buf, self.au_encoding, f64_to_i32(s)),
            }
            if buf.len() >= 4_096 {
                self.flush_buf(&mut buf)?;
            }
        }
        self.flush_buf(&mut buf)?;
        self.written_frames = self.written_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    fn encode_silence_frames(&mut self, frames: u64) -> CodecResult<u64> {
        self.ensure_open()?;
        if frames == 0 {
            return Ok(0);
        }
        self.check_add_frames(frames)?;
        if matches!(
            self.au_encoding,
            AuSampleEncoding::G711MuLaw | AuSampleEncoding::G711ALaw
        ) {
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
            return Ok(frames);
        }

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

    fn finalize(&mut self) -> CodecResult<AudioStreamInfo> {
        self.ensure_open()?;
        let data_size_u32 = if self.data_bytes <= (u32::MAX as u64).saturating_sub(1) {
            self.data_bytes as u32
        } else {
            AU_UNKNOWN_SIZE
        };
        let _ = self.writer.seek_abs(8)?;
        self.writer.write_all_bytes(&data_size_u32.to_be_bytes())?;
        self.writer.flush_bytes()?;

        self.info.total_frames = Some(self.written_frames);
        self.info.data_byte_len = self.data_bytes;
        self.finalized = true;
        Ok(self.info)
    }
}
