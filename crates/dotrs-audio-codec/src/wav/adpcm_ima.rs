use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::ima_core::{estimate_initial_ima_step_index, ima_decode_nibble, ima_encode_sample};

/// 既定の IMA ADPCM ブロックあたりサンプルフレーム数（1ch 時 256B / 2ch 時 512B）。
pub const DEFAULT_IMA_ADPCM_SAMPLES_PER_BLOCK: u16 = 505;

/// チャンネル数と `samples_per_block` から IMA ADPCM の `block_align` を計算・検証します。
pub fn compute_ima_block_align(channels: u16, samples_per_block: u16) -> CodecResult<u32> {
    if channels == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
    }
    if samples_per_block < 9 || (samples_per_block.saturating_sub(1)) % 8 != 0 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidBlockAlign,
            "IMA ADPCM の samples_per_block は 8n + 1（>= 9）である必要があります",
        ));
    }
    let data_bytes_per_ch = ((samples_per_block.saturating_sub(1)) as u32) / 2;
    let bytes_per_ch = 4u32
        .checked_add(data_bytes_per_ch)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    bytes_per_ch
        .checked_mul(channels as u32)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))
}

/// チャンネル数と `block_align` から `samples_per_block` を逆算・検証します。
pub fn compute_ima_samples_per_block(channels: u16, block_align: u32) -> CodecResult<u32> {
    if channels == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
    }
    let ch = channels as u32;
    if block_align % ch != 0 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidBlockAlign,
            "IMA ADPCM の block_align がチャンネル数の倍数ではありません",
        ));
    }
    let bytes_per_ch = block_align / ch;
    if bytes_per_ch < 4 || (bytes_per_ch.saturating_sub(4)) % 4 != 0 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidBlockAlign,
            "IMA ADPCM のチャンネルあたりブロック長が 4 + 4n バイトではありません",
        ));
    }
    let data_bytes = bytes_per_ch.saturating_sub(4);
    let spb = data_bytes
        .checked_mul(2)
        .and_then(|v| v.checked_add(1))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    Ok(spb)
}

/// 1 ブロック分の IMA ADPCM データをインターリーブ `i16` サンプル列へ復号します。
pub fn decode_ima_block(
    block: &[u8],
    channels: usize,
    samples_per_block: usize,
    out_i16: &mut [i16],
) -> CodecResult<()> {
    if channels == 0 || samples_per_block == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
    }
    let header_bytes = channels
        .checked_mul(4)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if block.len() < header_bytes {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    }
    let need_samples = samples_per_block
        .checked_mul(channels)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if out_i16.len() < need_samples {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
    }

    let mut predictors = vec![0i32; channels];
    let mut step_indices = vec![0u8; channels];

    for ch in 0..channels {
        let off = ch.saturating_mul(4);
        let (Some(&b0), Some(&b1), Some(&idx)) = (
            block.get(off),
            block.get(off.saturating_add(1)),
            block.get(off.saturating_add(2)),
        ) else {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
        };
        if idx > 88 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "IMA ADPCM の step_index が有効範囲（0..=88）を超えています",
            ));
        }
        let pred = i16::from_le_bytes([b0, b1]) as i32;
        if let Some(p_dst) = predictors.get_mut(ch) {
            *p_dst = pred;
        }
        if let Some(i_dst) = step_indices.get_mut(ch) {
            *i_dst = idx;
        }
        if let Some(out_dst) = out_i16.get_mut(ch) {
            *out_dst = pred as i16;
        }
    }

    let mut pos = header_bytes;
    let mut frame = 1usize;
    while frame < samples_per_block {
        let group_frames = samples_per_block.saturating_sub(frame).min(8);
        for ch in 0..channels {
            let (Some(pred), Some(idx)) = (predictors.get_mut(ch), step_indices.get_mut(ch)) else {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
            };
            let bytes_in_group = group_frames.div_ceil(2);
            for b_idx in 0..bytes_in_group {
                let byte = block
                    .get(pos.saturating_add(b_idx))
                    .copied()
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                let f_lo = frame.saturating_add(b_idx.saturating_mul(2));
                if f_lo < samples_per_block {
                    let s_lo = ima_decode_nibble(pred, idx, byte & 0x0F);
                    let out_off = f_lo.saturating_mul(channels).saturating_add(ch);
                    if let Some(dst) = out_i16.get_mut(out_off) {
                        *dst = s_lo;
                    }
                }
                let f_hi = f_lo.saturating_add(1);
                if f_hi < samples_per_block {
                    let s_hi = ima_decode_nibble(pred, idx, (byte >> 4) & 0x0F);
                    let out_off = f_hi.saturating_mul(channels).saturating_add(ch);
                    if let Some(dst) = out_i16.get_mut(out_off) {
                        *dst = s_hi;
                    }
                }
            }
            pos = pos.saturating_add(4);
        }
        frame = frame.saturating_add(8);
    }

    Ok(())
}

/// IMA ADPCM ブロックエンコーダ状態（ブロック間でチャンネル別 `step_index` を保持）。
pub struct ImaAdpcmEncoderState {
    channels: usize,
    samples_per_block: usize,
    block_align: usize,
    step_indices: Vec<u8>,
    initialized: bool,
}

impl ImaAdpcmEncoderState {
    /// 指定チャンネル数・`samples_per_block` でエンコーダ状態を構築します。
    pub fn create(channels: u16, samples_per_block: u16) -> CodecResult<Self> {
        let block_align = compute_ima_block_align(channels, samples_per_block)? as usize;
        Ok(Self {
            channels: channels as usize,
            samples_per_block: samples_per_block as usize,
            block_align,
            step_indices: vec![0u8; channels as usize],
            initialized: false,
        })
    }

    /// 1 ブロックあたりのエンコード後バイト数を返します。
    pub const fn block_align(&self) -> usize {
        self.block_align
    }

    /// 1 ブロック分のインターリーブ `i16` フレーム（不足分は呼び出し側で無音パディング）を符号化します。
    pub fn encode_block(&mut self, frames_i16: &[i16], out_block: &mut [u8]) -> CodecResult<()> {
        if out_block.len() < self.block_align {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
        }
        for b in out_block.iter_mut().take(self.block_align) {
            *b = 0;
        }
        let mut predictors = vec![0i32; self.channels];
        if !self.initialized {
            for ch in 0..self.channels {
                let est = estimate_initial_ima_step_index(
                    frames_i16,
                    self.channels,
                    self.samples_per_block,
                    ch,
                );
                if let Some(dst) = self.step_indices.get_mut(ch) {
                    *dst = est;
                }
            }
            self.initialized = true;
        }
        for ch in 0..self.channels {
            let init = frames_i16.get(ch).copied().unwrap_or(0);
            let [b0, b1] = init.to_le_bytes();
            let idx = self.step_indices.get(ch).copied().unwrap_or(0).min(88);
            let off = ch.saturating_mul(4);
            if let Some(dst) = out_block.get_mut(off..off.saturating_add(4)) {
                dst.copy_from_slice(&[b0, b1, idx, 0]);
            }
            if let Some(p_dst) = predictors.get_mut(ch) {
                *p_dst = init as i32;
            }
        }

        let mut pos = self.channels.saturating_mul(4);
        let mut frame = 1usize;
        while frame < self.samples_per_block {
            for ch in 0..self.channels {
                let (Some(pred), Some(idx)) =
                    (predictors.get_mut(ch), self.step_indices.get_mut(ch))
                else {
                    return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
                };
                for b_idx in 0..4usize {
                    let f_lo = frame.saturating_add(b_idx.saturating_mul(2));
                    let f_hi = f_lo.saturating_add(1);
                    let s_lo = if f_lo < self.samples_per_block {
                        frames_i16
                            .get(f_lo.saturating_mul(self.channels).saturating_add(ch))
                            .copied()
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    let s_hi = if f_hi < self.samples_per_block {
                        frames_i16
                            .get(f_hi.saturating_mul(self.channels).saturating_add(ch))
                            .copied()
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    let n_lo = ima_encode_sample(pred, idx, s_lo);
                    let n_hi = ima_encode_sample(pred, idx, s_hi);
                    if let Some(dst) = out_block.get_mut(pos.saturating_add(b_idx)) {
                        *dst = (n_lo & 0x0F) | ((n_hi & 0x0F) << 4);
                    }
                }
                pos = pos.saturating_add(4);
            }
            frame = frame.saturating_add(8);
        }
        Ok(())
    }
}
