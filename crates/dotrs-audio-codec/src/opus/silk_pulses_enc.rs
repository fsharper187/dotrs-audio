//! RFC 6716 §4.2.7 SILK ゲイン量子化・閉ループ励振探索・Shell パルス符号化です。

use dotrs::System::MathF;

use crate::opus::range_encoder::OpusRangeEncoder;
use crate::opus::silk_excitation::{
    SILK_MAX_FRAME_LEN, SILK_MAX_SUBFRAMES, SILK_SHELL_BLOCK_LEN, SilkDecodedFrame, silk_rand,
};
use crate::opus::silk_nlsf::{SILK_MAX_LPC_ORDER, silk_nlsf_interpolate, silk_nlsf2a};
use crate::opus::silk_pitch_enc::SilkPitchAnalysis;
use crate::opus::silk_synth::{SILK_LTC_MEM_LEN, SilkChannelState};
use crate::opus::silk_tables_icdf::{
    SILK_DELTA_GAIN_ICDF, SILK_GAIN_ICDF_UNVOICED, SILK_GAIN_ICDF_VOICED,
    SILK_PULSES_PER_BLOCK_ICDF, SILK_PULSES_PER_BLOCK_LSB_ICDF, SILK_QUANTIZATION_OFFSETS_Q10,
    SILK_RATE_LEVELS_ICDF_UNVOICED, SILK_RATE_LEVELS_ICDF_VOICED, SILK_SIGN_ICDF,
    SILK_UNIFORM4_ICDF, SILK_UNIFORM8_ICDF, silk_log2lin, silk_shell_split_icdf,
};

/// `silk_synth.rs` の出力スケール（`2^45`）。
const SILK_SYNTH_SCALE: f32 = 35_184_372_088_832.0f32;

/// 目標 `gain_q16` に最も近い `log_gain`（`0..=63`）を求めます。
fn target_gain_q16_to_log_gain(target_gain_q16: f32) -> i32 {
    let mut best_idx = 0i32;
    let mut best_diff = f32::MAX;
    for idx in 0i32..=63 {
        let g = silk_log2lin(2_090i32.saturating_add(idx.saturating_mul(27))) as f32;
        let diff = (g - target_gain_q16).abs();
        if diff < best_diff {
            best_diff = diff;
            best_idx = idx;
        }
    }
    best_idx
}

/// サブフレーム対数ゲインを符号化し、実際の量子化後 `gains_q16` を返します。
pub(crate) fn encode_silk_gains(
    enc: &mut OpusRangeEncoder,
    target_subfr_rms: &[f32; SILK_MAX_SUBFRAMES],
    signal_type: u8,
    nb_subfr: usize,
    cond_coding: bool,
    prev_log_gain: &mut i32,
) -> [i32; SILK_MAX_SUBFRAMES] {
    let mut gains_q16 = [0i32; SILK_MAX_SUBFRAMES];
    let safe_subfr = nb_subfr.min(SILK_MAX_SUBFRAMES);

    for k in 0..safe_subfr {
        let rms = target_subfr_rms
            .get(k)
            .copied()
            .unwrap_or(0.0f32)
            .max(1e-6f32);
        // 目標: 残差 1 パルス(1024 Q10 -> 16384 Q14) 程度で RMS を表せるゲインを選択
        let target_gain_q16 = (rms * SILK_SYNTH_SCALE / 16_384.0f32).max(4_096.0f32);
        let desired_log = target_gain_q16_to_log_gain(target_gain_q16);

        let actual_log = if k == 0 && !cond_coding {
            let floor_idx = (*prev_log_gain).saturating_sub(16).clamp(0, 63);
            let idx = desired_log.max(floor_idx).clamp(0, 63);
            let hi = (idx >> 3) as usize;
            let lo = (idx & 7) as usize;
            let icdf: &[u8] = if signal_type == 2 {
                &SILK_GAIN_ICDF_VOICED
            } else {
                &SILK_GAIN_ICDF_UNVOICED
            };
            enc.encode_icdf(hi.min(7), icdf, 8);
            enc.encode_icdf(lo.min(7), &SILK_UNIFORM8_ICDF, 8);
            idx
        } else {
            let prev_clamped = (*prev_log_gain).clamp(0, 63);
            let raw_delta = desired_log.saturating_sub(prev_clamped) / 2;
            let delta = raw_delta.clamp(-10, 30);
            let sym = delta.saturating_add(10).clamp(0, 40) as usize;
            enc.encode_icdf(sym, &SILK_DELTA_GAIN_ICDF, 8);
            prev_clamped
                .saturating_add(delta.saturating_mul(2))
                .clamp(0, 63)
        };
        *prev_log_gain = actual_log;
        let gain_q7 = 2_090i32.saturating_add(actual_log.saturating_mul(27));
        if let Some(dst) = gains_q16.get_mut(k) {
            *dst = silk_log2lin(gain_q7);
        }
    }
    gains_q16
}

/// 16 サンプルの非負パルス列を Shell 木分割で `OpusRangeEncoder` へ書き出します。
fn silk_shell_encode_block(enc: &mut OpusRangeEncoder, pulses: &[i32; SILK_SHELL_BLOCK_LEN]) {
    let mut sum = 0usize;
    let mut q2 = [0usize; 8];
    for i in 0usize..8 {
        let a = pulses.get(i.saturating_mul(2)).copied().unwrap_or(0).max(0) as usize;
        let b = pulses
            .get(i.saturating_mul(2).saturating_add(1))
            .copied()
            .unwrap_or(0)
            .max(0) as usize;
        let s = a.saturating_add(b);
        if let Some(dst) = q2.get_mut(i) {
            *dst = s;
        }
        sum = sum.saturating_add(s);
    }
    if sum == 0 {
        return;
    }

    let mut q4 = [0usize; 4];
    for i in 0usize..4 {
        let s = q2
            .get(i.saturating_mul(2))
            .copied()
            .unwrap_or(0)
            .saturating_add(
                q2.get(i.saturating_mul(2).saturating_add(1))
                    .copied()
                    .unwrap_or(0),
            );
        if let Some(dst) = q4.get_mut(i) {
            *dst = s;
        }
    }

    let s8_l = q4
        .first()
        .copied()
        .unwrap_or(0)
        .saturating_add(q4.get(1).copied().unwrap_or(0));
    let s8_r = q4
        .get(2)
        .copied()
        .unwrap_or(0)
        .saturating_add(q4.get(3).copied().unwrap_or(0));
    let mut icdf = [0u8; 17];

    let n0 = silk_shell_split_icdf(sum, &mut icdf);
    enc.encode_icdf(
        s8_l.min(n0.saturating_sub(1)),
        icdf.get(..n0).unwrap_or(&[0]),
        8,
    );

    for (i, s8) in [s8_l, s8_r].into_iter().enumerate() {
        if s8 > 0 {
            let n = silk_shell_split_icdf(s8, &mut icdf);
            let l4 = q4.get(i.saturating_mul(2)).copied().unwrap_or(0);
            enc.encode_icdf(
                l4.min(n.saturating_sub(1)),
                icdf.get(..n).unwrap_or(&[0]),
                8,
            );
        }
    }
    for i in 0usize..4 {
        let s4 = q4.get(i).copied().unwrap_or(0);
        if s4 > 0 {
            let n = silk_shell_split_icdf(s4, &mut icdf);
            let l2 = q2.get(i.saturating_mul(2)).copied().unwrap_or(0);
            enc.encode_icdf(
                l2.min(n.saturating_sub(1)),
                icdf.get(..n).unwrap_or(&[0]),
                8,
            );
        }
    }
    for i in 0usize..8 {
        let s2 = q2.get(i).copied().unwrap_or(0);
        if s2 > 0 {
            let n = silk_shell_split_icdf(s2, &mut icdf);
            let l1 = pulses.get(i.saturating_mul(2)).copied().unwrap_or(0).max(0) as usize;
            enc.encode_icdf(
                l1.min(n.saturating_sub(1)),
                icdf.get(..n).unwrap_or(&[0]),
                8,
            );
        }
    }
}

/// 閉ループ分析により整数パルス列 `raw_pulses[0..frame_len]` と対応する `exc_q14` を生成します。
#[allow(clippy::too_many_arguments)]
pub(crate) fn analyze_closed_loop_pulses(
    local_state: &SilkChannelState,
    input_pcm: &[f32],
    fs_khz: usize,
    nb_subfr: usize,
    lpc_order: usize,
    gains_q16: &[i32; SILK_MAX_SUBFRAMES],
    nlsf_q15: &[i16; SILK_MAX_LPC_ORDER],
    nlsf_interp_coef_q2: u8,
    pitch: &SilkPitchAnalysis,
    quant_offset_type: u8,
    seed: u32,
    pulse_cap_scale: f32,
) -> ([i32; SILK_MAX_FRAME_LEN], [i32; SILK_MAX_FRAME_LEN]) {
    let subfr_len = fs_khz.saturating_mul(5);
    let safe_subfr = nb_subfr.min(SILK_MAX_SUBFRAMES);
    let frame_len = safe_subfr.saturating_mul(subfr_len).min(SILK_MAX_FRAME_LEN);
    let order = lpc_order.min(SILK_MAX_LPC_ORDER);

    let mut a_q12_cur = [0i16; SILK_MAX_LPC_ORDER];
    let mut a_q12_interp = [0i16; SILK_MAX_LPC_ORDER];
    let mut nlsf_interp = [0i16; SILK_MAX_LPC_ORDER];
    silk_nlsf2a(nlsf_q15, order, &mut a_q12_cur);
    if safe_subfr == 4 && nlsf_interp_coef_q2 < 4 {
        silk_nlsf_interpolate(
            &local_state.prev_nlsf_q15,
            nlsf_q15,
            nlsf_interp_coef_q2,
            order,
            &mut nlsf_interp,
        );
        silk_nlsf2a(&nlsf_interp, order, &mut a_q12_interp);
    } else {
        a_q12_interp = a_q12_cur;
    }

    let mut synth_buf = [0i32; SILK_LTC_MEM_LEN + SILK_MAX_FRAME_LEN];
    for i in 0..SILK_LTC_MEM_LEN {
        if let Some(dst) = synth_buf.get_mut(i) {
            *dst = local_state.out_history_q14.get(i).copied().unwrap_or(0);
        }
    }
    let mut s_lpc = local_state.s_lpc_q14_buf;
    let mut prev_gain_q16 = local_state.prev_gain_q16.max(1);
    let mut rand_seed = seed;

    let offset_row = usize::from(pitch.signal_type == 2);
    let offset_q10 = SILK_QUANTIZATION_OFFSETS_Q10
        .get(offset_row)
        .and_then(|r| r.get(usize::from(quant_offset_type != 0)))
        .copied()
        .unwrap_or(32) as i32;

    let mut raw_pulses = [0i32; SILK_MAX_FRAME_LEN];
    let mut exc_q14_out = [0i32; SILK_MAX_FRAME_LEN];
    let max_pulse_mag = MathF::round(16.0f32 * pulse_cap_scale.clamp(0.08f32, 4.0f32)) as i32;
    let max_pulse_mag = max_pulse_mag.clamp(0, 64);

    for k in 0..safe_subfr {
        let gain_q16 = gains_q16.get(k).copied().unwrap_or(65_536).max(1);
        if gain_q16 != prev_gain_q16 {
            let ratio_q16 =
                (((prev_gain_q16 as i64) << 16) / (gain_q16 as i64)).clamp(256, 4_194_304) as i32;
            for st in &mut s_lpc {
                *st = (((*st as i64).saturating_mul(ratio_q16 as i64)) >> 16)
                    .clamp(-536_870_912, 536_870_912) as i32;
            }
        }
        prev_gain_q16 = gain_q16;

        let a_q12 = if k < 2 && safe_subfr == 4 {
            &a_q12_interp
        } else {
            &a_q12_cur
        };
        let lag = pitch.pitch_lags.get(k).copied().unwrap_or(0);
        let ltp_taps = pitch.ltp_coef_q14.get(k).copied().unwrap_or([0; 5]);
        let inv_gain_scale = SILK_SYNTH_SCALE / (gain_q16 as f32);
        let sub_start = k.saturating_mul(subfr_len);

        for i in 0..subfr_len {
            let frame_idx = sub_start.saturating_add(i);
            if frame_idx >= frame_len {
                break;
            }
            let buf_idx = SILK_LTC_MEM_LEN.saturating_add(frame_idx);
            let target_f = input_pcm
                .get(frame_idx)
                .copied()
                .unwrap_or(0.0f32)
                .clamp(-1.0f32, 1.0f32);
            let target_q14 =
                (target_f * inv_gain_scale).clamp(-268_435_456.0f32, 268_435_456.0f32) as i32;

            let mut ltp_pred_q14 = 0i64;
            if pitch.signal_type == 2 && lag >= 16 && (lag as usize) < SILK_LTC_MEM_LEN {
                let center = buf_idx.saturating_sub(lag as usize);
                for tap in 0..5usize {
                    let pos = center.saturating_add(2).saturating_sub(tap);
                    let prev_s = synth_buf.get(pos).copied().unwrap_or(0) as i64;
                    let coef = ltp_taps.get(tap).copied().unwrap_or(0) as i64;
                    ltp_pred_q14 = ltp_pred_q14.saturating_add(prev_s.saturating_mul(coef));
                }
                ltp_pred_q14 >>= 14;
            }

            let mut lpc_pred_q26 = 0i64;
            for j in 0..order {
                let st = s_lpc.get(j).copied().unwrap_or(0) as i64;
                let aj = a_q12.get(j).copied().unwrap_or(0) as i64;
                lpc_pred_q26 = lpc_pred_q26.saturating_add(st.saturating_mul(aj));
            }
            let lpc_pred_q14 = lpc_pred_q26 >> 12;

            // デコーダ LCG 符号反転を見越した事前反転
            let want_lpc_in = (target_q14 as i64).saturating_sub(lpc_pred_q14);
            let want_exc_q14 = want_lpc_in.saturating_sub(ltp_pred_q14);
            rand_seed = silk_rand(rand_seed);
            let flip = (rand_seed & 0x8000_0000) != 0;
            let pre_exc_q10 = (if flip { -want_exc_q14 } else { want_exc_q14 }) >> 4;

            // 量子化オフセット補正付き整数丸め
            let q = if pre_exc_q10 > (512 - offset_q10) as i64 {
                (((pre_exc_q10 + offset_q10 as i64) + 512) >> 10).clamp(0, max_pulse_mag as i64)
                    as i32
            } else if pre_exc_q10 < -(512 - offset_q10) as i64 {
                -(((((-pre_exc_q10) + offset_q10 as i64) + 512) >> 10)
                    .clamp(0, max_pulse_mag as i64) as i32)
            } else {
                0
            };

            let mut exc_q10 = (q << 10).saturating_add(if q > 0 {
                -offset_q10
            } else if q < 0 {
                offset_q10
            } else {
                offset_q10
            });
            if flip {
                exc_q10 = -exc_q10;
            }
            let exc_q14 = exc_q10.saturating_mul(16);

            // デコーダと同一のローカル合成更新
            let lpc_in_q14 = (exc_q14 as i64)
                .saturating_add(ltp_pred_q14)
                .clamp(-536_870_912, 536_870_912) as i32;
            let out_q14 = (lpc_in_q14 as i64)
                .saturating_add(lpc_pred_q14)
                .clamp(-536_870_912, 536_870_912) as i32;
            let mut j = order.saturating_sub(1);
            while j > 0 {
                let prev_st = s_lpc.get(j.saturating_sub(1)).copied().unwrap_or(0);
                if let Some(dst) = s_lpc.get_mut(j) {
                    *dst = prev_st;
                }
                j = j.saturating_sub(1);
            }
            if let Some(s0) = s_lpc.first_mut() {
                *s0 = out_q14;
            }
            if let Some(dst) = synth_buf.get_mut(buf_idx) {
                *dst = out_q14;
            }

            if let Some(dst) = raw_pulses.get_mut(frame_idx) {
                *dst = q;
            }
            if let Some(dst) = exc_q14_out.get_mut(frame_idx) {
                *dst = exc_q14;
            }
        }
    }

    (raw_pulses, exc_q14_out)
}

/// 16 サンプル Shell パルス列とサイン符号を `OpusRangeEncoder` へ書き出します。
pub(crate) fn encode_silk_pulses(
    enc: &mut OpusRangeEncoder,
    signal_type: u8,
    quant_offset_type: u8,
    seed: u32,
    frame_len: usize,
    raw_pulses: &[i32; SILK_MAX_FRAME_LEN],
    rate_level_cap: usize,
) {
    enc.encode_icdf((seed & 3) as usize, &SILK_UNIFORM4_ICDF, 8);

    let n_shell_blocks =
        (frame_len.saturating_add(SILK_SHELL_BLOCK_LEN - 1)) / SILK_SHELL_BLOCK_LEN;
    let safe_blocks = n_shell_blocks.min(20);

    let mut sums = [0usize; 20];
    let mut shifts = [0u32; 20];
    let mut top_blocks = [[0i32; SILK_SHELL_BLOCK_LEN]; 20];
    let mut max_sum = 0usize;

    for b in 0..safe_blocks {
        let base = b.saturating_mul(SILK_SHELL_BLOCK_LEN);
        let mut blk = [0i32; SILK_SHELL_BLOCK_LEN];
        let mut blk_sum = 0usize;
        for i in 0..SILK_SHELL_BLOCK_LEN {
            let idx = base.saturating_add(i);
            let mag = if idx < frame_len {
                raw_pulses.get(idx).copied().unwrap_or(0).unsigned_abs() as i32
            } else {
                0
            };
            if let Some(d) = blk.get_mut(i) {
                *d = mag;
            }
            blk_sum = blk_sum.saturating_add(mag as usize);
        }
        let mut lsh = 0u32;
        while blk_sum > 16 && lsh < 10 {
            lsh = lsh.saturating_add(1);
            blk_sum = 0;
            for v in &mut blk {
                *v >>= 1;
                blk_sum = blk_sum.saturating_add(*v as usize);
            }
        }
        if let Some(dst) = sums.get_mut(b) {
            *dst = blk_sum.min(16);
        }
        if let Some(dst) = shifts.get_mut(b) {
            *dst = lsh;
        }
        if let Some(dst) = top_blocks.get_mut(b) {
            *dst = blk;
        }
        if blk_sum > max_sum {
            max_sum = blk_sum;
        }
    }

    let rate_icdf: &[u8] = if signal_type == 2 {
        &SILK_RATE_LEVELS_ICDF_VOICED
    } else {
        &SILK_RATE_LEVELS_ICDF_UNVOICED
    };
    let rate_level = ((max_sum / 2).min(8)).min(rate_level_cap.min(8));
    enc.encode_icdf(rate_level, rate_icdf, 8);
    let pulses_icdf: &[u8] = SILK_PULSES_PER_BLOCK_ICDF
        .get(rate_level)
        .or_else(|| SILK_PULSES_PER_BLOCK_ICDF.first())
        .map(|a| a.as_slice())
        .unwrap_or(&[0]);

    for b in 0..safe_blocks {
        let sum = sums.get(b).copied().unwrap_or(0).min(16);
        let lsh = shifts.get(b).copied().unwrap_or(0);
        for _ in 0..lsh {
            enc.encode_icdf(17, pulses_icdf, 8);
        }
        enc.encode_icdf(sum, pulses_icdf, 8);
    }

    for b in 0..safe_blocks {
        let lsh = shifts.get(b).copied().unwrap_or(0);
        let base = b.saturating_mul(SILK_SHELL_BLOCK_LEN);
        if let Some(top_blk) = top_blocks.get(b) {
            silk_shell_encode_block(enc, top_blk);
        }
        // LSB ビットプレーン送出（上位から下位ビット順）
        let mut s_rem = lsh;
        while s_rem > 0 {
            s_rem = s_rem.saturating_sub(1);
            for i in 0..SILK_SHELL_BLOCK_LEN {
                let idx = base.saturating_add(i);
                let mag = if idx < frame_len {
                    raw_pulses.get(idx).copied().unwrap_or(0).unsigned_abs()
                } else {
                    0
                };
                let lsb = ((mag >> s_rem) & 1) as usize;
                enc.encode_icdf(lsb, &SILK_PULSES_PER_BLOCK_LSB_ICDF, 8);
            }
        }
    }

    // 非ゼロパルス符号（q < 0 -> 0, q > 0 -> 1）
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
        let q = raw_pulses.get(i).copied().unwrap_or(0);
        if q != 0 {
            enc.encode_icdf(usize::from(q > 0), sign_icdf, 8);
        }
    }
}

/// 閉ループ LPC/LTP 分析の予測誤差 RMS からサブフレームゲインを推定します。
pub(crate) fn estimate_subframe_rms(
    input_pcm: &[f32],
    fs_khz: usize,
    nb_subfr: usize,
    a_pred: &[f32; SILK_MAX_LPC_ORDER],
    order: usize,
) -> [f32; SILK_MAX_SUBFRAMES] {
    let subfr_len = fs_khz.saturating_mul(5);
    let safe_subfr = nb_subfr.min(SILK_MAX_SUBFRAMES);
    let safe_order = order.min(SILK_MAX_LPC_ORDER);
    let mut rms_arr = [0.0f32; SILK_MAX_SUBFRAMES];

    for k in 0..safe_subfr {
        let start = k.saturating_mul(subfr_len);
        let mut sum_sq = 0.0f32;
        for i in 0..subfr_len {
            let n = start.saturating_add(i);
            let x = input_pcm.get(n).copied().unwrap_or(0.0f32);
            let mut pred = 0.0f32;
            for j in 0..safe_order {
                let shift = j.saturating_add(1);
                if n >= shift {
                    let prev = input_pcm
                        .get(n.saturating_sub(shift))
                        .copied()
                        .unwrap_or(0.0f32);
                    let aj = a_pred.get(j).copied().unwrap_or(0.0f32);
                    pred += prev * aj;
                }
            }
            let err = x - pred;
            sum_sq += err * err;
        }
        let rms = MathF::sqrt(sum_sq / (subfr_len.max(1) as f32));
        if let Some(dst) = rms_arr.get_mut(k) {
            *dst = rms;
        }
    }
    rms_arr
}

/// 符号化したパラメータを `SilkDecodedFrame` 形式へ詰めてローカル合成同期します。
pub(crate) fn build_local_decoded_frame(
    signal_type: u8,
    quant_offset_type: u8,
    gains_q16: [i32; SILK_MAX_SUBFRAMES],
    nlsf_q15: [i16; SILK_MAX_LPC_ORDER],
    nlsf_interp_coef_q2: u8,
    pitch: &SilkPitchAnalysis,
    seed: u32,
    exc_q14: [i32; SILK_MAX_FRAME_LEN],
) -> SilkDecodedFrame {
    SilkDecodedFrame {
        signal_type,
        quant_offset_type,
        gains_q16,
        nlsf_q15,
        nlsf_interp_coef_q2,
        pitch_lags: pitch.pitch_lags,
        ltp_coef_q14: pitch.ltp_coef_q14,
        ltp_scale_q14: match pitch.ltp_scale_idx {
            1 => 12_288,
            2 => 8_192,
            _ => 15_565,
        },
        seed,
        exc_q14,
    }
}
