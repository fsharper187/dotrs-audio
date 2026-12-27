use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::aiff::container::AIFC_VERSION_1;
use crate::aiff::ieee80::encode_ieee80_u32;
use crate::aiff::ima4::{IMA4_PACKET_BYTES_PER_CHANNEL, IMA4_SAMPLES_PER_PACKET, Ima4EncoderState};
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::g711::{alaw_encode_i16, mulaw_encode_i16};
use crate::io::{CodecWriteSeek, write_zeros};
use crate::pcm::{
    f32_to_i16, f32_to_i32, f64_to_i16, f64_to_i32, i16_to_i32, i32_to_i8_pcm, i32_to_i16,
    i32_to_i24_be, i32_to_i24_le, i32_to_u8_pcm, sanitize_f32, sanitize_f64,
};
use crate::quota::CodecQuota;
use crate::traits::AudioEncoder;
use crate::types::{AiffContainerMode, AiffSampleEncoding, AudioStreamInfo, ContainerFormat};

/// AIFF / AIFF-C エンコード設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AiffEncodeOptions {
    container_mode: AiffContainerMode,
    encoding: AiffSampleEncoding,
    sample_rate: u32,
    channels: u16,
    compression_type: Option<[u8; 4]>,
    ima4_comm_packet_count: bool,
    quota: CodecQuota,
}

impl AiffEncodeOptions {
    /// 指定のサンプルレート・チャンネル数・符号化形式で既定エンコード設定を構築します。
    pub const fn new(sample_rate: u32, channels: u16, encoding: AiffSampleEncoding) -> Self {
        Self {
            container_mode: AiffContainerMode::Auto,
            encoding,
            sample_rate,
            channels,
            compression_type: None,
            ima4_comm_packet_count: false,
            quota: CodecQuota::new(),
        }
    }

    /// 出力コンテナモード（`Auto` / `Aiff` / `Aifc`）を設定します。
    pub const fn with_container_mode(mut self, container_mode: AiffContainerMode) -> Self {
        self.container_mode = container_mode;
        self
    }

    /// サンプル符号化形式を設定します。
    pub const fn with_encoding(mut self, encoding: AiffSampleEncoding) -> Self {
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

    /// `AIFC` 書き出し時の圧縮タイプ FourCC（例：`*b"twos"`, `*b"FL32"`）を明示指定します。
    pub const fn with_compression_type(mut self, fourcc: [u8; 4]) -> Self {
        self.compression_type = Some(fourcc);
        self
    }

    /// `ima4` エンコード時に `COMM.numSampleFrames` へパケット数を記録するかどうかを設定します。
    pub const fn with_ima4_comm_packet_count(mut self, use_packet_count: bool) -> Self {
        self.ima4_comm_packet_count = use_packet_count;
        self
    }

    /// 検証・メモリ上限クォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// 出力コンテナモードを返します。
    pub const fn container_mode(&self) -> AiffContainerMode {
        self.container_mode
    }

    /// サンプル符号化形式を返します。
    pub const fn encoding(&self) -> AiffSampleEncoding {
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

    /// 明示指定された FourCC を返します。
    pub const fn compression_type(&self) -> Option<[u8; 4]> {
        self.compression_type
    }

    /// `ima4` の `COMM.numSampleFrames` をパケット数で記録するか返します。
    pub const fn ima4_comm_packet_count(&self) -> bool {
        self.ima4_comm_packet_count
    }

    /// 適用中のコーデッククォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}

fn is_valid_fourcc_for_encoding(encoding: AiffSampleEncoding, fourcc: [u8; 4]) -> bool {
    match encoding {
        AiffSampleEncoding::LpcmI8 => matches!(&fourcc, b"NONE" | b"twos" | b"sowt"),
        AiffSampleEncoding::LpcmI16Be
        | AiffSampleEncoding::LpcmI24Be
        | AiffSampleEncoding::LpcmI32Be => matches!(&fourcc, b"NONE" | b"twos"),
        AiffSampleEncoding::LpcmI16Le
        | AiffSampleEncoding::LpcmI24Le
        | AiffSampleEncoding::LpcmI32Le => &fourcc == b"sowt",
        AiffSampleEncoding::LpcmU8 => &fourcc == b"raw ",
        AiffSampleEncoding::IeeeFloat32Be => matches!(&fourcc, b"fl32" | b"FL32"),
        AiffSampleEncoding::IeeeFloat64Be => matches!(&fourcc, b"fl64" | b"FL64"),
        AiffSampleEncoding::G711MuLaw => matches!(&fourcc, b"ulaw" | b"ULAW"),
        AiffSampleEncoding::G711ALaw => matches!(&fourcc, b"alaw" | b"ALAW"),
        AiffSampleEncoding::Ima4Adpcm => &fourcc == b"ima4",
    }
}

fn build_validated_info(
    options: &AiffEncodeOptions,
) -> CodecResult<(AudioStreamInfo, ContainerFormat, Option<[u8; 4]>)> {
    let quota = options.quota();
    quota.validate_sample_rate(options.sample_rate())?;
    quota.validate_channels(options.channels())?;

    let enc = options.encoding();
    let container = match options.container_mode() {
        AiffContainerMode::Aiff => {
            if !enc.is_uncompressed_be_lpcm() {
                return Err(CodecError::new(
                    CodecErrorKind::UnsupportedEncoding,
                    "標準 AIFF コンテナは非圧縮 BE LPCM（8/16/24/32-bit）のみ対応しています",
                ));
            }
            ContainerFormat::Aiff
        }
        AiffContainerMode::Aifc => ContainerFormat::Aifc,
        AiffContainerMode::Auto => {
            if enc.is_uncompressed_be_lpcm() && options.compression_type().is_none() {
                ContainerFormat::Aiff
            } else {
                ContainerFormat::Aifc
            }
        }
    };

    let compression_type = if container == ContainerFormat::Aifc {
        let fcc = options
            .compression_type()
            .unwrap_or_else(|| enc.default_aifc_fourcc());
        if !is_valid_fourcc_for_encoding(enc, fcc) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "指定された FourCC とサンプル符号化形式が一致しません",
            ));
        }
        Some(fcc)
    } else {
        if options.compression_type().is_some() {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "標準 AIFF コンテナでは compression_type を指定できません",
            ));
        }
        None
    };

    let wave_enc = enc.to_wave_encoding();
    let (block_align, samples_per_block) = if enc == AiffSampleEncoding::Ima4Adpcm {
        let ba = (options.channels() as u32)
            .checked_mul(IMA4_PACKET_BYTES_PER_CHANNEL as u32)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        (ba, IMA4_SAMPLES_PER_PACKET as u32)
    } else {
        let bps = wave_enc.fixed_bytes_per_sample().unwrap_or(1) as u32;
        let ba = (options.channels() as u32)
            .checked_mul(bps)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        (ba, 1)
    };
    quota.validate_block_align(block_align)?;

    let info = AudioStreamInfo {
        container,
        encoding: wave_enc,
        sample_rate: options.sample_rate(),
        channels: options.channels(),
        bits_per_sample: wave_enc.bits_per_sample(),
        valid_bits_per_sample: wave_enc.bits_per_sample(),
        channel_mask: AudioStreamInfo::default_channel_mask(options.channels()),
        block_align,
        samples_per_block,
        total_frames: Some(0),
        data_byte_len: 0,
        is_extensible: false,
    };
    Ok((info, container, compression_type))
}

fn push_sample_i32(buf: &mut Vec<u8>, enc: AiffSampleEncoding, sample: i32) {
    match enc {
        AiffSampleEncoding::LpcmI8 => buf.push(i32_to_i8_pcm(sample) as u8),
        AiffSampleEncoding::LpcmU8 => buf.push(i32_to_u8_pcm(sample)),
        AiffSampleEncoding::LpcmI16Be => buf.extend_from_slice(&i32_to_i16(sample).to_be_bytes()),
        AiffSampleEncoding::LpcmI16Le => buf.extend_from_slice(&i32_to_i16(sample).to_le_bytes()),
        AiffSampleEncoding::LpcmI24Be => buf.extend_from_slice(&i32_to_i24_be(sample)),
        AiffSampleEncoding::LpcmI24Le => buf.extend_from_slice(&i32_to_i24_le(sample)),
        AiffSampleEncoding::LpcmI32Be => buf.extend_from_slice(&sample.to_be_bytes()),
        AiffSampleEncoding::LpcmI32Le => buf.extend_from_slice(&sample.to_le_bytes()),
        AiffSampleEncoding::IeeeFloat32Be => {
            let f = if sample == 0 {
                0.0f32
            } else {
                ((sample as f64) * (1.0f64 / 2_147_483_648.0f64)) as f32
            };
            buf.extend_from_slice(&sanitize_f32(f).to_bits().to_be_bytes());
        }
        AiffSampleEncoding::IeeeFloat64Be => {
            let f = if sample == 0 {
                0.0f64
            } else {
                (sample as f64) * (1.0f64 / 2_147_483_648.0f64)
            };
            buf.extend_from_slice(&sanitize_f64(f).to_bits().to_be_bytes());
        }
        AiffSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(i32_to_i16(sample))),
        AiffSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(i32_to_i16(sample))),
        AiffSampleEncoding::Ima4Adpcm => {}
    }
}

/// AIFF / AIFF-C ストリーミングエンコーダです。
pub struct AiffEncoder<'a> {
    writer: Box<dyn CodecWriteSeek + 'a>,
    info: AudioStreamInfo,
    aiff_encoding: AiffSampleEncoding,
    ima4_comm_packet_count: bool,
    max_frames: u64,
    written_frames: u64,
    data_bytes: u64,
    packets_written: u64,
    finalized: bool,
    comm_frames_pos: u64,
    ssnd_size_pos: u64,
    data_start_pos: u64,
    ima4_state: Option<Ima4EncoderState>,
    ima4_pending: Vec<i16>,
    ima4_packet_buf: Vec<u8>,
}

impl<'a> AiffEncoder<'a> {
    /// シーク可能なライターへ AIFF / AIFF-C エンコーダを作成し、予約ヘッダを書き出します。
    pub fn create(
        mut writer: Box<dyn CodecWriteSeek + 'a>,
        options: &AiffEncodeOptions,
    ) -> CodecResult<Self> {
        let (info, container, compression_type) = build_validated_info(options)?;
        let enc = options.encoding();
        let is_aifc = container == ContainerFormat::Aifc;
        let max_frames = options.quota().max_frames();

        let (ima4_state, ima4_packet_buf) = if enc == AiffSampleEncoding::Ima4Adpcm {
            (
                Some(Ima4EncoderState::create(info.channels)?),
                vec![0u8; info.block_align as usize],
            )
        } else {
            (None, Vec::new())
        };

        writer.write_all_bytes(b"FORM")?;
        writer.write_all_bytes(&0u32.to_be_bytes())?;
        writer.write_all_bytes(if is_aifc { b"AIFC" } else { b"AIFF" })?;

        if is_aifc {
            writer.write_all_bytes(b"FVER")?;
            writer.write_all_bytes(&4u32.to_be_bytes())?;
            writer.write_all_bytes(&AIFC_VERSION_1.to_be_bytes())?;
        }

        let mut comm_payload = Vec::with_capacity(64);
        comm_payload.extend_from_slice(&(info.channels as i16).to_be_bytes());
        let frames_rel_off = comm_payload.len() as u64;
        comm_payload.extend_from_slice(&0u32.to_be_bytes());
        comm_payload.extend_from_slice(&enc.comm_sample_size().to_be_bytes());
        comm_payload.extend_from_slice(&encode_ieee80_u32(info.sample_rate));

        if let Some(fcc) = compression_type {
            let name = enc.default_compression_name();
            comm_payload.extend_from_slice(&fcc);
            comm_payload.push(name.len() as u8);
            comm_payload.extend_from_slice(name);
            if ((1usize.saturating_add(name.len())) & 1) == 1 {
                comm_payload.push(0);
            }
        }

        writer.write_all_bytes(b"COMM")?;
        writer.write_all_bytes(&(comm_payload.len() as u32).to_be_bytes())?;
        let comm_frames_pos = writer.position()?.saturating_add(frames_rel_off);
        writer.write_all_bytes(&comm_payload)?;
        if (comm_payload.len() & 1) == 1 {
            write_zeros(writer.as_mut(), 1)?;
        }

        writer.write_all_bytes(b"SSND")?;
        let ssnd_size_pos = writer.position()?;
        writer.write_all_bytes(&8u32.to_be_bytes())?;
        writer.write_all_bytes(&0u32.to_be_bytes())?;
        writer.write_all_bytes(&0u32.to_be_bytes())?;
        let data_start_pos = writer.position()?;

        Ok(Self {
            writer,
            info,
            aiff_encoding: enc,
            ima4_comm_packet_count: options.ima4_comm_packet_count(),
            max_frames,
            written_frames: 0,
            data_bytes: 0,
            packets_written: 0,
            finalized: false,
            comm_frames_pos,
            ssnd_size_pos,
            data_start_pos,
            ima4_state,
            ima4_pending: Vec::new(),
            ima4_packet_buf,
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

    fn flush_one_ima4_packet(&mut self) -> CodecResult<()> {
        let ch = self.info.channels as usize;
        let need_samples = IMA4_SAMPLES_PER_PACKET.saturating_mul(ch);
        if self.ima4_pending.len() < need_samples {
            self.ima4_pending.resize(need_samples, 0);
        }
        if let Some(state) = self.ima4_state.as_mut() {
            state.encode_packet(&self.ima4_pending, &mut self.ima4_packet_buf)?;
        }
        self.writer.write_all_bytes(&self.ima4_packet_buf)?;
        self.data_bytes = self
            .data_bytes
            .checked_add(self.ima4_packet_buf.len() as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.packets_written = self.packets_written.saturating_add(1);
        self.ima4_pending.clear();
        Ok(())
    }

    fn push_ima4_i16(&mut self, samples: &[i16]) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        let frames = samples.len() / ch;
        self.check_add_frames(frames as u64)?;
        let need_samples = IMA4_SAMPLES_PER_PACKET.saturating_mul(ch);
        let mut off = 0usize;
        while off < samples.len() {
            let space = need_samples.saturating_sub(self.ima4_pending.len());
            let take = samples.len().saturating_sub(off).min(space);
            if let Some(src) = samples.get(off..off.saturating_add(take)) {
                self.ima4_pending.extend_from_slice(src);
            }
            off = off.saturating_add(take);
            if self.ima4_pending.len() == need_samples {
                self.flush_one_ima4_packet()?;
            }
        }
        self.written_frames = self.written_frames.saturating_add(frames as u64);
        Ok(frames)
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

impl AudioEncoder for AiffEncoder<'_> {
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
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            let mut tmp = Vec::with_capacity(interleaved.len().min(1_024));
            for &s in interleaved {
                tmp.push(f32_to_i16(s));
            }
            return self.push_ima4_i16(&tmp);
        }

        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(4).min(4_096));
        for &s in interleaved {
            match self.aiff_encoding {
                AiffSampleEncoding::IeeeFloat32Be => {
                    buf.extend_from_slice(&sanitize_f32(s).to_bits().to_be_bytes());
                }
                AiffSampleEncoding::IeeeFloat64Be => {
                    buf.extend_from_slice(
                        &sanitize_f64(sanitize_f32(s) as f64).to_bits().to_be_bytes(),
                    );
                }
                AiffSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(f32_to_i16(s))),
                AiffSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(f32_to_i16(s))),
                AiffSampleEncoding::LpcmI16Be => {
                    buf.extend_from_slice(&f32_to_i16(s).to_be_bytes());
                }
                AiffSampleEncoding::LpcmI16Le => {
                    buf.extend_from_slice(&f32_to_i16(s).to_le_bytes());
                }
                _ => push_sample_i32(&mut buf, self.aiff_encoding, f32_to_i32(s)),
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
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            return self.push_ima4_i16(interleaved);
        }

        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(2).min(4_096));
        for &s in interleaved {
            match self.aiff_encoding {
                AiffSampleEncoding::LpcmI16Be => buf.extend_from_slice(&s.to_be_bytes()),
                AiffSampleEncoding::LpcmI16Le => buf.extend_from_slice(&s.to_le_bytes()),
                AiffSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(s)),
                AiffSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(s)),
                _ => push_sample_i32(&mut buf, self.aiff_encoding, i16_to_i32(s)),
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
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            let mut tmp = Vec::with_capacity(interleaved.len().min(1_024));
            for &s in interleaved {
                tmp.push(i32_to_i16(s));
            }
            return self.push_ima4_i16(&tmp);
        }

        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(4).min(4_096));
        for &s in interleaved {
            push_sample_i32(&mut buf, self.aiff_encoding, s);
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
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
            let mut tmp = Vec::with_capacity(interleaved.len().min(1_024));
            for &s in interleaved {
                tmp.push(f64_to_i16(s));
            }
            return self.push_ima4_i16(&tmp);
        }

        let mut buf = Vec::with_capacity(interleaved.len().saturating_mul(8).min(4_096));
        for &s in interleaved {
            match self.aiff_encoding {
                AiffSampleEncoding::IeeeFloat32Be => {
                    buf.extend_from_slice(
                        &sanitize_f32(sanitize_f64(s) as f32).to_bits().to_be_bytes(),
                    );
                }
                AiffSampleEncoding::IeeeFloat64Be => {
                    buf.extend_from_slice(&sanitize_f64(s).to_bits().to_be_bytes());
                }
                AiffSampleEncoding::G711ALaw => buf.push(alaw_encode_i16(f64_to_i16(s))),
                AiffSampleEncoding::G711MuLaw => buf.push(mulaw_encode_i16(f64_to_i16(s))),
                AiffSampleEncoding::LpcmI16Be => {
                    buf.extend_from_slice(&f64_to_i16(s).to_be_bytes());
                }
                AiffSampleEncoding::LpcmI16Le => {
                    buf.extend_from_slice(&f64_to_i16(s).to_le_bytes());
                }
                _ => push_sample_i32(&mut buf, self.aiff_encoding, f64_to_i32(s)),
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
            self.aiff_encoding,
            AiffSampleEncoding::LpcmU8
                | AiffSampleEncoding::G711ALaw
                | AiffSampleEncoding::G711MuLaw
                | AiffSampleEncoding::Ima4Adpcm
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
        if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm && !self.ima4_pending.is_empty() {
            self.flush_one_ima4_packet()?;
        }

        let end_data_pos = self
            .data_start_pos
            .checked_add(self.data_bytes)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let _ = self.writer.seek_abs(end_data_pos)?;

        let pad = if (self.data_bytes & 1) == 1 {
            1u64
        } else {
            0u64
        };
        write_zeros(self.writer.as_mut(), pad)?;

        let file_size = end_data_pos
            .checked_add(pad)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let form_size = file_size
            .checked_sub(8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let ssnd_ck_size = 8u64
            .checked_add(self.data_bytes)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let comm_frames =
            if self.aiff_encoding == AiffSampleEncoding::Ima4Adpcm && self.ima4_comm_packet_count {
                self.packets_written
            } else {
                self.written_frames
            };

        let limit = u32::MAX as u64;
        if form_size > limit || ssnd_ck_size > limit || comm_frames > limit {
            return Err(CodecError::from_kind(CodecErrorKind::ContainerSizeOverflow));
        }

        let _ = self.writer.seek_abs(4)?;
        self.writer
            .write_all_bytes(&(form_size as u32).to_be_bytes())?;
        let _ = self.writer.seek_abs(self.comm_frames_pos)?;
        self.writer
            .write_all_bytes(&(comm_frames as u32).to_be_bytes())?;
        let _ = self.writer.seek_abs(self.ssnd_size_pos)?;
        self.writer
            .write_all_bytes(&(ssnd_ck_size as u32).to_be_bytes())?;
        self.writer.flush_bytes()?;

        self.info.total_frames = Some(self.written_frames);
        self.info.data_byte_len = self.data_bytes;
        self.finalized = true;
        Ok(self.info)
    }
}
