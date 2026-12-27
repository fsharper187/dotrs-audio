//! 3 環境 0 ULP 高速 O(N log N) IMDCT および Vorbis 長短スロープ窓 Overlap-Add です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::pcm::sanitize_f32;

/// Vorbis I 仕様の定義式に基づく参照直接計算 IMDCT です（主に単体数学検証用）。
///
/// `spectrum.len() == N / 2`、`out_time.len() == N`（偶数）を想定します。
pub fn imdct_reference_f32(spectrum: &[f32], out_time: &mut [f32]) {
    let n = out_time.len();
    let half_n = n / 2;
    let period = (n as u64).saturating_mul(4);
    let factor = MathF::PI / (2.0f32 * (n as f32));
    for (i, dst) in out_time.iter_mut().enumerate() {
        let time_term = (i as u64)
            .saturating_mul(2)
            .saturating_add(1)
            .saturating_add(half_n as u64);
        let mut acc = 0.0f32;
        for (k, &xk) in spectrum.iter().take(half_n).enumerate() {
            let freq_term = (k as u64).saturating_mul(2).saturating_add(1);
            let rem = if period > 0 {
                (time_term.saturating_mul(freq_term)) % period
            } else {
                0
            };
            acc += xk * MathF::cos(factor * (rem as f32));
        }
        *dst = if acc == 0.0f32 {
            f32::from_bits(0)
        } else {
            acc
        };
    }
}

/// 事前計算済み回転因子・ビット反転表を保持する高速 `O(N log N)` IMDCT エンジンです。
///
/// 対応ブロック長 `N` は `64, 128, 256, 512, 1024, 2048, 4096, 8192`。
/// 演算は `dotrs::System::MathF::sin_cos` と固定順 IEEE-754 四則演算のみで FMA 非依存です。
#[derive(Clone, Debug)]
pub struct VorbisImdct {
    block_size: usize,
    m: usize,
    log2_m: u32,
    pre_twiddle: Vec<(f32, f32)>,
    fft_twiddle: Vec<(f32, f32)>,
    post_twiddle: Vec<(f32, f32)>,
    bit_rev: Vec<u16>,
}

impl VorbisImdct {
    /// 指定ブロック長 `N`（`64..=8192` の 2 のべき乗）向けに回転因子を事前計算して構築します。
    pub fn create(block_size: usize) -> CodecResult<Self> {
        if !(64..=8192).contains(&block_size) || !block_size.is_power_of_two() {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis IMDCT ブロック長は 64..=8192 の 2 のべき乗である必要があります",
            ));
        }
        let m = block_size / 4;
        let log2_m = m.trailing_zeros();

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

    /// ヒープ確保ゼロで IMDCT を実行し、`out_y[..N]` へ時間領域波形を出力します。
    pub fn transform(
        &self,
        spectrum: &[f32],
        work_re: &mut [f32],
        work_im: &mut [f32],
        work_c: &mut [f32],
        out_y: &mut [f32],
    ) {
        let m = self.m;
        let half_n = m.saturating_mul(2);
        if spectrum.len() < half_n
            || work_re.len() < m
            || work_im.len() < m
            || work_c.len() < half_n
            || out_y.len() < self.block_size
        {
            return;
        }

        // 1. Pre-twiddle ＋ ビット反転並べ替え
        for q in 0..m {
            let x0 = spectrum.get(q.saturating_mul(2)).copied().unwrap_or(0.0f32);
            let x1_idx = half_n.saturating_sub(1).saturating_sub(q.saturating_mul(2));
            let x1 = spectrum.get(x1_idx).copied().unwrap_or(0.0f32);
            let (cq, sq) = self.pre_twiddle.get(q).copied().unwrap_or((1.0f32, 0.0f32));
            let dst = self.bit_rev.get(q).copied().unwrap_or(0) as usize;
            if let Some(re_slot) = work_re.get_mut(dst) {
                *re_slot = (x0 * cq) + (x1 * sq);
            }
            if let Some(im_slot) = work_im.get_mut(dst) {
                *im_slot = (x0 * sq) - (x1 * cq);
            }
        }

        // 2. In-place Radix-2 DIT +i 複素 FFT（非正規化）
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
                    let tr = (vr * wr) - (vi * wi);
                    let ti = (vr * wi) + (vi * wr);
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

        // 3. Post-twiddle
        for r in 0..m {
            let re = work_re.get(r).copied().unwrap_or(0.0f32);
            let im = work_im.get(r).copied().unwrap_or(0.0f32);
            let (dr, er) = self
                .post_twiddle
                .get(r)
                .copied()
                .unwrap_or((1.0f32, 0.0f32));
            let even_idx = r.saturating_mul(2);
            let odd_idx = half_n.saturating_sub(1).saturating_sub(even_idx);
            if let Some(dst) = work_c.get_mut(even_idx) {
                *dst = (re * dr) - (im * er);
            }
            if let Some(dst) = work_c.get_mut(odd_idx) {
                *dst = (re * er) + (im * dr);
            }
        }

        // 4. 対称展開（Spec 定義式と符号・位相・スケール 1.0 完全一致）
        for k in 0..m {
            let c_hi = work_c.get(m.saturating_add(k)).copied().unwrap_or(0.0f32);
            let c_lo_rev = work_c
                .get(m.saturating_sub(1).saturating_sub(k))
                .copied()
                .unwrap_or(0.0f32);
            let c_lo = work_c.get(k).copied().unwrap_or(0.0f32);
            if let Some(dst) = out_y.get_mut(k) {
                *dst = c_hi;
            }
            if let Some(dst) = out_y.get_mut(half_n.saturating_sub(1).saturating_sub(k)) {
                *dst = -c_hi;
            }
            if let Some(dst) = out_y.get_mut(half_n.saturating_add(k)) {
                *dst = -c_lo_rev;
            }
            if let Some(dst) = out_y.get_mut(m.saturating_mul(3).saturating_add(k)) {
                *dst = -c_lo;
            }
        }
    }
}

/// Vorbis スロープ半窓（長さ `half_n = N / 2`）を `MathF::sin` で生成します（Spec §1.3.2.2）。
pub fn compute_vorbis_window_slope(half_n: usize) -> Vec<f32> {
    let mut slope = Vec::with_capacity(half_n);
    if half_n == 0 {
        return slope;
    }
    let denom = 2.0f32 * (half_n as f32);
    for i in 0..half_n {
        let inner = MathF::sin(MathF::PI * ((i as f32) + 0.5f32) / denom);
        let val = MathF::sin(MathF::FRAC_PI_2 * (inner * inner));
        slope.push(val);
    }
    slope
}

/// 短ブロック `n0` と長ブロック `n1` の 2 組の Vorbis スロープ窓テーブルです。
#[derive(Clone, Debug)]
pub struct VorbisWindow {
    short_left: Vec<f32>,
    long_left: Vec<f32>,
    n0: usize,
    n1: usize,
}

impl VorbisWindow {
    /// 短・長ブロック長から事前計算済み窓テーブルを構築します。
    pub fn new(blocksize_0: u16, blocksize_1: u16) -> Self {
        let n0 = blocksize_0 as usize;
        let n1 = blocksize_1 as usize;
        Self {
            short_left: compute_vorbis_window_slope(n0 / 2),
            long_left: compute_vorbis_window_slope(n1 / 2),
            n0,
            n1,
        }
    }

    /// 指定ブロック長に対応する左スロープ半窓切片を返します。
    pub fn left_slope(&self, is_long: bool) -> &[f32] {
        if is_long {
            &self.long_left
        } else {
            &self.short_left
        }
    }

    /// 短ブロック長 `blocksize_0` を返します。
    pub const fn blocksize_0(&self) -> usize {
        self.n0
    }

    /// 長ブロック長 `blocksize_1` を返します。
    pub const fn blocksize_1(&self) -> usize {
        self.n1
    }
}

/// 長短 4 遷移に対応した Vorbis Overlap-Add 状態保持バッファです。
#[derive(Clone, Debug)]
pub struct VorbisOverlapState {
    channels: usize,
    max_half: usize,
    prev_right: Vec<Vec<f32>>,
    prev_blocksize: Option<u16>,
}

impl VorbisOverlapState {
    /// チャネル数と長ブロック長 `blocksize_1` から状態を初期化します。
    pub fn new(channels: usize, blocksize_1: u16) -> Self {
        let max_half = (blocksize_1 / 2) as usize;
        Self {
            channels,
            max_half,
            prev_right: vec![vec![0.0f32; max_half]; channels],
            prev_blocksize: None,
        }
    }

    /// シークや連鎖ストリーム切替時に過去ブロック状態を消去します。
    pub fn reset(&mut self) {
        self.prev_blocksize = None;
        for ch_buf in &mut self.prev_right {
            for slot in ch_buf.iter_mut() {
                *slot = 0.0f32;
            }
        }
    }

    /// 前ブロック長が記録されているかを返します。
    pub const fn has_prev(&self) -> bool {
        self.prev_blocksize.is_some()
    }

    /// 前回ブロック長と今回ブロック長から今回出力されるフレーム数を返します。
    pub const fn frames_for_block(&self, curr_blocksize: u16) -> usize {
        match self.prev_blocksize {
            Some(prev) => ((prev as usize).saturating_add(curr_blocksize as usize)) / 4,
            None => 0,
        }
    }

    /// 未窓掛け IMDCT 出力 `curr_imdct[c][..curr_n]` を Overlap-Add 合成し、インターリーブ PCM を出力します。
    ///
    /// 初回ブロックは `prev_right` への保存のみを行い `0` を返します。
    pub fn overlap_add(
        &mut self,
        window: &VorbisWindow,
        curr_blocksize: u16,
        curr_imdct: &[Vec<f32>],
        out_interleaved: &mut Vec<f32>,
    ) -> usize {
        let curr_n = curr_blocksize as usize;
        let curr_half = curr_n / 2;
        let ch = self.channels;

        let Some(prev_bs) = self.prev_blocksize else {
            for c in 0..ch {
                if let (Some(src), Some(dst)) = (
                    curr_imdct.get(c).and_then(|v| v.get(curr_half..curr_n)),
                    self.prev_right
                        .get_mut(c)
                        .and_then(|v| v.get_mut(..curr_half)),
                ) {
                    dst.copy_from_slice(src);
                }
            }
            self.prev_blocksize = Some(curr_blocksize);
            return 0;
        };

        let prev_n = prev_bs as usize;
        let prev_half = prev_n / 2;
        let out_frames = (prev_n.saturating_add(curr_n)) / 4;
        let start_out = out_interleaved.len();
        out_interleaved.resize(
            start_out.saturating_add(out_frames.saturating_mul(ch)),
            0.0f32,
        );

        let n0 = window.blocksize_0();
        let n1 = window.blocksize_1();
        let short_left = window.left_slope(false);
        let long_left = window.left_slope(true);

        if prev_n == curr_n {
            // Short->Short または Long->Long
            let slope = if curr_n == n1 && n1 != n0 {
                long_left
            } else {
                short_left
            };
            let ov_len = curr_half;
            for c in 0..ch {
                let prev_buf = self.prev_right.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
                let curr_buf = curr_imdct.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
                for i in 0..ov_len {
                    let wl = slope.get(i).copied().unwrap_or(0.0f32);
                    let wr = slope
                        .get(ov_len.saturating_sub(1).saturating_sub(i))
                        .copied()
                        .unwrap_or(0.0f32);
                    let pv = prev_buf.get(i).copied().unwrap_or(0.0f32);
                    let cv = curr_buf.get(i).copied().unwrap_or(0.0f32);
                    let sample = sanitize_f32((pv * wr) + (cv * wl));
                    let out_idx = start_out
                        .saturating_add(i.saturating_mul(ch))
                        .saturating_add(c);
                    if let Some(dst) = out_interleaved.get_mut(out_idx) {
                        *dst = sample;
                    }
                }
            }
        } else if prev_n < curr_n {
            // Short(n0) -> Long(n1)
            let ov_len = prev_half; // n0 / 2
            let curr_left_skip = (curr_n.saturating_sub(prev_n)) / 4; // n1/4 - n0/4
            let flat_len = curr_left_skip; // (n1 - n0) / 4
            for c in 0..ch {
                let prev_buf = self.prev_right.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
                let curr_buf = curr_imdct.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
                for i in 0..ov_len {
                    let wl = short_left.get(i).copied().unwrap_or(0.0f32);
                    let wr = short_left
                        .get(ov_len.saturating_sub(1).saturating_sub(i))
                        .copied()
                        .unwrap_or(0.0f32);
                    let pv = prev_buf.get(i).copied().unwrap_or(0.0f32);
                    let cv = curr_buf
                        .get(curr_left_skip.saturating_add(i))
                        .copied()
                        .unwrap_or(0.0f32);
                    let sample = sanitize_f32((pv * wr) + (cv * wl));
                    let out_idx = start_out
                        .saturating_add(i.saturating_mul(ch))
                        .saturating_add(c);
                    if let Some(dst) = out_interleaved.get_mut(out_idx) {
                        *dst = sample;
                    }
                }
                for i in 0..flat_len {
                    let cv = curr_buf
                        .get(curr_left_skip.saturating_add(ov_len).saturating_add(i))
                        .copied()
                        .unwrap_or(0.0f32);
                    let frame = ov_len.saturating_add(i);
                    let out_idx = start_out
                        .saturating_add(frame.saturating_mul(ch))
                        .saturating_add(c);
                    if let Some(dst) = out_interleaved.get_mut(out_idx) {
                        *dst = sanitize_f32(cv);
                    }
                }
            }
        } else {
            // Long(n1) -> Short(n0)
            let ov_len = curr_half; // n0 / 2
            let flat_len = (prev_n.saturating_sub(curr_n)) / 4; // n1/4 - n0/4
            for c in 0..ch {
                let prev_buf = self.prev_right.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
                let curr_buf = curr_imdct.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
                for i in 0..flat_len {
                    let pv = prev_buf.get(i).copied().unwrap_or(0.0f32);
                    let out_idx = start_out
                        .saturating_add(i.saturating_mul(ch))
                        .saturating_add(c);
                    if let Some(dst) = out_interleaved.get_mut(out_idx) {
                        *dst = sanitize_f32(pv);
                    }
                }
                for i in 0..ov_len {
                    let wl = short_left.get(i).copied().unwrap_or(0.0f32);
                    let wr = short_left
                        .get(ov_len.saturating_sub(1).saturating_sub(i))
                        .copied()
                        .unwrap_or(0.0f32);
                    let pv = prev_buf
                        .get(flat_len.saturating_add(i))
                        .copied()
                        .unwrap_or(0.0f32);
                    let cv = curr_buf.get(i).copied().unwrap_or(0.0f32);
                    let sample = sanitize_f32((pv * wr) + (cv * wl));
                    let frame = flat_len.saturating_add(i);
                    let out_idx = start_out
                        .saturating_add(frame.saturating_mul(ch))
                        .saturating_add(c);
                    if let Some(dst) = out_interleaved.get_mut(out_idx) {
                        *dst = sample;
                    }
                }
            }
        }

        // 次ブロック向けに右半分（未窓掛け）を保持
        for c in 0..ch {
            if let (Some(src), Some(dst)) = (
                curr_imdct.get(c).and_then(|v| v.get(curr_half..curr_n)),
                self.prev_right
                    .get_mut(c)
                    .and_then(|v| v.get_mut(..curr_half)),
            ) {
                dst.copy_from_slice(src);
            }
            if curr_half < self.max_half
                && let Some(tail) = self
                    .prev_right
                    .get_mut(c)
                    .and_then(|v| v.get_mut(curr_half..self.max_half))
            {
                tail.fill(0.0f32);
            }
        }
        self.prev_blocksize = Some(curr_blocksize);
        out_frames
    }
}
