//! 3 環境 0 ULP 高速 O(N log N) 順方向 MDCT・4 形状 Vorbis 窓適用・過渡検出器です。

use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::vorbis::imdct::VorbisWindow;

/// Vorbis I 定義式に基づく参照直接計算順方向 MDCT です（主に単体数学検証用）。
///
/// `windowed_time.len() == N`、`out_spec.len() == N / 2`（偶数）を想定し、
/// 既存 `VorbisImdct` ＋ `VorbisOverlapState` との往復で Unity Gain `1.0` を返します。
pub fn forward_mdct_reference_f32(windowed_time: &[f32], out_spec: &mut [f32]) {
    let n = windowed_time.len();
    let half_n = n / 2;
    let period = (n as u64).saturating_mul(4);
    let factor = MathF::PI / (2.0f32 * (n as f32));
    let scale = 4.0f32 / (n as f32);
    for (k, dst) in out_spec.iter_mut().take(half_n).enumerate() {
        let freq_term = (k as u64).saturating_mul(2).saturating_add(1);
        let mut acc = 0.0f32;
        for (i, &u) in windowed_time.iter().enumerate() {
            let time_term = (i as u64)
                .saturating_mul(2)
                .saturating_add(1)
                .saturating_add(half_n as u64);
            let rem = if period > 0 {
                (time_term.saturating_mul(freq_term)) % period
            } else {
                0
            };
            acc += u * MathF::cos(factor * (rem as f32));
        }
        let val = acc * scale;
        *dst = if val == 0.0f32 {
            f32::from_bits(0)
        } else {
            val
        };
    }
}

/// 事前計算済み回転因子を持つ高速 `O(N log N)` 順方向 MDCT エンジンです。
///
/// `VorbisImdct` の厳密転置に `1 / (N / 4)` 正規化を乗じ、全 3 環境で 0 ULP 決定論動作します。
#[derive(Clone, Debug)]
pub struct VorbisMdct {
    block_size: usize,
    m: usize,
    log2_m: u32,
    scale: f32,
    pre_twiddle: Vec<(f32, f32)>,
    fft_twiddle: Vec<(f32, f32)>,
    post_twiddle: Vec<(f32, f32)>,
    bit_rev: Vec<u16>,
}

impl VorbisMdct {
    /// 指定ブロック長 `N`（`64..=8192` の 2 のべき乗）向けに回転因子を事前計算します。
    pub fn create(block_size: usize) -> CodecResult<Self> {
        if !(64..=8_192).contains(&block_size) || !block_size.is_power_of_two() {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis 順方向 MDCT ブロック長は 64..=8192 の 2 のべき乗である必要があります",
            ));
        }
        let m = block_size / 4;
        let log2_m = m.trailing_zeros();
        let scale = 1.0f32 / (m as f32);

        let mut pre_twiddle = Vec::with_capacity(m);
        let pre_step = MathF::PI / (8.0f32 * (m as f32));
        for q in 0..m {
            let alpha = pre_step * ((4usize.saturating_mul(q).saturating_add(1)) as f32);
            let (s, c) = MathF::sin_cos(alpha);
            pre_twiddle.push((c, s));
        }

        let half_m = m / 2;
        let mut fft_twiddle = Vec::with_capacity(half_m);
        let fft_step = MathF::TAU / (m as f32);
        for k in 0..half_m {
            let gamma = fft_step * (k as f32);
            let (s, c) = MathF::sin_cos(gamma);
            fft_twiddle.push((c, s));
        }

        let mut post_twiddle = Vec::with_capacity(m);
        let post_step = MathF::PI / (2.0f32 * (m as f32));
        for r in 0..m {
            let beta = post_step * (r as f32);
            let (s, c) = MathF::sin_cos(beta);
            post_twiddle.push((c, s));
        }

        let mut bit_rev = Vec::with_capacity(m);
        for i in 0..m {
            let mut rev = 0usize;
            let mut x = i;
            for _ in 0..log2_m {
                rev = (rev << 1) | (x & 1);
                x >>= 1;
            }
            bit_rev.push(rev as u16);
        }

        Ok(Self {
            block_size,
            m,
            log2_m,
            scale,
            pre_twiddle,
            fft_twiddle,
            post_twiddle,
            bit_rev,
        })
    }

    /// 対象ブロック長 `N` を返します。
    pub const fn block_size(&self) -> usize {
        self.block_size
    }

    /// ヒープ確保ゼロで順方向 MDCT を実行し、`out_spec[..N/2]` へスペクトル係数を格納します。
    pub fn transform(
        &self,
        windowed_time: &[f32],
        work_re: &mut [f32],
        work_im: &mut [f32],
        work_c: &mut [f32],
        out_spec: &mut [f32],
    ) {
        let m = self.m;
        let half_n = m.saturating_mul(2);
        if windowed_time.len() < self.block_size
            || work_re.len() < m
            || work_im.len() < m
            || work_c.len() < half_n
            || out_spec.len() < half_n
        {
            return;
        }

        // 1. 4 分割 TDAC 折り畳み（VorbisImdct Step 4 の厳密転置）
        let three_m = m.saturating_mul(3);
        for k in 0..m {
            let u0 = windowed_time.get(k).copied().unwrap_or(0.0f32);
            let u1 = windowed_time
                .get(half_n.saturating_sub(1).saturating_sub(k))
                .copied()
                .unwrap_or(0.0f32);
            let u2 = windowed_time
                .get(three_m.saturating_sub(1).saturating_sub(k))
                .copied()
                .unwrap_or(0.0f32);
            let u3 = windowed_time
                .get(three_m.saturating_add(k))
                .copied()
                .unwrap_or(0.0f32);
            if let Some(dst) = work_c.get_mut(m.saturating_add(k)) {
                *dst = u0 - u1;
            }
            if let Some(dst) = work_c.get_mut(k) {
                *dst = -u3 - u2;
            }
        }

        // 2. Post-twiddle 転置 ＋ ビット反転並べ替え
        for r in 0..m {
            let even_idx = r.saturating_mul(2);
            let odd_idx = half_n.saturating_sub(1).saturating_sub(even_idx);
            let ce = work_c.get(even_idx).copied().unwrap_or(0.0f32);
            let co = work_c.get(odd_idx).copied().unwrap_or(0.0f32);
            let (dr, er) = self
                .post_twiddle
                .get(r)
                .copied()
                .unwrap_or((1.0f32, 0.0f32));
            let dst = self.bit_rev.get(r).copied().unwrap_or(0) as usize;
            if let Some(re_slot) = work_re.get_mut(dst) {
                *re_slot = (ce * dr) + (co * er);
            }
            if let Some(im_slot) = work_im.get_mut(dst) {
                *im_slot = (co * dr) - (ce * er);
            }
        }

        // 3. In-place Radix-2 DIT -i 複素 FFT（VorbisImdct Step 2 の厳密転置）
        let mut half = 1usize;
        let mut stage = 0u32;
        while stage < self.log2_m {
            let len = half.saturating_mul(2);
            let step = m / len;
            let mut base = 0usize;
            while base < m {
                for j in 0..half {
                    let (wr, wi) = self
                        .fft_twiddle
                        .get(j.saturating_mul(step))
                        .copied()
                        .unwrap_or((1.0f32, 0.0f32));
                    let u_idx = base.saturating_add(j);
                    let v_idx = u_idx.saturating_add(half);
                    let ur = work_re.get(u_idx).copied().unwrap_or(0.0f32);
                    let ui = work_im.get(u_idx).copied().unwrap_or(0.0f32);
                    let vr = work_re.get(v_idx).copied().unwrap_or(0.0f32);
                    let vi = work_im.get(v_idx).copied().unwrap_or(0.0f32);
                    let tr = (vr * wr) + (vi * wi);
                    let ti = (vi * wr) - (vr * wi);
                    if let Some(dst) = work_re.get_mut(u_idx) {
                        *dst = ur + tr;
                    }
                    if let Some(dst) = work_im.get_mut(u_idx) {
                        *dst = ui + ti;
                    }
                    if let Some(dst) = work_re.get_mut(v_idx) {
                        *dst = ur - tr;
                    }
                    if let Some(dst) = work_im.get_mut(v_idx) {
                        *dst = ui - ti;
                    }
                }
                base = base.saturating_add(len);
            }
            half = len;
            stage = stage.saturating_add(1);
        }

        // 4. Pre-twiddle 転置 ＋ 1/M 正規化
        for q in 0..m {
            let a_re = work_re.get(q).copied().unwrap_or(0.0f32);
            let a_im = work_im.get(q).copied().unwrap_or(0.0f32);
            let (cq, sq) = self.pre_twiddle.get(q).copied().unwrap_or((1.0f32, 0.0f32));
            let s0 = ((a_re * cq) + (a_im * sq)) * self.scale;
            let s1 = ((a_re * sq) - (a_im * cq)) * self.scale;
            let even_idx = q.saturating_mul(2);
            let odd_idx = half_n.saturating_sub(1).saturating_sub(even_idx);
            if let Some(dst) = out_spec.get_mut(even_idx) {
                *dst = if s0 == 0.0f32 { f32::from_bits(0) } else { s0 };
            }
            if let Some(dst) = out_spec.get_mut(odd_idx) {
                *dst = if s1 == 0.0f32 { f32::from_bits(0) } else { s1 };
            }
        }
    }
}

/// 4 形状ハイブリッド Vorbis スロープ窓を時間領域フレーム `time_in` へ適用します。
pub fn apply_vorbis_hybrid_window(
    window: &VorbisWindow,
    curr_long: bool,
    prev_long: bool,
    next_long: bool,
    time_in: &[f32],
    windowed_out: &mut [f32],
) {
    let n0 = window.blocksize_0();
    let n1 = window.blocksize_1();
    let n = if curr_long { n1 } else { n0 };
    let half = n / 2;
    let short_slope = window.left_slope(false);
    let long_slope = window.left_slope(true);

    if time_in.len() < n || windowed_out.len() < n {
        return;
    }

    if !curr_long {
        for i in 0..half {
            let w = short_slope.get(i).copied().unwrap_or(0.0f32);
            let xl = time_in.get(i).copied().unwrap_or(0.0f32);
            let r_idx = n.saturating_sub(1).saturating_sub(i);
            let xr = time_in.get(r_idx).copied().unwrap_or(0.0f32);
            if let Some(dst) = windowed_out.get_mut(i) {
                *dst = xl * w;
            }
            if let Some(dst) = windowed_out.get_mut(r_idx) {
                *dst = xr * w;
            }
        }
        return;
    }

    // 左半分
    if prev_long {
        for i in 0..half {
            let w = long_slope.get(i).copied().unwrap_or(0.0f32);
            let x = time_in.get(i).copied().unwrap_or(0.0f32);
            if let Some(dst) = windowed_out.get_mut(i) {
                *dst = x * w;
            }
        }
    } else {
        let left_skip = (n1.saturating_sub(n0)) / 4;
        let short_half = n0 / 2;
        if let Some(zeros) = windowed_out.get_mut(..left_skip) {
            zeros.fill(0.0f32);
        }
        for i in 0..short_half {
            let pos = left_skip.saturating_add(i);
            let w = short_slope.get(i).copied().unwrap_or(0.0f32);
            let x = time_in.get(pos).copied().unwrap_or(0.0f32);
            if let Some(dst) = windowed_out.get_mut(pos) {
                *dst = x * w;
            }
        }
        let flat_start = left_skip.saturating_add(short_half);
        for i in flat_start..half {
            let x = time_in.get(i).copied().unwrap_or(0.0f32);
            if let Some(dst) = windowed_out.get_mut(i) {
                *dst = x;
            }
        }
    }

    // 右半分
    if next_long {
        for i in 0..half {
            let w = long_slope.get(i).copied().unwrap_or(0.0f32);
            let pos = n1.saturating_sub(1).saturating_sub(i);
            let x = time_in.get(pos).copied().unwrap_or(0.0f32);
            if let Some(dst) = windowed_out.get_mut(pos) {
                *dst = x * w;
            }
        }
    } else {
        let right_flat = (n1.saturating_sub(n0)) / 4;
        let short_half = n0 / 2;
        for i in 0..right_flat {
            let pos = half.saturating_add(i);
            let x = time_in.get(pos).copied().unwrap_or(0.0f32);
            if let Some(dst) = windowed_out.get_mut(pos) {
                *dst = x;
            }
        }
        let slope_start = half.saturating_add(right_flat);
        for i in 0..short_half {
            let pos = slope_start.saturating_add(i);
            let w = short_slope
                .get(short_half.saturating_sub(1).saturating_sub(i))
                .copied()
                .unwrap_or(0.0f32);
            let x = time_in.get(pos).copied().unwrap_or(0.0f32);
            if let Some(dst) = windowed_out.get_mut(pos) {
                *dst = x * w;
            }
        }
        let zero_start = slope_start.saturating_add(short_half);
        if let Some(zeros) = windowed_out.get_mut(zero_start..n1) {
            zeros.fill(0.0f32);
        }
    }
}

/// 先読み区間内の急峻なアタック過渡（エネルギー急増／高域インパルス）を検出します。
pub fn detect_transient_in_window(ch_slices: &[&[f32]], len: usize) -> bool {
    const SUB: usize = 64;
    if len < SUB.saturating_mul(2) || ch_slices.is_empty() {
        return false;
    }
    let sub_count = len / SUB;
    let mut prev_energy = 0.0f32;
    for s in 0..sub_count {
        let start = s.saturating_mul(SUB);
        let end = start.saturating_add(SUB);
        let mut energy = 0.0f32;
        let mut peak = 0.0f32;
        let mut hp_energy = 0.0f32;
        for &ch in ch_slices {
            let mut prev = ch.get(start.saturating_sub(1)).copied().unwrap_or(0.0f32);
            for &x in ch.get(start..end).unwrap_or(&[]) {
                let ax = MathF::abs(x);
                if ax > peak {
                    peak = ax;
                }
                energy += x * x;
                let diff = x - prev;
                hp_energy += diff * diff;
                prev = x;
            }
        }
        if s > 0 {
            let floor = prev_energy.max(1.0e-5f32);
            if energy > 8.0e-4f32 && energy > floor * 6.0f32 {
                return true;
            }
            if hp_energy > 4.0e-4f32 && hp_energy > floor * 5.0f32 && peak > 0.15f32 {
                return true;
            }
        }
        prev_energy = energy;
    }
    false
}
