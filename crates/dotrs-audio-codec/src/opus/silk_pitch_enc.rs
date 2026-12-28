//! RFC 6716 §4.2.4 / §4.2.7.6 SILK VAD・ピッチ探索・LTP 量子化・ステレオ M/S 予測符号化です。

use dotrs::System::MathF;

use crate::opus::range_encoder::OpusRangeEncoder;
use crate::opus::silk_excitation::SILK_MAX_SUBFRAMES;
use crate::opus::silk_tables_icdf::{
    SILK_CB_LAGS_STAGE3_10MS, SILK_CB_LAGS_STAGE3_20MS, SILK_LTP_FILTER_0_ICDF,
    SILK_LTP_FILTER_1_ICDF, SILK_LTP_FILTER_2_ICDF, SILK_LTP_GAIN_Q7, SILK_LTP_PER_INDEX_ICDF,
    SILK_LTP_SCALE_ICDF, SILK_PITCH_CONTOUR_10MS_ICDF, SILK_PITCH_CONTOUR_ICDF,
    SILK_PITCH_CONTOUR_NB_10MS_ICDF, SILK_PITCH_CONTOUR_NB_20MS_ICDF, SILK_PITCH_DELTA_ICDF,
    SILK_PITCH_LAG_ICDF, SILK_STEREO_ONLY_CODE_MID_ICDF, SILK_STEREO_PRED_JOINT_ICDF,
    SILK_STEREO_PRED_QUANT_Q13, SILK_UNIFORM3_ICDF, SILK_UNIFORM4_ICDF, SILK_UNIFORM6_ICDF,
    SILK_UNIFORM8_ICDF,
};

/// ピッチおよび LTP 分析結果です。
#[derive(Clone, Copy)]
pub(crate) struct SilkPitchAnalysis {
    pub(crate) signal_type: u8, // 0=Inactive, 1=Unvoiced, 2=Voiced
    pub(crate) pitch_lags: [i32; SILK_MAX_SUBFRAMES],
    pub(crate) base_lag: i32,
    pub(crate) contour_idx: usize,
    pub(crate) per_index: usize,
    pub(crate) ltp_cb_indices: [usize; SILK_MAX_SUBFRAMES],
    pub(crate) ltp_coef_q14: [[i16; 5]; SILK_MAX_SUBFRAMES],
    pub(crate) ltp_scale_idx: usize,
}

impl SilkPitchAnalysis {
    pub(crate) const fn inactive() -> Self {
        Self {
            signal_type: 0,
            pitch_lags: [0; SILK_MAX_SUBFRAMES],
            base_lag: 0,
            contour_idx: 0,
            per_index: 0,
            ltp_cb_indices: [0; SILK_MAX_SUBFRAMES],
            ltp_coef_q14: [[0; 5]; SILK_MAX_SUBFRAMES],
            ltp_scale_idx: 0,
        }
    }
}

/// フレームエネルギーを算出します。
pub(crate) fn compute_frame_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0f32;
    }
    let mut sum = 0.0f32;
    for &s in samples {
        sum += s * s;
    }
    MathF::sqrt(sum / (samples.len() as f32))
}

/// 正規化自己相関から最良ピッチラグと周期性スコア（`0..=1`）を探索します。
pub(crate) fn estimate_pitch_and_vad(
    frame: &[f32],
    history: &[f32],
    fs_khz: usize,
    nb_subfr: usize,
    complexity: u8,
) -> SilkPitchAnalysis {
    let rms = compute_frame_rms(frame);
    if rms < 2e-4f32 {
        return SilkPitchAnalysis::inactive();
    }

    let min_lag = fs_khz.saturating_mul(2); // 2 ms
    let max_lag = fs_khz.saturating_mul(18); // 18 ms
    let safe_subfr = nb_subfr.min(SILK_MAX_SUBFRAMES);
    let win_len = frame.len().min(fs_khz.saturating_mul(15));
    let hist_len = history.len();

    let get_s = |idx_from_frame: isize| -> f32 {
        if idx_from_frame < 0 {
            let h_pos = (hist_len as isize).saturating_add(idx_from_frame);
            if h_pos >= 0 {
                history.get(h_pos as usize).copied().unwrap_or(0.0f32)
            } else {
                0.0f32
            }
        } else {
            frame
                .get(idx_from_frame as usize)
                .copied()
                .unwrap_or(0.0f32)
        }
    };

    let lag_step = if complexity <= 2 { 2usize } else { 1usize };
    let sample_step = if complexity <= 3 { 2usize } else { 1usize };
    let mut best_lag = min_lag;
    let mut best_corr = 0.0f32;

    let mut lag = min_lag;
    while lag <= max_lag {
        let mut num = 0.0f32;
        let mut e0 = 0.0f32;
        let mut e1 = 0.0f32;
        let mut i = 0usize;
        while i < win_len {
            let a = get_s(i as isize);
            let b = get_s((i as isize).saturating_sub(lag as isize));
            num += a * b;
            e0 += a * a;
            e1 += b * b;
            i = i.saturating_add(sample_step);
        }
        let denom = MathF::sqrt((e0 * e1).max(1e-12f32));
        let corr = num / denom;
        if corr > best_corr {
            best_corr = corr;
            best_lag = lag;
        }
        lag = lag.saturating_add(lag_step);
    }

    if best_corr < 0.42f32 {
        return SilkPitchAnalysis {
            signal_type: 1, // Unvoiced
            pitch_lags: [0; SILK_MAX_SUBFRAMES],
            base_lag: 0,
            contour_idx: 0,
            per_index: 0,
            ltp_cb_indices: [0; SILK_MAX_SUBFRAMES],
            ltp_coef_q14: [[0; 5]; SILK_MAX_SUBFRAMES],
            ltp_scale_idx: 0,
        };
    }

    // 周期性インデックスと 5-tap LTP コードブック選択（低相関なら弱タップ）
    let per_index = if best_corr > 0.78f32 {
        2usize
    } else if best_corr > 0.58f32 {
        1usize
    } else {
        0usize
    };
    let cb_limit = match per_index {
        0 => 8usize,
        1 => 16usize,
        _ => 32usize,
    };

    // 中心タップが best_corr に最も近く残差エネルギーを抑える 5-tap フィルタを選択
    let mut best_cb = 0usize;
    let mut best_err = f32::MAX;
    for cb_idx in 0..cb_limit {
        let taps_q7 = SILK_LTP_GAIN_Q7
            .get(cb_idx)
            .copied()
            .unwrap_or([0, 4, 24, 4, 0]);
        let [t0, t1, t2, t3, t4] = taps_q7;
        let sum_t =
            ((t0 as i32) + (t1 as i32) + (t2 as i32) + (t3 as i32) + (t4 as i32)) as f32 / 128.0f32;
        let side_pen = ((t0 as f32).abs() + (t4 as f32).abs()) * 0.002f32;
        let err = (sum_t - best_corr.clamp(0.2f32, 0.9f32)).abs() + side_pen;
        if err < best_err {
            best_err = err;
            best_cb = cb_idx;
        }
    }

    let chosen_taps_q7 = SILK_LTP_GAIN_Q7
        .get(best_cb)
        .copied()
        .unwrap_or([0, 4, 24, 4, 0]);
    let mut taps_q14 = [0i16; 5];
    for (dst, &q7) in taps_q14.iter_mut().zip(chosen_taps_q7.iter()) {
        *dst = (q7 as i16).saturating_mul(128);
    }

    let mut pitch_lags = [0i32; SILK_MAX_SUBFRAMES];
    let mut ltp_cb_indices = [0usize; SILK_MAX_SUBFRAMES];
    let mut ltp_coef_q14 = [[0i16; 5]; SILK_MAX_SUBFRAMES];
    for k in 0..safe_subfr {
        if let Some(d) = pitch_lags.get_mut(k) {
            *d = best_lag as i32;
        }
        if let Some(d) = ltp_cb_indices.get_mut(k) {
            *d = best_cb;
        }
        if let Some(d) = ltp_coef_q14.get_mut(k) {
            *d = taps_q14;
        }
    }

    SilkPitchAnalysis {
        signal_type: 2, // Voiced
        pitch_lags,
        base_lag: best_lag as i32,
        contour_idx: 0, // [0, 0, 0, 0]
        per_index,
        ltp_cb_indices,
        ltp_coef_q14,
        ltp_scale_idx: if best_corr > 0.72f32 { 0 } else { 1 },
    }
}

/// Voiced フレームのピッチラグ・コンター・LTP 係数を `OpusRangeEncoder` へ書き出します。
pub(crate) fn encode_silk_pitch_and_ltp(
    enc: &mut OpusRangeEncoder,
    fs_khz: usize,
    nb_subfr: usize,
    cond_coding: bool,
    prev_pitch_lag: &mut i32,
    analysis: &mut SilkPitchAnalysis,
) {
    let safe_subfr = nb_subfr.min(SILK_MAX_SUBFRAMES);
    let min_lag = fs_khz.saturating_mul(2) as i32;
    let max_lag = fs_khz.saturating_mul(18) as i32;

    if analysis.signal_type != 2 {
        *prev_pitch_lag = 0;
        return;
    }

    let target_lag = analysis.base_lag.clamp(min_lag, max_lag);
    let diff = target_lag.saturating_sub(*prev_pitch_lag);
    let can_delta = cond_coding && *prev_pitch_lag > 0 && (-10..=10).contains(&diff);

    if cond_coding && *prev_pitch_lag > 0 {
        enc.encode_bit_logp(u32::from(!can_delta), 1);
    }

    let actual_base_lag = if !can_delta {
        let scale = match fs_khz {
            8 => 4i32,
            12 => 6i32,
            _ => 8i32,
        };
        let rel = target_lag.saturating_sub(min_lag).max(0);
        let hi = (rel / scale).clamp(0, 31);
        let lo = (rel - hi.saturating_mul(scale)).clamp(0, scale.saturating_sub(1));
        enc.encode_icdf(hi as usize, &SILK_PITCH_LAG_ICDF, 8);
        match fs_khz {
            8 => enc.encode_icdf(lo as usize, &SILK_UNIFORM4_ICDF, 8),
            12 => enc.encode_icdf(lo as usize, &SILK_UNIFORM6_ICDF, 8),
            _ => enc.encode_icdf(lo as usize, &SILK_UNIFORM8_ICDF, 8),
        }
        min_lag
            .saturating_add(hi.saturating_mul(scale))
            .saturating_add(lo)
            .clamp(min_lag, max_lag)
    } else {
        let sym = (diff.saturating_add(10)).clamp(0, 20) as usize;
        enc.encode_icdf(sym, &SILK_PITCH_DELTA_ICDF, 8);
        (*prev_pitch_lag)
            .saturating_add((sym as i32).saturating_sub(10))
            .clamp(min_lag, max_lag)
    };

    let max_contour = match (fs_khz, safe_subfr) {
        (8, 2) => SILK_PITCH_CONTOUR_NB_10MS_ICDF.len().saturating_sub(1),
        (8, _) => SILK_PITCH_CONTOUR_NB_20MS_ICDF.len().saturating_sub(1),
        (_, 2) => SILK_PITCH_CONTOUR_10MS_ICDF.len().saturating_sub(1),
        _ => SILK_PITCH_CONTOUR_ICDF.len().saturating_sub(1),
    };
    let contour_idx = analysis.contour_idx.min(max_contour);
    match (fs_khz, safe_subfr) {
        (8, 2) => enc.encode_icdf(contour_idx, &SILK_PITCH_CONTOUR_NB_10MS_ICDF, 8),
        (8, _) => enc.encode_icdf(contour_idx, &SILK_PITCH_CONTOUR_NB_20MS_ICDF, 8),
        (_, 2) => enc.encode_icdf(contour_idx, &SILK_PITCH_CONTOUR_10MS_ICDF, 8),
        _ => enc.encode_icdf(contour_idx, &SILK_PITCH_CONTOUR_ICDF, 8),
    }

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
        let lag = actual_base_lag
            .saturating_add(offset)
            .clamp(min_lag, max_lag);
        if let Some(d) = analysis.pitch_lags.get_mut(k) {
            *d = lag;
        }
    }
    *prev_pitch_lag = analysis
        .pitch_lags
        .get(safe_subfr.saturating_sub(1))
        .copied()
        .unwrap_or(actual_base_lag);

    let per = analysis.per_index.min(2);
    enc.encode_icdf(per, &SILK_LTP_PER_INDEX_ICDF, 8);
    let ltp_icdf: &[u8] = match per {
        0 => &SILK_LTP_FILTER_0_ICDF,
        1 => &SILK_LTP_FILTER_1_ICDF,
        _ => &SILK_LTP_FILTER_2_ICDF,
    };
    let max_cb = ltp_icdf.len().saturating_sub(1);
    for k in 0..safe_subfr {
        let cb_idx = analysis
            .ltp_cb_indices
            .get(k)
            .copied()
            .unwrap_or(0)
            .min(max_cb);
        enc.encode_icdf(cb_idx, ltp_icdf, 8);
        let taps_q7 = SILK_LTP_GAIN_Q7
            .get(cb_idx)
            .copied()
            .unwrap_or([0, 4, 24, 4, 0]);
        if let Some(dst) = analysis.ltp_coef_q14.get_mut(k) {
            for (td, &q7) in dst.iter_mut().zip(taps_q7.iter()) {
                *td = (q7 as i16).saturating_mul(128);
            }
        }
    }
    if !cond_coding {
        enc.encode_icdf(analysis.ltp_scale_idx.min(2), &SILK_LTP_SCALE_ICDF, 8);
    } else {
        analysis.ltp_scale_idx = 0;
    }
}

/// 量子化済みステレオ予測重みインデックスです。
#[derive(Clone, Copy)]
pub(crate) struct SilkStereoQuant {
    pub(crate) joint_idx: usize,
    pub(crate) ix0: usize,
    pub(crate) fine0: usize,
    pub(crate) ix1: usize,
    pub(crate) fine1: usize,
    pub(crate) pred_q13: [i16; 2],
    pub(crate) mid_only: bool,
}

fn quantize_single_pred_q13(target_q13: i32) -> (usize, usize, usize, i16) {
    let mut best_dist = i32::MAX;
    let mut best_tuple = (2usize, 1usize, 0usize, 0i16);
    for coarse in 0..5usize {
        for ix in 0..3usize {
            let q_idx = (coarse.saturating_mul(3).saturating_add(ix)).min(15);
            let base = SILK_STEREO_PRED_QUANT_Q13.get(q_idx).copied().unwrap_or(0) as i32;
            let next = SILK_STEREO_PRED_QUANT_Q13
                .get(q_idx.saturating_add(1).min(15))
                .copied()
                .unwrap_or(base as i16) as i32;
            for fine in 0..4usize {
                let val = base
                    .saturating_add(((next.saturating_sub(base)).saturating_mul(fine as i32)) >> 2);
                let dist = target_q13.saturating_sub(val).abs();
                if dist < best_dist {
                    best_dist = dist;
                    best_tuple = (
                        coarse,
                        ix,
                        fine,
                        val.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    );
                }
            }
        }
    }
    best_tuple
}

/// `(L, R)` から最適ステレオ予測重みと `mid_only` 判定を行います。
pub(crate) fn analyze_stereo_pred(
    left: &[f32],
    right: &[f32],
    prev_m: [f32; 2],
    side_vad: bool,
    force_mid_only: bool,
) -> SilkStereoQuant {
    let n = left.len().min(right.len());
    let [mut m_prev2, mut m_prev1] = prev_m;
    let mut g00 = 1e-6f32;
    let mut g11 = 1e-6f32;
    let mut b0 = 0.0f32;
    let mut b1 = 0.0f32;
    let mut side_e = 0.0f32;

    for i in 0..n {
        let l = left.get(i).copied().unwrap_or(0.0f32);
        let r = right.get(i).copied().unwrap_or(0.0f32);
        let m = 0.5f32 * (l + r);
        let d = 0.5f32 * (l - r);
        let m_lpf = 0.25f32 * m_prev2 + 0.5f32 * m_prev1 + 0.25f32 * m;
        let m_hp = m - m_prev1;
        g00 += m_lpf * m_lpf;
        g11 += m_hp * m_hp;
        b0 += d * m_lpf;
        b1 += d * m_hp;
        side_e += d * d;
        m_prev2 = m_prev1;
        m_prev1 = m;
    }

    let w0 = (b0 / g00).clamp(-1.5f32, 1.0f32);
    let w1 = (b1 / g11).clamp(-1.0f32, 1.0f32);
    let (c0, ix0, fine0, q0) = quantize_single_pred_q13(MathF::round(w0 * 8_192.0f32) as i32);
    let (c1, ix1, fine1, q1) = quantize_single_pred_q13(MathF::round(w1 * 8_192.0f32) as i32);
    let mid_only = !side_vad && (force_mid_only || side_e < 1e-7f32 * (n.max(1) as f32));

    SilkStereoQuant {
        joint_idx: c0.saturating_mul(5).saturating_add(c1).min(24),
        ix0,
        fine0,
        ix1,
        fine1,
        pred_q13: [q0, q1],
        mid_only,
    }
}

/// ステレオ予測重みと `mid_only` フラグを `OpusRangeEncoder` へ書き出します。
pub(crate) fn encode_stereo_pred_weights(
    enc: &mut OpusRangeEncoder,
    sq: &SilkStereoQuant,
    has_side_vad: bool,
) {
    enc.encode_icdf(sq.joint_idx.min(24), &SILK_STEREO_PRED_JOINT_ICDF, 8);
    enc.encode_icdf(sq.ix0.min(2), &SILK_UNIFORM3_ICDF, 8);
    enc.encode_icdf(sq.fine0.min(3), &SILK_UNIFORM4_ICDF, 8);
    enc.encode_icdf(sq.ix1.min(2), &SILK_UNIFORM3_ICDF, 8);
    enc.encode_icdf(sq.fine1.min(3), &SILK_UNIFORM4_ICDF, 8);
    if !has_side_vad {
        enc.encode_icdf(usize::from(sq.mid_only), &SILK_STEREO_ONLY_CODE_MID_ICDF, 8);
    }
}
