//! 非ジェネリック CAF ストリーミング復号コア（ALAC & LPCM 対応・サンプル精度シーク）です。

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::alac::AlacConfig;
use crate::alac::packet_dec::AlacPacketDecoder;
use crate::caf::chunks::{
    CAF_LPCM_FLAG_IS_FLOAT, CAF_LPCM_FLAG_IS_LITTLE_ENDIAN, CafPacketTable, parse_caf_container,
};
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecReadSeek;
use crate::pcm::{
    i8_pcm_to_f32, i8_pcm_to_f64, i8_pcm_to_i32, i24_be_to_i32, i24_le_to_i32, i32_to_f32,
    i32_to_f64, i32_to_i16, sanitize_f32, sanitize_f64,
};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CafLpcmKind {
    I8,
    I16Be,
    I16Le,
    I24Be,
    I24Le,
    I32Be,
    I32Le,
    F32Be,
    F32Le,
    F64Be,
    F64Le,
}

impl CafLpcmKind {
    fn from_desc(flags: u32, bits: u32) -> CodecResult<(Self, WaveSampleEncoding, usize)> {
        let is_float = (flags & CAF_LPCM_FLAG_IS_FLOAT) != 0;
        let is_le = (flags & CAF_LPCM_FLAG_IS_LITTLE_ENDIAN) != 0;
        match (is_float, is_le, bits) {
            (false, _, 8) => Ok((Self::I8, WaveSampleEncoding::LpcmI8, 1)),
            (false, false, 16) => Ok((Self::I16Be, WaveSampleEncoding::LpcmI16Be, 2)),
            (false, true, 16) => Ok((Self::I16Le, WaveSampleEncoding::LpcmI16Le, 2)),
            (false, false, 24) => Ok((Self::I24Be, WaveSampleEncoding::LpcmI24Be, 3)),
            (false, true, 24) => Ok((Self::I24Le, WaveSampleEncoding::LpcmI24Le, 3)),
            (false, false, 32) => Ok((Self::I32Be, WaveSampleEncoding::LpcmI32Be, 4)),
            (false, true, 32) => Ok((Self::I32Le, WaveSampleEncoding::LpcmI32Le, 4)),
            (true, false, 32) => Ok((Self::F32Be, WaveSampleEncoding::IeeeFloat32Be, 4)),
            (true, true, 32) => Ok((Self::F32Le, WaveSampleEncoding::IeeeFloat32Le, 4)),
            (true, false, 64) => Ok((Self::F64Be, WaveSampleEncoding::IeeeFloat64Be, 8)),
            (true, true, 64) => Ok((Self::F64Le, WaveSampleEncoding::IeeeFloat64Le, 8)),
            _ => Err(CodecError::new(
                CodecErrorKind::UnsupportedEncoding,
                "未対応の CAF LPCM 形式です",
            )),
        }
    }
}

enum CafInnerState {
    Alac {
        config: AlacConfig,
        decoder: AlacPacketDecoder,
        pakt: CafPacketTable,
        priming_frames: u64,
        valid_frames: u64,
        cur_pkt_idx: usize,
        pkt_buf: Vec<u8>,
        decoded_i32: Vec<i32>,
        decoded_frames: usize,
        frame_cursor: usize,
    },
    Lpcm {
        kind: CafLpcmKind,
        sample_bytes: usize,
        frame_bytes: usize,
        total_frames: u64,
        byte_buf: Vec<u8>,
    },
}

/// 非ジェネリック CAF ストリーミング復号コアです。
pub struct CafDecoderCore {
    pub info: AudioStreamInfo,
    pub info_entries: Vec<(String, String)>,
    pub channel_layout_tag: Option<u32>,
    data_payload_pos: u64,
    data_payload_len: Option<u64>,
    pos_frames: u64,
    state: CafInnerState,
}

impl CafDecoderCore {
    /// シーク可能リーダーから CAF デコーダコアを構築します。
    pub fn open(reader: &mut dyn CodecReadSeek, quota: &CodecQuota) -> CodecResult<Self> {
        let parsed = parse_caf_container(reader, quota)?;
        let ch = parsed.desc.channels_per_frame as u16;
        let sample_rate = parsed.desc.sample_rate as u32;

        match &parsed.desc.format_id {
            b"alac" => {
                let kuki = parsed.kuki.ok_or_else(|| {
                    CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "CAF ALAC ファイルに必須の kuki チャンクが存在しません",
                    )
                })?;
                let config = AlacConfig::parse_magic_cookie(&kuki, quota)?;
                let decoder = AlacPacketDecoder::create(config, quota)?;
                let pakt = parsed.pakt.ok_or_else(|| {
                    CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "CAF ALAC ファイルに必須の pakt チャンクが存在しません",
                    )
                })?;
                let priming = pakt.priming_frames.max(0) as u64;
                let total_pkt_frames: u64 = pakt.packet_frames.iter().map(|&f| u64::from(f)).sum();
                let valid_frames = if pakt.number_valid_frames > 0 {
                    pakt.number_valid_frames as u64
                } else {
                    total_pkt_frames
                        .saturating_sub(priming)
                        .saturating_sub(pakt.remainder_frames.max(0) as u64)
                };
                let max_pkt_bytes = pakt.packet_sizes.iter().copied().max().unwrap_or(0) as usize;
                quota.validate_decode_alloc_bytes(max_pkt_bytes)?;
                let fl = config.frame_length as usize;
                let buf_samples = fl
                    .checked_mul(config.num_channels as usize)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let info = AudioStreamInfo {
                    container: ContainerFormat::Caf,
                    encoding: WaveSampleEncoding::Alac,
                    sample_rate: config.sample_rate,
                    channels: u16::from(config.num_channels),
                    bits_per_sample: u16::from(config.bit_depth),
                    valid_bits_per_sample: u16::from(config.bit_depth),
                    channel_mask: AudioStreamInfo::default_channel_mask(u16::from(
                        config.num_channels,
                    )),
                    block_align: 0,
                    samples_per_block: config.frame_length,
                    total_frames: Some(valid_frames),
                    data_byte_len: parsed.data_payload_len.unwrap_or(0),
                    is_extensible: false,
                };
                let _ = reader.seek_abs(parsed.data_payload_pos)?;
                let mut core = Self {
                    info,
                    info_entries: parsed.info_entries,
                    channel_layout_tag: parsed.channel_layout_tag.or(config.channel_layout_tag),
                    data_payload_pos: parsed.data_payload_pos,
                    data_payload_len: parsed.data_payload_len,
                    pos_frames: 0,
                    state: CafInnerState::Alac {
                        config,
                        decoder,
                        pakt,
                        priming_frames: priming,
                        valid_frames,
                        cur_pkt_idx: 0,
                        pkt_buf: Vec::with_capacity(max_pkt_bytes.min(65_536)),
                        decoded_i32: vec![0i32; buf_samples],
                        decoded_frames: 0,
                        frame_cursor: 0,
                    },
                };
                if priming > 0 && valid_frames > 0 {
                    let _ = core.seek_to_frame(reader, 0)?;
                }
                Ok(core)
            }
            b"lpcm" => {
                let (kind, enc, sample_bytes) =
                    CafLpcmKind::from_desc(parsed.desc.format_flags, parsed.desc.bits_per_channel)?;
                let frame_bytes = (ch as usize)
                    .checked_mul(sample_bytes)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                if frame_bytes == 0 {
                    return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
                }
                let data_len = parsed.data_payload_len.unwrap_or(0);
                let total_frames = data_len / (frame_bytes as u64);
                quota.validate_frames(total_frames)?;
                let info = AudioStreamInfo {
                    container: ContainerFormat::Caf,
                    encoding: enc,
                    sample_rate,
                    channels: ch,
                    bits_per_sample: parsed.desc.bits_per_channel as u16,
                    valid_bits_per_sample: parsed.desc.bits_per_channel as u16,
                    channel_mask: AudioStreamInfo::default_channel_mask(ch),
                    block_align: frame_bytes as u32,
                    samples_per_block: 1,
                    total_frames: Some(total_frames),
                    data_byte_len: data_len,
                    is_extensible: false,
                };
                let _ = reader.seek_abs(parsed.data_payload_pos)?;
                Ok(Self {
                    info,
                    info_entries: parsed.info_entries,
                    channel_layout_tag: parsed.channel_layout_tag,
                    data_payload_pos: parsed.data_payload_pos,
                    data_payload_len: parsed.data_payload_len,
                    pos_frames: 0,
                    state: CafInnerState::Lpcm {
                        kind,
                        sample_bytes,
                        frame_bytes,
                        total_frames,
                        byte_buf: vec![0u8; frame_bytes.saturating_mul(256).min(16_384)],
                    },
                })
            }
            _ => Err(CodecError::new(
                CodecErrorKind::UnsupportedEncoding,
                "未対応の CAF mFormatID です（alac / lpcm のみ対応）",
            )),
        }
    }

    /// ALAC 時の `AlacConfig` を返します（LPCM 時は `None`）。
    pub const fn alac_config(&self) -> Option<&AlacConfig> {
        match &self.state {
            CafInnerState::Alac { config, .. } => Some(config),
            CafInnerState::Lpcm { .. } => None,
        }
    }

    /// 現在の再生フレーム位置を返します。
    pub const fn position_frames(&self) -> u64 {
        self.pos_frames
    }

    /// 残りフレーム数を返します。
    pub const fn remaining_frames(&self) -> Option<u64> {
        let total = match &self.state {
            CafInnerState::Alac { valid_frames, .. } => *valid_frames,
            CafInnerState::Lpcm { total_frames, .. } => *total_frames,
        };
        Some(total.saturating_sub(self.pos_frames))
    }

    /// 終端に到達しているかを返します。
    pub const fn is_finished(&self) -> bool {
        let total = match &self.state {
            CafInnerState::Alac { valid_frames, .. } => *valid_frames,
            CafInnerState::Lpcm { total_frames, .. } => *total_frames,
        };
        self.pos_frames >= total
    }

    /// サンプルフレーム精度でシークします。
    pub fn seek_to_frame(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        target_frame: u64,
    ) -> CodecResult<u64> {
        match &mut self.state {
            CafInnerState::Alac {
                decoder,
                pakt,
                priming_frames,
                valid_frames,
                cur_pkt_idx,
                pkt_buf,
                decoded_i32,
                decoded_frames,
                frame_cursor,
                ..
            } => {
                let clamped = target_frame.min(*valid_frames);
                self.pos_frames = clamped;
                *decoded_frames = 0;
                *frame_cursor = 0;
                if clamped >= *valid_frames {
                    *cur_pkt_idx = pakt.packet_sizes.len();
                    return Ok(clamped);
                }
                let raw_target = priming_frames.saturating_add(clamped);
                let mut acc = 0u64;
                let mut found_idx = pakt.packet_sizes.len();
                let mut in_pkt_off = 0usize;
                for (idx, &pf) in pakt.packet_frames.iter().enumerate() {
                    let end = acc.saturating_add(u64::from(pf));
                    if raw_target < end {
                        found_idx = idx;
                        in_pkt_off = raw_target.saturating_sub(acc) as usize;
                        break;
                    }
                    acc = end;
                }
                if found_idx >= pakt.packet_sizes.len() {
                    *cur_pkt_idx = pakt.packet_sizes.len();
                    return Ok(clamped);
                }
                let rel_off = pakt.packet_offsets.get(found_idx).copied().unwrap_or(0);
                let pkt_sz = pakt.packet_sizes.get(found_idx).copied().unwrap_or(0) as usize;
                let abs_off = self
                    .data_payload_pos
                    .checked_add(rel_off)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let _ = reader.seek_abs(abs_off)?;
                pkt_buf.resize(pkt_sz, 0);
                reader.read_exact_bytes(pkt_buf)?;
                let got = decoder.decode_packet_i32(pkt_buf, decoded_i32)?;
                *cur_pkt_idx = found_idx.saturating_add(1);
                *decoded_frames = got;
                *frame_cursor = in_pkt_off.min(got);
                Ok(clamped)
            }
            CafInnerState::Lpcm {
                frame_bytes,
                total_frames,
                ..
            } => {
                let clamped = target_frame.min(*total_frames);
                let byte_off = clamped
                    .checked_mul(*frame_bytes as u64)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let abs_off = self
                    .data_payload_pos
                    .checked_add(byte_off)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let _ = reader.seek_abs(abs_off)?;
                self.pos_frames = clamped;
                Ok(clamped)
            }
        }
    }

    fn ensure_alac_frame_ready(&mut self, reader: &mut dyn CodecReadSeek) -> CodecResult<usize> {
        let CafInnerState::Alac {
            decoder,
            pakt,
            valid_frames,
            cur_pkt_idx,
            pkt_buf,
            decoded_i32,
            decoded_frames,
            frame_cursor,
            ..
        } = &mut self.state
        else {
            return Ok(0);
        };
        if self.pos_frames >= *valid_frames {
            return Ok(0);
        }
        let avail = decoded_frames.saturating_sub(*frame_cursor);
        if avail > 0 {
            return Ok(avail.min(valid_frames.saturating_sub(self.pos_frames) as usize));
        }
        if *cur_pkt_idx >= pakt.packet_sizes.len() {
            return Ok(0);
        }
        let rel_off = pakt.packet_offsets.get(*cur_pkt_idx).copied().unwrap_or(0);
        let pkt_sz = pakt.packet_sizes.get(*cur_pkt_idx).copied().unwrap_or(0) as usize;
        if let Some(dlen) = self.data_payload_len
            && rel_off.saturating_add(pkt_sz as u64) > dlen
        {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        let abs_off = self
            .data_payload_pos
            .checked_add(rel_off)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let _ = reader.seek_abs(abs_off)?;
        pkt_buf.resize(pkt_sz, 0);
        reader.read_exact_bytes(pkt_buf)?;
        let got = decoder.decode_packet_i32(pkt_buf, decoded_i32)?;
        *cur_pkt_idx = cur_pkt_idx.saturating_add(1);
        *decoded_frames = got;
        *frame_cursor = 0;
        Ok(got.min(valid_frames.saturating_sub(self.pos_frames) as usize))
    }

    /// ALAC 右詰め符号付き生 `i32`（LPCM 時は左詰め `i32`）へ直接復号します。
    pub fn decode_raw_i32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        if max_frames == 0 {
            return Ok(0);
        }
        match &self.state {
            CafInnerState::Alac { .. } => {
                let mut written = 0usize;
                while written < max_frames {
                    let avail = self.ensure_alac_frame_ready(reader)?;
                    if avail == 0 {
                        break;
                    }
                    let take = avail.min(max_frames.saturating_sub(written));
                    let CafInnerState::Alac {
                        decoded_i32,
                        frame_cursor,
                        ..
                    } = &mut self.state
                    else {
                        break;
                    };
                    let src_s = frame_cursor.saturating_mul(ch);
                    let src_e = src_s.saturating_add(take.saturating_mul(ch));
                    let dst_s = written.saturating_mul(ch);
                    let dst_e = dst_s.saturating_add(take.saturating_mul(ch));
                    if let (Some(src), Some(dst)) = (
                        decoded_i32.get(src_s..src_e),
                        out_interleaved.get_mut(dst_s..dst_e),
                    ) {
                        dst.copy_from_slice(src);
                    }
                    *frame_cursor = frame_cursor.saturating_add(take);
                    self.pos_frames = self.pos_frames.saturating_add(take as u64);
                    written = written.saturating_add(take);
                }
                Ok(written)
            }
            CafInnerState::Lpcm { .. } => self.decode_lpcm_i32(reader, out_interleaved),
        }
    }

    fn decode_lpcm_i32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        let max_frames = out_interleaved.len() / ch;
        let CafInnerState::Lpcm {
            kind,
            sample_bytes,
            frame_bytes,
            total_frames,
            byte_buf,
        } = &mut self.state
        else {
            return Ok(0);
        };
        let rem = total_frames.saturating_sub(self.pos_frames) as usize;
        let target_frames = max_frames.min(rem);
        if target_frames == 0 {
            return Ok(0);
        }
        let max_batch = (byte_buf.len() / *frame_bytes).max(1);
        let mut written = 0usize;
        while written < target_frames {
            let take = target_frames.saturating_sub(written).min(max_batch);
            let read_len = take.saturating_mul(*frame_bytes);
            if byte_buf.len() < read_len {
                byte_buf.resize(read_len, 0);
            }
            let Some(raw) = byte_buf.get_mut(..read_len) else {
                break;
            };
            reader.read_exact_bytes(raw)?;
            let samples = take.saturating_mul(ch);
            for s_idx in 0..samples {
                let off = s_idx.saturating_mul(*sample_bytes);
                let chunk = raw
                    .get(off..off.saturating_add(*sample_bytes))
                    .unwrap_or(&[]);
                let val = decode_lpcm_sample_i32(*kind, chunk);
                if let Some(d) =
                    out_interleaved.get_mut(written.saturating_mul(ch).saturating_add(s_idx))
                {
                    *d = val;
                }
            }
            written = written.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
        }
        Ok(written)
    }

    /// 左詰めフルスケール `i32` へ復号します。
    pub fn decode_frames_i32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let shift = match &self.state {
            CafInnerState::Alac { config, .. } => 32u32.saturating_sub(u32::from(config.bit_depth)),
            CafInnerState::Lpcm { .. } => 0,
        };
        let n = self.decode_raw_i32(reader, out_interleaved)?;
        if shift > 0 {
            let ch = self.info.channels as usize;
            for d in out_interleaved.iter_mut().take(n.saturating_mul(ch)) {
                *d <<= shift;
            }
        }
        Ok(n)
    }

    /// `i16` へ復号します。
    pub fn decode_frames_i16(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i16],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0i32; out_interleaved.len()];
        let n = self.decode_frames_i32(reader, &mut tmp)?;
        for (d, &s) in out_interleaved
            .iter_mut()
            .zip(tmp.iter())
            .take(n.saturating_mul(ch))
        {
            *d = i32_to_i16(s);
        }
        Ok(n)
    }

    /// `f32` へ復号します。
    pub fn decode_frames_f32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [f32],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0i32; out_interleaved.len()];
        let n = self.decode_frames_i32(reader, &mut tmp)?;
        for (d, &s) in out_interleaved
            .iter_mut()
            .zip(tmp.iter())
            .take(n.saturating_mul(ch))
        {
            *d = i32_to_f32(s);
        }
        Ok(n)
    }

    /// `f64` へ復号します。
    pub fn decode_frames_f64(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [f64],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0i32; out_interleaved.len()];
        let n = self.decode_frames_i32(reader, &mut tmp)?;
        for (d, &s) in out_interleaved
            .iter_mut()
            .zip(tmp.iter())
            .take(n.saturating_mul(ch))
        {
            *d = i32_to_f64(s);
        }
        Ok(n)
    }
}

fn decode_lpcm_sample_i32(kind: CafLpcmKind, b: &[u8]) -> i32 {
    match kind {
        CafLpcmKind::I8 => i8_pcm_to_i32(b.first().copied().unwrap_or(0) as i8),
        CafLpcmKind::I16Be => match *b {
            [x0, x1] => (i16::from_be_bytes([x0, x1]) as i32) << 16,
            _ => 0,
        },
        CafLpcmKind::I16Le => match *b {
            [x0, x1] => (i16::from_le_bytes([x0, x1]) as i32) << 16,
            _ => 0,
        },
        CafLpcmKind::I24Be => match *b {
            [x0, x1, x2] => i24_be_to_i32([x0, x1, x2]),
            _ => 0,
        },
        CafLpcmKind::I24Le => match *b {
            [x0, x1, x2] => i24_le_to_i32([x0, x1, x2]),
            _ => 0,
        },
        CafLpcmKind::I32Be => match *b {
            [x0, x1, x2, x3] => i32::from_be_bytes([x0, x1, x2, x3]),
            _ => 0,
        },
        CafLpcmKind::I32Le => match *b {
            [x0, x1, x2, x3] => i32::from_le_bytes([x0, x1, x2, x3]),
            _ => 0,
        },
        CafLpcmKind::F32Be => match *b {
            [x0, x1, x2, x3] => {
                crate::pcm::f32_to_i32(sanitize_f32(f32::from_be_bytes([x0, x1, x2, x3])))
            }
            _ => 0,
        },
        CafLpcmKind::F32Le => match *b {
            [x0, x1, x2, x3] => {
                crate::pcm::f32_to_i32(sanitize_f32(f32::from_le_bytes([x0, x1, x2, x3])))
            }
            _ => 0,
        },
        CafLpcmKind::F64Be => match *b {
            [x0, x1, x2, x3, x4, x5, x6, x7] => {
                crate::pcm::f64_to_i32(sanitize_f64(f64::from_be_bytes([
                    x0, x1, x2, x3, x4, x5, x6, x7,
                ])))
            }
            _ => 0,
        },
        CafLpcmKind::F64Le => match *b {
            [x0, x1, x2, x3, x4, x5, x6, x7] => {
                crate::pcm::f64_to_i32(sanitize_f64(f64::from_le_bytes([
                    x0, x1, x2, x3, x4, x5, x6, x7,
                ])))
            }
            _ => 0,
        },
    }
}

/// 8-bit 符号付き整数変換補助の未使用警告防止用（LPCM 互換ヘルパー）。
#[allow(dead_code)]
pub(crate) fn _keep_i8_float_helpers(s: i8) -> (f32, f64) {
    (i8_pcm_to_f32(s), i8_pcm_to_f64(s))
}
