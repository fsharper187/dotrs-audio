use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::ima_core::{estimate_initial_ima_step_index, ima_decode_nibble, ima_encode_sample};

/// QuickTime `ima4` の 1 チャンネル・1 パケットあたりバイト数。
pub const IMA4_PACKET_BYTES_PER_CHANNEL: usize = 34;

/// QuickTime `ima4` の 1 パケットあたりサンプルフレーム数。
pub const IMA4_SAMPLES_PER_PACKET: usize = 64;

/// 1 パケット分の QuickTime `ima4` データをインターリーブ `i16` サンプル列へ復号します。
pub fn decode_ima4_packet(packet: &[u8], channels: usize, out_i16: &mut [i16]) -> CodecResult<()> {
    if channels == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
    }
    let expected_packet_bytes = channels
        .checked_mul(IMA4_PACKET_BYTES_PER_CHANNEL)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if packet.len() < expected_packet_bytes {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    }
    let need_samples = IMA4_SAMPLES_PER_PACKET
        .checked_mul(channels)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if out_i16.len() < need_samples {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
    }

    for ch in 0..channels {
        let ch_off = ch.saturating_mul(IMA4_PACKET_BYTES_PER_CHANNEL);
        let (Some(&h0), Some(&h1)) = (packet.get(ch_off), packet.get(ch_off.saturating_add(1)))
        else {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
        };
        let header = u16::from_be_bytes([h0, h1]);
        let mut predictor = ((header & 0xFF80) as i16) as i32;
        let mut step_index = (header & 0x007F) as u8;
        if step_index > 88 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "AIFF-C ima4 の step_index が有効範囲（0..=88）を超えています",
            ));
        }

        let data_off = ch_off.saturating_add(2);
        for b_idx in 0..32usize {
            let byte = packet
                .get(data_off.saturating_add(b_idx))
                .copied()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let f_lo = b_idx.saturating_mul(2);
            let s_lo = ima_decode_nibble(&mut predictor, &mut step_index, byte & 0x0F);
            let out_lo = f_lo.saturating_mul(channels).saturating_add(ch);
            if let Some(dst) = out_i16.get_mut(out_lo) {
                *dst = s_lo;
            }
            let f_hi = f_lo.saturating_add(1);
            let s_hi = ima_decode_nibble(&mut predictor, &mut step_index, (byte >> 4) & 0x0F);
            let out_hi = f_hi.saturating_mul(channels).saturating_add(ch);
            if let Some(dst) = out_i16.get_mut(out_hi) {
                *dst = s_hi;
            }
        }
    }
    Ok(())
}

/// QuickTime `ima4` パケットエンコーダ状態（パケット間でチャンネル別 `step_index` を保持）。
pub struct Ima4EncoderState {
    channels: usize,
    packet_bytes: usize,
    step_indices: Vec<u8>,
    initialized: bool,
}

impl Ima4EncoderState {
    /// 指定チャンネル数で `ima4` エンコーダ状態を構築します。
    pub fn create(channels: u16) -> CodecResult<Self> {
        if channels == 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
        }
        let ch = channels as usize;
        let packet_bytes = ch
            .checked_mul(IMA4_PACKET_BYTES_PER_CHANNEL)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        Ok(Self {
            channels: ch,
            packet_bytes,
            step_indices: vec![0u8; ch],
            initialized: false,
        })
    }

    /// 1 パケットあたりのエンコード後バイト数を返します。
    pub const fn packet_bytes(&self) -> usize {
        self.packet_bytes
    }

    /// 1 パケット（64 フレーム × チャンネル数）のインターリーブ `i16` を符号化します。
    pub fn encode_packet(&mut self, frames_i16: &[i16], out_packet: &mut [u8]) -> CodecResult<()> {
        if out_packet.len() < self.packet_bytes {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
        }
        for b in out_packet.iter_mut().take(self.packet_bytes) {
            *b = 0;
        }
        if !self.initialized {
            for ch in 0..self.channels {
                let est = estimate_initial_ima_step_index(
                    frames_i16,
                    self.channels,
                    IMA4_SAMPLES_PER_PACKET,
                    ch,
                );
                if let Some(dst) = self.step_indices.get_mut(ch) {
                    *dst = est;
                }
            }
            self.initialized = true;
        }

        for ch in 0..self.channels {
            let first = frames_i16.get(ch).copied().unwrap_or(0);
            let header_pred_i16 = ((first as u16) & 0xFF80) as i16;
            let mut predictor = header_pred_i16 as i32;
            let idx_slot = self
                .step_indices
                .get_mut(ch)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            *idx_slot = (*idx_slot).min(88);
            let header = ((header_pred_i16 as u16) & 0xFF80) | (*idx_slot as u16);
            let [h0, h1] = header.to_be_bytes();

            let ch_off = ch.saturating_mul(IMA4_PACKET_BYTES_PER_CHANNEL);
            if let Some(dst) = out_packet.get_mut(ch_off..ch_off.saturating_add(2)) {
                dst.copy_from_slice(&[h0, h1]);
            }

            let data_off = ch_off.saturating_add(2);
            for b_idx in 0..32usize {
                let f_lo = b_idx.saturating_mul(2);
                let f_hi = f_lo.saturating_add(1);
                let s_lo = frames_i16
                    .get(f_lo.saturating_mul(self.channels).saturating_add(ch))
                    .copied()
                    .unwrap_or(0);
                let s_hi = frames_i16
                    .get(f_hi.saturating_mul(self.channels).saturating_add(ch))
                    .copied()
                    .unwrap_or(0);
                let n_lo = ima_encode_sample(&mut predictor, idx_slot, s_lo);
                let n_hi = ima_encode_sample(&mut predictor, idx_slot, s_hi);
                if let Some(dst) = out_packet.get_mut(data_off.saturating_add(b_idx)) {
                    *dst = (n_lo & 0x0F) | ((n_hi & 0x0F) << 4);
                }
            }
        }
        Ok(())
    }
}
