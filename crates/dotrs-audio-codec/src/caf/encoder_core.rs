//! 非ジェネリック CAF ストリーミングエンコーダコア（ALAC & LPCM 対応）です。

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Math;

use crate::alac::cookie::validate_alac_config;
use crate::alac::packet_enc::AlacPacketEncoder;
use crate::alac::types::{AlacConfig, AlacEncodeOptions};
use crate::caf::chunks::{
    CAF_LPCM_FLAG_IS_FLOAT, CAF_LPCM_FLAG_IS_LITTLE_ENDIAN, CafAudioDescription,
    write_caf_chunk_header, write_caf_desc_chunk, write_caf_file_header, write_caf_info_chunk,
    write_caf_pakt_chunk,
};
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecWriteSeek, write_i64_be, write_u32_be};
use crate::pcm::{i32_to_i8_pcm, i32_to_i24_be, i32_to_i24_le, sanitize_f32, sanitize_f64};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// CAF エンコーダの出力符号化形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CafOutputEncoding {
    /// Apple Lossless（ALAC：16 / 20 / 24 / 32-bit）。
    Alac { bit_depth: u8 },
    /// 非圧縮 Linear PCM（signed 8/16/24/32 BE/LE・IEEE float 32/64 BE/LE）。
    Lpcm(WaveSampleEncoding),
}

/// CAF エンコードオプションです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CafEncodeOptions {
    sample_rate: u32,
    channels: u16,
    encoding: CafOutputEncoding,
    alac_options: AlacEncodeOptions,
    info_entries: Vec<(String, String)>,
    quota: CodecQuota,
}

impl CafEncodeOptions {
    /// 指定のレート・チャンネル数で既定 ALAC 16-bit オプションを構築します。
    pub const fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
            encoding: CafOutputEncoding::Alac { bit_depth: 16 },
            alac_options: AlacEncodeOptions::new(),
            info_entries: Vec::new(),
            quota: CodecQuota::new(),
        }
    }

    /// ALAC 出力（16 / 20 / 24 / 32-bit）を選択します。
    pub const fn with_alac_bit_depth(mut self, bit_depth: u8) -> Self {
        self.encoding = CafOutputEncoding::Alac { bit_depth };
        self
    }

    /// LPCM 出力形式を選択します。
    pub const fn with_lpcm_encoding(mut self, encoding: WaveSampleEncoding) -> Self {
        self.encoding = CafOutputEncoding::Lpcm(encoding);
        self
    }

    /// ALAC 詳細エンコードオプションを設定します。
    pub const fn with_alac_options(mut self, opts: AlacEncodeOptions) -> Self {
        self.alac_options = opts;
        self
    }

    /// CAF `info` チャンクへ Key-Value エントリを追加します。
    pub fn with_info(mut self, key: &str, value: &str) -> Self {
        self.info_entries
            .push((String::from(key), String::from(value)));
        self
    }

    /// クォータ上限を設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// サンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 出力符号化設定を返します。
    pub const fn encoding(&self) -> CafOutputEncoding {
        self.encoding
    }

    /// ALAC エンコードオプションを返します。
    pub const fn alac_options(&self) -> AlacEncodeOptions {
        self.alac_options
    }

    /// クォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}

fn signed_range_i64(bps: u8) -> (i64, i64) {
    if bps >= 32 {
        (i32::MIN as i64, i32::MAX as i64)
    } else {
        let half = 1i64 << (bps.saturating_sub(1) as u32);
        (-half, half.saturating_sub(1))
    }
}

fn f64_to_raw_bps(sample: f64, bps: u8) -> i32 {
    let clean = sanitize_f64(sample);
    let (min_v, max_v) = signed_range_i64(bps);
    if clean >= 1.0 {
        return max_v as i32;
    }
    if clean <= -1.0 {
        return min_v as i32;
    }
    let scale = (1u64 << (bps.saturating_sub(1) as u32)) as f64;
    let scaled = Math::round(clean * scale);
    if scaled >= (max_v as f64) {
        max_v as i32
    } else if scaled <= (min_v as f64) {
        min_v as i32
    } else {
        scaled as i32
    }
}

fn lpcm_desc_params(enc: WaveSampleEncoding) -> CodecResult<(u32, u32, u32)> {
    match enc {
        WaveSampleEncoding::LpcmI8 => Ok((0, 8, 1)),
        WaveSampleEncoding::LpcmI16Be => Ok((0, 16, 2)),
        WaveSampleEncoding::LpcmI16Le => Ok((CAF_LPCM_FLAG_IS_LITTLE_ENDIAN, 16, 2)),
        WaveSampleEncoding::LpcmI24Be => Ok((0, 24, 3)),
        WaveSampleEncoding::LpcmI24Le => Ok((CAF_LPCM_FLAG_IS_LITTLE_ENDIAN, 24, 3)),
        WaveSampleEncoding::LpcmI32Be => Ok((0, 32, 4)),
        WaveSampleEncoding::LpcmI32Le => Ok((CAF_LPCM_FLAG_IS_LITTLE_ENDIAN, 32, 4)),
        WaveSampleEncoding::IeeeFloat32Be => Ok((CAF_LPCM_FLAG_IS_FLOAT, 32, 4)),
        WaveSampleEncoding::IeeeFloat32Le => Ok((
            CAF_LPCM_FLAG_IS_FLOAT | CAF_LPCM_FLAG_IS_LITTLE_ENDIAN,
            32,
            4,
        )),
        WaveSampleEncoding::IeeeFloat64Be => Ok((CAF_LPCM_FLAG_IS_FLOAT, 64, 8)),
        WaveSampleEncoding::IeeeFloat64Le => Ok((
            CAF_LPCM_FLAG_IS_FLOAT | CAF_LPCM_FLAG_IS_LITTLE_ENDIAN,
            64,
            8,
        )),
        _ => Err(CodecError::new(
            CodecErrorKind::UnsupportedEncoding,
            "指定された符号化形式は CAF LPCM 出力に未対応です",
        )),
    }
}

enum CafEncState {
    Alac {
        config: AlacConfig,
        encoder: AlacPacketEncoder,
        kuki_payload_pos: u64,
        include_layout: bool,
        pending: Vec<i32>,
        pending_frames: usize,
        pkt_sizes: Vec<u32>,
        max_pkt_bytes: u32,
        pkt_scratch: Vec<u8>,
    },
    Lpcm {
        enc: WaveSampleEncoding,
        sample_bytes: usize,
        byte_scratch: Vec<u8>,
    },
}

/// 非ジェネリック CAF ストリーミングエンコーダコアです。
pub struct CafEncoderCore {
    pub info: AudioStreamInfo,
    data_size_pos: u64,
    data_payload_bytes: u64,
    written_frames: u64,
    max_frames: u64,
    finalized: bool,
    state: CafEncState,
}

impl CafEncoderCore {
    /// シーク可能ライターへ CAF ヘッダ・`desc`・`kuki`・`info`・`data` 開始部を書き出して構築します。
    pub fn create(
        writer: &mut dyn CodecWriteSeek,
        options: &CafEncodeOptions,
    ) -> CodecResult<Self> {
        let quota = options.quota();
        quota.validate_sample_rate(options.sample_rate)?;
        quota.validate_channels(options.channels)?;
        write_caf_file_header(writer)?;

        match options.encoding {
            CafOutputEncoding::Alac { bit_depth } => {
                let ch_u8 = u8::try_from(options.channels)
                    .map_err(|_| CodecError::from_kind(CodecErrorKind::InvalidChannelCount))?;
                let config = AlacConfig::new(options.sample_rate, ch_u8, bit_depth)
                    .with_frame_length(options.alac_options.frame_length());
                validate_alac_config(&config, &quota)?;
                let alac_opts = options.alac_options.with_quota(quota);
                let encoder = AlacPacketEncoder::create(config, &alac_opts)?;

                let desc = CafAudioDescription {
                    sample_rate: f64::from(options.sample_rate),
                    format_id: *b"alac",
                    format_flags: match bit_depth {
                        16 => 1,
                        20 => 2,
                        24 => 3,
                        32 => 4,
                        _ => 0,
                    },
                    bytes_per_packet: 0,
                    frames_per_packet: config.frame_length,
                    channels_per_frame: u32::from(options.channels),
                    bits_per_channel: 0,
                };
                write_caf_desc_chunk(writer, &desc)?;

                let include_layout = alac_opts.include_channel_layout();
                let kuki = config.encode_caf_kuki(include_layout);
                write_caf_chunk_header(writer, *b"kuki", kuki.len() as i64)?;
                let kuki_payload_pos = writer.position()?;
                writer.write_all_bytes(&kuki)?;

                write_caf_info_chunk(writer, &options.info_entries)?;

                let data_chunk_pos = writer.position()?;
                write_caf_chunk_header(writer, *b"data", -1)?;
                write_u32_be(writer, 0)?; // mEditCount

                let fl = config.frame_length as usize;
                let pending_cap = fl
                    .checked_mul(options.channels as usize)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let info = AudioStreamInfo {
                    container: ContainerFormat::Caf,
                    encoding: WaveSampleEncoding::Alac,
                    sample_rate: options.sample_rate,
                    channels: options.channels,
                    bits_per_sample: u16::from(bit_depth),
                    valid_bits_per_sample: u16::from(bit_depth),
                    channel_mask: AudioStreamInfo::default_channel_mask(options.channels),
                    block_align: 0,
                    samples_per_block: config.frame_length,
                    total_frames: Some(0),
                    data_byte_len: 0,
                    is_extensible: false,
                };
                Ok(Self {
                    info,
                    data_size_pos: data_chunk_pos.saturating_add(4),
                    data_payload_bytes: 0,
                    written_frames: 0,
                    max_frames: quota.max_frames(),
                    finalized: false,
                    state: CafEncState::Alac {
                        config,
                        encoder,
                        kuki_payload_pos,
                        include_layout,
                        pending: vec![0i32; pending_cap],
                        pending_frames: 0,
                        pkt_sizes: Vec::new(),
                        max_pkt_bytes: 0,
                        pkt_scratch: Vec::with_capacity(config.max_uncompressed_bytes()),
                    },
                })
            }
            CafOutputEncoding::Lpcm(enc) => {
                let (flags, bits, sample_bytes_u32) = lpcm_desc_params(enc)?;
                let sample_bytes = sample_bytes_u32 as usize;
                let frame_bytes = (options.channels as usize)
                    .checked_mul(sample_bytes)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let desc = CafAudioDescription {
                    sample_rate: f64::from(options.sample_rate),
                    format_id: *b"lpcm",
                    format_flags: flags,
                    bytes_per_packet: frame_bytes as u32,
                    frames_per_packet: 1,
                    channels_per_frame: u32::from(options.channels),
                    bits_per_channel: bits,
                };
                write_caf_desc_chunk(writer, &desc)?;
                write_caf_info_chunk(writer, &options.info_entries)?;
                let data_chunk_pos = writer.position()?;
                write_caf_chunk_header(writer, *b"data", -1)?;
                write_u32_be(writer, 0)?; // mEditCount

                let info = AudioStreamInfo {
                    container: ContainerFormat::Caf,
                    encoding: enc,
                    sample_rate: options.sample_rate,
                    channels: options.channels,
                    bits_per_sample: bits as u16,
                    valid_bits_per_sample: bits as u16,
                    channel_mask: AudioStreamInfo::default_channel_mask(options.channels),
                    block_align: frame_bytes as u32,
                    samples_per_block: 1,
                    total_frames: Some(0),
                    data_byte_len: 0,
                    is_extensible: false,
                };
                Ok(Self {
                    info,
                    data_size_pos: data_chunk_pos.saturating_add(4),
                    data_payload_bytes: 0,
                    written_frames: 0,
                    max_frames: quota.max_frames(),
                    finalized: false,
                    state: CafEncState::Lpcm {
                        enc,
                        sample_bytes,
                        byte_scratch: Vec::with_capacity(
                            frame_bytes.saturating_mul(256).min(16_384),
                        ),
                    },
                })
            }
        }
    }

    pub const fn written_frames(&self) -> u64 {
        self.written_frames
    }

    pub const fn is_finalized(&self) -> bool {
        self.finalized
    }

    fn ensure_open(&self) -> CodecResult<()> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        Ok(())
    }

    fn flush_alac_packet(&mut self, writer: &mut dyn CodecWriteSeek) -> CodecResult<()> {
        let ch = self.info.channels as usize;
        let CafEncState::Alac {
            encoder,
            pending,
            pending_frames,
            pkt_sizes,
            max_pkt_bytes,
            pkt_scratch,
            ..
        } = &mut self.state
        else {
            return Ok(());
        };
        if *pending_frames == 0 {
            return Ok(());
        }
        let samples = pending_frames.saturating_mul(ch);
        let src = pending
            .get(..samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        encoder.encode_packet_i32(src, pkt_scratch)?;
        let pkt_len = u32::try_from(pkt_scratch.len())
            .map_err(|_| CodecError::from_kind(CodecErrorKind::ContainerSizeOverflow))?;
        writer.write_all_bytes(pkt_scratch)?;
        pkt_sizes.push(pkt_len);
        if pkt_len > *max_pkt_bytes {
            *max_pkt_bytes = pkt_len;
        }
        self.data_payload_bytes = self
            .data_payload_bytes
            .checked_add(u64::from(pkt_len))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        *pending_frames = 0;
        Ok(())
    }

    /// ALAC 時は右詰め生 `i32`（LPCM 時は左詰め `i32`）を直接書き込みます。
    pub fn encode_raw_i32(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[i32],
    ) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        let next = self
            .written_frames
            .checked_add(frames as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if next > self.max_frames {
            return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
        }

        match &mut self.state {
            CafEncState::Alac { config, .. } => {
                let fl = config.frame_length as usize;
                let mut consumed = 0usize;
                while consumed < frames {
                    let take = match &self.state {
                        CafEncState::Alac { pending_frames, .. } => fl
                            .saturating_sub(*pending_frames)
                            .min(frames.saturating_sub(consumed)),
                        CafEncState::Lpcm { .. } => 0,
                    };
                    if let CafEncState::Alac {
                        pending,
                        pending_frames,
                        ..
                    } = &mut self.state
                    {
                        let src_s = consumed.saturating_mul(ch);
                        let src_e = src_s.saturating_add(take.saturating_mul(ch));
                        let dst_s = pending_frames.saturating_mul(ch);
                        let dst_e = dst_s.saturating_add(take.saturating_mul(ch));
                        if let (Some(src), Some(dst)) =
                            (interleaved.get(src_s..src_e), pending.get_mut(dst_s..dst_e))
                        {
                            dst.copy_from_slice(src);
                        }
                        *pending_frames = pending_frames.saturating_add(take);
                        if *pending_frames == fl {
                            self.flush_alac_packet(writer)?;
                        }
                    }
                    consumed = consumed.saturating_add(take);
                }
                self.written_frames = next;
                Ok(frames)
            }
            CafEncState::Lpcm {
                enc,
                sample_bytes,
                byte_scratch,
            } => {
                byte_scratch.clear();
                byte_scratch.reserve(interleaved.len().saturating_mul(*sample_bytes));
                for &s in interleaved {
                    push_lpcm_sample_i32(*enc, s, byte_scratch);
                }
                writer.write_all_bytes(byte_scratch)?;
                self.data_payload_bytes = self
                    .data_payload_bytes
                    .checked_add(byte_scratch.len() as u64)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                self.written_frames = next;
                Ok(frames)
            }
        }
    }

    /// 左詰めフルスケール `i32` フレームを書き込みます。
    pub fn encode_frames_i32(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[i32],
    ) -> CodecResult<usize> {
        let shift = match &self.state {
            CafEncState::Alac { config, .. } => 32u32.saturating_sub(u32::from(config.bit_depth)),
            CafEncState::Lpcm { .. } => 0,
        };
        if shift == 0 {
            return self.encode_raw_i32(writer, interleaved);
        }
        let shifted: Vec<i32> = interleaved.iter().map(|&s| s >> shift).collect();
        self.encode_raw_i32(writer, &shifted)
    }

    /// `i16` フレームを書き込みます。
    pub fn encode_frames_i16(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[i16],
    ) -> CodecResult<usize> {
        match &self.state {
            CafEncState::Alac { config, .. } => {
                let bps = config.bit_depth;
                let raw: Vec<i32> = interleaved
                    .iter()
                    .map(|&s| {
                        if bps == 16 {
                            i32::from(s)
                        } else {
                            i32::from(s) << u32::from(bps.saturating_sub(16))
                        }
                    })
                    .collect();
                self.encode_raw_i32(writer, &raw)
            }
            CafEncState::Lpcm { .. } => {
                let raw: Vec<i32> = interleaved.iter().map(|&s| i32::from(s) << 16).collect();
                self.encode_raw_i32(writer, &raw)
            }
        }
    }

    /// `f32` フレームを書き込みます。
    pub fn encode_frames_f32(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[f32],
    ) -> CodecResult<usize> {
        match &self.state {
            CafEncState::Alac { config, .. } => {
                let bps = config.bit_depth;
                let raw: Vec<i32> = interleaved
                    .iter()
                    .map(|&s| f64_to_raw_bps(f64::from(sanitize_f32(s)), bps))
                    .collect();
                self.encode_raw_i32(writer, &raw)
            }
            CafEncState::Lpcm { .. } => {
                let raw: Vec<i32> = interleaved
                    .iter()
                    .map(|&s| crate::pcm::f32_to_i32(sanitize_f32(s)))
                    .collect();
                self.encode_raw_i32(writer, &raw)
            }
        }
    }

    /// `f64` フレームを書き込みます。
    pub fn encode_frames_f64(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[f64],
    ) -> CodecResult<usize> {
        match &self.state {
            CafEncState::Alac { config, .. } => {
                let bps = config.bit_depth;
                let raw: Vec<i32> = interleaved
                    .iter()
                    .map(|&s| f64_to_raw_bps(s, bps))
                    .collect();
                self.encode_raw_i32(writer, &raw)
            }
            CafEncState::Lpcm { .. } => {
                let raw: Vec<i32> = interleaved
                    .iter()
                    .map(|&s| crate::pcm::f64_to_i32(sanitize_f64(s)))
                    .collect();
                self.encode_raw_i32(writer, &raw)
            }
        }
    }

    /// 未フラッシュパケットを書き出し、`data` / `kuki` サイズ更新と `pakt` 追記を行って確定します。
    pub fn finalize(&mut self, writer: &mut dyn CodecWriteSeek) -> CodecResult<AudioStreamInfo> {
        self.ensure_open()?;
        if let CafEncState::Alac { .. } = &self.state {
            self.flush_alac_packet(writer)?;
        }

        let end_of_data_pos = writer.position()?;
        let data_chunk_size = 4i64
            .checked_add(self.data_payload_bytes as i64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let _ = writer.seek_abs(self.data_size_pos)?;
        write_i64_be(writer, data_chunk_size)?;

        match &mut self.state {
            CafEncState::Alac {
                config,
                kuki_payload_pos,
                include_layout,
                pkt_sizes,
                max_pkt_bytes,
                ..
            } => {
                let avg_bps = if self.written_frames > 0 {
                    let bits = u128::from(self.data_payload_bytes).saturating_mul(8);
                    let num = bits.saturating_mul(u128::from(config.sample_rate));
                    (num / u128::from(self.written_frames)).min(u128::from(u32::MAX)) as u32
                } else {
                    0
                };
                config.max_frame_bytes = *max_pkt_bytes;
                config.avg_bit_rate = avg_bps;
                let kuki = config.encode_caf_kuki(*include_layout);
                let _ = writer.seek_abs(*kuki_payload_pos)?;
                writer.write_all_bytes(&kuki)?;

                let _ = writer.seek_abs(end_of_data_pos)?;
                let rem_frames = if self.written_frames == 0 {
                    0i32
                } else {
                    let fl = u64::from(config.frame_length);
                    let mod_f = self.written_frames % fl;
                    if mod_f == 0 {
                        0i32
                    } else {
                        fl.saturating_sub(mod_f) as i32
                    }
                };
                write_caf_pakt_chunk(writer, pkt_sizes, self.written_frames, 0, rem_frames)?;
            }
            CafEncState::Lpcm { .. } => {
                let _ = writer.seek_abs(end_of_data_pos)?;
            }
        }

        writer.flush_bytes()?;
        self.info.total_frames = Some(self.written_frames);
        self.info.data_byte_len = self.data_payload_bytes;
        self.finalized = true;
        Ok(self.info)
    }
}

fn push_lpcm_sample_i32(enc: WaveSampleEncoding, s: i32, out: &mut Vec<u8>) {
    match enc {
        WaveSampleEncoding::LpcmI8 => out.push(i32_to_i8_pcm(s) as u8),
        WaveSampleEncoding::LpcmI16Be => out.extend_from_slice(&((s >> 16) as i16).to_be_bytes()),
        WaveSampleEncoding::LpcmI16Le => out.extend_from_slice(&((s >> 16) as i16).to_le_bytes()),
        WaveSampleEncoding::LpcmI24Be => out.extend_from_slice(&i32_to_i24_be(s)),
        WaveSampleEncoding::LpcmI24Le => out.extend_from_slice(&i32_to_i24_le(s)),
        WaveSampleEncoding::LpcmI32Be => out.extend_from_slice(&s.to_be_bytes()),
        WaveSampleEncoding::LpcmI32Le => out.extend_from_slice(&s.to_le_bytes()),
        WaveSampleEncoding::IeeeFloat32Be => {
            out.extend_from_slice(&crate::pcm::i32_to_f32(s).to_be_bytes())
        }
        WaveSampleEncoding::IeeeFloat32Le => {
            out.extend_from_slice(&crate::pcm::i32_to_f32(s).to_le_bytes())
        }
        WaveSampleEncoding::IeeeFloat64Be => {
            out.extend_from_slice(&crate::pcm::i32_to_f64(s).to_be_bytes())
        }
        WaveSampleEncoding::IeeeFloat64Le => {
            out.extend_from_slice(&crate::pcm::i32_to_f64(s).to_le_bytes())
        }
        _ => {}
    }
}
