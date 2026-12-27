use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;
use crate::types::AudioStreamInfo;

const DECODE_CHUNK_SAMPLES: usize = 1_024;
const MAX_INITIAL_SAMPLES_CAP: usize = 65_536;
const SILENCE_CHUNK_SAMPLES: usize = 1_024;

/// オーディオデコーダ共通のストリーミングトレイトです。
pub trait AudioDecoder {
    /// デコード対象のストリーム情報を返します。
    fn stream_info(&self) -> &AudioStreamInfo;

    /// 現在の再生位置（フレーム単位）を返します。
    fn position_frames(&self) -> u64;

    /// 残りのフレーム数を返します（不明時は `None`）。
    fn remaining_frames(&self) -> Option<u64>;

    /// 終端へ到達しているかを返します。
    fn is_finished(&self) -> bool;

    /// インターリーブ `f32`（サニタイズ済み `[-1.0, 1.0]`）へ復号し、書き込んだフレーム数を返します。
    fn decode_frames_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize>;

    /// インターリーブ `i16` へ復号し、書き込んだフレーム数を返します。
    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize>;

    /// インターリーブ左詰めフルスケール `i32` へ復号し、書き込んだフレーム数を返します。
    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize>;

    /// インターリーブ `f64` へ復号し、書き込んだフレーム数を返します。
    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize>;

    /// サンプルフレーム精度で指定フレーム位置へシークし、実際の移動先フレーム位置を返します。
    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64>;

    /// 先頭フレームへ巻き戻します。
    fn reset(&mut self) -> CodecResult<()> {
        let _ = self.seek_to_frame(0)?;
        Ok(())
    }
}

/// オーディオエンコーダ共通のストリーミングトレイトです。
pub trait AudioEncoder {
    /// 出力ストリーム情報を返します。
    fn stream_info(&self) -> &AudioStreamInfo;

    /// これまでに書き込んだ総フレーム数を返します。
    fn written_frames(&self) -> u64;

    /// コンテナ確定（`finalize`）済みかを返します。
    fn is_finalized(&self) -> bool;

    /// インターリーブ `f32` フレームを符号化して書き込みます。
    fn encode_frames_f32(&mut self, interleaved: &[f32]) -> CodecResult<usize>;

    /// インターリーブ `i16` フレームを符号化して書き込みます。
    fn encode_frames_i16(&mut self, interleaved: &[i16]) -> CodecResult<usize>;

    /// インターリーブ左詰めフルスケール `i32` フレームを符号化して書き込みます。
    fn encode_frames_i32(&mut self, interleaved: &[i32]) -> CodecResult<usize>;

    /// インターリーブ `f64` フレームを符号化して書き込みます。
    fn encode_frames_f64(&mut self, interleaved: &[f64]) -> CodecResult<usize>;

    /// 指定フレーム数分の無音データを高速に書き込みます。
    fn encode_silence_frames(&mut self, mut frames: u64) -> CodecResult<u64> {
        let ch = self.stream_info().channels as usize;
        if ch == 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
        }
        let max_batch_frames = SILENCE_CHUNK_SAMPLES / ch;
        if max_batch_frames == 0 {
            return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
        }
        let zeros = [0i16; SILENCE_CHUNK_SAMPLES];
        let mut written = 0u64;
        while frames > 0 {
            let batch_frames = frames.min(max_batch_frames as u64) as usize;
            let batch_samples = batch_frames.saturating_mul(ch);
            let Some(slice) = zeros.get(..batch_samples) else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            };
            let n = self.encode_frames_i16(slice)?;
            written = written.saturating_add(n as u64);
            frames = frames.saturating_sub(batch_frames as u64);
        }
        Ok(written)
    }

    /// 未フラッシュの端数ブロックとヘッダサイズ群を確定してフラッシュします。
    fn finalize(&mut self) -> CodecResult<AudioStreamInfo>;
}

fn check_bulk_capacity(
    channels: u16,
    sample_bytes: usize,
    total_samples: usize,
    add_samples: usize,
    total_frames: u64,
    add_frames: u64,
    quota: &CodecQuota,
) -> CodecResult<()> {
    let next_frames = total_frames
        .checked_add(add_frames)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    quota.validate_frames(next_frames)?;
    let next_samples = total_samples
        .checked_add(add_samples)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    let next_bytes = next_samples
        .checked_mul(sample_bytes)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    quota.validate_decode_alloc_bytes(next_bytes)?;
    let _ = channels;
    Ok(())
}

fn preflight_remaining(
    decoder: &dyn AudioDecoder,
    sample_bytes: usize,
    quota: &CodecQuota,
) -> CodecResult<usize> {
    let ch = decoder.stream_info().channels as usize;
    if ch == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
    }
    if let Some(rem_frames) = decoder.remaining_frames() {
        quota.validate_frames(rem_frames)?;
        let rem_samples_u64 = rem_frames
            .checked_mul(ch as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        let rem_bytes_u64 = rem_samples_u64
            .checked_mul(sample_bytes as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        if rem_bytes_u64 > (quota.max_decode_alloc_bytes() as u64) {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "一括デコードの推定出力サイズがクォータ上限を超過しました",
            ));
        }
        // 不正ヘッダによる巨大事前確保を防ぐため、初期予約は常に安全な小上限へ制限する
        let capped = usize::try_from(rem_samples_u64)
            .unwrap_or(MAX_INITIAL_SAMPLES_CAP)
            .min(MAX_INITIAL_SAMPLES_CAP);
        return Ok(capped);
    }
    Ok(DECODE_CHUNK_SAMPLES)
}

/// デコーダから残り全フレームを安全に `Vec<f32>` へ一括復号します。
pub fn decode_all_f32(decoder: &mut dyn AudioDecoder, quota: &CodecQuota) -> CodecResult<Vec<f32>> {
    let ch = decoder.stream_info().channels;
    let ch_usize = ch as usize;
    let initial_cap = preflight_remaining(decoder, 4, quota)?;
    let batch_frames = DECODE_CHUNK_SAMPLES / ch_usize;
    if batch_frames == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
    }
    let batch_samples = batch_frames.saturating_mul(ch_usize);
    let mut out = Vec::with_capacity(initial_cap);
    let mut scratch = [0.0f32; DECODE_CHUNK_SAMPLES];
    let mut total_frames = 0u64;
    loop {
        let Some(slice) = scratch.get_mut(..batch_samples) else {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        };
        let n = decoder.decode_frames_f32(slice)?;
        if n == 0 {
            break;
        }
        let got_samples = n.saturating_mul(ch_usize);
        check_bulk_capacity(ch, 4, out.len(), got_samples, total_frames, n as u64, quota)?;
        if let Some(valid) = slice.get(..got_samples) {
            out.extend_from_slice(valid);
        }
        total_frames = total_frames.saturating_add(n as u64);
    }
    Ok(out)
}

/// デコーダから残り全フレームを安全に `Vec<i16>` へ一括復号します。
pub fn decode_all_i16(decoder: &mut dyn AudioDecoder, quota: &CodecQuota) -> CodecResult<Vec<i16>> {
    let ch = decoder.stream_info().channels;
    let ch_usize = ch as usize;
    let initial_cap = preflight_remaining(decoder, 2, quota)?;
    let batch_frames = DECODE_CHUNK_SAMPLES / ch_usize;
    if batch_frames == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
    }
    let batch_samples = batch_frames.saturating_mul(ch_usize);
    let mut out = Vec::with_capacity(initial_cap);
    let mut scratch = [0i16; DECODE_CHUNK_SAMPLES];
    let mut total_frames = 0u64;
    loop {
        let Some(slice) = scratch.get_mut(..batch_samples) else {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        };
        let n = decoder.decode_frames_i16(slice)?;
        if n == 0 {
            break;
        }
        let got_samples = n.saturating_mul(ch_usize);
        check_bulk_capacity(ch, 2, out.len(), got_samples, total_frames, n as u64, quota)?;
        if let Some(valid) = slice.get(..got_samples) {
            out.extend_from_slice(valid);
        }
        total_frames = total_frames.saturating_add(n as u64);
    }
    Ok(out)
}

/// デコーダから残り全フレームを安全に左詰め `Vec<i32>` へ一括復号します。
pub fn decode_all_i32(decoder: &mut dyn AudioDecoder, quota: &CodecQuota) -> CodecResult<Vec<i32>> {
    let ch = decoder.stream_info().channels;
    let ch_usize = ch as usize;
    let initial_cap = preflight_remaining(decoder, 4, quota)?;
    let batch_frames = DECODE_CHUNK_SAMPLES / ch_usize;
    if batch_frames == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
    }
    let batch_samples = batch_frames.saturating_mul(ch_usize);
    let mut out = Vec::with_capacity(initial_cap);
    let mut scratch = [0i32; DECODE_CHUNK_SAMPLES];
    let mut total_frames = 0u64;
    loop {
        let Some(slice) = scratch.get_mut(..batch_samples) else {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        };
        let n = decoder.decode_frames_i32(slice)?;
        if n == 0 {
            break;
        }
        let got_samples = n.saturating_mul(ch_usize);
        check_bulk_capacity(ch, 4, out.len(), got_samples, total_frames, n as u64, quota)?;
        if let Some(valid) = slice.get(..got_samples) {
            out.extend_from_slice(valid);
        }
        total_frames = total_frames.saturating_add(n as u64);
    }
    Ok(out)
}

/// デコーダから残り全フレームを安全に `Vec<f64>` へ一括復号します。
pub fn decode_all_f64(decoder: &mut dyn AudioDecoder, quota: &CodecQuota) -> CodecResult<Vec<f64>> {
    let ch = decoder.stream_info().channels;
    let ch_usize = ch as usize;
    let initial_cap = preflight_remaining(decoder, 8, quota)?;
    let batch_frames = DECODE_CHUNK_SAMPLES / ch_usize;
    if batch_frames == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
    }
    let batch_samples = batch_frames.saturating_mul(ch_usize);
    let mut out = Vec::with_capacity(initial_cap);
    let mut scratch = [0.0f64; DECODE_CHUNK_SAMPLES];
    let mut total_frames = 0u64;
    loop {
        let Some(slice) = scratch.get_mut(..batch_samples) else {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        };
        let n = decoder.decode_frames_f64(slice)?;
        if n == 0 {
            break;
        }
        let got_samples = n.saturating_mul(ch_usize);
        check_bulk_capacity(ch, 8, out.len(), got_samples, total_frames, n as u64, quota)?;
        if let Some(valid) = slice.get(..got_samples) {
            out.extend_from_slice(valid);
        }
        total_frames = total_frames.saturating_add(n as u64);
    }
    Ok(out)
}
