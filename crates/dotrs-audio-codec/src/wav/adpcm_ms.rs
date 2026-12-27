use alloc::vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};

/// 既定の MS ADPCM ブロックあたりサンプルフレーム数（1ch 時 256B / 2ch 時 512B）。
pub const DEFAULT_MS_ADPCM_SAMPLES_PER_BLOCK: u16 = 500;

/// Microsoft ADPCM 標準 7 予測係数ペア。
pub const DEFAULT_MS_ADPCM_COEFFS: [(i16, i16); 7] = [
    (256, 0),
    (512, -256),
    (0, 0),
    (192, 64),
    (240, 0),
    (460, -208),
    (392, -232),
];

const MS_ADAPTATION_TABLE: [i32; 16] = [
    230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230,
];

fn ms_adapt_delta(delta: i32, unsigned_nibble: u8) -> i32 {
    let factor = MS_ADAPTATION_TABLE
        .get((unsigned_nibble & 0x0F) as usize)
        .copied()
        .unwrap_or(230);
    let next = delta.saturating_mul(factor) / 256;
    if next < 16 {
        16
    } else if next > (i16::MAX as i32) {
        i16::MAX as i32
    } else {
        next
    }
}

fn signed_nibble_to_i32(unsigned_nibble: u8) -> i32 {
    let n = (unsigned_nibble & 0x0F) as i32;
    if n >= 8 { n - 16 } else { n }
}

fn ms_decode_sample(
    coef1: i32,
    coef2: i32,
    delta: &mut i32,
    samp1: &mut i32,
    samp2: &mut i32,
    unsigned_nibble: u8,
) -> i16 {
    let predictor = samp1
        .saturating_mul(coef1)
        .saturating_add(samp2.saturating_mul(coef2))
        / 256;
    let err = signed_nibble_to_i32(unsigned_nibble).saturating_mul(*delta);
    let sample = predictor.saturating_add(err).clamp(-32_768, 32_767);
    *samp2 = *samp1;
    *samp1 = sample;
    *delta = ms_adapt_delta(*delta, unsigned_nibble);
    sample as i16
}

fn ms_encode_sample(
    coef1: i32,
    coef2: i32,
    delta: &mut i32,
    samp1: &mut i32,
    samp2: &mut i32,
    target: i16,
) -> (u8, i16) {
    let predictor = samp1
        .saturating_mul(coef1)
        .saturating_add(samp2.saturating_mul(coef2))
        / 256;
    let d = (*delta).max(16);
    let raw_err = (target as i32).saturating_sub(predictor);
    // 最も近い符号付き 4-bit 量子化値（-8..=7）を求める
    let mut q = if raw_err >= 0 {
        raw_err.saturating_add(d / 2) / d
    } else {
        raw_err.saturating_sub(d / 2) / d
    };
    q = q.clamp(-8, 7);
    let unsigned_nibble = (q & 0x0F) as u8;
    let recon = ms_decode_sample(coef1, coef2, delta, samp1, samp2, unsigned_nibble);
    (unsigned_nibble, recon)
}

/// チャンネル数と `samples_per_block` から MS ADPCM の `block_align` を計算・検証します。
pub fn compute_ms_block_align(channels: u16, samples_per_block: u16) -> CodecResult<u32> {
    if channels == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
    }
    if samples_per_block < 2 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidBlockAlign,
            "MS ADPCM の samples_per_block は 2 以上である必要があります",
        ));
    }
    let rem_frames = (samples_per_block.saturating_sub(2)) as u32;
    let total_nibbles = rem_frames
        .checked_mul(channels as u32)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if total_nibbles % 2 != 0 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidBlockAlign,
            "MS ADPCM の総ニブル数が偶数になりません（samples_per_block を偶数にしてください）",
        ));
    }
    let header = (channels as u32)
        .checked_mul(7)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    header
        .checked_add(total_nibbles / 2)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))
}

/// チャンネル数と `block_align` から MS ADPCM の `samples_per_block` を逆算・検証します。
pub fn compute_ms_samples_per_block(channels: u16, block_align: u32) -> CodecResult<u32> {
    if channels == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
    }
    let ch = channels as u32;
    let header = ch
        .checked_mul(7)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if block_align < header {
        return Err(CodecError::new(
            CodecErrorKind::InvalidBlockAlign,
            "MS ADPCM の block_align がヘッダ長未満です",
        ));
    }
    let data_bytes = block_align.saturating_sub(header);
    let data_nibbles = data_bytes
        .checked_mul(2)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    let extra_frames = data_nibbles / ch;
    extra_frames
        .checked_add(2)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))
}

/// 1 ブロック分の MS ADPCM データをインターリーブ `i16` サンプル列へ復号します。
pub fn decode_ms_block(
    block: &[u8],
    channels: usize,
    samples_per_block: usize,
    coeffs: &[(i16, i16)],
    out_i16: &mut [i16],
) -> CodecResult<()> {
    if channels == 0 || samples_per_block < 2 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
    }
    if coeffs.is_empty() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "MS ADPCM の予測係数テーブルが空です",
        ));
    }
    let header_bytes = channels
        .checked_mul(7)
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

    let mut coef1_vec = vec![0i32; channels];
    let mut coef2_vec = vec![0i32; channels];
    let mut deltas = vec![16i32; channels];
    let mut samp1 = vec![0i32; channels];
    let mut samp2 = vec![0i32; channels];

    let delta_off = channels;
    let samp1_off = channels.saturating_mul(3);
    let samp2_off = channels.saturating_mul(5);

    for ch in 0..channels {
        let pred_idx = block
            .get(ch)
            .copied()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?
            as usize;
        let &(c1, c2) = coeffs.get(pred_idx).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptData,
                "MS ADPCM の予測器インデックスが係数テーブル範囲外です",
            )
        })?;
        let d_pos = delta_off.saturating_add(ch.saturating_mul(2));
        let s1_pos = samp1_off.saturating_add(ch.saturating_mul(2));
        let s2_pos = samp2_off.saturating_add(ch.saturating_mul(2));
        let (Some(&d0), Some(&d1), Some(&p10), Some(&p11), Some(&p20), Some(&p21)) = (
            block.get(d_pos),
            block.get(d_pos.saturating_add(1)),
            block.get(s1_pos),
            block.get(s1_pos.saturating_add(1)),
            block.get(s2_pos),
            block.get(s2_pos.saturating_add(1)),
        ) else {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
        };
        let d_val = (i16::from_le_bytes([d0, d1]) as i32).max(16);
        let s1_val = i16::from_le_bytes([p10, p11]);
        let s2_val = i16::from_le_bytes([p20, p21]);

        if let Some(dst) = coef1_vec.get_mut(ch) {
            *dst = c1 as i32;
        }
        if let Some(dst) = coef2_vec.get_mut(ch) {
            *dst = c2 as i32;
        }
        if let Some(dst) = deltas.get_mut(ch) {
            *dst = d_val;
        }
        if let Some(dst) = samp1.get_mut(ch) {
            *dst = s1_val as i32;
        }
        if let Some(dst) = samp2.get_mut(ch) {
            *dst = s2_val as i32;
        }
        // iSamp2 がフレーム 0、iSamp1 がフレーム 1
        if let Some(dst0) = out_i16.get_mut(ch) {
            *dst0 = s2_val;
        }
        if let Some(dst1) = out_i16.get_mut(channels.saturating_add(ch)) {
            *dst1 = s1_val;
        }
    }

    let mut byte_pos = header_bytes;
    let mut use_high = true;
    let mut cur_byte = 0u8;
    for frame in 2..samples_per_block {
        for ch in 0..channels {
            let nibble = if use_high {
                cur_byte = block
                    .get(byte_pos)
                    .copied()
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                byte_pos = byte_pos.saturating_add(1);
                use_high = false;
                (cur_byte >> 4) & 0x0F
            } else {
                use_high = true;
                cur_byte & 0x0F
            };
            let c1 = coef1_vec.get(ch).copied().unwrap_or(0);
            let c2 = coef2_vec.get(ch).copied().unwrap_or(0);
            let (Some(d), Some(s1), Some(s2)) =
                (deltas.get_mut(ch), samp1.get_mut(ch), samp2.get_mut(ch))
            else {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
            };
            let decoded = ms_decode_sample(c1, c2, d, s1, s2, nibble);
            let out_off = frame.saturating_mul(channels).saturating_add(ch);
            if let Some(dst) = out_i16.get_mut(out_off) {
                *dst = decoded;
            }
        }
    }
    Ok(())
}

fn estimate_initial_delta(
    frames_i16: &[i16],
    channels: usize,
    samples_per_block: usize,
    ch: usize,
    c1: i32,
    c2: i32,
) -> i32 {
    let mut s1 = frames_i16
        .get(channels.saturating_add(ch))
        .copied()
        .unwrap_or(0) as i32;
    let mut s2 = frames_i16.get(ch).copied().unwrap_or(0) as i32;
    let mut sum_abs = 0i64;
    let mut count = 0i64;
    let probe_end = samples_per_block.min(18);
    for frame in 2..probe_end {
        let target = frames_i16
            .get(frame.saturating_mul(channels).saturating_add(ch))
            .copied()
            .unwrap_or(0) as i32;
        let pred = s1.saturating_mul(c1).saturating_add(s2.saturating_mul(c2)) / 256;
        let abs_err = (target.saturating_sub(pred)).abs() as i64;
        sum_abs = sum_abs.saturating_add(abs_err);
        count = count.saturating_add(1);
        s2 = s1;
        s1 = target;
    }
    if count == 0 {
        return 16;
    }
    let mean = sum_abs / count;
    let est = (mean / 3).clamp(16, i16::MAX as i64);
    est as i32
}

fn choose_best_predictor(
    frames_i16: &[i16],
    channels: usize,
    samples_per_block: usize,
    ch: usize,
) -> (u8, i32) {
    let init_s1 = frames_i16
        .get(channels.saturating_add(ch))
        .copied()
        .unwrap_or(0) as i32;
    let init_s2 = frames_i16.get(ch).copied().unwrap_or(0) as i32;

    let mut best_idx = 0u8;
    let mut best_delta = 16i32;
    let mut best_sse = u128::MAX;

    for (idx, &(c1_i16, c2_i16)) in DEFAULT_MS_ADPCM_COEFFS.iter().enumerate() {
        let c1 = c1_i16 as i32;
        let c2 = c2_i16 as i32;
        let init_delta =
            estimate_initial_delta(frames_i16, channels, samples_per_block, ch, c1, c2);
        let mut delta = init_delta;
        let mut s1 = init_s1;
        let mut s2 = init_s2;
        let mut sse = 0u128;
        for frame in 2..samples_per_block {
            let target = frames_i16
                .get(frame.saturating_mul(channels).saturating_add(ch))
                .copied()
                .unwrap_or(0);
            let (_, recon) = ms_encode_sample(c1, c2, &mut delta, &mut s1, &mut s2, target);
            let diff = (target as i32).saturating_sub(recon as i32) as i64;
            let sq = (diff.saturating_mul(diff)) as u128;
            sse = sse.saturating_add(sq);
            if sse >= best_sse {
                break;
            }
        }
        if sse < best_sse {
            best_sse = sse;
            best_idx = idx as u8;
            best_delta = init_delta;
        }
    }
    (best_idx, best_delta)
}

/// 1 ブロック分のインターリーブ `i16` フレームを MS ADPCM（7 予測器評価付き）へ符号化します。
pub fn encode_ms_block(
    frames_i16: &[i16],
    channels: usize,
    samples_per_block: usize,
    block_align: usize,
    out_block: &mut [u8],
) -> CodecResult<()> {
    if channels == 0 || samples_per_block < 2 || out_block.len() < block_align {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
    }
    for b in out_block.iter_mut().take(block_align) {
        *b = 0;
    }

    let mut coef1_vec = vec![0i32; channels];
    let mut coef2_vec = vec![0i32; channels];
    let mut deltas = vec![16i32; channels];
    let mut samp1 = vec![0i32; channels];
    let mut samp2 = vec![0i32; channels];

    let delta_off = channels;
    let samp1_off = channels.saturating_mul(3);
    let samp2_off = channels.saturating_mul(5);

    for ch in 0..channels {
        let (pred_idx, init_delta) =
            choose_best_predictor(frames_i16, channels, samples_per_block, ch);
        let (c1, c2) = DEFAULT_MS_ADPCM_COEFFS
            .get(pred_idx as usize)
            .copied()
            .unwrap_or((256, 0));
        let s1 = frames_i16
            .get(channels.saturating_add(ch))
            .copied()
            .unwrap_or(0);
        let s2 = frames_i16.get(ch).copied().unwrap_or(0);
        let d_bytes = (init_delta as i16).to_le_bytes();
        let s1_bytes = s1.to_le_bytes();
        let s2_bytes = s2.to_le_bytes();

        if let Some(dst) = out_block.get_mut(ch) {
            *dst = pred_idx;
        }
        let d_pos = delta_off.saturating_add(ch.saturating_mul(2));
        if let Some(dst) = out_block.get_mut(d_pos..d_pos.saturating_add(2)) {
            dst.copy_from_slice(&d_bytes);
        }
        let s1_pos = samp1_off.saturating_add(ch.saturating_mul(2));
        if let Some(dst) = out_block.get_mut(s1_pos..s1_pos.saturating_add(2)) {
            dst.copy_from_slice(&s1_bytes);
        }
        let s2_pos = samp2_off.saturating_add(ch.saturating_mul(2));
        if let Some(dst) = out_block.get_mut(s2_pos..s2_pos.saturating_add(2)) {
            dst.copy_from_slice(&s2_bytes);
        }

        if let Some(dst) = coef1_vec.get_mut(ch) {
            *dst = c1 as i32;
        }
        if let Some(dst) = coef2_vec.get_mut(ch) {
            *dst = c2 as i32;
        }
        if let Some(dst) = deltas.get_mut(ch) {
            *dst = init_delta;
        }
        if let Some(dst) = samp1.get_mut(ch) {
            *dst = s1 as i32;
        }
        if let Some(dst) = samp2.get_mut(ch) {
            *dst = s2 as i32;
        }
    }

    let mut byte_pos = channels.saturating_mul(7);
    let mut use_high = true;
    let mut packed = 0u8;
    for frame in 2..samples_per_block {
        for ch in 0..channels {
            let target = frames_i16
                .get(frame.saturating_mul(channels).saturating_add(ch))
                .copied()
                .unwrap_or(0);
            let c1 = coef1_vec.get(ch).copied().unwrap_or(0);
            let c2 = coef2_vec.get(ch).copied().unwrap_or(0);
            let (Some(d), Some(s1), Some(s2)) =
                (deltas.get_mut(ch), samp1.get_mut(ch), samp2.get_mut(ch))
            else {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
            };
            let (nibble, _) = ms_encode_sample(c1, c2, d, s1, s2, target);
            if use_high {
                packed = (nibble & 0x0F) << 4;
                use_high = false;
            } else {
                packed |= nibble & 0x0F;
                if let Some(dst) = out_block.get_mut(byte_pos) {
                    *dst = packed;
                }
                byte_pos = byte_pos.saturating_add(1);
                use_high = true;
            }
        }
    }
    Ok(())
}
