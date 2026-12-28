//! SILK LTP + AR LPC サブフレーム合成および MS→LR 適応ステレオ予測（RFC 6716 §4.2.7.9 / §4.2.8）です。

use crate::opus::range_coder::RangeDecoder;
use crate::opus::silk_excitation::{SILK_MAX_FRAME_LEN, SILK_MAX_SUBFRAMES, SilkDecodedFrame};
use crate::opus::silk_nlsf::{SILK_MAX_LPC_ORDER, silk_nlsf_interpolate, silk_nlsf2a};
use crate::opus::silk_tables_icdf::{
    SILK_STEREO_ONLY_CODE_MID_ICDF, SILK_STEREO_PRED_JOINT_ICDF, SILK_STEREO_PRED_QUANT_Q13,
    SILK_UNIFORM3_ICDF, SILK_UNIFORM4_ICDF,
};

/// SILK 長期予測（LTP）および LPC 履歴バッファ長（WB 18ms + 余白）。
pub(crate) const SILK_LTC_MEM_LEN: usize = 320;
const SILK_STEREO_HISTORY_LEN: usize = 2;

/// 1 チャネル分の SILK デコーダ内部合成状態です。
pub(crate) struct SilkChannelState {
    pub(crate) fs_khz: usize,
    pub(crate) lpc_order: usize,
    pub(crate) prev_gain_q16: i32,
    pub(crate) prev_log_gain: i32,
    pub(crate) prev_pitch_lag: i32,
    pub(crate) prev_signal_type: u8,
    pub(crate) prev_nlsf_q15: [i16; SILK_MAX_LPC_ORDER],
    pub(crate) s_lpc_q14_buf: [i32; SILK_MAX_LPC_ORDER],
    pub(crate) exc_history_q14: [i32; SILK_LTC_MEM_LEN],
    pub(crate) out_history_q14: [i32; SILK_LTC_MEM_LEN],
    pub(crate) last_frame_gains_q16: [i32; SILK_MAX_SUBFRAMES],
    pub(crate) last_ltp_coef_q14: [i16; 5],
    pub(crate) last_lpc_q12: [i16; SILK_MAX_LPC_ORDER],
    pub(crate) loss_cnt: u32,
    pub(crate) rand_seed: u32,
}

impl SilkChannelState {
    pub(crate) const fn new() -> Self {
        Self {
            fs_khz: 16,
            lpc_order: 16,
            prev_gain_q16: 65_536,
            prev_log_gain: 0,
            prev_pitch_lag: 0,
            prev_signal_type: 0,
            prev_nlsf_q15: [0; SILK_MAX_LPC_ORDER],
            s_lpc_q14_buf: [0; SILK_MAX_LPC_ORDER],
            exc_history_q14: [0; SILK_LTC_MEM_LEN],
            out_history_q14: [0; SILK_LTC_MEM_LEN],
            last_frame_gains_q16: [65_536; SILK_MAX_SUBFRAMES],
            last_ltp_coef_q14: [0; 5],
            last_lpc_q12: [0; SILK_MAX_LPC_ORDER],
            loss_cnt: 0,
            rand_seed: 0x1234_5678,
        }
    }

    pub(crate) fn configure_bandwidth(&mut self, fs_khz: usize) {
        if self.fs_khz != fs_khz {
            self.fs_khz = fs_khz;
            self.lpc_order = if fs_khz == 16 { 16 } else { 10 };
            self.prev_pitch_lag = 0;
            self.s_lpc_q14_buf = [0; SILK_MAX_LPC_ORDER];
            self.exc_history_q14 = [0; SILK_LTC_MEM_LEN];
            self.out_history_q14 = [0; SILK_LTC_MEM_LEN];
            self.last_lpc_q12 = [0; SILK_MAX_LPC_ORDER];
            // 安定な初期等間隔 NLSF を設定
            let denom = (self.lpc_order.saturating_add(1)) as i32;
            self.prev_nlsf_q15 = [0; SILK_MAX_LPC_ORDER];
            for k in 0..self.lpc_order {
                let v = ((k.saturating_add(1) as i32).saturating_mul(32_768)) / denom;
                if let Some(dst) = self.prev_nlsf_q15.get_mut(k) {
                    *dst = v.clamp(256, 32_512) as i16;
                }
            }
        }
    }

    /// 復号済み SILK フレームから LTP 長期予測＋AR LPC 合成を実行し、`out_pcm`（`[-1.0, 1.0]` 目安）へ出力します。
    pub(crate) fn synthesize_frame(
        &mut self,
        frame: &SilkDecodedFrame,
        nb_subfr: usize,
        out_pcm: &mut [f32; SILK_MAX_FRAME_LEN],
    ) {
        let fs_khz = self.fs_khz;
        let subfr_len = fs_khz.saturating_mul(5);
        let safe_subfr = nb_subfr.min(SILK_MAX_SUBFRAMES);
        let order = self.lpc_order.min(SILK_MAX_LPC_ORDER);

        let mut a_q12_cur = [0i16; SILK_MAX_LPC_ORDER];
        let mut a_q12_interp = [0i16; SILK_MAX_LPC_ORDER];
        let mut nlsf_interp = [0i16; SILK_MAX_LPC_ORDER];
        silk_nlsf2a(&frame.nlsf_q15, order, &mut a_q12_cur);
        if safe_subfr == 4 && frame.nlsf_interp_coef_q2 < 4 {
            silk_nlsf_interpolate(
                &self.prev_nlsf_q15,
                &frame.nlsf_q15,
                frame.nlsf_interp_coef_q2,
                order,
                &mut nlsf_interp,
            );
            silk_nlsf2a(&nlsf_interp, order, &mut a_q12_interp);
        } else {
            a_q12_interp = a_q12_cur;
        }

        // 作業バッファ：履歴(SILK_LTC_MEM_LEN) + 現フレーム(SILK_MAX_FRAME_LEN)
        let mut synth_buf = [0i32; SILK_LTC_MEM_LEN + SILK_MAX_FRAME_LEN];
        for i in 0..SILK_LTC_MEM_LEN {
            if let Some(dst) = synth_buf.get_mut(i) {
                *dst = self.out_history_q14.get(i).copied().unwrap_or(0);
            }
        }

        for k in 0..safe_subfr {
            let gain_q16 = frame.gains_q16.get(k).copied().unwrap_or(65_536).max(1);
            let prev_gain_q16 = self.prev_gain_q16.max(1);
            // ゲイン急変時の合成状態スケーリング
            if gain_q16 != prev_gain_q16 {
                let ratio_q16 = (((prev_gain_q16 as i64) << 16) / (gain_q16 as i64))
                    .clamp(256, 4_194_304) as i32;
                for st in &mut self.s_lpc_q14_buf {
                    *st = (((*st as i64).saturating_mul(ratio_q16 as i64)) >> 16)
                        .clamp(-536_870_912, 536_870_912) as i32;
                }
            }
            self.prev_gain_q16 = gain_q16;

            let a_q12 = if k < 2 && safe_subfr == 4 {
                &a_q12_interp
            } else {
                &a_q12_cur
            };
            let lag = frame.pitch_lags.get(k).copied().unwrap_or(0);
            let ltp_taps = frame.ltp_coef_q14.get(k).copied().unwrap_or([0; 5]);
            let sub_start = k.saturating_mul(subfr_len);

            for i in 0..subfr_len {
                let frame_idx = sub_start.saturating_add(i);
                let exc = frame.exc_q14.get(frame_idx).copied().unwrap_or(0);
                let buf_idx = SILK_LTC_MEM_LEN.saturating_add(frame_idx);

                // LTP 長期予測（Voiced 時のみ）
                let mut ltp_pred_q14 = 0i64;
                if frame.signal_type == 2 && lag >= 16 && (lag as usize) < SILK_LTC_MEM_LEN {
                    let center = buf_idx.saturating_sub(lag as usize);
                    for tap in 0..5usize {
                        let sample_pos = center.saturating_add(2).saturating_sub(tap);
                        let prev_s = synth_buf.get(sample_pos).copied().unwrap_or(0) as i64;
                        let coef = ltp_taps.get(tap).copied().unwrap_or(0) as i64;
                        ltp_pred_q14 = ltp_pred_q14.saturating_add(prev_s.saturating_mul(coef));
                    }
                    ltp_pred_q14 >>= 14;
                }
                let lpc_in_q14 = (exc as i64)
                    .saturating_add(ltp_pred_q14)
                    .clamp(-536_870_912, 536_870_912) as i32;

                // AR LPC 短期合成（固定小数点 i64 積和）
                let mut lpc_pred_q26 = 0i64;
                for j in 0..order {
                    let st = self.s_lpc_q14_buf.get(j).copied().unwrap_or(0) as i64;
                    let aj = a_q12.get(j).copied().unwrap_or(0) as i64;
                    lpc_pred_q26 = lpc_pred_q26.saturating_add(st.saturating_mul(aj));
                }
                let out_q14 = (lpc_in_q14 as i64)
                    .saturating_add(lpc_pred_q26 >> 12)
                    .clamp(-536_870_912, 536_870_912) as i32;

                // LPC 遅延ライン更新
                let mut j = order.saturating_sub(1);
                while j > 0 {
                    let prev_st = self
                        .s_lpc_q14_buf
                        .get(j.saturating_sub(1))
                        .copied()
                        .unwrap_or(0);
                    if let Some(dst) = self.s_lpc_q14_buf.get_mut(j) {
                        *dst = prev_st;
                    }
                    j = j.saturating_sub(1);
                }
                if let Some(s0) = self.s_lpc_q14_buf.first_mut() {
                    *s0 = out_q14;
                }
                if let Some(dst) = synth_buf.get_mut(buf_idx) {
                    *dst = out_q14;
                }

                // 出力ゲイン適用（Q14 励振 × Q16 ゲイン → [-1.0, 1.0] 正規化）
                let scaled_q14_pcm = ((out_q14 as i64).saturating_mul(gain_q16 as i64)) >> 16;
                let sample = (scaled_q14_pcm as f32) * (1.0f32 / 536_870_912.0f32);
                if let Some(dst) = out_pcm.get_mut(frame_idx) {
                    *dst = if sample.is_finite() {
                        sample.clamp(-1.0f32, 1.0f32)
                    } else {
                        0.0f32
                    };
                }
            }
        }

        let frame_len = safe_subfr.saturating_mul(subfr_len);
        // 履歴シフト
        if frame_len >= SILK_LTC_MEM_LEN {
            let start = frame_len.saturating_sub(SILK_LTC_MEM_LEN);
            for i in 0..SILK_LTC_MEM_LEN {
                let v = synth_buf
                    .get(SILK_LTC_MEM_LEN.saturating_add(start).saturating_add(i))
                    .copied()
                    .unwrap_or(0);
                if let Some(dst) = self.out_history_q14.get_mut(i) {
                    *dst = v;
                }
                let e = frame
                    .exc_q14
                    .get(start.saturating_add(i))
                    .copied()
                    .unwrap_or(0);
                if let Some(dst) = self.exc_history_q14.get_mut(i) {
                    *dst = e;
                }
            }
        } else {
            let keep = SILK_LTC_MEM_LEN.saturating_sub(frame_len);
            for i in 0..keep {
                let v = self
                    .out_history_q14
                    .get(frame_len.saturating_add(i))
                    .copied()
                    .unwrap_or(0);
                if let Some(dst) = self.out_history_q14.get_mut(i) {
                    *dst = v;
                }
                let e = self
                    .exc_history_q14
                    .get(frame_len.saturating_add(i))
                    .copied()
                    .unwrap_or(0);
                if let Some(dst) = self.exc_history_q14.get_mut(i) {
                    *dst = e;
                }
            }
            for i in 0..frame_len {
                let v = synth_buf
                    .get(SILK_LTC_MEM_LEN.saturating_add(i))
                    .copied()
                    .unwrap_or(0);
                if let Some(dst) = self.out_history_q14.get_mut(keep.saturating_add(i)) {
                    *dst = v;
                }
                let e = frame.exc_q14.get(i).copied().unwrap_or(0);
                if let Some(dst) = self.exc_history_q14.get_mut(keep.saturating_add(i)) {
                    *dst = e;
                }
            }
        }

        self.prev_nlsf_q15 = frame.nlsf_q15;
        self.prev_signal_type = frame.signal_type;
        self.last_frame_gains_q16 = frame.gains_q16;
        self.last_lpc_q12 = a_q12_cur;
        self.last_ltp_coef_q14 = frame
            .ltp_coef_q14
            .get(safe_subfr.saturating_sub(1))
            .copied()
            .unwrap_or([0; 5]);
        self.loss_cnt = 0;
        self.rand_seed = frame.seed;
    }
}

/// SILK ステレオ MS→LR 適応予測状態です（RFC 6716 §4.2.8 / RFC 8251 §3）。
pub(crate) struct SilkStereoState {
    pub(crate) pred_prev_q13: [i16; 2],
    pub(crate) s_mid: [f32; SILK_STEREO_HISTORY_LEN],
    pub(crate) s_side: [f32; SILK_STEREO_HISTORY_LEN],
    pub(crate) mid_only_prev: bool,
}

impl SilkStereoState {
    pub(crate) const fn new() -> Self {
        Self {
            pred_prev_q13: [0; 2],
            s_mid: [0.0; SILK_STEREO_HISTORY_LEN],
            s_side: [0.0; SILK_STEREO_HISTORY_LEN],
            mid_only_prev: false,
        }
    }

    /// RFC 8251 §3: モノラル切替・シーク時にステレオ予測状態を完全クリアします。
    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }

    /// `RangeDecoder` からステレオ予測重み（Q13）と `mid_only` フラグを復号します。
    pub(crate) fn decode_pred_weights(
        &mut self,
        rc: &mut RangeDecoder<'_>,
        has_side_vad: bool,
    ) -> ([i16; 2], bool) {
        let joint = rc.decode_icdf(&SILK_STEREO_PRED_JOINT_ICDF, 8) as i32;
        let idx0_coarse = joint / 5;
        let idx1_coarse = joint % 5;
        let mut pred_q13 = [0i16; 2];

        for (i, coarse) in [idx0_coarse, idx1_coarse].into_iter().enumerate() {
            let ix = rc.decode_icdf(&SILK_UNIFORM3_ICDF, 8) as i32;
            let q_idx = (coarse.saturating_mul(3).saturating_add(ix)).clamp(0, 15) as usize;
            let fine = rc.decode_icdf(&SILK_UNIFORM4_ICDF, 8) as i32;
            let base = SILK_STEREO_PRED_QUANT_Q13.get(q_idx).copied().unwrap_or(0) as i32;
            let next = SILK_STEREO_PRED_QUANT_Q13
                .get(q_idx.saturating_add(1).min(15))
                .copied()
                .unwrap_or(base as i16) as i32;
            let val = base.saturating_add(((next.saturating_sub(base)).saturating_mul(fine)) >> 2);
            if let Some(dst) = pred_q13.get_mut(i) {
                *dst = val.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }
        }

        let mid_only = if !has_side_vad {
            rc.decode_icdf(&SILK_STEREO_ONLY_CODE_MID_ICDF, 8) == 1
        } else {
            false
        };
        self.mid_only_prev = mid_only;
        (pred_q13, mid_only)
    }

    /// 適応予測重み補間付きの Mid/Side → Left/Right 変換を実行します。
    pub(crate) fn ms_to_lr(
        &mut self,
        mid: &[f32],
        side: &[f32],
        pred_q13: [i16; 2],
        frame_len: usize,
        out_left: &mut [f32],
        out_right: &mut [f32],
    ) {
        let [p0_prev_i, p1_prev_i] = self.pred_prev_q13;
        let [p0_cur_i, p1_cur_i] = pred_q13;
        let p0_prev = p0_prev_i as f32 / 8_192.0f32;
        let p1_prev = p1_prev_i as f32 / 8_192.0f32;
        let p0_cur = p0_cur_i as f32 / 8_192.0f32;
        let p1_cur = p1_cur_i as f32 / 8_192.0f32;

        // 8 ms（最大 128 サンプル）または frame_len で滑らかに補間遷移
        let ramp_len = frame_len.min(128).max(1);
        let [mut m_prev2, mut m_prev1] = self.s_mid;
        let [s_prev2, s_prev1] = self.s_side;
        let _ = (s_prev2, s_prev1);

        for n in 0..frame_len {
            let m = mid.get(n).copied().unwrap_or(0.0f32);
            let s = side.get(n).copied().unwrap_or(0.0f32);
            let t = if n < ramp_len {
                (n as f32) / (ramp_len as f32)
            } else {
                1.0f32
            };
            let w0 = p0_prev + (p0_cur - p0_prev) * t;
            let w1 = p1_prev + (p1_cur - p1_prev) * t;
            let m_lpf = 0.25f32 * m_prev2 + 0.5f32 * m_prev1 + 0.25f32 * m;
            let pred_s = s + w0 * m_lpf + w1 * (m - m_prev1);
            let left = (m + pred_s).clamp(-1.0f32, 1.0f32);
            let right = (m - pred_s).clamp(-1.0f32, 1.0f32);
            if let Some(dl) = out_left.get_mut(n) {
                *dl = left;
            }
            if let Some(dr) = out_right.get_mut(n) {
                *dr = right;
            }
            m_prev2 = m_prev1;
            m_prev1 = m;
        }

        self.s_mid = [m_prev2, m_prev1];
        if frame_len >= 2 {
            self.s_side = [
                side.get(frame_len.saturating_sub(2))
                    .copied()
                    .unwrap_or(0.0),
                side.get(frame_len.saturating_sub(1))
                    .copied()
                    .unwrap_or(0.0),
            ];
        }
        self.pred_prev_q13 = pred_q13;
    }
}
