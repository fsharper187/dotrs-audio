//! RFC 6716 §4.2 SILK フレームエンコーダ統合（内部リサンプル・ステレオ・LBRR・状態同期）です。

use alloc::vec;
use alloc::vec::Vec;

use crate::opus::range_encoder::OpusRangeEncoder;
use crate::opus::silk_excitation::{SILK_MAX_FRAME_LEN, SILK_MAX_SUBFRAMES};
use crate::opus::silk_lpc_enc::{
    SilkNlsfEncoded, encode_silk_nlsf_q15, silk_a2nlsf_q15, silk_autocorr_levinson,
    silk_quantize_nlsf,
};
use crate::opus::silk_pitch_enc::{
    SilkPitchAnalysis, SilkStereoQuant, analyze_stereo_pred, compute_frame_rms,
    encode_silk_pitch_and_ltp, encode_stereo_pred_weights, estimate_pitch_and_vad,
};
use crate::opus::silk_pulses_enc::{
    analyze_closed_loop_pulses, build_local_decoded_frame, encode_silk_gains, encode_silk_pulses,
    estimate_subframe_rms,
};
use crate::opus::silk_resampler::SilkResampler;
use crate::opus::silk_synth::SilkChannelState;

/// LBRR（In-band FEC）用に保持する直前フレームの量子化パラメータです。
#[derive(Clone, Copy)]
struct SilkLbrrSnapshot {
    valid: bool,
    fs_khz: usize,
    nb_subfr: usize,
    stereo: bool,
    stereo_q: SilkStereoQuant,
    mid_vad: bool,
    side_vad: bool,
    mid_log_gain: i32,
    mid_gains_q16: [i32; SILK_MAX_SUBFRAMES],
    mid_nlsf: SilkNlsfEncoded,
    mid_pitch: SilkPitchAnalysis,
    mid_pulses: [i32; SILK_MAX_FRAME_LEN],
    side_log_gain: i32,
    side_gains_q16: [i32; SILK_MAX_SUBFRAMES],
    side_nlsf: SilkNlsfEncoded,
    side_pitch: SilkPitchAnalysis,
    side_pulses: [i32; SILK_MAX_FRAME_LEN],
}

impl SilkLbrrSnapshot {
    const fn empty() -> Self {
        Self {
            valid: false,
            fs_khz: 16,
            nb_subfr: 4,
            stereo: false,
            stereo_q: SilkStereoQuant {
                joint_idx: 12,
                ix0: 1,
                fine0: 0,
                ix1: 1,
                fine1: 0,
                pred_q13: [0, 0],
                mid_only: false,
            },
            mid_vad: false,
            side_vad: false,
            mid_log_gain: 0,
            mid_gains_q16: [65_536; SILK_MAX_SUBFRAMES],
            mid_nlsf: SilkNlsfEncoded::zeroed(),
            mid_pitch: SilkPitchAnalysis::inactive(),
            mid_pulses: [0; SILK_MAX_FRAME_LEN],
            side_log_gain: 0,
            side_gains_q16: [65_536; SILK_MAX_SUBFRAMES],
            side_nlsf: SilkNlsfEncoded::zeroed(),
            side_pitch: SilkPitchAnalysis::inactive(),
            side_pulses: [0; SILK_MAX_FRAME_LEN],
        }
    }
}

/// SILK 内部エンコーダ状態です（ローカル復号器 `SilkChannelState` と完全同期）。
pub(crate) struct SilkEncoderState {
    resamplers: [SilkResampler; 2],
    local_ch: [SilkChannelState; 2],
    prev_m_stereo: [f32; 2],
    prev_s_stereo: [f32; 2],
    pred_prev_q13: [i16; 2],
    pitch_hist: [[f32; SILK_MAX_FRAME_LEN]; 2],
    hybrid_delay_16k: [[f32; 40]; 2],
    lbrr_prev: SilkLbrrSnapshot,
    frame_counter: u32,
}

impl SilkEncoderState {
    pub(crate) const fn new() -> Self {
        Self {
            resamplers: [
                SilkResampler::new(48_000, 16_000),
                SilkResampler::new(48_000, 16_000),
            ],
            local_ch: [SilkChannelState::new(), SilkChannelState::new()],
            prev_m_stereo: [0.0f32; 2],
            prev_s_stereo: [0.0f32; 2],
            pred_prev_q13: [0; 2],
            pitch_hist: [[0.0f32; SILK_MAX_FRAME_LEN]; 2],
            hybrid_delay_16k: [[0.0f32; 40]; 2],
            lbrr_prev: SilkLbrrSnapshot::empty(),
            frame_counter: 0,
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }

    /// 入力信号（8/12/16/24/48 kHz）を SILK 内部レート（8/12/16 kHz）へ決定論リサンプルします。
    pub(crate) fn resample_input(
        &mut self,
        in_hz: u32,
        target_fs_khz: usize,
        left_in: &[f32],
        right_in: &[f32],
        out_len: usize,
        apply_hybrid_delay: bool,
    ) -> (Vec<f32>, Vec<f32>) {
        let out_hz = (target_fs_khz as u32).saturating_mul(1_000);
        let [ref mut r0, ref mut r1] = self.resamplers;
        r0.configure(in_hz, out_hz);
        r1.configure(in_hz, out_hz);
        let mut l_out = vec![0.0f32; out_len];
        let mut r_out = vec![0.0f32; out_len];
        let _ = r0.process(left_in, &mut l_out);
        if !right_in.is_empty() {
            let _ = r1.process(right_in, &mut r_out);
        }
        if apply_hybrid_delay && target_fs_khz == 16 && out_len >= 40 {
            let [ref mut dl, ref mut dr] = self.hybrid_delay_16k;
            apply_delay_40(&mut l_out, dl);
            if !right_in.is_empty() {
                apply_delay_40(&mut r_out, dr);
            }
        }
        (l_out, r_out)
    }

    /// 単一または複数（20ms×2/3）の SILK フレーム群を `OpusRangeEncoder` へ符号化します。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_packet_section(
        &mut self,
        enc: &mut OpusRangeEncoder,
        fs_khz: usize,
        n_frames: usize,
        nb_subfr: usize,
        stereo: bool,
        left_frames: &[f32],
        right_frames: &[f32],
        complexity: u8,
        budget_bits_total: u32,
        enable_inband_fec: bool,
        packet_loss_perc: u8,
    ) {
        let safe_nf = n_frames.clamp(1, 3);
        let safe_subfr = nb_subfr.min(SILK_MAX_SUBFRAMES);
        let frame_len = fs_khz.saturating_mul(safe_subfr).saturating_mul(5);
        let lpc_order = if fs_khz == 16 { 16usize } else { 10usize };
        let coded_ch = if stereo { 2usize } else { 1usize };

        let [ref mut ch0, ref mut ch1] = self.local_ch;
        ch0.configure_bandwidth(fs_khz);
        ch1.configure_bandwidth(fs_khz);

        // 先に全フレームの VAD を事前評価
        let mut vad_flags = [[false; 3]; 2];
        for f in 0..safe_nf {
            let s0 = f.saturating_mul(frame_len);
            let s1 = s0.saturating_add(frame_len);
            let ls = left_frames.get(s0..s1).unwrap_or(&[]);
            if stereo {
                let rs = right_frames.get(s0..s1).unwrap_or(&[]);
                let mut m_rms = 0.0f32;
                let mut d_rms = 0.0f32;
                let n = ls.len().min(rs.len()).max(1);
                for i in 0..ls.len().min(rs.len()) {
                    let l = ls.get(i).copied().unwrap_or(0.0f32);
                    let r = rs.get(i).copied().unwrap_or(0.0f32);
                    let m = 0.5f32 * (l + r);
                    let d = 0.5f32 * (l - r);
                    m_rms += m * m;
                    d_rms += d * d;
                }
                if let Some(row) = vad_flags.first_mut()
                    && let Some(slot) = row.get_mut(f)
                {
                    *slot = (m_rms / (n as f32)) > 4e-8f32;
                }
                if let Some(row) = vad_flags.get_mut(1)
                    && let Some(slot) = row.get_mut(f)
                {
                    *slot = (d_rms / (n as f32)) > 4e-8f32;
                }
            } else if let Some(row) = vad_flags.first_mut()
                && let Some(slot) = row.get_mut(f)
            {
                *slot = compute_frame_rms(ls) > 2e-4f32;
            }
        }

        // LBRR（In-band FEC）送出判定
        let use_lbrr = enable_inband_fec
            && packet_loss_perc > 0
            && self.lbrr_prev.valid
            && self.lbrr_prev.fs_khz == fs_khz
            && self.lbrr_prev.nb_subfr == safe_subfr
            && self.lbrr_prev.stereo == stereo
            && self.lbrr_prev.mid_vad
            && budget_bits_total >= 160;

        // 1. ヘッダフラグ（デコーダ decode_silk_header_flags と完全鏡像）
        for c in 0..coded_ch {
            for f in 0..safe_nf {
                let vad = vad_flags
                    .get(c)
                    .and_then(|r| r.get(f))
                    .copied()
                    .unwrap_or(false);
                enc.encode_bit_logp(u32::from(vad), 1);
            }
            let emit_lbrr = use_lbrr && (c == 0 || self.lbrr_prev.side_vad);
            enc.encode_bit_logp(u32::from(emit_lbrr), 1);
            if emit_lbrr && safe_nf > 1 {
                // フレーム 0 のみ LBRR 有効 (mask = 1 -> symbol = 0)
                let icdf: &[u8] = if safe_nf == 2 {
                    &[203, 150, 0]
                } else {
                    &[215, 195, 166, 125, 110, 82, 0]
                };
                enc.encode_icdf(0, icdf, 8);
            }
        }

        // 2. LBRR ペイロード（存在時は本フレーム群の直前）
        if use_lbrr {
            let snap = self.lbrr_prev;
            if stereo {
                encode_stereo_pred_weights(enc, &snap.stereo_q, snap.side_vad);
            }
            encode_lbrr_channel_payload(
                enc,
                fs_khz,
                safe_subfr,
                lpc_order,
                ch0.prev_log_gain,
                snap.mid_log_gain,
                &snap.mid_gains_q16,
                &snap.mid_nlsf,
                &snap.mid_pitch,
                &snap.mid_pulses,
            );
            if stereo && snap.side_vad && !snap.stereo_q.mid_only {
                encode_lbrr_channel_payload(
                    enc,
                    fs_khz,
                    safe_subfr,
                    lpc_order,
                    ch1.prev_log_gain,
                    snap.side_log_gain,
                    &snap.side_gains_q16,
                    &snap.side_nlsf,
                    &snap.side_pitch,
                    &snap.side_pulses,
                );
            }
        }

        // 予算から最大パルス振幅スケールと RateLevel 上限を算出
        let rem_bits = budget_bits_total.saturating_sub(enc.tell());
        let bits_per_ch_frame = (rem_bits / (safe_nf.saturating_mul(coded_ch) as u32)).max(24);
        let pulse_cap_scale = ((bits_per_ch_frame as f32) / 360.0f32).clamp(0.10f32, 1.5f32);
        let rate_cap = if bits_per_ch_frame < 80 {
            1usize
        } else if bits_per_ch_frame < 160 {
            3usize
        } else if bits_per_ch_frame < 280 {
            5usize
        } else {
            8usize
        };

        // 3. 各 20ms / 10ms フレーム本体の符号化＆ローカル合成同期
        let mut new_lbrr = SilkLbrrSnapshot::empty();
        for f in 0..safe_nf {
            let cond = f > 0;
            let s0 = f.saturating_mul(frame_len);
            let s1 = s0.saturating_add(frame_len);
            let ls = left_frames.get(s0..s1).unwrap_or(&[]);
            let rs = right_frames.get(s0..s1).unwrap_or(&[]);

            let mut mid_in = [0.0f32; SILK_MAX_FRAME_LEN];
            let mut side_in = [0.0f32; SILK_MAX_FRAME_LEN];
            let mut stereo_q = SilkStereoQuant {
                joint_idx: 12,
                ix0: 1,
                fine0: 0,
                ix1: 1,
                fine1: 0,
                pred_q13: [0, 0],
                mid_only: false,
            };
            let mid_vad = vad_flags
                .first()
                .and_then(|r| r.get(f))
                .copied()
                .unwrap_or(false);
            let side_vad = stereo
                && vad_flags
                    .get(1)
                    .and_then(|r| r.get(f))
                    .copied()
                    .unwrap_or(false);

            if stereo {
                let force_mid_only = bits_per_ch_frame < 72 && !side_vad;
                stereo_q =
                    analyze_stereo_pred(ls, rs, self.prev_m_stereo, side_vad, force_mid_only);
                encode_stereo_pred_weights(enc, &stereo_q, side_vad);
                let [p0_prev_i, p1_prev_i] = self.pred_prev_q13;
                let [p0_cur_i, p1_cur_i] = stereo_q.pred_q13;
                let p0_prev = p0_prev_i as f32 / 8_192.0f32;
                let p1_prev = p1_prev_i as f32 / 8_192.0f32;
                let p0_cur = p0_cur_i as f32 / 8_192.0f32;
                let p1_cur = p1_cur_i as f32 / 8_192.0f32;
                let ramp = frame_len.min(128).max(1);
                let [mut mp2, mut mp1] = self.prev_m_stereo;
                for n in 0..frame_len {
                    let l = ls.get(n).copied().unwrap_or(0.0f32);
                    let r = rs.get(n).copied().unwrap_or(0.0f32);
                    let m = 0.5f32 * (l + r);
                    let d = 0.5f32 * (l - r);
                    let t = if n < ramp {
                        (n as f32) / (ramp as f32)
                    } else {
                        1.0f32
                    };
                    let w0 = p0_prev + (p0_cur - p0_prev) * t;
                    let w1 = p1_prev + (p1_cur - p1_prev) * t;
                    let m_lpf = 0.25f32 * mp2 + 0.5f32 * mp1 + 0.25f32 * m;
                    let s = d - w0 * m_lpf - w1 * (m - mp1);
                    if let Some(dm) = mid_in.get_mut(n) {
                        *dm = m.clamp(-1.0f32, 1.0f32);
                    }
                    if let Some(ds) = side_in.get_mut(n) {
                        *ds = s.clamp(-1.0f32, 1.0f32);
                    }
                    mp2 = mp1;
                    mp1 = m;
                }
                self.prev_m_stereo = [mp2, mp1];
                if frame_len >= 2 {
                    self.prev_s_stereo = [
                        side_in
                            .get(frame_len.saturating_sub(2))
                            .copied()
                            .unwrap_or(0.0f32),
                        side_in
                            .get(frame_len.saturating_sub(1))
                            .copied()
                            .unwrap_or(0.0f32),
                    ];
                }
                self.pred_prev_q13 = stereo_q.pred_q13;
            } else {
                for n in 0..frame_len {
                    if let Some(dm) = mid_in.get_mut(n) {
                        *dm = ls.get(n).copied().unwrap_or(0.0f32).clamp(-1.0f32, 1.0f32);
                    }
                }
            }

            let mid_slice = mid_in.get(..frame_len).unwrap_or(&[]);
            let (m_lg, m_gains, m_nlsf, m_pitch, m_pulses) = encode_single_silk_channel(
                enc,
                ch0,
                self.pitch_hist.first_mut(),
                mid_slice,
                fs_khz,
                safe_subfr,
                lpc_order,
                cond,
                complexity,
                self.frame_counter & 3,
                pulse_cap_scale,
                rate_cap,
            );

            let mut s_lg = ch1.prev_log_gain;
            let mut s_gains = [65_536i32; SILK_MAX_SUBFRAMES];
            let mut s_nlsf = SilkNlsfEncoded::zeroed();
            let mut s_pitch = SilkPitchAnalysis::inactive();
            let mut s_pulses = [0i32; SILK_MAX_FRAME_LEN];
            if stereo && !stereo_q.mid_only {
                let side_slice = side_in.get(..frame_len).unwrap_or(&[]);
                let res_s = encode_single_silk_channel(
                    enc,
                    ch1,
                    self.pitch_hist.get_mut(1),
                    side_slice,
                    fs_khz,
                    safe_subfr,
                    lpc_order,
                    cond,
                    complexity,
                    (self.frame_counter.wrapping_add(1)) & 3,
                    pulse_cap_scale * 0.85f32,
                    rate_cap,
                );
                s_lg = res_s.0;
                s_gains = res_s.1;
                s_nlsf = res_s.2;
                s_pitch = res_s.3;
                s_pulses = res_s.4;
            }

            if f.saturating_add(1) == safe_nf {
                new_lbrr = SilkLbrrSnapshot {
                    valid: true,
                    fs_khz,
                    nb_subfr: safe_subfr,
                    stereo,
                    stereo_q,
                    mid_vad,
                    side_vad,
                    mid_log_gain: m_lg,
                    mid_gains_q16: m_gains,
                    mid_nlsf: m_nlsf,
                    mid_pitch: m_pitch,
                    mid_pulses: m_pulses,
                    side_log_gain: s_lg,
                    side_gains_q16: s_gains,
                    side_nlsf: s_nlsf,
                    side_pitch: s_pitch,
                    side_pulses: s_pulses,
                };
            }
            self.frame_counter = self.frame_counter.wrapping_add(1);
        }

        self.lbrr_prev = new_lbrr;
    }
}

fn apply_delay_40(buf: &mut [f32], delay: &mut [f32; 40]) {
    let n = buf.len();
    if n < 40 {
        return;
    }
    let mut new_tail = [0.0f32; 40];
    let tail_start = n.saturating_sub(40);
    for i in 0..40 {
        if let Some(d) = new_tail.get_mut(i) {
            *d = buf
                .get(tail_start.saturating_add(i))
                .copied()
                .unwrap_or(0.0f32);
        }
    }
    let mut i = n.saturating_sub(1);
    while i >= 40 {
        let prev = buf.get(i.saturating_sub(40)).copied().unwrap_or(0.0f32);
        if let Some(d) = buf.get_mut(i) {
            *d = prev;
        }
        i = i.saturating_sub(1);
    }
    for i in 0..40 {
        if let Some(d) = buf.get_mut(i) {
            *d = delay.get(i).copied().unwrap_or(0.0f32);
        }
    }
    *delay = new_tail;
}

fn update_pitch_hist(hist: &mut [f32; SILK_MAX_FRAME_LEN], frame: &[f32]) {
    let flen = frame.len();
    if flen >= SILK_MAX_FRAME_LEN {
        let start = flen.saturating_sub(SILK_MAX_FRAME_LEN);
        for i in 0..SILK_MAX_FRAME_LEN {
            if let Some(d) = hist.get_mut(i) {
                *d = frame
                    .get(start.saturating_add(i))
                    .copied()
                    .unwrap_or(0.0f32);
            }
        }
    } else {
        let keep = SILK_MAX_FRAME_LEN.saturating_sub(flen);
        for i in 0..keep {
            let v = hist.get(flen.saturating_add(i)).copied().unwrap_or(0.0f32);
            if let Some(d) = hist.get_mut(i) {
                *d = v;
            }
        }
        for i in 0..flen {
            let v = frame.get(i).copied().unwrap_or(0.0f32);
            if let Some(d) = hist.get_mut(keep.saturating_add(i)) {
                *d = v;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_single_silk_channel(
    enc: &mut OpusRangeEncoder,
    local_ch: &mut SilkChannelState,
    hist_opt: Option<&mut [f32; SILK_MAX_FRAME_LEN]>,
    input_pcm: &[f32],
    fs_khz: usize,
    nb_subfr: usize,
    lpc_order: usize,
    cond_coding: bool,
    complexity: u8,
    seed: u32,
    pulse_cap_scale: f32,
    rate_cap: usize,
) -> (
    i32,
    [i32; SILK_MAX_SUBFRAMES],
    SilkNlsfEncoded,
    SilkPitchAnalysis,
    [i32; SILK_MAX_FRAME_LEN],
) {
    let frame_len = fs_khz.saturating_mul(nb_subfr).saturating_mul(5);
    let hist_slice: &[f32] = match hist_opt.as_ref() {
        Some(h) => h.as_slice(),
        None => &[],
    };
    let mut pitch = estimate_pitch_and_vad(input_pcm, hist_slice, fs_khz, nb_subfr, complexity);
    if let Some(h) = hist_opt {
        update_pitch_hist(h, input_pcm);
    }

    // 1. フレームタイプ & 量子化オフセット
    let (type_offset_idx, quant_offset_type) = match pitch.signal_type {
        0 => (0usize, 0u8),
        1 => (1usize, 1u8),
        _ => (2usize, 0u8),
    };
    let type_icdf: &[u8] = if cond_coding {
        if local_ch.prev_log_gain > 0 {
            &[180, 128, 60, 0]
        } else {
            &[200, 150, 72, 0]
        }
    } else {
        &[192, 128, 64, 0]
    };
    enc.encode_icdf(type_offset_idx, type_icdf, 8);

    // 2. LPC -> NLSF 量子化
    let a_pred = silk_autocorr_levinson(input_pcm, lpc_order, 0.992f32);
    let target_nlsf = silk_a2nlsf_q15(&a_pred, lpc_order);
    let nlsf_enc = silk_quantize_nlsf(&target_nlsf, lpc_order, complexity);
    let interp_coef_q2 = 4u8;

    // 3. サブフレーム対数ゲイン
    let subfr_rms = estimate_subframe_rms(input_pcm, fs_khz, nb_subfr, &a_pred, lpc_order);
    let gains_q16 = encode_silk_gains(
        enc,
        &subfr_rms,
        pitch.signal_type,
        nb_subfr,
        cond_coding,
        &mut local_ch.prev_log_gain,
    );
    let chosen_log_gain = local_ch.prev_log_gain;

    // 4. NLSF 出力
    encode_silk_nlsf_q15(enc, lpc_order, &nlsf_enc, interp_coef_q2, nb_subfr);

    // 5. ピッチ・LTP 出力
    encode_silk_pitch_and_ltp(
        enc,
        fs_khz,
        nb_subfr,
        cond_coding,
        &mut local_ch.prev_pitch_lag,
        &mut pitch,
    );

    // 6. 閉ループ励振探索 & Shell パルス符号化
    let (raw_pulses, exc_q14) = analyze_closed_loop_pulses(
        local_ch,
        input_pcm,
        fs_khz,
        nb_subfr,
        lpc_order,
        &gains_q16,
        &nlsf_enc.nlsf_q15,
        interp_coef_q2,
        &pitch,
        quant_offset_type,
        seed & 3,
        pulse_cap_scale,
    );
    encode_silk_pulses(
        enc,
        pitch.signal_type,
        quant_offset_type,
        seed & 3,
        frame_len,
        &raw_pulses,
        rate_cap,
    );

    // 7. デコーダと同一のローカル合成状態更新
    let dec_frame = build_local_decoded_frame(
        pitch.signal_type,
        quant_offset_type,
        gains_q16,
        nlsf_enc.nlsf_q15,
        interp_coef_q2,
        &pitch,
        seed & 3,
        exc_q14,
    );
    let mut scratch_pcm = [0.0f32; SILK_MAX_FRAME_LEN];
    local_ch.synthesize_frame(&dec_frame, nb_subfr, &mut scratch_pcm);

    (chosen_log_gain, gains_q16, nlsf_enc, pitch, raw_pulses)
}

#[allow(clippy::too_many_arguments)]
fn encode_lbrr_channel_payload(
    enc: &mut OpusRangeEncoder,
    fs_khz: usize,
    nb_subfr: usize,
    lpc_order: usize,
    decoder_prev_log_gain: i32,
    snap_log_gain: i32,
    snap_gains_q16: &[i32; SILK_MAX_SUBFRAMES],
    snap_nlsf: &SilkNlsfEncoded,
    snap_pitch: &SilkPitchAnalysis,
    snap_pulses: &[i32; SILK_MAX_FRAME_LEN],
) {
    let frame_len = fs_khz.saturating_mul(nb_subfr).saturating_mul(5);
    let (type_offset_idx, quant_offset_type) = match snap_pitch.signal_type {
        0 => (0usize, 0u8),
        1 => (1usize, 1u8),
        _ => (2usize, 0u8),
    };
    enc.encode_icdf(type_offset_idx, &[192, 128, 64, 0], 8);

    // LBRR は独立復号されるため、デコーダ側 prev_log_gain を基準に安全範囲へ収める
    let mut tmp_lg = decoder_prev_log_gain;
    let first_idx = snap_log_gain.max(tmp_lg.saturating_sub(16)).clamp(0, 63);
    let _ = snap_gains_q16;
    let gain_icdf: &[u8] = if snap_pitch.signal_type == 2 {
        &[248, 224, 184, 128, 72, 34, 12, 0]
    } else {
        &[250, 232, 198, 145, 88, 42, 14, 0]
    };
    enc.encode_icdf((first_idx >> 3) as usize, gain_icdf, 8);
    enc.encode_icdf(
        (first_idx & 7) as usize,
        &[224, 192, 160, 128, 96, 64, 32, 0],
        8,
    );
    tmp_lg = first_idx;
    for _ in 1..nb_subfr.min(SILK_MAX_SUBFRAMES) {
        let delta_sym = 10usize; // delta = 0
        enc.encode_icdf(
            delta_sym,
            &crate::opus::silk_tables_icdf::SILK_DELTA_GAIN_ICDF,
            8,
        );
        let _ = tmp_lg;
    }

    encode_silk_nlsf_q15(enc, lpc_order, snap_nlsf, 4, nb_subfr);
    let mut dummy_pitch_lag = 0i32;
    let mut pitch_copy = *snap_pitch;
    encode_silk_pitch_and_ltp(
        enc,
        fs_khz,
        nb_subfr,
        false,
        &mut dummy_pitch_lag,
        &mut pitch_copy,
    );
    // LBRR は低レート冗長として rate_level_cap = 2 でコンパクトに符号化
    encode_silk_pulses(
        enc,
        snap_pitch.signal_type,
        quant_offset_type,
        0,
        frame_len,
        snap_pulses,
        2,
    );
}
