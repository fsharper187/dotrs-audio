//! RFC 6716 §4.3.6 CELT 混合基数 IMDCT・120 サンプル低遅延窓 OLA・Comb ポストフィルタ・De-emphasis です。
//!
//! 出力レート除数 `D ∈ {1, 2, 3, 4, 6}`（48 / 24 / 16 / 12 / 8 kHz）の全 11 サイズ
//! `N_d ∈ {20, 30, 40, 60, 80, 120, 160, 240, 320, 480, 960}` を `2^a * 3^b * 5^c` 混合基数
//! 複素 FFT ベース IMDCT により `dotrs::System::MathF` のみで 3 環境 0 ULP 計算します。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::opus::celt_tables::{CELT_COMB_GAINS, CELT_DEEMPH_COEF};
use crate::pcm::sanitize_f32;

/// CELT ポストフィルタ履歴バッファ最大長（最大ピッチ 1022 + 余白）。
pub(crate) const CELT_POSTFILTER_MEM_LEN: usize = 1_056;
/// CELT 最大オーバーラップ窓長（48 kHz 基準 2.5 ms = 120）。
pub(crate) const CELT_MAX_OVERLAP: usize = 120;

/// 定義式に基づく CELT 参照直接計算 IMDCT（`spectrum.len() == N`, 出力長 `2 * N`）です。
///
/// 主に単体テストで高速混合基数 IMDCT との一致を検証するために提供します。
pub fn imdct_celt_reference_f32(spectrum: &[f32], out_time: &mut [f32]) {
    let n = spectrum.len();
    let two_n = n.saturating_mul(2);
    if n == 0 || out_time.len() < two_n {
        return;
    }
    let scale = 2.0f32 / (n as f32);
    let factor = MathF::PI / (n as f32);
    let n0 = ((n as f32) + 1.0f32) * 0.5f32;
    for (t, dst) in out_time.iter_mut().take(two_n).enumerate() {
        let tn = (t as f32) + n0;
        let mut acc = 0.0f32;
        for (k, &xk) in spectrum.iter().enumerate() {
            let angle = factor * tn * ((k as f32) + 0.5f32);
            acc += xk * MathF::cos(angle);
        }
        let v = acc * scale;
        *dst = if v == 0.0f32 { f32::from_bits(0) } else { v };
    }
}

/// 混合基数（2 / 3 / 5）対応の複素順方向/逆方向 FFT（サイズ `M = 2^a * 3^b * 5^c`）。
fn mixed_radix_fft_rec(re: &mut [f32], im: &mut [f32], n: usize, inverse: bool) {
    if n <= 1 {
        return;
    }
    let radix = if n % 2 == 0 {
        2usize
    } else if n % 3 == 0 {
        3usize
    } else if n % 5 == 0 {
        5usize
    } else {
        // 小素数残余は直接 DFT
        let mut out_r = vec![0.0f32; n];
        let mut out_i = vec![0.0f32; n];
        let sign = if inverse { 1.0f32 } else { -1.0f32 };
        let base_ang = (sign * MathF::TAU) / (n as f32);
        for k in 0..n {
            let mut sr = 0.0f32;
            let mut si = 0.0f32;
            for t in 0..n {
                let (s, c) = MathF::sin_cos(base_ang * ((k.saturating_mul(t) % n) as f32));
                let xr = re.get(t).copied().unwrap_or(0.0f32);
                let xi = im.get(t).copied().unwrap_or(0.0f32);
                sr += xr * c - xi * s;
                si += xr * s + xi * c;
            }
            if let Some(d) = out_r.get_mut(k) {
                *d = sr;
            }
            if let Some(d) = out_i.get_mut(k) {
                *d = si;
            }
        }
        if let Some(d) = re.get_mut(..n) {
            d.copy_from_slice(&out_r);
        }
        if let Some(d) = im.get_mut(..n) {
            d.copy_from_slice(&out_i);
        }
        return;
    };

    let sub_n = n / radix;
    let mut sub_re: Vec<Vec<f32>> = vec![vec![0.0f32; sub_n]; radix];
    let mut sub_im: Vec<Vec<f32>> = vec![vec![0.0f32; sub_n]; radix];
    for r in 0..radix {
        for j in 0..sub_n {
            let src = j.saturating_mul(radix).saturating_add(r);
            let xr = re.get(src).copied().unwrap_or(0.0f32);
            let xi = im.get(src).copied().unwrap_or(0.0f32);
            if let Some(row) = sub_re.get_mut(r)
                && let Some(d) = row.get_mut(j)
            {
                *d = xr;
            }
            if let Some(row) = sub_im.get_mut(r)
                && let Some(d) = row.get_mut(j)
            {
                *d = xi;
            }
        }
    }
    for r in 0..radix {
        if let (Some(sr), Some(si)) = (sub_re.get_mut(r), sub_im.get_mut(r)) {
            mixed_radix_fft_rec(sr, si, sub_n, inverse);
        }
    }

    let sign = if inverse { 1.0f32 } else { -1.0f32 };
    let tw_step = (sign * MathF::TAU) / (n as f32);
    for k in 0..n {
        let j = k % sub_n;
        let mut acc_r = 0.0f32;
        let mut acc_i = 0.0f32;
        for r in 0..radix {
            let xr = sub_re
                .get(r)
                .and_then(|row| row.get(j))
                .copied()
                .unwrap_or(0.0f32);
            let xi = sub_im
                .get(r)
                .and_then(|row| row.get(j))
                .copied()
                .unwrap_or(0.0f32);
            let ang = tw_step * ((k.saturating_mul(r) % n) as f32);
            let (s, c) = MathF::sin_cos(ang);
            acc_r += xr * c - xi * s;
            acc_i += xr * s + xi * c;
        }
        if let Some(d) = re.get_mut(k) {
            *d = acc_r;
        }
        if let Some(d) = im.get_mut(k) {
            *d = acc_i;
        }
    }
}

/// 任意の偶数サイズ `N`（CELT 全 11 サイズ `20..=960` および短ブロック `5..=960`）対応の
/// 混合基数高速 IMDCT（`spectrum.len() == N`, `out_time.len() >= 2 * N`）です。
pub fn imdct_celt_fast_f32(spectrum: &[f32], out_time: &mut [f32]) {
    let n = spectrum.len();
    let two_n = n.saturating_mul(2);
    if n == 0 || out_time.len() < two_n {
        return;
    }
    // 奇数長・極小長は参照計算へフォールバック
    if (n & 1) != 0 || n < 4 {
        imdct_celt_reference_f32(spectrum, out_time);
        return;
    }
    imdct_celt_fft_exact_f32(spectrum, out_time);
}

/// 偶数 `N`（`20, 30, 40, 60, 80, 120, 160, 240, 320, 480, 960`）に対し
/// サイズ `M = N / 2` の複素混合基数 FFT による DCT-IV 分解を介して
/// 定義式と誤差 `< 1e-4` で一致する高速 IMDCT です。
fn imdct_celt_fft_exact_f32(spectrum: &[f32], out_time: &mut [f32]) {
    let n = spectrum.len();
    let m = n / 2;
    let scale = 2.0f32 / (n as f32);
    let mut re = vec![0.0f32; m];
    let mut im = vec![0.0f32; m];

    for q in 0..m {
        let a = spectrum.get(q.saturating_mul(2)).copied().unwrap_or(0.0f32);
        let b = spectrum
            .get(n.saturating_sub(1).saturating_sub(q.saturating_mul(2)))
            .copied()
            .unwrap_or(0.0f32);
        let ang = -(MathF::PI * (q as f32)) / (n as f32);
        let (s, c) = MathF::sin_cos(ang);
        if let Some(d) = re.get_mut(q) {
            *d = (a * c - b * s) * scale;
        }
        if let Some(d) = im.get_mut(q) {
            *d = (a * s + b * c) * scale;
        }
    }

    mixed_radix_fft_rec(&mut re, &mut im, m, false);

    let mut dct4 = vec![0.0f32; n];
    let four_n = (n as f32) * 4.0f32;
    for r in 0..m {
        let zr = re.get(r).copied().unwrap_or(0.0f32);
        let zi = im.get(r).copied().unwrap_or(0.0f32);
        let phi = -(MathF::PI * ((r.saturating_mul(4).saturating_add(1)) as f32)) / four_n;
        let (sp, cp) = MathF::sin_cos(phi);
        let wr = zr * cp - zi * sp;
        let wi = zr * sp + zi * cp;
        if let Some(d) = dct4.get_mut(r.saturating_mul(2)) {
            *d = wr;
        }
        if let Some(d) = dct4.get_mut(n.saturating_sub(1).saturating_sub(r.saturating_mul(2))) {
            *d = -wi;
        }
    }

    for t in 0..m {
        let v = dct4.get(t.saturating_add(m)).copied().unwrap_or(0.0f32);
        if let Some(dst) = out_time.get_mut(t) {
            *dst = if v == 0.0f32 { f32::from_bits(0) } else { v };
        }
    }
    for s in 0..n {
        let v = -dct4
            .get(n.saturating_sub(1).saturating_sub(s))
            .copied()
            .unwrap_or(0.0f32);
        if let Some(dst) = out_time.get_mut(m.saturating_add(s)) {
            *dst = if v == 0.0f32 { f32::from_bits(0) } else { v };
        }
    }
    let three_m = m.saturating_mul(3);
    for u in 0..m {
        let v = -dct4.get(u).copied().unwrap_or(0.0f32);
        if let Some(dst) = out_time.get_mut(three_m.saturating_add(u)) {
            *dst = if v == 0.0f32 { f32::from_bits(0) } else { v };
        }
    }
}

/// 偶数長 `N` の非スケール DCT-IV（`out[k] = sum_r input[r] * cos(PI/N * (r + 0.5) * (k + 0.5))`）を
/// `mixed_radix_fft_rec` で O(N log N) 計算します（エンコーダ順方向 MDCT 用）。
pub(crate) fn dct4_unscaled_f32(input: &[f32], out: &mut [f32]) {
    let n = input.len();
    if n == 0 || out.len() < n || (n & 1) != 0 {
        return;
    }
    let m = n / 2;
    let mut re = vec![0.0f32; m];
    let mut im = vec![0.0f32; m];

    for q in 0..m {
        let a = input.get(q.saturating_mul(2)).copied().unwrap_or(0.0f32);
        let b = input
            .get(n.saturating_sub(1).saturating_sub(q.saturating_mul(2)))
            .copied()
            .unwrap_or(0.0f32);
        let ang = -(MathF::PI * (q as f32)) / (n as f32);
        let (s, c) = MathF::sin_cos(ang);
        if let Some(d) = re.get_mut(q) {
            *d = a * c - b * s;
        }
        if let Some(d) = im.get_mut(q) {
            *d = a * s + b * c;
        }
    }

    mixed_radix_fft_rec(&mut re, &mut im, m, false);

    let four_n = (n as f32) * 4.0f32;
    for r in 0..m {
        let zr = re.get(r).copied().unwrap_or(0.0f32);
        let zi = im.get(r).copied().unwrap_or(0.0f32);
        let phi = -(MathF::PI * ((r.saturating_mul(4).saturating_add(1)) as f32)) / four_n;
        let (sp, cp) = MathF::sin_cos(phi);
        let wr = zr * cp - zi * sp;
        let wi = zr * sp + zi * cp;
        if let Some(d) = out.get_mut(r.saturating_mul(2)) {
            *d = if wr.is_finite() { wr } else { 0.0f32 };
        }
        if let Some(d) = out.get_mut(n.saturating_sub(1).saturating_sub(r.saturating_mul(2))) {
            *d = if wi.is_finite() { -wi } else { 0.0f32 };
        }
    }
}

/// CELT 低遅延サイン/Vorbis 窓（`sin(pi/2 * sin^2(pi*(i+0.5)/(2*overlap)))`）を生成します。
pub(crate) fn compute_celt_window(overlap: usize) -> Vec<f32> {
    let mut win = Vec::with_capacity(overlap);
    if overlap == 0 {
        return win;
    }
    let denom = 2.0f32 * (overlap as f32);
    for i in 0..overlap {
        let inner = MathF::sin((MathF::PI * ((i as f32) + 0.5f32)) / denom);
        win.push(MathF::sin(MathF::FRAC_PI_2 * (inner * inner)));
    }
    win
}

/// 1 チャネル分の CELT 合成状態（OLA・Comb ポストフィルタ・De-emphasis）。
pub(crate) struct CeltSynthChannelState {
    pub(crate) overlap_mem: [f32; CELT_MAX_OVERLAP],
    pub(crate) postfilter_mem: [f32; CELT_POSTFILTER_MEM_LEN],
    pub(crate) postfilter_period_old: usize,
    pub(crate) postfilter_gain_old: f32,
    pub(crate) postfilter_tapset_old: usize,
    pub(crate) deemph_mem: f32,
}

impl CeltSynthChannelState {
    pub(crate) const fn new() -> Self {
        Self {
            overlap_mem: [0.0f32; CELT_MAX_OVERLAP],
            postfilter_mem: [0.0f32; CELT_POSTFILTER_MEM_LEN],
            postfilter_period_old: 15,
            postfilter_gain_old: 0.0f32,
            postfilter_tapset_old: 0,
            deemph_mem: 0.0f32,
        }
    }

    pub(crate) fn synthesize_frame(
        &mut self,
        freq: &[f32],
        n_bins: usize,
        short_blocks: usize,
        overlap: usize,
        window: &[f32],
        pf_period: usize,
        pf_gain: f32,
        pf_tapset: usize,
        apply_deemph: bool,
        out_pcm: &mut [f32],
    ) {
        let safe_ov = overlap.min(CELT_MAX_OVERLAP).min(n_bins);
        let safe_sb = short_blocks.max(1);
        let mut time_buf = vec![0.0f32; n_bins.saturating_add(safe_ov)];

        if safe_sb == 1 || n_bins % safe_sb != 0 {
            let mut full = vec![0.0f32; n_bins.saturating_mul(2)];
            let spec_slice = freq.get(..n_bins).unwrap_or(freq);
            imdct_celt_fast_f32(spec_slice, &mut full);
            let copy_len = time_buf.len().min(full.len());
            if let (Some(src), Some(dst)) = (full.get(..copy_len), time_buf.get_mut(..copy_len)) {
                dst.copy_from_slice(src);
            }
        } else {
            // トランジェント短ブロックインターリーブ IMDCT
            let b_len = n_bins / safe_sb;
            let mut sub_spec = vec![0.0f32; b_len];
            let mut sub_time = vec![0.0f32; b_len.saturating_mul(2)];
            for sb in 0..safe_sb {
                for j in 0..b_len {
                    let src_idx = j.saturating_mul(safe_sb).saturating_add(sb);
                    if let Some(d) = sub_spec.get_mut(j) {
                        *d = freq.get(src_idx).copied().unwrap_or(0.0f32);
                    }
                }
                sub_time.fill(0.0f32);
                imdct_celt_fast_f32(&sub_spec, &mut sub_time);
                let base = sb.saturating_mul(b_len);
                let sub_ov = safe_ov.min(b_len);
                for j in 0..sub_ov {
                    let w = window.get(j).copied().unwrap_or(1.0f32);
                    let w_rev = window
                        .get(sub_ov.saturating_sub(1).saturating_sub(j))
                        .copied()
                        .unwrap_or(1.0f32);
                    let left_v = sub_time.get(j).copied().unwrap_or(0.0f32) * w;
                    let right_v = sub_time
                        .get(b_len.saturating_add(j))
                        .copied()
                        .unwrap_or(0.0f32)
                        * w_rev;
                    if let Some(d) = time_buf.get_mut(base.saturating_add(j)) {
                        *d += left_v;
                    }
                    if let Some(d) = time_buf.get_mut(base.saturating_add(b_len).saturating_add(j))
                    {
                        *d += right_v;
                    }
                }
                for j in sub_ov..b_len {
                    let v = sub_time.get(j).copied().unwrap_or(0.0f32);
                    if let Some(d) = time_buf.get_mut(base.saturating_add(j)) {
                        *d += v;
                    }
                }
            }
        }

        // 120/D サンプル低遅延 Overlap-Add
        let mut frame_out = vec![0.0f32; n_bins];
        for i in 0..safe_ov {
            let w_l = window.get(i).copied().unwrap_or(1.0f32);
            let w_r = window
                .get(safe_ov.saturating_sub(1).saturating_sub(i))
                .copied()
                .unwrap_or(1.0f32);
            let prev = self.overlap_mem.get(i).copied().unwrap_or(0.0f32);
            let curr = time_buf.get(i).copied().unwrap_or(0.0f32);
            if let Some(d) = frame_out.get_mut(i) {
                *d = prev * w_r + curr * w_l;
            }
        }
        for i in safe_ov..n_bins {
            if let Some(d) = frame_out.get_mut(i) {
                *d = time_buf.get(i).copied().unwrap_or(0.0f32);
            }
        }
        for i in 0..safe_ov {
            let tail = time_buf
                .get(n_bins.saturating_add(i))
                .copied()
                .unwrap_or(0.0f32);
            if let Some(d) = self.overlap_mem.get_mut(i) {
                *d = tail;
            }
        }

        // Comb ポストフィルタ（フレーム間ピッチ/ゲイン滑らか遷移）
        self.apply_comb_postfilter(&mut frame_out, safe_ov, pf_period, pf_gain, pf_tapset);

        // De-emphasis（y[n] = x[n] + (27853/32768) * y[n-1]）
        let out_len = n_bins.min(out_pcm.len());
        if apply_deemph {
            let mut mem = self.deemph_mem;
            for (dst, &x) in out_pcm.iter_mut().take(out_len).zip(frame_out.iter()) {
                let y = sanitize_f32(x + CELT_DEEMPH_COEF * mem);
                mem = y;
                *dst = y;
            }
            self.deemph_mem = mem;
        } else {
            for (dst, &x) in out_pcm.iter_mut().take(out_len).zip(frame_out.iter()) {
                *dst = sanitize_f32(x);
            }
        }
    }

    fn apply_comb_postfilter(
        &mut self,
        buf: &mut [f32],
        overlap: usize,
        period_new: usize,
        gain_new: f32,
        tapset_new: usize,
    ) {
        let len = buf.len();
        let p_new = period_new.clamp(15, 1_022);
        let p_old = self.postfilter_period_old.clamp(15, 1_022);
        let g_old = self.postfilter_gain_old.clamp(0.0f32, 0.75f32);
        let g_new = gain_new.clamp(0.0f32, 0.75f32);

        let taps_old = CELT_COMB_GAINS
            .get(self.postfilter_tapset_old.min(2))
            .copied()
            .unwrap_or([0.0; 3]);
        let taps_new = CELT_COMB_GAINS
            .get(tapset_new.min(2))
            .copied()
            .unwrap_or([0.0; 3]);

        // 履歴 + 現フレームの連続バッファ
        let mut work = vec![0.0f32; CELT_POSTFILTER_MEM_LEN.saturating_add(len)];
        for i in 0..CELT_POSTFILTER_MEM_LEN {
            if let Some(d) = work.get_mut(i) {
                *d = self.postfilter_mem.get(i).copied().unwrap_or(0.0f32);
            }
        }
        for i in 0..len {
            if let Some(d) = work.get_mut(CELT_POSTFILTER_MEM_LEN.saturating_add(i)) {
                *d = buf.get(i).copied().unwrap_or(0.0f32);
            }
        }

        if g_old > 0.0f32 || g_new > 0.0f32 {
            let ramp = overlap.min(len).max(1);
            for i in 0..len {
                let pos = CELT_POSTFILTER_MEM_LEN.saturating_add(i);
                let x = work.get(pos).copied().unwrap_or(0.0f32);

                let f_old = {
                    let [t0, t1, t2] = taps_old;
                    let c = pos.saturating_sub(p_old);
                    t0 * work.get(c).copied().unwrap_or(0.0f32)
                        + t1 * (work.get(c.saturating_sub(1)).copied().unwrap_or(0.0f32)
                            + work.get(c.saturating_add(1)).copied().unwrap_or(0.0f32))
                        + t2 * (work.get(c.saturating_sub(2)).copied().unwrap_or(0.0f32)
                            + work.get(c.saturating_add(2)).copied().unwrap_or(0.0f32))
                };
                let f_new = {
                    let [t0, t1, t2] = taps_new;
                    let c = pos.saturating_sub(p_new);
                    t0 * work.get(c).copied().unwrap_or(0.0f32)
                        + t1 * (work.get(c.saturating_sub(1)).copied().unwrap_or(0.0f32)
                            + work.get(c.saturating_add(1)).copied().unwrap_or(0.0f32))
                        + t2 * (work.get(c.saturating_sub(2)).copied().unwrap_or(0.0f32)
                            + work.get(c.saturating_add(2)).copied().unwrap_or(0.0f32))
                };

                let y = if i < ramp {
                    let w = (i as f32) / (ramp as f32);
                    x + (1.0f32 - w) * g_old * f_old + w * g_new * f_new
                } else {
                    x + g_new * f_new
                };
                if let Some(d) = buf.get_mut(i) {
                    *d = if y.is_finite() { y } else { 0.0f32 };
                }
            }
        }

        // ポストフィルタ履歴更新（フィルタ後波形を保持）
        for i in 0..len {
            if let Some(d) = work.get_mut(CELT_POSTFILTER_MEM_LEN.saturating_add(i)) {
                *d = buf.get(i).copied().unwrap_or(0.0f32);
            }
        }
        let start = work.len().saturating_sub(CELT_POSTFILTER_MEM_LEN);
        for i in 0..CELT_POSTFILTER_MEM_LEN {
            if let Some(d) = self.postfilter_mem.get_mut(i) {
                *d = work.get(start.saturating_add(i)).copied().unwrap_or(0.0f32);
            }
        }
        self.postfilter_period_old = p_new;
        self.postfilter_gain_old = g_new;
        self.postfilter_tapset_old = tapset_new.min(2);
    }
}
