//! RFC 6716 §4.2.7 SILK ゲイン・ピッチ・LTP・シェル励振パルス復号です。

use crate::opus::range_coder::RangeDecoder;
use crate::opus::silk_nlsf::{SILK_MAX_LPC_ORDER, decode_silk_nlsf_q15, silk_nlsf_interpolate};
use crate::opus::silk_tables_icdf::{
    SILK_CB_LAGS_STAGE3_10MS, SILK_CB_LAGS_STAGE3_20MS, SILK_DELTA_GAIN_ICDF,
    SILK_GAIN_ICDF_UNVOICED, SILK_GAIN_ICDF_VOICED, SILK_LTP_FILTER_0_ICDF, SILK_LTP_FILTER_1_ICDF,
    SILK_LTP_FILTER_2_ICDF, SILK_LTP_GAIN_Q7, SILK_LTP_PER_INDEX_ICDF, SILK_LTP_SCALE_ICDF,
    SILK_LTP_SCALES_Q14, SILK_PITCH_CONTOUR_10MS_ICDF, SILK_PITCH_CONTOUR_ICDF,
    SILK_PITCH_CONTOUR_NB_10MS_ICDF, SILK_PITCH_CONTOUR_NB_20MS_ICDF, SILK_PITCH_DELTA_ICDF,
    SILK_PITCH_LAG_ICDF, SILK_PULSES_PER_BLOCK_ICDF, SILK_PULSES_PER_BLOCK_LSB_ICDF,
    SILK_QUANTIZATION_OFFSETS_Q10, SILK_RATE_LEVELS_ICDF_UNVOICED, SILK_RATE_LEVELS_ICDF_VOICED,
    SILK_SIGN_ICDF, SILK_UNIFORM4_ICDF, SILK_UNIFORM6_ICDF, SILK_UNIFORM8_ICDF, silk_log2lin,
    silk_shell_split_icdf,
};
use crate::opus::silk_tables_nlsf::SILK_NLSF_INTERP_FACTOR_ICDF;

/// SILK 内部フレームあたりの最大サンプル数（WB 20 ms = 320 サンプル）。
pub(crate) const SILK_MAX_FRAME_LEN: usize = 320;
/// SILK 1 フレームあたりの最大サブフレーム数。
pub(crate) const SILK_MAX_SUBFRAMES: usize = 4;
/// SILK シェル符号化 1 ブロックあたりのサンプル数。
pub(crate) const SILK_SHELL_BLOCK_LEN: usize = 16;

/// 復号済み 1 チャネル SILK フレームパラメータ群です。
pub(crate) struct SilkDecodedFrame {
    pub(crate) signal_type: u8, // 0=Inactive, 1=Unvoiced, 2=Voiced
    pub(crate) quant_offset_type: u8,
    pub(crate) gains_q16: [i32; SILK_MAX_SUBFRAMES],
    pub(crate) nlsf_q15: [i16; SILK_MAX_LPC_ORDER],
    pub(crate) nlsf_interp_coef_q2: u8,
    pub(crate) pitch_lags: [i32; SILK_MAX_SUBFRAMES],
    pub(crate) ltp_coef_q14: [[i16; 5]; SILK_MAX_SUBFRAMES],
    pub(crate) ltp_scale_q14: i16,
    pub(crate) seed: u32,
    pub(crate) exc_q14: [i32; SILK_MAX_FRAME_LEN],
}

impl SilkDecodedFrame {
    pub(crate) const fn zeroed() -> Self {
        Self {
            signal_type: 0,
            quant_offset_type: 0,
            gains_q16: [0; SILK_MAX_SUBFRAMES],
            nlsf_q15: [0; SILK_MAX_LPC_ORDER],
            nlsf_interp_coef_q2: 4,
            pitch_lags: [0; SILK_MAX_SUBFRAMES],
            ltp_coef_q14: [[0; 5]; SILK_MAX_SUBFRAMES],
            ltp_scale_q14: 15_565,
            seed: 0,
            exc_q14: [0; SILK_MAX_FRAME_LEN],
        }
    }
}

/// シェル符号化 16 サンプルブロック（`sum` パルス）を木分割復号します。
fn silk_shell_decode_block(rc: &mut RangeDecoder<'_>, sum: usize, out: &mut [i32]) {
    if sum == 0 {
        for s in out.iter_mut().take(SILK_SHELL_BLOCK_LEN) {
            *s = 0;
        }
        return;
    }
    let mut icdf = [0u8; 17];
    let n0 = silk_shell_split_icdf(sum, &mut icdf);
    let left_8 = rc.decode_icdf(icdf.get(..n0).unwrap_or(&[0]), 8);
    let split_16 = [left_8, sum.saturating_sub(left_8)];

    let mut q4 = [0usize; 4];
    for i in 0..2 {
        let s8 = split_16.get(i).copied().unwrap_or(0);
        if s8 > 0 {
            let n = silk_shell_split_icdf(s8, &mut icdf);
            let l4 = rc.decode_icdf(icdf.get(..n).unwrap_or(&[0]), 8);
            if let Some(d) = q4.get_mut(i.saturating_mul(2)) {
                *d = l4;
            }
            if let Some(d) = q4.get_mut(i.saturating_mul(2).saturating_add(1)) {
                *d = s8.saturating_sub(l4);
            }
        }
    }

    let mut q2 = [0usize; 8];
    for i in 0..4 {
        let s4 = q4.get(i).copied().unwrap_or(0);
        if s4 > 0 {
            let n = silk_shell_split_icdf(s4, &mut icdf);
            let l2 = rc.decode_icdf(icdf.get(..n).unwrap_or(&[0]), 8);
            if let Some(d) = q2.get_mut(i.saturating_mul(2)) {
                *d = l2;
            }
            if let Some(d) = q2.get_mut(i.saturating_mul(2).saturating_add(1)) {
                *d = s4.saturating_sub(l2);
            }
        }
    }

    for i in 0..8 {
        let s2 = q2.get(i).copied().unwrap_or(0);
        let (a, b) = if s2 > 0 {
            let n = silk_shell_split_icdf(s2, &mut icdf);
            let l1 = rc.decode_icdf(icdf.get(..n).unwrap_or(&[0]), 8);
            (l1, s2.saturating_sub(l1))
        } else {
            (0, 0)
        };
        if let Some(d) = out.get_mut(i.saturating_mul(2)) {
            *d = a as i32;
        }
        if let Some(d) = out.get_mut(i.saturating_mul(2).saturating_add(1)) {
            *dst_val_slot(d) = b as i32;
        }
    }
}

#[inline]
fn dst_val_slot(r: &mut i32) -> &mut i32 {
    r
}

/// SILK LCG（RFC 6716 §4.2.7.8.4）：`seed = seed * 196314165 + 907633515`。
#[inline]
pub(crate) const fn silk_rand(seed: u32) -> u32 {
    seed.wrapping_mul(196_314_165).wrapping_add(907_633_515)
}

/// `RangeDecoder` から 1 チャネル分の SILK フレーム（通常または LBRR）を復号します。
pub(crate) fn decode_silk_frame_params(
    rc: &mut RangeDecoder<'_>,
    fs_khz: usize,
    nb_subfr: usize,
    lpc_order: usize,
    cond_coding: bool,
    prev_log_gain: &mut i32,
    prev_pitch_lag: &mut i32,
    prev_nlsf_q15: &[i16; SILK_MAX_LPC_ORDER],
    out_frame: &mut SilkDecodedFrame,
) {
    *out_frame = SilkDecodedFrame::zeroed();
    let frame_len = fs_khz.saturating_mul(nb_subfr).saturating_mul(5);
    let safe_subfr = nb_subfr.min(SILK_MAX_SUBFRAMES);

    // 1. フレームタイプ & 量子化オフセット
    let type_offset_idx = if cond_coding {
        rc.decode_icdf(
            if *prev_log_gain > 0 {
                &[180, 128, 60, 0]
            } else {
                &[200, 150, 72, 0]
            },
            8,
        )
    } else {
        let b = rc.decode_icdf(&[192, 128, 64, 0], 8);
        b
    };
    let signal_type = match type_offset_idx {
        0 => 0u8,
        1 => 1u8,
        _ => 2u8,
    };
    let quant_offset_type = (type_offset_idx & 1) as u8;
    out_frame.signal_type = signal_type;
    out_frame.quant_offset_type = quant_offset_type;

    // 2. サブフレーム対数ゲイン
    for k in 0..safe_subfr {
        let log_gain = if k == 0 && !cond_coding {
            let icdf = if signal_type == 2 {
                &SILK_GAIN_ICDF_VOICED
            } else {
                &SILK_GAIN_ICDF_UNVOICED
            };
            let hi = rc.decode_icdf(icdf, 8) as i32;
            let lo = rc.decode_icdf(&SILK_UNIFORM8_ICDF, 8) as i32;
            let idx = (hi << 3) | lo;
            idx.max((*prev_log_gain).saturating_sub(16))
        } else {
            let delta = (rc.decode_icdf(&SILK_DELTA_GAIN_ICDF, 8) as i32).saturating_sub(10);
            let doubled = delta.saturating_mul(2);
            let prev_clamped = (*prev_log_gain).clamp(0, 63);
            let next = if doubled < 0 {
                prev_clamped.saturating_add(doubled)
            } else {
                prev_clamped.saturating_add(doubled.max(0))
            };
            next.clamp(0, 63)
        };
        *prev_log_gain = log_gain.clamp(0, 63);
        let gain_q7 = 2_090i32.saturating_add((*prev_log_gain).saturating_mul(27));
        if let Some(dst) = out_frame.gains_q16.get_mut(k) {
            *dst = silk_log2lin(gain_q7);
        }
    }

    // 3. NLSF 2 段逆量子化＋補間係数
    decode_silk_nlsf_q15(rc, lpc_order, &mut out_frame.nlsf_q15);
    out_frame.nlsf_interp_coef_q2 = if safe_subfr == 4 {
        rc.decode_icdf(&SILK_NLSF_INTERP_FACTOR_ICDF, 8) as u8
    } else {
        4
    };
    let mut _tmp_interp = [0i16; SILK_MAX_LPC_ORDER];
    silk_nlsf_interpolate(
        prev_nlsf_q15,
        &out_frame.nlsf_q15,
        out_frame.nlsf_interp_coef_q2,
        lpc_order,
        &mut _tmp_interp,
    );

    // 4. Voiced フレームのピッチラグおよび LTP フィルタ係数
    let min_lag = fs_khz.saturating_mul(2) as i32; // 2 ms
    let max_lag = fs_khz.saturating_mul(18) as i32; // 18 ms
    if signal_type == 2 {
        let abs_coding = !cond_coding || *prev_pitch_lag == 0 || rc.decode_bit_logp(1) == 1;
        let base_lag = if abs_coding {
            let hi = rc.decode_icdf(&SILK_PITCH_LAG_ICDF, 8) as i32;
            let lo = match fs_khz {
                8 => rc.decode_icdf(&SILK_UNIFORM4_ICDF, 8) as i32,
                12 => rc.decode_icdf(&SILK_UNIFORM6_ICDF, 8) as i32,
                _ => rc.decode_icdf(&SILK_UNIFORM8_ICDF, 8) as i32,
            };
            let scale = match fs_khz {
                8 => 4,
                12 => 6,
                _ => 8,
            };
            min_lag
                .saturating_add(hi.saturating_mul(scale))
                .saturating_add(lo)
                .clamp(min_lag, max_lag)
        } else {
            let delta = (rc.decode_icdf(&SILK_PITCH_DELTA_ICDF, 8) as i32).saturating_sub(10);
            (*prev_pitch_lag)
                .saturating_add(delta)
                .clamp(min_lag, max_lag)
        };
        let contour_idx = match (fs_khz, safe_subfr) {
            (8, 2) => rc.decode_icdf(&SILK_PITCH_CONTOUR_NB_10MS_ICDF, 8),
            (8, _) => rc.decode_icdf(&SILK_PITCH_CONTOUR_NB_20MS_ICDF, 8),
            (_, 2) => rc.decode_icdf(&SILK_PITCH_CONTOUR_10MS_ICDF, 8),
            _ => rc.decode_icdf(&SILK_PITCH_CONTOUR_ICDF, 8),
        };
        for k in 0..safe_subfr {
            let offset = if safe_subfr == 2 {
                SILK_CB_LAGS_STAGE3_10MS
                    .get(contour_idx)
                    .and_then(|row| row.get(k))
                    .copied()
                    .unwrap_or(0) as i32
            } else {
                SILK_CB_LAGS_STAGE3_20MS
                    .get(contour_idx)
                    .and_then(|row| row.get(k))
                    .copied()
                    .unwrap_or(0) as i32
            };
            let lag = base_lag.saturating_add(offset).clamp(min_lag, max_lag);
            if let Some(dst) = out_frame.pitch_lags.get_mut(k) {
                *dst = lag;
            }
        }
        *prev_pitch_lag = out_frame
            .pitch_lags
            .get(safe_subfr.saturating_sub(1))
            .copied()
            .unwrap_or(base_lag);

        let per_index = rc.decode_icdf(&SILK_LTP_PER_INDEX_ICDF, 8);
        let ltp_icdf: &[u8] = match per_index {
            0 => &SILK_LTP_FILTER_0_ICDF,
            1 => &SILK_LTP_FILTER_1_ICDF,
            _ => &SILK_LTP_FILTER_2_ICDF,
        };
        for k in 0..safe_subfr {
            let cb_idx = rc.decode_icdf(ltp_icdf, 8);
            let taps_q7 = SILK_LTP_GAIN_Q7
                .get(cb_idx)
                .copied()
                .unwrap_or([0, 4, 24, 4, 0]);
            if let Some(dst) = out_frame.ltp_coef_q14.get_mut(k) {
                for (t_dst, &t_q7) in dst.iter_mut().zip(taps_q7.iter()) {
                    *t_dst = (t_q7 as i16).saturating_mul(128);
                }
            }
        }
        out_frame.ltp_scale_q14 = if !cond_coding {
            let s_idx = rc.decode_icdf(&SILK_LTP_SCALE_ICDF, 8);
            SILK_LTP_SCALES_Q14.get(s_idx).copied().unwrap_or(15_565)
        } else {
            15_565
        };
    } else {
        *prev_pitch_lag = 0;
    }

    // 5. 決定論 LCG シード
    let seed = rc.decode_icdf(&SILK_UNIFORM4_ICDF, 8) as u32;
    out_frame.seed = seed;

    // 6. シェル励振パルス復号＋LSB＋符号＋LCG オフセット再構成
    let rate_icdf: &[u8] = if signal_type == 2 {
        &SILK_RATE_LEVELS_ICDF_VOICED
    } else {
        &SILK_RATE_LEVELS_ICDF_UNVOICED
    };
    let rate_level = rc.decode_icdf(rate_icdf, 8).min(8);
    let pulses_icdf: &[u8] = SILK_PULSES_PER_BLOCK_ICDF
        .get(rate_level)
        .or_else(|| SILK_PULSES_PER_BLOCK_ICDF.first())
        .map(|a| a.as_slice())
        .unwrap_or(&[0]);

    // 10ms MB は 120 サンプルだが 16 サンプルブロック x 8 = 128 サンプル分復号して切り詰める
    let n_shell_blocks =
        (frame_len.saturating_add(SILK_SHELL_BLOCK_LEN - 1)) / SILK_SHELL_BLOCK_LEN;
    let mut pulses = [0i32; 20];
    let mut n_lshifts = [0u32; 20];
    for b in 0..n_shell_blocks.min(20) {
        let mut p = rc.decode_icdf(pulses_icdf, 8) as i32;
        if p == 17 {
            let mut lsh = 0u32;
            while lsh < 10 {
                lsh = lsh.saturating_add(1);
                let next_p = rc.decode_icdf(pulses_icdf, 8) as i32;
                if next_p != 17 {
                    p = next_p;
                    break;
                }
            }
            if p == 17 {
                p = 16;
            }
            if let Some(ls) = n_lshifts.get_mut(b) {
                *ls = lsh;
            }
        }
        if let Some(dst) = pulses.get_mut(b) {
            *dst = p.clamp(0, 16);
        }
    }

    let mut raw_pulses = [0i32; SILK_MAX_FRAME_LEN];
    for b in 0..n_shell_blocks.min(20) {
        let sum = pulses.get(b).copied().unwrap_or(0) as usize;
        let lsh = n_lshifts.get(b).copied().unwrap_or(0);
        let mut block = [0i32; SILK_SHELL_BLOCK_LEN];
        silk_shell_decode_block(rc, sum, &mut block);
        for _ in 0..lsh {
            for val in &mut block {
                let lsb = rc.decode_icdf(&SILK_PULSES_PER_BLOCK_LSB_ICDF, 8) as i32;
                *val = ((*val) << 1).saturating_add(lsb);
            }
        }
        let base = b.saturating_mul(SILK_SHELL_BLOCK_LEN);
        for i in 0..SILK_SHELL_BLOCK_LEN {
            if let (Some(&v), Some(dst)) =
                (block.get(i), raw_pulses.get_mut(base.saturating_add(i)))
            {
                *dst = v;
            }
        }
    }

    // サイン符号復号
    let sign_row_idx = if signal_type == 2 {
        3usize.saturating_add(quant_offset_type as usize)
    } else {
        (signal_type as usize).saturating_add(quant_offset_type as usize)
    }
    .min(5);
    let sign_icdf = SILK_SIGN_ICDF
        .get(sign_row_idx)
        .map(|a| a.as_slice())
        .unwrap_or(&[128, 0]);
    for i in 0..frame_len.min(SILK_MAX_FRAME_LEN) {
        let Some(slot) = raw_pulses.get_mut(i) else {
            continue;
        };
        if *slot > 0 && rc.decode_icdf(sign_icdf, 8) == 0 {
            *slot = -*slot;
        }
    }

    // 量子化オフセット加算＋LCG 符号ランダム化 → exc_q14
    let offset_row = usize::from(signal_type == 2);
    let offset_q10 = SILK_QUANTIZATION_OFFSETS_Q10
        .get(offset_row)
        .and_then(|r| r.get(usize::from(quant_offset_type != 0)))
        .copied()
        .unwrap_or(32) as i32;
    let mut rand_seed = seed;
    for i in 0..frame_len.min(SILK_MAX_FRAME_LEN) {
        let q = raw_pulses.get(i).copied().unwrap_or(0);
        let mut exc_q10 = (q << 10).saturating_add(if q > 0 {
            -offset_q10
        } else if q < 0 {
            offset_q10
        } else {
            offset_q10
        });
        rand_seed = silk_rand(rand_seed);
        if (rand_seed & 0x8000_0000) != 0 {
            exc_q10 = -exc_q10;
        }
        // exc_q14 = exc_q10 << 4
        if let Some(dst) = out_frame.exc_q14.get_mut(i) {
            *dst = exc_q10.saturating_mul(16);
        }
    }
}
