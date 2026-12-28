//! ALAC パケットエンコーダ（1〜8ch 標準編成・適応 LMS 選択・escape 自動退避）です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Math;

use crate::alac::ag::ag_compress;
use crate::alac::bitstream::AlacBitWriter;
use crate::alac::cookie::validate_alac_config;
use crate::alac::dp::{pc_block, sign_extend};
use crate::alac::matrix::{choose_stereo_mix, mix_stereo_pair, split_shifted_lsb};
use crate::alac::types::{AlacChannelOrder, AlacConfig, AlacEncodeOptions, standard_slot_to_pcm};
use crate::error::{CodecError, CodecErrorKind, CodecResult};

const ID_SCE: u32 = 0;
const ID_CPE: u32 = 1;
const ID_LFE: u32 = 3;
const ID_END: u32 = 7;
const DEFAULT_DEN_SHIFT: u32 = 9;
const DEFAULT_PB_FACTOR: u32 = 4;

fn element_layout(channels: u8) -> &'static [u32] {
    match channels {
        1 => &[ID_SCE],
        2 => &[ID_CPE],
        3 => &[ID_SCE, ID_CPE],
        4 => &[ID_SCE, ID_CPE, ID_SCE],
        5 => &[ID_SCE, ID_CPE, ID_CPE],
        6 => &[ID_SCE, ID_CPE, ID_CPE, ID_LFE],
        7 => &[ID_SCE, ID_CPE, ID_CPE, ID_SCE, ID_LFE],
        8 => &[ID_SCE, ID_CPE, ID_CPE, ID_CPE, ID_LFE],
        _ => &[],
    }
}

fn default_bytes_shifted(bit_depth: u8) -> u8 {
    match bit_depth {
        24 => 1,
        32 => 2,
        _ => 0,
    }
}

fn is_all_equal(samples: &[i32]) -> bool {
    let Some(&first) = samples.first() else {
        return true;
    };
    samples.iter().all(|&s| s == first)
}

/// 純粋 IEEE 754 `f64` 四則演算による 4 次 Levinson-Durbin 初期 FIR 係数を算出します。
fn estimate_initial_coefs_4(samples: &[i32]) -> [i16; 4] {
    const ORDER: usize = 4;
    let n = samples.len().min(512);
    if n <= ORDER.saturating_add(2) {
        return [0i16; ORDER];
    }
    let mut r = [0.0f64; ORDER + 1];
    for lag in 0..=ORDER {
        let mut acc = 0.0f64;
        let lim = n.saturating_sub(lag);
        for i in 0..lim {
            let a = samples.get(i).copied().unwrap_or(0) as f64;
            let b = samples.get(i.saturating_add(lag)).copied().unwrap_or(0) as f64;
            acc += a * b;
        }
        if let Some(slot) = r.get_mut(lag) {
            *slot = acc;
        }
    }
    let r0 = r.first().copied().unwrap_or(0.0);
    if !r0.is_finite() || r0 <= 1.0e-6 {
        return [0i16; ORDER];
    }

    let mut a_prev = [0.0f64; ORDER];
    let mut err = r0;
    for m in 1..=ORDER {
        let mut num = r.get(m).copied().unwrap_or(0.0);
        for j in 0..m.saturating_sub(1) {
            let aj = a_prev.get(j).copied().unwrap_or(0.0);
            let rv = r
                .get(m.saturating_sub(1).saturating_sub(j))
                .copied()
                .unwrap_or(0.0);
            num -= aj * rv;
        }
        let kappa = num / err;
        if !kappa.is_finite() || kappa <= -0.999 || kappa >= 0.999 {
            break;
        }
        let mut a_cur = [0.0f64; ORDER];
        for j in 0..m.saturating_sub(1) {
            let aj = a_prev.get(j).copied().unwrap_or(0.0);
            let ar = a_prev
                .get(m.saturating_sub(2).saturating_sub(j))
                .copied()
                .unwrap_or(0.0);
            if let Some(slot) = a_cur.get_mut(j) {
                *slot = aj - kappa * ar;
            }
        }
        if let Some(slot) = a_cur.get_mut(m.saturating_sub(1)) {
            *slot = kappa;
        }
        err *= 1.0 - kappa * kappa;
        if !err.is_finite() || err <= 0.0 {
            break;
        }
        a_prev = a_cur;
    }

    let scale = (1u32 << DEFAULT_DEN_SHIFT) as f64;
    let mut out = [0i16; ORDER];
    for (i, dst) in out.iter_mut().enumerate() {
        let c = a_prev.get(i).copied().unwrap_or(0.0);
        let q = Math::round(c * scale).clamp(-32_768.0, 32_767.0);
        *dst = q as i16;
    }
    out
}

fn estimate_residual_cost(res: &[i32]) -> u128 {
    let mut total = 0u128;
    for &r in res {
        let mag = i64::from(r).unsigned_abs();
        let bits = 64u32.saturating_sub(mag.leading_zeros());
        total = total.saturating_add(u128::from(bits).saturating_add(1));
    }
    total
}

struct ChosenPredictor {
    num_coefs: usize,
    den_shift: u32,
    coefs: [i16; 4],
}

fn select_best_channel_predictor(
    samples: &[i32],
    chan_bits: u32,
    fast_mode: bool,
    scratch: &mut [i32],
    best_res: &mut [i32],
) -> CodecResult<ChosenPredictor> {
    let n = samples.len();
    // 1. 無音／定数／極短フレームは num_coefs = 0（残差そのまま）
    if n <= 8 || is_all_equal(samples) {
        let ok_zero = samples.iter().all(|&s| s == 0);
        if ok_zero {
            pc_block(samples, best_res, &[], 0, 0, chan_bits)?;
            return Ok(ChosenPredictor {
                num_coefs: 0,
                den_shift: 0,
                coefs: [0; 4],
            });
        }
        pc_block(samples, best_res, &[], 31, 0, chan_bits)?;
        return Ok(ChosenPredictor {
            num_coefs: 31,
            den_shift: 0,
            coefs: [0; 4],
        });
    }

    // 候補 A: 4 次適応 LMS（固定既定係数 [1024, -512, 0, 0] または Levinson-Durbin 初期係数）
    let mut best_pred = ChosenPredictor {
        num_coefs: 4,
        den_shift: DEFAULT_DEN_SHIFT,
        coefs: estimate_initial_coefs_4(samples),
    };
    pc_block(
        samples,
        best_res,
        &best_pred.coefs,
        best_pred.num_coefs,
        best_pred.den_shift,
        chan_bits,
    )?;
    let mut best_cost = estimate_residual_cost(best_res.get(..n).unwrap_or(&[]));

    if fast_mode {
        return Ok(best_pred);
    }

    // 候補 B: 1 次差分（num_coefs = 31）
    pc_block(samples, scratch, &[], 31, 0, chan_bits)?;
    let cost_diff = estimate_residual_cost(scratch.get(..n).unwrap_or(&[]));
    if cost_diff < best_cost {
        best_cost = cost_diff;
        best_pred = ChosenPredictor {
            num_coefs: 31,
            den_shift: 0,
            coefs: [0; 4],
        };
        if let (Some(src), Some(dst)) = (scratch.get(..n), best_res.get_mut(..n)) {
            dst.copy_from_slice(src);
        }
    }

    // 候補 C: 無予測（num_coefs = 0）
    pc_block(samples, scratch, &[], 0, 0, chan_bits)?;
    let cost_raw = estimate_residual_cost(scratch.get(..n).unwrap_or(&[]));
    if cost_raw < best_cost {
        best_pred = ChosenPredictor {
            num_coefs: 0,
            den_shift: 0,
            coefs: [0; 4],
        };
        if let (Some(src), Some(dst)) = (scratch.get(..n), best_res.get_mut(..n)) {
            dst.copy_from_slice(src);
        }
    }

    Ok(best_pred)
}

fn write_predictor_header(bw: &mut AlacBitWriter, pred: &ChosenPredictor) {
    bw.write_bits(0, 4); // prediction_type = 0
    bw.write_bits(pred.den_shift, 4);
    bw.write_bits(DEFAULT_PB_FACTOR, 3);
    bw.write_bits(pred.num_coefs as u32, 5);
    for k in 0..pred.num_coefs {
        let c = pred.coefs.get(k).copied().unwrap_or(0);
        bw.write_signed_bits(i32::from(c), 16);
    }
}

fn write_element_header(
    bw: &mut AlacBitWriter,
    tag: u32,
    instance_tag: u32,
    has_size: bool,
    bytes_shifted: u8,
    escape_flag: bool,
    num_samples: usize,
) {
    bw.write_bits(tag, 3);
    bw.write_bits(instance_tag, 4);
    bw.write_bits(0, 12); // unused_header = 0
    bw.write_bit(u32::from(has_size));
    bw.write_bits(u32::from(bytes_shifted), 2);
    bw.write_bit(u32::from(escape_flag));
    if has_size {
        bw.write_bits(num_samples as u32, 32);
    }
}

/// ALAC 1 パケットエンコーダ（16 / 20 / 24 / 32-bit・1〜8ch 完全可逆）です。
pub struct AlacPacketEncoder {
    config: AlacConfig,
    fast_mode: bool,
    channel_order: AlacChannelOrder,
    slot_bufs: Vec<Vec<i32>>,
    u_buf: Vec<i32>,
    v_buf: Vec<i32>,
    u_lo: Vec<u16>,
    v_lo: Vec<u16>,
    res_u: Vec<i32>,
    res_v: Vec<i32>,
    scratch: Vec<i32>,
}

impl AlacPacketEncoder {
    /// 設定とエンコードオプションを検証して ALAC パケットエンコーダを構築します。
    pub fn create(config: AlacConfig, options: &AlacEncodeOptions) -> CodecResult<Self> {
        validate_alac_config(&config, &options.quota())?;
        let fl = config.frame_length as usize;
        let ch = config.num_channels as usize;
        Ok(Self {
            config,
            fast_mode: options.fast_mode(),
            channel_order: options.channel_order(),
            slot_bufs: vec![vec![0i32; fl]; ch],
            u_buf: vec![0i32; fl],
            v_buf: vec![0i32; fl],
            u_lo: vec![0u16; fl],
            v_lo: vec![0u16; fl],
            res_u: vec![0i32; fl],
            res_v: vec![0i32; fl],
            scratch: vec![0i32; fl],
        })
    }

    /// 現在の `AlacConfig` を返します。
    pub const fn config(&self) -> &AlacConfig {
        &self.config
    }

    /// 右詰め符号付き `i32` インターリーブ PCM（`1..=frame_length` フレーム）を 1 パケットへ符号化します。
    pub fn encode_packet_i32(
        &mut self,
        interleaved: &[i32],
        out_packet: &mut Vec<u8>,
    ) -> CodecResult<()> {
        let total_ch = self.config.num_channels as usize;
        if total_ch == 0 || interleaved.len() % total_ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let num_samples = interleaved.len() / total_ch;
        let max_fl = self.config.frame_length as usize;
        if num_samples == 0 || num_samples > max_fl {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "ALAC パケットの入力フレーム数が 1..=frame_length の範囲外です",
            ));
        }

        let bit_depth = u32::from(self.config.bit_depth);
        let map = standard_slot_to_pcm(self.config.num_channels);
        let use_wave_map = self.channel_order == AlacChannelOrder::WaveOrder;
        for slot in 0..total_ch {
            let pcm_ch = if use_wave_map {
                map.get(slot).copied().unwrap_or(slot)
            } else {
                slot
            };
            let dst = self
                .slot_bufs
                .get_mut(slot)
                .and_then(|v| v.get_mut(..num_samples))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            for (f, d) in dst.iter_mut().enumerate() {
                let raw = interleaved
                    .get(f.saturating_mul(total_ch).saturating_add(pcm_ch))
                    .copied()
                    .unwrap_or(0);
                *d = sign_extend(raw, bit_depth);
            }
        }

        let has_size = num_samples != max_fl;
        let layout = element_layout(self.config.num_channels);
        let mut bw = AlacBitWriter::with_capacity(self.config.max_uncompressed_bytes());
        let mut ch_cursor = 0usize;
        let mut sce_inst = 0u32;
        let mut cpe_inst = 0u32;
        let mut lfe_inst = 0u32;

        for &tag in layout {
            if tag == ID_CPE {
                let inst = cpe_inst;
                cpe_inst = cpe_inst.saturating_add(1);
                self.encode_pair_element(
                    &mut bw,
                    inst,
                    ch_cursor,
                    num_samples,
                    has_size,
                    bit_depth,
                )?;
                ch_cursor = ch_cursor.saturating_add(2);
            } else {
                let inst = if tag == ID_LFE {
                    let cur = lfe_inst;
                    lfe_inst = lfe_inst.saturating_add(1);
                    cur
                } else {
                    let cur = sce_inst;
                    sce_inst = sce_inst.saturating_add(1);
                    cur
                };
                self.encode_single_element(
                    &mut bw,
                    tag,
                    inst,
                    ch_cursor,
                    num_samples,
                    has_size,
                    bit_depth,
                )?;
                ch_cursor = ch_cursor.saturating_add(1);
            }
        }

        bw.write_bits(ID_END, 3);
        bw.align_to_byte_zero();
        out_packet.clear();
        out_packet.extend_from_slice(bw.finish_slice());
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_single_element(
        &mut self,
        bw: &mut AlacBitWriter,
        tag: u32,
        inst: u32,
        slot_ch: usize,
        num_samples: usize,
        has_size: bool,
        bit_depth: u32,
    ) -> CodecResult<()> {
        let bytes_shifted = default_bytes_shifted(self.config.bit_depth);
        let shift_bits = u32::from(bytes_shifted).saturating_mul(8);
        let chan_bits = bit_depth.saturating_sub(shift_bits);

        let src = self
            .slot_bufs
            .get(slot_ch)
            .and_then(|v| v.get(..num_samples))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let upper = self
            .u_buf
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let lower = self
            .u_lo
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        split_shifted_lsb(src, bytes_shifted, upper, lower);

        let res = self
            .res_u
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let scratch = self
            .scratch
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let pred = select_best_channel_predictor(upper, chan_bits, self.fast_mode, scratch, res)?;

        let mut trial = AlacBitWriter::with_capacity(
            num_samples
                .saturating_mul(bit_depth as usize)
                .div_ceil(8)
                .saturating_add(32),
        );
        write_element_header(
            &mut trial,
            tag,
            inst,
            has_size,
            bytes_shifted,
            false,
            num_samples,
        );
        trial.write_bits(0, 8); // mix_bits
        trial.write_bits(0, 8); // mix_res
        write_predictor_header(&mut trial, &pred);
        if bytes_shifted > 0 {
            for &lo in lower.iter() {
                trial.write_bits(u32::from(lo), shift_bits);
            }
        }
        let ok = ag_compress(
            &mut trial,
            res,
            u32::from(self.config.mb),
            u32::from(self.config.pb),
            u32::from(self.config.kb),
            DEFAULT_PB_FACTOR,
            u32::from(self.config.max_run),
            chan_bits,
        );
        let escape_bits = 23usize
            .saturating_add(if has_size { 32 } else { 0 })
            .saturating_add(num_samples.saturating_mul(bit_depth as usize));

        if ok && trial.bit_len() < escape_bits {
            let start_bits = trial.bit_len();
            write_element_body_copy(bw, &mut trial, start_bits);
            return Ok(());
        }

        // escape 非圧縮フレームへ安全退避
        write_element_header(bw, tag, inst, has_size, 0, true, num_samples);
        for &s in src.iter() {
            bw.write_signed_bits(s, bit_depth);
        }
        Ok(())
    }

    fn encode_pair_element(
        &mut self,
        bw: &mut AlacBitWriter,
        inst: u32,
        slot_ch: usize,
        num_samples: usize,
        has_size: bool,
        bit_depth: u32,
    ) -> CodecResult<()> {
        let bytes_shifted = default_bytes_shifted(self.config.bit_depth);
        let shift_bits = u32::from(bytes_shifted).saturating_mul(8);
        let chan_bits = bit_depth.saturating_sub(shift_bits).saturating_add(1);

        let left_full = self
            .slot_bufs
            .get(slot_ch)
            .and_then(|v| v.get(..num_samples))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let right_full = self
            .slot_bufs
            .get(slot_ch.saturating_add(1))
            .and_then(|v| v.get(..num_samples))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;

        let u_dst = self
            .u_buf
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let v_dst = self
            .v_buf
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let u_lo = self
            .u_lo
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let v_lo = self
            .v_lo
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;

        split_shifted_lsb(left_full, bytes_shifted, u_dst, u_lo);
        split_shifted_lsb(right_full, bytes_shifted, v_dst, v_lo);

        let (mix_bits, mix_res) = choose_stereo_mix(u_dst, v_dst);
        if mix_res != 0 {
            for i in 0..num_samples {
                let l = u_dst.get(i).copied().unwrap_or(0);
                let r = v_dst.get(i).copied().unwrap_or(0);
                let (mu, mv) = mix_stereo_pair(l, r, mix_bits, mix_res);
                if let Some(du) = u_dst.get_mut(i) {
                    *du = mu;
                }
                if let Some(dv) = v_dst.get_mut(i) {
                    *dv = mv;
                }
            }
        }

        let res_u = self
            .res_u
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let res_v = self
            .res_v
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let scratch = self
            .scratch
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let pred_u =
            select_best_channel_predictor(u_dst, chan_bits, self.fast_mode, scratch, res_u)?;
        let pred_v =
            select_best_channel_predictor(v_dst, chan_bits, self.fast_mode, scratch, res_v)?;

        let mut trial = AlacBitWriter::with_capacity(
            num_samples
                .saturating_mul(2)
                .saturating_mul(bit_depth as usize)
                .div_ceil(8)
                .saturating_add(64),
        );
        write_element_header(
            &mut trial,
            ID_CPE,
            inst,
            has_size,
            bytes_shifted,
            false,
            num_samples,
        );
        trial.write_bits(u32::from(mix_bits), 8);
        trial.write_signed_bits(i32::from(mix_res), 8);
        write_predictor_header(&mut trial, &pred_u);
        write_predictor_header(&mut trial, &pred_v);
        if bytes_shifted > 0 {
            for i in 0..num_samples {
                let lu = u_lo.get(i).copied().unwrap_or(0);
                let lv = v_lo.get(i).copied().unwrap_or(0);
                trial.write_bits(u32::from(lu), shift_bits);
                trial.write_bits(u32::from(lv), shift_bits);
            }
        }

        let ok_u = ag_compress(
            &mut trial,
            res_u,
            u32::from(self.config.mb),
            u32::from(self.config.pb),
            u32::from(self.config.kb),
            DEFAULT_PB_FACTOR,
            u32::from(self.config.max_run),
            chan_bits,
        );
        let ok_v = ok_u
            && ag_compress(
                &mut trial,
                res_v,
                u32::from(self.config.mb),
                u32::from(self.config.pb),
                u32::from(self.config.kb),
                DEFAULT_PB_FACTOR,
                u32::from(self.config.max_run),
                chan_bits,
            );
        let escape_bits = 23usize
            .saturating_add(if has_size { 32 } else { 0 })
            .saturating_add(
                num_samples
                    .saturating_mul(2)
                    .saturating_mul(bit_depth as usize),
            );

        if ok_v && trial.bit_len() < escape_bits {
            let total_bits = trial.bit_len();
            write_element_body_copy(bw, &mut trial, total_bits);
            return Ok(());
        }

        write_element_header(bw, ID_CPE, inst, has_size, 0, true, num_samples);
        for i in 0..num_samples {
            let l = left_full.get(i).copied().unwrap_or(0);
            let r = right_full.get(i).copied().unwrap_or(0);
            bw.write_signed_bits(l, bit_depth);
            bw.write_signed_bits(r, bit_depth);
        }
        Ok(())
    }
}

fn write_element_body_copy(dst: &mut AlacBitWriter, src: &mut AlacBitWriter, total_bits: usize) {
    let slice = src.finish_slice();
    let full_bytes = total_bits >> 3;
    let rem_bits = (total_bits & 7) as u32;
    for &b in slice.iter().take(full_bytes) {
        dst.write_bits(u32::from(b), 8);
    }
    if rem_bits > 0
        && let Some(&last) = slice.get(full_bytes)
    {
        dst.write_bits(u32::from(last) >> (8u32.saturating_sub(rem_bits)), rem_bits);
    }
}
