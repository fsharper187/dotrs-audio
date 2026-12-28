//! SILK パケット損失隠蔽（PLC）・CNG/DTX・In-band FEC（LBRR）抽出復号です。

use crate::opus::range_coder::RangeDecoder;
use crate::opus::silk_excitation::{
    SILK_MAX_FRAME_LEN, SILK_MAX_SUBFRAMES, SilkDecodedFrame, decode_silk_frame_params, silk_rand,
};
use crate::opus::silk_nlsf::silk_bwexpander_32;
use crate::opus::silk_synth::{SILK_LTC_MEM_LEN, SilkChannelState, SilkStereoState};

/// SILK 連続欠落時のゲイン減衰係数（1 フレームあたり）。
const SILK_PLC_DECAY_VOICED: f32 = 0.90f32;
const SILK_PLC_DECAY_UNVOICED: f32 = 0.85f32;
const SILK_MAX_LOSS_ATTEN_CNT: u32 = 20;

/// パケット欠落時に直前状態から SILK 隠蔽波形（PLC）を 1 チャネル分合成します。
pub(crate) fn silk_plc_conceal_channel(
    ch: &mut SilkChannelState,
    nb_subfr: usize,
    out_pcm: &mut [f32; SILK_MAX_FRAME_LEN],
) {
    let fs_khz = ch.fs_khz;
    let subfr_len = fs_khz.saturating_mul(5);
    let safe_subfr = nb_subfr.min(SILK_MAX_SUBFRAMES);
    let frame_len = safe_subfr.saturating_mul(subfr_len).min(SILK_MAX_FRAME_LEN);
    let order = ch.lpc_order.min(16);

    ch.loss_cnt = ch.loss_cnt.saturating_add(1);
    let is_voiced = ch.prev_signal_type == 2 && ch.prev_pitch_lag >= (fs_khz as i32 * 2);

    // 連続欠落回数に応じて指数減衰
    let base_decay = if is_voiced {
        SILK_PLC_DECAY_VOICED
    } else {
        SILK_PLC_DECAY_UNVOICED
    };
    let mut atten = 1.0f32;
    let steps = ch.loss_cnt.min(SILK_MAX_LOSS_ATTEN_CNT);
    for _ in 0..steps {
        atten *= base_decay;
    }

    // 過度の共鳴を防ぐため LPC 係数へ軽い帯域拡張を適用
    let mut a_q16 = [0i32; 16];
    for k in 0..order {
        if let Some(d) = a_q16.get_mut(k) {
            *d = (ch.last_lpc_q12.get(k).copied().unwrap_or(0) as i32) << 4;
        }
    }
    silk_bwexpander_32(&mut a_q16, order, 64_500);
    let mut a_q12 = [0i16; 16];
    for k in 0..order {
        let v = a_q16.get(k).copied().unwrap_or(0).saturating_add(8) >> 4;
        if let Some(d) = a_q12.get_mut(k) {
            *d = v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
    }

    let lag = if is_voiced {
        (ch.prev_pitch_lag as usize)
            .clamp(fs_khz.saturating_mul(2), SILK_LTC_MEM_LEN.saturating_sub(1))
    } else {
        0usize
    };
    let gain_q16 = ch
        .last_frame_gains_q16
        .get(safe_subfr.saturating_sub(1))
        .copied()
        .unwrap_or(ch.prev_gain_q16)
        .max(256);

    let mut new_exc = [0i32; SILK_MAX_FRAME_LEN];
    let mut new_out = [0i32; SILK_MAX_FRAME_LEN];
    let mut seed = ch.rand_seed;

    for i in 0..frame_len {
        let exc_val = if is_voiced && lag > 0 {
            let src_idx = if i < lag {
                SILK_LTC_MEM_LEN.saturating_sub(lag).saturating_add(i)
            } else {
                i.saturating_sub(lag)
            };
            let hist_e = if i < lag {
                ch.exc_history_q14.get(src_idx).copied().unwrap_or(0)
            } else {
                new_exc.get(src_idx).copied().unwrap_or(0)
            };
            // 微小ノイズを混ぜて機械的な金属音を抑制
            seed = silk_rand(seed);
            let noise = ((seed >> 16) as i16 as i32) / 16;
            hist_e.saturating_add(noise)
        } else {
            seed = silk_rand(seed);
            ((seed >> 16) as i16 as i32).saturating_mul(2)
        };
        if let Some(dst) = new_exc.get_mut(i) {
            *dst = exc_val;
        }

        // AR LPC 合成
        let mut pred_q26 = 0i64;
        for j in 0..order {
            let st = ch.s_lpc_q14_buf.get(j).copied().unwrap_or(0) as i64;
            let aj = a_q12.get(j).copied().unwrap_or(0) as i64;
            pred_q26 = pred_q26.saturating_add(st.saturating_mul(aj));
        }
        let synth_q14 = (exc_val as i64)
            .saturating_add(pred_q26 >> 12)
            .clamp(-536_870_912, 536_870_912) as i32;

        let mut j = order.saturating_sub(1);
        while j > 0 {
            let prev = ch
                .s_lpc_q14_buf
                .get(j.saturating_sub(1))
                .copied()
                .unwrap_or(0);
            if let Some(dst) = ch.s_lpc_q14_buf.get_mut(j) {
                *dst = prev;
            }
            j = j.saturating_sub(1);
        }
        if let Some(s0) = ch.s_lpc_q14_buf.first_mut() {
            *s0 = synth_q14;
        }
        if let Some(dst) = new_out.get_mut(i) {
            *dst = synth_q14;
        }

        let scaled_q14_pcm = ((synth_q14 as i64).saturating_mul(gain_q16 as i64)) >> 16;
        let raw_sample = (scaled_q14_pcm as f32) * (1.0f32 / 536_870_912.0f32);
        let damped = raw_sample * atten;
        if let Some(dst) = out_pcm.get_mut(i) {
            *dst = if damped.is_finite() {
                damped.clamp(-1.0f32, 1.0f32)
            } else {
                0.0f32
            };
        }
    }

    // 履歴バッファ更新
    if frame_len < SILK_LTC_MEM_LEN {
        let keep = SILK_LTC_MEM_LEN.saturating_sub(frame_len);
        for i in 0..keep {
            let ve = ch
                .exc_history_q14
                .get(frame_len.saturating_add(i))
                .copied()
                .unwrap_or(0);
            let vo = ch
                .out_history_q14
                .get(frame_len.saturating_add(i))
                .copied()
                .unwrap_or(0);
            if let Some(d) = ch.exc_history_q14.get_mut(i) {
                *d = ve;
            }
            if let Some(d) = ch.out_history_q14.get_mut(i) {
                *d = vo;
            }
        }
        for i in 0..frame_len {
            let ve = new_exc.get(i).copied().unwrap_or(0);
            let vo = new_out.get(i).copied().unwrap_or(0);
            if let Some(d) = ch.exc_history_q14.get_mut(keep.saturating_add(i)) {
                *d = ve;
            }
            if let Some(d) = ch.out_history_q14.get_mut(keep.saturating_add(i)) {
                *d = vo;
            }
        }
    }
    ch.rand_seed = seed;
    ch.last_lpc_q12 = a_q12;
}

/// SILK パケットヘッダ（チャネルごとの VAD フラグと LBRR フラグ）を読み取ります。
pub(crate) struct SilkHeaderFlags {
    pub(crate) vad_flags: [[bool; 3]; 2],
    pub(crate) lbrr_flags: [[bool; 3]; 2],
    pub(crate) has_any_lbrr: bool,
}

pub(crate) fn decode_silk_header_flags(
    rc: &mut RangeDecoder<'_>,
    channels: usize,
    n_frames: usize,
) -> SilkHeaderFlags {
    let mut vad_flags = [[false; 3]; 2];
    let mut lbrr_flags = [[false; 3]; 2];
    let mut has_any_lbrr = false;
    let safe_ch = channels.clamp(1, 2);
    let safe_nf = n_frames.clamp(1, 3);

    for c in 0..safe_ch {
        for f in 0..safe_nf {
            let vad = rc.decode_bit_logp(1) == 1;
            if let Some(row) = vad_flags.get_mut(c)
                && let Some(slot) = row.get_mut(f)
            {
                *slot = vad;
            }
        }
        let has_lbrr = rc.decode_bit_logp(1) == 1;
        if has_lbrr {
            has_any_lbrr = true;
            if safe_nf == 1 {
                if let Some(row) = lbrr_flags.get_mut(c)
                    && let Some(slot) = row.first_mut()
                {
                    *slot = true;
                }
            } else {
                let icdf: &[u8] = if safe_nf == 2 {
                    &[203, 150, 0]
                } else {
                    &[215, 195, 166, 125, 110, 82, 0]
                };
                let mask = rc.decode_icdf(icdf, 8) + 1;
                for f in 0..safe_nf {
                    let bit = ((mask >> f) & 1) != 0;
                    if let Some(row) = lbrr_flags.get_mut(c)
                        && let Some(slot) = row.get_mut(f)
                    {
                        *slot = bit;
                    }
                }
            }
        }
    }

    SilkHeaderFlags {
        vad_flags,
        lbrr_flags,
        has_any_lbrr,
    }
}

/// 後続 SILK パケットから In-band FEC（LBRR）フレームを抽出して復号します。
///
/// LBRR データが存在しない場合は `false` を返します（呼び出し元で PLC へフォールバック）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_silk_lbrr_frame(
    next_frame_data: &[u8],
    fs_khz: usize,
    n_frames: usize,
    nb_subfr: usize,
    coded_channels: usize,
    ch_mid: &mut SilkChannelState,
    ch_side: &mut SilkChannelState,
    stereo_state: &mut SilkStereoState,
    out_left: &mut [f32; SILK_MAX_FRAME_LEN],
    out_right: &mut [f32; SILK_MAX_FRAME_LEN],
) -> bool {
    let mut rc = RangeDecoder::new(next_frame_data);
    let flags = decode_silk_header_flags(&mut rc, coded_channels, n_frames);
    if !flags.has_any_lbrr {
        return false;
    }

    let safe_ch = coded_channels.clamp(1, 2);
    let safe_nf = n_frames.clamp(1, 3);
    let lpc_order = if fs_khz == 16 { 16 } else { 10 };
    ch_mid.configure_bandwidth(fs_khz);
    ch_side.configure_bandwidth(fs_khz);

    let mut tmp_mid = SilkDecodedFrame::zeroed();
    let mut tmp_side = SilkDecodedFrame::zeroed();
    let mut decoded_mid = false;
    let mut decoded_side = false;
    let mut saved_pred_q13 = [0i16; 2];

    for f in 0..safe_nf {
        let mut pred_q13 = [0i16; 2];
        let mut mid_only = false;
        let lbrr_m = flags
            .lbrr_flags
            .first()
            .and_then(|r| r.get(f))
            .copied()
            .unwrap_or(false);
        let lbrr_s = safe_ch == 2
            && flags
                .lbrr_flags
                .get(1)
                .and_then(|r| r.get(f))
                .copied()
                .unwrap_or(false);
        if safe_ch == 2 && (lbrr_m || lbrr_s) {
            let (pq, mo) = stereo_state.decode_pred_weights(&mut rc, lbrr_s);
            pred_q13 = pq;
            mid_only = mo;
        }
        if lbrr_m {
            let mut log_gain = ch_mid.prev_log_gain;
            let mut pitch_lag = ch_mid.prev_pitch_lag;
            let prev_nlsf = ch_mid.prev_nlsf_q15;
            decode_silk_frame_params(
                &mut rc,
                fs_khz,
                nb_subfr,
                lpc_order,
                false,
                &mut log_gain,
                &mut pitch_lag,
                &prev_nlsf,
                &mut tmp_mid,
            );
            if !decoded_mid {
                decoded_mid = true;
                saved_pred_q13 = pred_q13;
            }
        }
        if lbrr_s && !mid_only {
            let mut log_gain = ch_side.prev_log_gain;
            let mut pitch_lag = ch_side.prev_pitch_lag;
            let prev_nlsf = ch_side.prev_nlsf_q15;
            decode_silk_frame_params(
                &mut rc,
                fs_khz,
                nb_subfr,
                lpc_order,
                false,
                &mut log_gain,
                &mut pitch_lag,
                &prev_nlsf,
                &mut tmp_side,
            );
            if !decoded_side {
                decoded_side = true;
            }
        }
        if lbrr_m || lbrr_s {
            break;
        }
    }

    if !decoded_mid && !decoded_side {
        return false;
    }

    let frame_len = fs_khz.saturating_mul(nb_subfr).saturating_mul(5);
    let mut mid_pcm = [0.0f32; SILK_MAX_FRAME_LEN];
    let mut side_pcm = [0.0f32; SILK_MAX_FRAME_LEN];
    if decoded_mid {
        ch_mid.synthesize_frame(&tmp_mid, nb_subfr, &mut mid_pcm);
    }
    if safe_ch == 2 {
        if decoded_side {
            ch_side.synthesize_frame(&tmp_side, nb_subfr, &mut side_pcm);
        }
        stereo_state.ms_to_lr(
            &mid_pcm,
            &side_pcm,
            saved_pred_q13,
            frame_len,
            out_left,
            out_right,
        );
    } else {
        *out_left = mid_pcm;
        *out_right = mid_pcm;
    }
    true
}
