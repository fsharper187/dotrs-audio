//! WavPack 適応 LMS デコリレーションパスおよび Joint Stereo M/S 変換です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::wavpack::subblocks::{
    ID_DECORR_SAMPLES, ID_DECORR_TERMS, ID_DECORR_WEIGHTS, write_subblock,
};
use crate::wavpack::tables::{restore_weight, store_weight, wp_exp2s, wp_log2s};

/// 最大デコリレーションパス段数です。
pub const MAX_DECORR_PASSES: usize = 16;

/// 単一の適応 LMS デコリレーションパス状態です。
#[derive(Clone, Copy, Debug)]
pub struct DecorrPass {
    pub term: i8,
    pub delta: u8,
    pub weight_a: i32,
    pub weight_b: i32,
    pub samples_a: [i32; 8],
    pub samples_b: [i32; 8],
}

impl DecorrPass {
    /// 指定された `term` / `delta` で初期化済みパスを構築します。
    pub const fn new(term: i8, delta: u8) -> Self {
        Self {
            term,
            delta,
            weight_a: 0,
            weight_b: 0,
            samples_a: [0; 8],
            samples_b: [0; 8],
        }
    }

    /// 妥当な `term` 値かどうかを検証します。
    pub const fn is_valid_term(term: i8) -> bool {
        (term >= 1 && term <= 8) || term == 17 || term == 18 || (term <= -1 && term >= -3)
    }

    /// パスに必要な初期サンプル履歴数を返します（チャンネルあたり）。
    pub const fn history_count(&self) -> usize {
        if self.term == 17 || self.term == 18 {
            2
        } else if self.term >= 1 && self.term <= 8 {
            self.term as usize
        } else {
            1
        }
    }

    /// 単一チャンネル予測値 `sam` を算出します（`i64` でオーバーフロー防止）。
    pub fn predict_a(&self, idx: usize) -> i64 {
        let s = &self.samples_a;
        let m = idx & 7;
        match self.term {
            17 => {
                let s0 = s.first().copied().unwrap_or(0) as i64;
                let s1 = s.get(1).copied().unwrap_or(0) as i64;
                2i64.wrapping_mul(s0).wrapping_sub(s1)
            }
            18 => {
                let s0 = s.first().copied().unwrap_or(0) as i64;
                let s1 = s.get(1).copied().unwrap_or(0) as i64;
                s0.wrapping_add((s0.wrapping_sub(s1)) >> 1)
            }
            1..=8 => {
                let back = self.term as usize;
                let pos = (idx.wrapping_add(8).wrapping_sub(back)) & 7;
                s.get(pos).copied().unwrap_or(0) as i64
            }
            _ => s.get(m).copied().unwrap_or(0) as i64,
        }
    }

    /// B チャンネル予測値 `sam` を算出します。
    pub fn predict_b(&self, idx: usize) -> i64 {
        let s = &self.samples_b;
        let m = idx & 7;
        match self.term {
            17 => {
                let s0 = s.first().copied().unwrap_or(0) as i64;
                let s1 = s.get(1).copied().unwrap_or(0) as i64;
                2i64.wrapping_mul(s0).wrapping_sub(s1)
            }
            18 => {
                let s0 = s.first().copied().unwrap_or(0) as i64;
                let s1 = s.get(1).copied().unwrap_or(0) as i64;
                s0.wrapping_add((s0.wrapping_sub(s1)) >> 1)
            }
            1..=8 => {
                let back = self.term as usize;
                let pos = (idx.wrapping_add(8).wrapping_sub(back)) & 7;
                s.get(pos).copied().unwrap_or(0) as i64
            }
            _ => s.get(m).copied().unwrap_or(0) as i64,
        }
    }

    /// `i64` 予測値に重みを掛けて `i32` 予測項を返します。
    #[inline]
    pub fn apply_weight(weight: i32, sample: i64) -> i32 {
        (((weight as i64).wrapping_mul(sample).wrapping_add(512)) >> 10) as i32
    }

    /// LMS 符号規則に従って重みを更新します。
    #[inline]
    pub fn update_weight(weight: &mut i32, delta: u8, sam: i64, res: i32, is_cross: bool) {
        if sam != 0 && res != 0 {
            let d = delta as i32;
            if (sam ^ (res as i64)) < 0 {
                *weight = weight.saturating_sub(d);
            } else {
                *weight = weight.saturating_add(d);
            }
            if is_cross {
                *weight = (*weight).clamp(-1024, 1024);
            } else {
                *weight = (*weight).clamp(-32_768, 32_767);
            }
        }
    }

    /// 履歴リングバッファへサンプル `val` を書き込みます（Ch.A）。
    #[inline]
    pub fn push_a(&mut self, idx: usize, val: i32) {
        if self.term == 17 || self.term == 18 {
            let prev = self.samples_a.first().copied().unwrap_or(0);
            if let Some(s1) = self.samples_a.get_mut(1) {
                *s1 = prev;
            }
            if let Some(s0) = self.samples_a.first_mut() {
                *s0 = val;
            }
        } else if let Some(slot) = self.samples_a.get_mut(idx & 7) {
            *slot = val;
        }
    }

    /// 履歴リングバッファへサンプル `val` を書き込みます（Ch.B）。
    #[inline]
    pub fn push_b(&mut self, idx: usize, val: i32) {
        if self.term == 17 || self.term == 18 {
            let prev = self.samples_b.first().copied().unwrap_or(0);
            if let Some(s1) = self.samples_b.get_mut(1) {
                *s1 = prev;
            }
            if let Some(s0) = self.samples_b.first_mut() {
                *s0 = val;
            }
        } else if let Some(slot) = self.samples_b.get_mut(idx & 7) {
            *slot = val;
        }
    }
}

/// Joint Stereo エンコード変換: `(L, R) -> (Mid, Side)`。
#[inline]
pub const fn joint_stereo_encode(left: i32, right: i32) -> (i32, i32) {
    let mid = left.wrapping_sub(right);
    let side = right.wrapping_add(mid >> 1);
    (mid, side)
}

/// Joint Stereo デコード変換: `(Mid, Side) -> (L, R)`。
#[inline]
pub const fn joint_stereo_decode(mid: i32, side: i32) -> (i32, i32) {
    let right = side.wrapping_sub(mid >> 1);
    let left = mid.wrapping_add(right);
    (left, right)
}

/// モノラル 1 サンプルをデコード方向（逆順）で復元し、各パス状態を更新します。
pub fn decorr_decode_mono_sample(passes: &mut [DecorrPass], idx: usize, mut val: i32) -> i32 {
    for pass in passes.iter_mut() {
        if pass.term < 0 {
            continue;
        }
        let sam = pass.predict_a(idx);
        let pred = DecorrPass::apply_weight(pass.weight_a, sam);
        let out = val.wrapping_add(pred);
        DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam, val, false);
        pass.push_a(idx, out);
        val = out;
    }
    val
}

/// ステレオ 1 フレームをデコード方向（パス配列先頭から末尾）で復元します。
pub fn decorr_decode_stereo_frame(
    passes: &mut [DecorrPass],
    idx: usize,
    mut left: i32,
    mut right: i32,
) -> (i32, i32) {
    for pass in passes.iter_mut() {
        match pass.term {
            -1 => {
                let sam_a = pass.samples_a.first().copied().unwrap_or(0) as i64;
                let pred_a = DecorrPass::apply_weight(pass.weight_a, sam_a);
                let out_a = left.wrapping_add(pred_a);
                DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam_a, left, true);
                let sam_b = out_a as i64;
                let pred_b = DecorrPass::apply_weight(pass.weight_b, sam_b);
                let out_b = right.wrapping_add(pred_b);
                DecorrPass::update_weight(&mut pass.weight_b, pass.delta, sam_b, right, true);
                if let Some(s0) = pass.samples_a.first_mut() {
                    *s0 = out_b;
                }
                left = out_a;
                right = out_b;
            }
            -2 => {
                let sam_b = pass.samples_b.first().copied().unwrap_or(0) as i64;
                let pred_b = DecorrPass::apply_weight(pass.weight_b, sam_b);
                let out_b = right.wrapping_add(pred_b);
                DecorrPass::update_weight(&mut pass.weight_b, pass.delta, sam_b, right, true);
                let sam_a = out_b as i64;
                let pred_a = DecorrPass::apply_weight(pass.weight_a, sam_a);
                let out_a = left.wrapping_add(pred_a);
                DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam_a, left, true);
                if let Some(s0) = pass.samples_b.first_mut() {
                    *s0 = out_a;
                }
                left = out_a;
                right = out_b;
            }
            -3 => {
                let sam_a = pass.samples_a.first().copied().unwrap_or(0) as i64;
                let sam_b = pass.samples_b.first().copied().unwrap_or(0) as i64;
                let pred_a = DecorrPass::apply_weight(pass.weight_a, sam_a);
                let pred_b = DecorrPass::apply_weight(pass.weight_b, sam_b);
                let out_a = left.wrapping_add(pred_a);
                let out_b = right.wrapping_add(pred_b);
                DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam_a, left, true);
                DecorrPass::update_weight(&mut pass.weight_b, pass.delta, sam_b, right, true);
                if let Some(s0) = pass.samples_a.first_mut() {
                    *s0 = out_b;
                }
                if let Some(s0) = pass.samples_b.first_mut() {
                    *s0 = out_a;
                }
                left = out_a;
                right = out_b;
            }
            _ => {
                let sam_a = pass.predict_a(idx);
                let sam_b = pass.predict_b(idx);
                let pred_a = DecorrPass::apply_weight(pass.weight_a, sam_a);
                let pred_b = DecorrPass::apply_weight(pass.weight_b, sam_b);
                let out_a = left.wrapping_add(pred_a);
                let out_b = right.wrapping_add(pred_b);
                DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam_a, left, false);
                DecorrPass::update_weight(&mut pass.weight_b, pass.delta, sam_b, right, false);
                pass.push_a(idx, out_a);
                pass.push_b(idx, out_b);
                left = out_a;
                right = out_b;
            }
        }
    }
    (left, right)
}

/// モノラル 1 サンプルの閉ループ予測値和（エンコード順＝配列末尾から先頭）を返します。
pub fn decorr_predict_sum_mono(passes: &[DecorrPass], idx: usize) -> i32 {
    let mut sum = 0i32;
    for pass in passes.iter().rev() {
        if pass.term < 0 {
            continue;
        }
        let sam = pass.predict_a(idx);
        let pred = DecorrPass::apply_weight(pass.weight_a, sam);
        sum = sum.wrapping_add(pred);
    }
    sum
}

/// モノラル 1 サンプルの正確なエンコード順予測（可逆用：入力 `x` から残差を返す）です。
pub fn decorr_encode_mono_sample(passes: &mut [DecorrPass], idx: usize, mut val: i32) -> i32 {
    for pass in passes.iter_mut().rev() {
        if pass.term < 0 {
            continue;
        }
        let sam = pass.predict_a(idx);
        let pred = DecorrPass::apply_weight(pass.weight_a, sam);
        let res = val.wrapping_sub(pred);
        DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam, res, false);
        pass.push_a(idx, val);
        val = res;
    }
    val
}

/// ステレオ 1 フレームの正確なエンコード順予測（可逆用）です。
pub fn decorr_encode_stereo_frame(
    passes: &mut [DecorrPass],
    idx: usize,
    mut left: i32,
    mut right: i32,
) -> (i32, i32) {
    for pass in passes.iter_mut().rev() {
        match pass.term {
            -1 => {
                let sam_a = pass.samples_a.first().copied().unwrap_or(0) as i64;
                let sam_b = left as i64;
                let pred_a = DecorrPass::apply_weight(pass.weight_a, sam_a);
                let pred_b = DecorrPass::apply_weight(pass.weight_b, sam_b);
                let res_a = left.wrapping_sub(pred_a);
                let res_b = right.wrapping_sub(pred_b);
                DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam_a, res_a, true);
                DecorrPass::update_weight(&mut pass.weight_b, pass.delta, sam_b, res_b, true);
                if let Some(s0) = pass.samples_a.first_mut() {
                    *s0 = right;
                }
                left = res_a;
                right = res_b;
            }
            -2 => {
                let sam_b = pass.samples_b.first().copied().unwrap_or(0) as i64;
                let sam_a = right as i64;
                let pred_b = DecorrPass::apply_weight(pass.weight_b, sam_b);
                let pred_a = DecorrPass::apply_weight(pass.weight_a, sam_a);
                let res_b = right.wrapping_sub(pred_b);
                let res_a = left.wrapping_sub(pred_a);
                DecorrPass::update_weight(&mut pass.weight_b, pass.delta, sam_b, res_b, true);
                DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam_a, res_a, true);
                if let Some(s0) = pass.samples_b.first_mut() {
                    *s0 = left;
                }
                left = res_a;
                right = res_b;
            }
            -3 => {
                let sam_a = pass.samples_a.first().copied().unwrap_or(0) as i64;
                let sam_b = pass.samples_b.first().copied().unwrap_or(0) as i64;
                let pred_a = DecorrPass::apply_weight(pass.weight_a, sam_a);
                let pred_b = DecorrPass::apply_weight(pass.weight_b, sam_b);
                let res_a = left.wrapping_sub(pred_a);
                let res_b = right.wrapping_sub(pred_b);
                DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam_a, res_a, true);
                DecorrPass::update_weight(&mut pass.weight_b, pass.delta, sam_b, res_b, true);
                if let Some(s0) = pass.samples_a.first_mut() {
                    *s0 = right;
                }
                if let Some(s0) = pass.samples_b.first_mut() {
                    *s0 = left;
                }
                left = res_a;
                right = res_b;
            }
            _ => {
                let sam_a = pass.predict_a(idx);
                let sam_b = pass.predict_b(idx);
                let pred_a = DecorrPass::apply_weight(pass.weight_a, sam_a);
                let pred_b = DecorrPass::apply_weight(pass.weight_b, sam_b);
                let res_a = left.wrapping_sub(pred_a);
                let res_b = right.wrapping_sub(pred_b);
                DecorrPass::update_weight(&mut pass.weight_a, pass.delta, sam_a, res_a, false);
                DecorrPass::update_weight(&mut pass.weight_b, pass.delta, sam_b, res_b, false);
                pass.push_a(idx, left);
                pass.push_b(idx, right);
                left = res_a;
                right = res_b;
            }
        }
    }
    (left, right)
}

/// 圧縮レベルとモノ/ステレオに応じたデコード順パス列を生成します。
/// （配列末尾がエンコード最初に適用されるパス、先頭がデコード最初に適用されるパス）
pub fn build_preset_passes(level: u8, is_stereo: bool) -> Vec<DecorrPass> {
    let mut out = Vec::new();
    match level {
        0 => {
            if is_stereo {
                out.push(DecorrPass::new(-1, 2));
            }
            out.push(DecorrPass::new(17, 2));
            out.push(DecorrPass::new(18, 2));
        }
        1 => {
            if is_stereo {
                out.push(DecorrPass::new(-1, 2));
            }
            out.push(DecorrPass::new(3, 2));
            out.push(DecorrPass::new(17, 2));
            out.push(DecorrPass::new(2, 2));
            out.push(DecorrPass::new(18, 2));
            out.push(DecorrPass::new(18, 2));
        }
        _ => {
            if is_stereo {
                out.push(DecorrPass::new(-3, 2));
                out.push(DecorrPass::new(-1, 2));
            }
            out.push(DecorrPass::new(4, 2));
            out.push(DecorrPass::new(3, 2));
            out.push(DecorrPass::new(2, 2));
            out.push(DecorrPass::new(1, 2));
            out.push(DecorrPass::new(17, 2));
            out.push(DecorrPass::new(18, 2));
            out.push(DecorrPass::new(18, 2));
        }
    }
    out
}

/// サブブロック群からデコリレーションパス状態列を復元します。
pub fn read_decorr_passes(
    terms_bytes: Option<&[u8]>,
    weights_bytes: Option<&[u8]>,
    samples_bytes: Option<&[u8]>,
    is_mono: bool,
) -> CodecResult<Vec<DecorrPass>> {
    let Some(terms) = terms_bytes else {
        return Ok(Vec::new());
    };
    if terms.len() > MAX_DECORR_PASSES {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "WavPack デコリレーションパス段数が上限を超過しました",
        ));
    }
    let mut passes = Vec::with_capacity(terms.len());
    for &b in terms {
        let term = ((b & 0x1F) as i8).wrapping_sub(5);
        let delta = (b >> 5) & 0x07;
        if !DecorrPass::is_valid_term(term) {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack デコリレーション項（term）が不正です",
            ));
        }
        passes.push(DecorrPass::new(term, delta));
    }

    if let Some(wb) = weights_bytes {
        let mut wi = 0usize;
        for pass in passes.iter_mut().rev() {
            if let Some(&wa) = wb.get(wi) {
                pass.weight_a = restore_weight(wa as i8);
                wi = wi.saturating_add(1);
            }
            if !is_mono && let Some(&wbb) = wb.get(wi) {
                pass.weight_b = restore_weight(wbb as i8);
                wi = wi.saturating_add(1);
            }
        }
    }

    if let Some(sb) = samples_bytes {
        let mut si = 0usize;
        for pass in passes.iter_mut().rev() {
            let need = pass.history_count();
            let mut k = 0usize;
            while k < need {
                if let (Some(&lo), Some(&hi)) = (sb.get(si), sb.get(si.saturating_add(1))) {
                    let v = wp_exp2s(i16::from_le_bytes([lo, hi]));
                    if let Some(slot) = pass.samples_a.get_mut(k) {
                        *slot = v;
                    }
                    si = si.saturating_add(2);
                }
                if !is_mono
                    && let (Some(&lo), Some(&hi)) = (sb.get(si), sb.get(si.saturating_add(1)))
                {
                    let v = wp_exp2s(i16::from_le_bytes([lo, hi]));
                    if let Some(slot) = pass.samples_b.get_mut(k) {
                        *slot = v;
                    }
                    si = si.saturating_add(2);
                }
                k = k.saturating_add(1);
            }
        }
    }

    Ok(passes)
}

/// デコリレーションパス列をサブブロック群へ書き出します。
pub fn write_decorr_passes(
    out: &mut Vec<u8>,
    passes: &[DecorrPass],
    is_mono: bool,
) -> CodecResult<()> {
    if passes.is_empty() {
        return Ok(());
    }
    let mut terms = Vec::with_capacity(passes.len());
    let mut weights = Vec::with_capacity(passes.len().saturating_mul(2));
    let mut samples = Vec::new();
    for pass in passes {
        let t_enc = ((pass.term.wrapping_add(5)) as u8) & 0x1F;
        terms.push(t_enc | ((pass.delta & 0x07) << 5));
    }
    for pass in passes.iter().rev() {
        weights.push(store_weight(pass.weight_a) as u8);
        if !is_mono {
            weights.push(store_weight(pass.weight_b) as u8);
        }
        let need = pass.history_count();
        let mut k = 0usize;
        while k < need {
            let sa = pass.samples_a.get(k).copied().unwrap_or(0);
            samples.extend_from_slice(&wp_log2s(sa).to_le_bytes());
            if !is_mono {
                let sb = pass.samples_b.get(k).copied().unwrap_or(0);
                samples.extend_from_slice(&wp_log2s(sb).to_le_bytes());
            }
            k = k.saturating_add(1);
        }
    }
    write_subblock(out, ID_DECORR_TERMS, &terms)?;
    write_subblock(out, ID_DECORR_WEIGHTS, &weights)?;
    write_subblock(out, ID_DECORR_SAMPLES, &samples)?;
    Ok(())
}
