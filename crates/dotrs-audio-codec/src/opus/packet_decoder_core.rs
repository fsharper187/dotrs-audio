//! RFC 6716 Opus パケットデコーダ内部復号セクション（SILK / CELT / Hybrid / 5ms 冗長遷移）です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::CodecResult;
use crate::opus::celt_bands::decode_celt_bands_and_denormalize;
use crate::opus::celt_energy::{
    compute_celt_allocation, decode_tf_res, unquant_coarse_energy, unquant_energy_finalise,
    unquant_fine_energy,
};
use crate::opus::celt_tables::{CELT_NB_EBANDS, CELT_SPREAD_ICDF, CELT_TAPSET_ICDF};
use crate::opus::packet_decoder::{OpusPacketDecoder, write_interleaved};
use crate::opus::range_coder::RangeDecoder;
use crate::opus::silk_excitation::{
    SILK_MAX_FRAME_LEN, SilkDecodedFrame, decode_silk_frame_params,
};
use crate::opus::silk_plc::{decode_silk_header_flags, silk_plc_conceal_channel};
use crate::opus::types::{OpusMode, OpusPacketToc};
use crate::pcm::sanitize_f32;

/// Hybrid モードの CELT 開始バンド（8 kHz 以上を担当、RFC 6716 §4.5）。
const HYBRID_CELT_START_BAND: usize = 17;

impl OpusPacketDecoder {
    pub(crate) fn conceal_silk_span(
        &mut self,
        frame_samples: usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let [ref mut ch0, ref mut ch1] = self.silk_ch;
        let [ref mut r0, ref mut r1] = self.silk_resamplers;
        let fs_khz = ch0.fs_khz;
        let in_hz = (fs_khz as u32).saturating_mul(1_000);
        let out_hz = self.sample_rate.as_hz();
        r0.configure(in_hz, out_hz);
        r1.configure(in_hz, out_hz);

        let chunk_in = (fs_khz.saturating_mul(20)).min(SILK_MAX_FRAME_LEN);
        let chunk_out = (self.sample_rate.samples_per_2_5ms().saturating_mul(8)).max(1);
        let mut offset = 0usize;
        while offset < frame_samples {
            let take = chunk_out.min(frame_samples.saturating_sub(offset));
            let mut l_raw = [0.0f32; SILK_MAX_FRAME_LEN];
            let mut r_raw = [0.0f32; SILK_MAX_FRAME_LEN];
            silk_plc_conceal_channel(ch0, 4, &mut l_raw);
            if self.channels == 2 {
                silk_plc_conceal_channel(ch1, 4, &mut r_raw);
            }
            if let Some(dl) = out_l.get_mut(offset..offset.saturating_add(take)) {
                let _ = r0.process(l_raw.get(..chunk_in).unwrap_or(&[]), dl);
            }
            if self.channels == 2
                && let Some(dr) = out_r.get_mut(offset..offset.saturating_add(take))
            {
                let _ = r1.process(r_raw.get(..chunk_in).unwrap_or(&[]), dr);
            }
            offset = offset.saturating_add(take);
        }
    }

    pub(crate) fn decode_single_frame(
        &mut self,
        toc: OpusPacketToc,
        frame_data: &[u8],
        frame_samples: usize,
        out_interleaved: &mut [f32],
    ) -> CodecResult<()> {
        let out_ch = self.channels;
        // 0 バイトフレーム（DTX）は PLC/CNG 補間で安全処理
        if frame_data.is_empty() {
            return self
                .conceal_packet_f32(frame_samples, out_interleaved)
                .map(|_| ());
        }

        // RFC 8251 §3: Stereo -> Mono 遷移時はステレオ予測状態をリセット
        if self.prev_stereo && !toc.stereo {
            self.silk_stereo.reset();
        }
        // モード切替時の状態初期化・クロスフェード準備
        let mode_changed = self.prev_mode != toc.mode;
        if mode_changed && toc.mode == OpusMode::CeltOnly {
            self.reset_celt_state();
        }

        let mut left = vec![0.0f32; frame_samples];
        let mut right = vec![0.0f32; frame_samples];
        let mut rc = RangeDecoder::new(frame_data);

        match toc.mode {
            OpusMode::SilkOnly => {
                self.decode_silk_section(&mut rc, toc, frame_samples, &mut left, &mut right);
                // RFC 6716 §4.5.1: 17 bit 以上残っていれば 5ms CELT 冗長フレーム有無を確認
                let total_bits = (frame_data.len() as i32).saturating_mul(8);
                if total_bits.saturating_sub(rc.tell()) >= 17 {
                    let redundancy = rc.decode_bit_logp(1) == 1;
                    if redundancy {
                        let celt_to_silk = rc.decode_bit_logp(1) == 1;
                        let red_bytes =
                            (rc.decode_uint(256).unwrap_or(0) as usize).saturating_add(2);
                        if red_bytes <= frame_data.len() {
                            let start = frame_data.len().saturating_sub(red_bytes);
                            if let Some(red_slice) = frame_data.get(start..) {
                                self.apply_redundancy_crossfade(
                                    red_slice,
                                    celt_to_silk,
                                    toc.stereo,
                                    &mut left,
                                    &mut right,
                                );
                            }
                        }
                    }
                }
            }
            OpusMode::CeltOnly => {
                let lm = toc.frame_duration.celt_lm().unwrap_or(3);
                self.decode_celt_section(
                    &mut rc,
                    0,
                    toc.bandwidth.celt_end_band(),
                    lm,
                    toc.stereo,
                    frame_data.len() as i32,
                    true,
                    &mut left,
                    &mut right,
                );
            }
            OpusMode::Hybrid => {
                // RFC 6716 §4.5: 同一 RangeDecoder 状態をリセットせず SILK WB → CELT(17..end) へ引き継ぐ
                let mut silk_l = vec![0.0f32; frame_samples];
                let mut silk_r = vec![0.0f32; frame_samples];
                self.decode_silk_section(&mut rc, toc, frame_samples, &mut silk_l, &mut silk_r);

                let total_bits = (frame_data.len() as i32).saturating_mul(8);
                let mut redundancy_bytes = 0usize;
                let mut celt_to_silk = false;
                if total_bits.saturating_sub(rc.tell()) >= 17 {
                    let redundancy = rc.decode_bit_logp(1) == 1;
                    if redundancy {
                        celt_to_silk = rc.decode_bit_logp(1) == 1;
                        redundancy_bytes =
                            (rc.decode_uint(256).unwrap_or(0) as usize).saturating_add(2);
                        if redundancy_bytes < frame_data.len() {
                            rc.shrink_storage(frame_data.len().saturating_sub(redundancy_bytes));
                        } else {
                            redundancy_bytes = 0;
                        }
                    }
                }

                let lm = toc.frame_duration.celt_lm().unwrap_or(3);
                let effective_len = rc.storage() as i32;
                let mut celt_l = vec![0.0f32; frame_samples];
                let mut celt_r = vec![0.0f32; frame_samples];
                self.decode_celt_section(
                    &mut rc,
                    HYBRID_CELT_START_BAND,
                    toc.bandwidth.celt_end_band(),
                    lm,
                    toc.stereo,
                    effective_len,
                    false,
                    &mut celt_l,
                    &mut celt_r,
                );

                // SILK (0..8 kHz) + CELT (8..20 kHz) 合成
                for i in 0..frame_samples {
                    if let Some(d) = left.get_mut(i) {
                        *d = sanitize_f32(
                            silk_l.get(i).copied().unwrap_or(0.0f32)
                                + celt_l.get(i).copied().unwrap_or(0.0f32),
                        );
                    }
                    if let Some(d) = right.get_mut(i) {
                        *d = sanitize_f32(
                            silk_r.get(i).copied().unwrap_or(0.0f32)
                                + celt_r.get(i).copied().unwrap_or(0.0f32),
                        );
                    }
                }

                if redundancy_bytes >= 2 {
                    let start = frame_data.len().saturating_sub(redundancy_bytes);
                    if let Some(red_slice) = frame_data.get(start..) {
                        self.apply_redundancy_crossfade(
                            red_slice,
                            celt_to_silk,
                            toc.stereo,
                            &mut left,
                            &mut right,
                        );
                    }
                }
            }
        }

        // モード切替時の短区間フェード（クリックノイズ軽減）
        if mode_changed {
            let fade = frame_samples.min(self.sample_rate.samples_per_2_5ms());
            for i in 0..fade {
                let g = (i as f32) / (fade.max(1) as f32);
                if let Some(d) = left.get_mut(i) {
                    *d *= g;
                }
                if let Some(d) = right.get_mut(i) {
                    *d *= g;
                }
            }
        }

        write_interleaved(out_interleaved, &left, &right, frame_samples, out_ch);
        self.prev_mode = toc.mode;
        self.prev_bandwidth = toc.bandwidth;
        self.prev_stereo = toc.stereo;
        self.prev_frame_samples = frame_samples;
        Ok(())
    }

    fn apply_redundancy_crossfade(
        &mut self,
        red_bytes: &[u8],
        celt_to_silk: bool,
        stereo: bool,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let samples_5ms = self.sample_rate.samples_per_2_5ms().saturating_mul(2);
        let len = left.len().min(samples_5ms);
        if len == 0 {
            return;
        }
        let mut red_l = vec![0.0f32; samples_5ms];
        let mut red_r = vec![0.0f32; samples_5ms];
        let mut red_rc = RangeDecoder::new(red_bytes);
        self.decode_celt_section(
            &mut red_rc,
            0,
            self.prev_bandwidth.celt_end_band().max(17),
            1, // LM = 1 (5 ms)
            stereo,
            red_bytes.len() as i32,
            true,
            &mut red_l,
            &mut red_r,
        );
        let offset = if celt_to_silk {
            0usize
        } else {
            left.len().saturating_sub(len)
        };
        for i in 0..len {
            let t = (i as f32) / (len.max(1) as f32);
            let w_red = if celt_to_silk { 1.0f32 - t } else { t };
            let w_main = 1.0f32 - w_red;
            let idx = offset.saturating_add(i);
            if let Some(dl) = left.get_mut(idx) {
                *dl = sanitize_f32(*dl * w_main + red_l.get(i).copied().unwrap_or(0.0f32) * w_red);
            }
            if let Some(dr) = right.get_mut(idx) {
                *dr = sanitize_f32(*dr * w_main + red_r.get(i).copied().unwrap_or(0.0f32) * w_red);
            }
        }
    }

    fn decode_silk_section(
        &mut self,
        rc: &mut RangeDecoder<'_>,
        toc: OpusPacketToc,
        frame_samples: usize,
        out_left: &mut [f32],
        out_right: &mut [f32],
    ) {
        let Some((n_frames, nb_subfr)) = toc.frame_duration.silk_frames_and_subframes() else {
            return;
        };
        let fs_khz = toc.bandwidth.silk_internal_khz();
        let lpc_order = if fs_khz == 16 { 16 } else { 10 };
        let coded_ch = toc.channels();
        let in_frame_len = fs_khz.saturating_mul(nb_subfr).saturating_mul(5);
        let in_hz = (fs_khz as u32).saturating_mul(1_000);
        let out_hz = self.sample_rate.as_hz();

        let [ref mut ch0, ref mut ch1] = self.silk_ch;
        let [ref mut r0, ref mut r1] = self.silk_resamplers;
        ch0.configure_bandwidth(fs_khz);
        ch1.configure_bandwidth(fs_khz);
        r0.configure(in_hz, out_hz);
        r1.configure(in_hz, out_hz);

        let flags = decode_silk_header_flags(rc, coded_ch, n_frames);
        let out_per_silk_frame = (frame_samples / n_frames.max(1)).max(1);

        let mut mid_frame = SilkDecodedFrame::zeroed();
        let mut side_frame = SilkDecodedFrame::zeroed();
        let [lbrr_m_flags, lbrr_s_flags] = flags.lbrr_flags;
        let [_, vad_s_flags] = flags.vad_flags;

        // LBRR データが存在する場合は通常復号前に読み飛ばす
        if flags.has_any_lbrr {
            for f in 0..n_frames.min(3) {
                let lm = lbrr_m_flags.get(f).copied().unwrap_or(false);
                let ls = coded_ch == 2 && lbrr_s_flags.get(f).copied().unwrap_or(false);
                let mut dummy_pred_mid_only = false;
                if coded_ch == 2 && (lm || ls) {
                    let (_, mo) = self.silk_stereo.decode_pred_weights(rc, ls);
                    dummy_pred_mid_only = mo;
                }
                if lm {
                    let mut lg = ch0.prev_log_gain;
                    let mut pl = ch0.prev_pitch_lag;
                    let pn = ch0.prev_nlsf_q15;
                    decode_silk_frame_params(
                        rc,
                        fs_khz,
                        nb_subfr,
                        lpc_order,
                        false,
                        &mut lg,
                        &mut pl,
                        &pn,
                        &mut mid_frame,
                    );
                }
                if ls && !dummy_pred_mid_only {
                    let mut lg = ch1.prev_log_gain;
                    let mut pl = ch1.prev_pitch_lag;
                    let pn = ch1.prev_nlsf_q15;
                    decode_silk_frame_params(
                        rc,
                        fs_khz,
                        nb_subfr,
                        lpc_order,
                        false,
                        &mut lg,
                        &mut pl,
                        &pn,
                        &mut side_frame,
                    );
                }
            }
        }

        // 本フレーム復号＋合成＋リサンプル
        for f in 0..n_frames.min(3) {
            let cond = f > 0;
            let mut pred_q13 = [0i16; 2];
            let mut mid_only = false;
            if coded_ch == 2 {
                let side_vad = vad_s_flags.get(f).copied().unwrap_or(false);
                let (pq, mo) = self.silk_stereo.decode_pred_weights(rc, side_vad);
                pred_q13 = pq;
                mid_only = mo;
            }

            {
                let mut lg = ch0.prev_log_gain;
                let mut pl = ch0.prev_pitch_lag;
                let pn = ch0.prev_nlsf_q15;
                decode_silk_frame_params(
                    rc,
                    fs_khz,
                    nb_subfr,
                    lpc_order,
                    cond,
                    &mut lg,
                    &mut pl,
                    &pn,
                    &mut mid_frame,
                );
                ch0.prev_log_gain = lg;
                ch0.prev_pitch_lag = pl;
            }
            let mut mid_pcm = [0.0f32; SILK_MAX_FRAME_LEN];
            ch0.synthesize_frame(&mid_frame, nb_subfr, &mut mid_pcm);

            let mut lr_l = [0.0f32; SILK_MAX_FRAME_LEN];
            let mut lr_r = [0.0f32; SILK_MAX_FRAME_LEN];
            if coded_ch == 2 {
                let mut side_pcm = [0.0f32; SILK_MAX_FRAME_LEN];
                if !mid_only {
                    let mut lg = ch1.prev_log_gain;
                    let mut pl = ch1.prev_pitch_lag;
                    let pn = ch1.prev_nlsf_q15;
                    decode_silk_frame_params(
                        rc,
                        fs_khz,
                        nb_subfr,
                        lpc_order,
                        cond,
                        &mut lg,
                        &mut pl,
                        &pn,
                        &mut side_frame,
                    );
                    ch1.prev_log_gain = lg;
                    ch1.prev_pitch_lag = pl;
                    ch1.synthesize_frame(&side_frame, nb_subfr, &mut side_pcm);
                }
                self.silk_stereo.ms_to_lr(
                    mid_pcm.get(..in_frame_len).unwrap_or(&[]),
                    side_pcm.get(..in_frame_len).unwrap_or(&[]),
                    pred_q13,
                    in_frame_len,
                    &mut lr_l,
                    &mut lr_r,
                );
            } else {
                lr_l = mid_pcm;
                lr_r = mid_pcm;
            }

            let dst_start = f.saturating_mul(out_per_silk_frame);
            let dst_end = if f.saturating_add(1) == n_frames {
                frame_samples
            } else {
                dst_start
                    .saturating_add(out_per_silk_frame)
                    .min(frame_samples)
            };
            if let Some(dl) = out_left.get_mut(dst_start..dst_end) {
                let _ = r0.process(lr_l.get(..in_frame_len).unwrap_or(&[]), dl);
            }
            if self.channels == 2
                && let Some(dr) = out_right.get_mut(dst_start..dst_end)
            {
                let _ = r1.process(lr_r.get(..in_frame_len).unwrap_or(&[]), dr);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn decode_celt_section(
        &mut self,
        rc: &mut RangeDecoder<'_>,
        start_band: usize,
        end_band: usize,
        lm: usize,
        stereo: bool,
        storage_bytes: i32,
        apply_deemph: bool,
        out_left: &mut [f32],
        out_right: &mut [f32],
    ) {
        let coded_ch = if stereo { 2usize } else { 1usize };
        let budget_bits = storage_bytes.saturating_mul(8);
        let safe_lm = lm.min(3);
        let n_48k = 120usize << safe_lm;
        let down_d = self.sample_rate.celt_downsample_factor();
        let n_out = (n_48k / down_d).min(out_left.len());
        let overlap = self.sample_rate.samples_per_2_5ms();

        // RFC 6716 Table 56: CELT シンボル復号順序
        let silence = if start_band == 0 && budget_bits.saturating_sub(rc.tell()) >= 15 {
            rc.decode_bit_logp(15) == 1
        } else {
            false
        };
        if silence {
            out_left.fill(0.0f32);
            out_right.fill(0.0f32);
            self.celt_old_ebands = [[-28.0f32; CELT_NB_EBANDS]; 2];
            return;
        }

        // ポストフィルタパラメータ
        let mut pf_period = 15usize;
        let mut pf_gain = 0.0f32;
        let mut pf_tapset = 0usize;
        if start_band == 0 && budget_bits.saturating_sub(rc.tell()) >= 16 {
            let pf_on = rc.decode_bit_logp(1) == 1;
            if pf_on {
                let octave = rc.decode_uint(6).unwrap_or(0) as usize;
                let low = rc.decode_raw_bits((4 + octave as u32).min(10)) as usize;
                pf_period =
                    (((16usize << octave).saturating_add(low)).saturating_sub(1)).clamp(15, 1_022);
                let qg = rc.decode_raw_bits(3) as usize;
                pf_gain = 0.093_75f32 * ((qg.saturating_add(1)) as f32);
                if budget_bits.saturating_sub(rc.tell()) >= 2 {
                    pf_tapset = rc.decode_icdf(&CELT_TAPSET_ICDF, 2).min(2);
                }
            }
        }

        // トランジェントフラグ
        let is_transient = if safe_lm > 0 && budget_bits.saturating_sub(rc.tell()) >= 3 {
            rc.decode_bit_logp(3) == 1
        } else {
            false
        };
        let short_blocks = if is_transient {
            1usize << safe_lm
        } else {
            1usize
        };

        // Intra エネルギーフラグ
        let intra = if budget_bits.saturating_sub(rc.tell()) >= 3 {
            rc.decode_bit_logp(3) == 1
        } else {
            false
        };

        // Coarse Energy 復号
        unquant_coarse_energy(
            rc,
            start_band,
            end_band,
            safe_lm,
            intra,
            coded_ch,
            budget_bits,
            &mut self.celt_old_ebands,
        );

        // TF 解像度 & Spread
        let tf_res = decode_tf_res(rc, start_band, end_band, safe_lm, is_transient, budget_bits);
        let spread = if budget_bits.saturating_sub(rc.tell()) >= 4 {
            rc.decode_icdf(&CELT_SPREAD_ICDF, 5).min(3)
        } else {
            2
        };

        // 動的ビット配分 & Fine Energy 復号
        let alloc =
            compute_celt_allocation(rc, start_band, end_band, safe_lm, coded_ch, budget_bits);
        unquant_fine_energy(
            rc,
            start_band,
            end_band,
            coded_ch,
            &alloc.fine_quant,
            &mut self.celt_old_ebands,
        );

        // PVQ / ステレオ / Folding / Anti-collapse / エネルギー非正規化
        let mut freq_bufs: [Vec<f32>; 2] = [vec![0.0f32; n_48k], vec![0.0f32; n_48k]];
        decode_celt_bands_and_denormalize(
            rc,
            start_band,
            end_band,
            safe_lm,
            coded_ch,
            is_transient,
            spread,
            &tf_res,
            &alloc,
            &self.celt_old_ebands,
            n_48k,
            &mut self.celt_rng_seed,
            &mut freq_bufs,
        );

        // 余剰ビットのエネルギー最終補正
        unquant_energy_finalise(
            rc,
            start_band,
            end_band,
            coded_ch,
            budget_bits,
            &alloc.fine_quant,
            &alloc.fine_priority,
            &mut self.celt_old_ebands,
        );

        // 出力レートが 48 kHz 未満の場合は高域ビンを切り詰め、IMDCT スケールを補正
        let gain_norm = MathF::sqrt((down_d as f32).max(1.0f32));
        if down_d > 1 {
            for c in 0..coded_ch {
                if let Some(ch_f) = freq_bufs.get_mut(c) {
                    for v in ch_f.iter_mut().take(n_out) {
                        *v /= gain_norm;
                    }
                }
            }
        }

        // IMDCT + OLA + Comb Postfilter + De-emphasis
        let [ref f0, ref f1] = freq_bufs;
        let [ref mut c0, ref mut c1] = self.celt_ch;
        c0.synthesize_frame(
            f0,
            n_out,
            short_blocks,
            overlap,
            &self.celt_window,
            pf_period / down_d.max(1),
            pf_gain,
            pf_tapset,
            apply_deemph,
            out_left,
        );
        if self.channels == 2 {
            if coded_ch == 2 {
                c1.synthesize_frame(
                    f1,
                    n_out,
                    short_blocks,
                    overlap,
                    &self.celt_window,
                    pf_period / down_d.max(1),
                    pf_gain,
                    pf_tapset,
                    apply_deemph,
                    out_right,
                );
            } else {
                let copy_n = n_out.min(out_right.len());
                if let (Some(src), Some(dst)) =
                    (out_left.get(..copy_n), out_right.get_mut(..copy_n))
                {
                    dst.copy_from_slice(src);
                }
            }
        }
    }
}
