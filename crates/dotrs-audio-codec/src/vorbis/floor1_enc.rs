//! Xiph.Org Vorbis I Floor Type 1 包絡フィッティング・予測差分符号化・同一曲線再合成です。

use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::vorbis::bitwriter::VorbisBitWriter;
use crate::vorbis::enc_codebooks::{CB_FLOOR1_DELTA, EncCodebook};
use crate::vorbis::floor1::{
    FLOOR1_INVERSE_DB_TABLE, VORBIS_FLOOR1_MAX_POSTS, VorbisFloor1, floor1_render_point,
};

const FLOOR1_RANGE: i32 = 256;
const FLOOR1_MAX_Y: i32 = 255;
const SILENCE_SPEC_THRESHOLD: f32 = 1.0e-7f32;
// 2D Lattice Coarse ブックの表現幅 [-4.0, +4.0] をステレオ結合 (最大 2 倍) 後も確実に下回る余裕係数
const MAX_NORM_RESIDUAL_PEAK: f32 = 1.85f32;

/// Vorbis I Floor 1 近傍線形予測差分 `delta` を算出する全単射エンコード関数です。
///
/// `VorbisFloor1::synthesize_from_post_y` のアンフォールド式と全 `range * range` 通りで厳密逆写像です。
pub const fn floor1_fold_delta(range: i32, predicted: i32, target_y: i32) -> i32 {
    let clamped_target = if target_y < 0 {
        0
    } else if target_y >= range {
        range - 1
    } else {
        target_y
    };
    let clamped_pred = if predicted < 0 {
        0
    } else if predicted >= range {
        range - 1
    } else {
        predicted
    };
    if clamped_target == clamped_pred {
        return 0;
    }
    let highroom = range - clamped_pred;
    let lowroom = clamped_pred;
    let min_room = if highroom < lowroom {
        highroom
    } else {
        lowroom
    };
    let diff = clamped_target - clamped_pred;
    if diff > 0 {
        if diff < min_room {
            diff * 2
        } else {
            clamped_target
        }
    } else {
        let adiff = -diff;
        if adiff <= min_room {
            adiff * 2 - 1
        } else {
            range - 1 - clamped_target
        }
    }
}

/// 振幅（線形）から `FLOOR1_INVERSE_DB_TABLE` 上で `val >= amp` となる最小の整数インデックスを返します。
pub fn floor1_quantize_amp_ceil(amp: f32) -> i32 {
    if !amp.is_finite() || amp <= 0.0f32 {
        return 0;
    }
    let mut lo = 0usize;
    let mut hi = FLOOR1_MAX_Y as usize;
    while lo < hi {
        let mid = lo.saturating_add(hi.saturating_sub(lo) / 2);
        let tbl = FLOOR1_INVERSE_DB_TABLE.get(mid).copied().unwrap_or(1.0f32);
        if tbl < amp {
            lo = mid.saturating_add(1);
        } else {
            hi = mid;
        }
    }
    lo as i32
}

fn bark_value(freq_hz: f32) -> f32 {
    13.1f32 * MathF::atan(0.00074f32 * freq_hz)
        + 2.24f32 * MathF::atan(0.000_000_018_5f32 * freq_hz * freq_hz)
        + 0.0001f32 * freq_hz
}

/// Bark 尺度で一意な内部節点を配置し、BFS 二分分割順で `x_posts` を生成します。
fn build_bark_posts(half_n: usize, sample_rate: u32) -> Vec<u16> {
    let target_internal = if half_n <= 32 {
        8usize
    } else if half_n <= 64 {
        10usize
    } else if half_n <= 128 {
        14usize
    } else {
        26usize
    };
    let nyquist = (sample_rate as f32) * 0.5f32;
    let max_bark = bark_value(nyquist).max(1.0f32);
    let mut sorted_inner: Vec<u16> = Vec::with_capacity(target_internal);
    let mut step = 1usize;
    while step <= target_internal {
        let frac = (step as f32) / ((target_internal.saturating_add(1)) as f32);
        let target_b = max_bark * frac;
        let mut lo = 1usize;
        let mut hi = half_n.saturating_sub(1);
        while lo < hi {
            let mid = lo.saturating_add(hi.saturating_sub(lo) / 2);
            let f = nyquist * (mid as f32) / (half_n as f32);
            if bark_value(f) < target_b {
                lo = mid.saturating_add(1);
            } else {
                hi = mid;
            }
        }
        let cand = lo as u16;
        if cand > 0 && (cand as usize) < half_n && !sorted_inner.contains(&cand) {
            sorted_inner.push(cand);
        }
        step = step.saturating_add(1);
    }

    // BFS 二分分割順に並べ替えることで近傍予測効率を高める
    let mut posts = Vec::with_capacity(sorted_inner.len().saturating_add(2));
    posts.push(0u16);
    posts.push(half_n as u16);
    if !sorted_inner.is_empty() {
        let mut queue: Vec<(usize, usize)> = Vec::with_capacity(sorted_inner.len());
        queue.push((0, sorted_inner.len()));
        let mut head = 0usize;
        while head < queue.len() {
            let (l, r) = queue.get(head).copied().unwrap_or((0, 0));
            head = head.saturating_add(1);
            if l >= r {
                continue;
            }
            let mid = l.saturating_add(r.saturating_sub(l) / 2);
            if let Some(&x) = sorted_inner.get(mid) {
                posts.push(x);
            }
            if l < mid {
                queue.push((l, mid));
            }
            if mid.saturating_add(1) < r {
                queue.push((mid.saturating_add(1), r));
            }
        }
    }
    posts
}

/// Floor Type 1 エンコーダ構成（Setup 書き出し・符号化・デコーダ同一曲線再合成を統合）。
#[derive(Clone, Debug)]
pub struct Floor1Encoder {
    rangebits: u8,
    half_n: usize,
    x_posts: Vec<u16>,
    decoder_model: VorbisFloor1,
}

impl Floor1Encoder {
    /// 指定半ブロック長 `half_n = blocksize / 2` とサンプルレートから Floor 1 構成を構築します。
    pub fn create(half_n: usize, sample_rate: u32) -> CodecResult<Self> {
        if !(32..=4_096).contains(&half_n) || !half_n.is_power_of_two() {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis Floor 1 の半ブロック長は 32..=4096 の 2 のべき乗である必要があります",
            ));
        }
        let rangebits = half_n.trailing_zeros() as u8;
        let x_posts = build_bark_posts(half_n, sample_rate);
        let decoder_model = VorbisFloor1::from_encoder_posts(rangebits, &x_posts)?;
        Ok(Self {
            rangebits,
            half_n,
            x_posts,
            decoder_model,
        })
    }

    /// X 座標ポスト総数を返します。
    pub fn values(&self) -> usize {
        self.x_posts.len()
    }

    /// 内部の `VorbisFloor1` 復号モデルを返します。
    pub const fn decoder_model(&self) -> &VorbisFloor1 {
        &self.decoder_model
    }

    /// Setup ヘッダ（Vorbis I §7.2.1）へこの Floor Type 1 定義を書き出します。
    pub fn write_to_setup(&self, bw: &mut VorbisBitWriter) {
        bw.write_bits(1, 16); // floor type = 1
        let internal_count = self.x_posts.len().saturating_sub(2);
        bw.write_bits(internal_count as u32, 5);
        for _ in 0..internal_count {
            bw.write_bits(0, 4); // class 0
        }
        // class 0: dim=1, subclasses=0, book=CB_FLOOR1_DELTA
        bw.write_bits(0, 3); // dim - 1 = 0
        bw.write_bits(0, 2); // subclasses = 0
        bw.write_bits((CB_FLOOR1_DELTA as u32).saturating_add(1), 8);
        bw.write_bits(0, 2); // multiplier - 1 = 0 (multiplier=1, range=256)
        bw.write_bits(self.rangebits as u32, 4);
        for &x in self.x_posts.iter().skip(2) {
            bw.write_bits(x as u32, self.rangebits);
        }
    }

    /// 目標レベル配列 `target_y` を近傍予測差分 `post_y` へフォールドします。
    fn fold_posts(
        &self,
        target_y: &[i32; VORBIS_FLOOR1_MAX_POSTS],
    ) -> [i32; VORBIS_FLOOR1_MAX_POSTS] {
        let count = self.decoder_model.values();
        let mut post_y = [0i32; VORBIS_FLOOR1_MAX_POSTS];
        if let (Some(d0), Some(&t0)) = (post_y.get_mut(0), target_y.first()) {
            *d0 = t0.clamp(0, FLOOR1_MAX_Y);
        }
        if let (Some(d1), Some(&t1)) = (post_y.get_mut(1), target_y.get(1)) {
            *d1 = t1.clamp(0, FLOOR1_MAX_Y);
        }
        let mut idx = 2usize;
        while idx < count {
            let lo = self.decoder_model.low_neighbor(idx);
            let hi = self.decoder_model.high_neighbor(idx);
            let x_lo = self.decoder_model.post_x(lo) as i32;
            let y_lo = target_y
                .get(lo)
                .copied()
                .unwrap_or(0)
                .clamp(0, FLOOR1_MAX_Y);
            let x_hi = self.decoder_model.post_x(hi) as i32;
            let y_hi = target_y
                .get(hi)
                .copied()
                .unwrap_or(0)
                .clamp(0, FLOOR1_MAX_Y);
            let x_i = self.decoder_model.post_x(idx) as i32;
            let predicted = floor1_render_point(x_lo, y_lo, x_hi, y_hi, x_i);
            let t_i = target_y.get(idx).copied().unwrap_or(predicted);
            if let Some(dst) = post_y.get_mut(idx) {
                *dst = floor1_fold_delta(FLOOR1_RANGE, predicted, t_i);
            }
            idx = idx.saturating_add(1);
        }
        post_y
    }

    /// 1 チャンネル分の MDCT スペクトルに Floor 1 包絡を当てはめ、ビット出力およびデコーダ再現曲線を返します。
    ///
    /// 完全無音時は `nonzero = 0` を出力して `Ok(false)` を返します。
    pub fn fit_and_encode(
        &self,
        bw: &mut VorbisBitWriter,
        cb_delta: &EncCodebook,
        spectrum: &[f32],
        out_floor: &mut [f32],
        scratch_db: &mut [u8],
    ) -> CodecResult<bool> {
        let half_n = self.half_n.min(spectrum.len()).min(out_floor.len());
        let mut max_abs = 0.0f32;
        for &v in spectrum.iter().take(half_n) {
            let av = MathF::abs(v);
            if av > max_abs {
                max_abs = av;
            }
        }
        if !max_abs.is_finite() || max_abs <= SILENCE_SPEC_THRESHOLD {
            bw.write_bit(0);
            for slot in out_floor.iter_mut() {
                *slot = 0.0f32;
            }
            return Ok(false);
        }

        // 各ポスト周辺の局所ピークと RMS から初期目標レベル target_y を決定
        let count = self.decoder_model.values();
        let mut target_y = [0i32; VORBIS_FLOOR1_MAX_POSTS];
        for i in 0..count {
            let xi = (self.decoder_model.post_x(i) as usize).min(half_n.saturating_sub(1));
            let win_r = if half_n <= 128 { 4usize } else { 8usize };
            let start = xi.saturating_sub(win_r);
            let end = xi.saturating_add(win_r).saturating_add(1).min(half_n);
            let mut local_peak = 0.0f32;
            let mut sum_sq = 0.0f32;
            let mut cnt = 0usize;
            for &v in spectrum.get(start..end).unwrap_or(&[]) {
                let av = MathF::abs(v);
                if av > local_peak {
                    local_peak = av;
                }
                sum_sq += v * v;
                cnt = cnt.saturating_add(1);
            }
            let rms = if cnt > 0 {
                MathF::sqrt(sum_sq / (cnt as f32))
            } else {
                0.0f32
            };
            let env_amp = (local_peak / MAX_NORM_RESIDUAL_PEAK)
                .max(rms)
                .max(1.0e-6f32);
            if let Some(dst) = target_y.get_mut(i) {
                *dst = floor1_quantize_amp_ceil(env_amp);
            }
        }

        // 近傍ポスト引き上げを最大 4 反復行い、全ビンで |X[k]| / F_dec[k] <= MAX_NORM_RESIDUAL_PEAK を保証
        let mut post_y = self.fold_posts(&target_y);
        for _ in 0..4 {
            self.decoder_model
                .synthesize_from_post_y(&post_y, out_floor, scratch_db);
            let mut adjusted = false;
            for k in 0..half_n {
                let ax = MathF::abs(spectrum.get(k).copied().unwrap_or(0.0f32));
                let fk = out_floor.get(k).copied().unwrap_or(0.0f32);
                if ax > fk * MAX_NORM_RESIDUAL_PEAK {
                    let needed_y = floor1_quantize_amp_ceil(ax / MAX_NORM_RESIDUAL_PEAK);
                    // k を挟む左右近傍ポスト（または直近ポスト）を引き上げる
                    let mut left_idx = 0usize;
                    let mut left_x = 0usize;
                    let mut right_idx = 1usize;
                    let mut right_x = half_n;
                    for i in 0..count {
                        let px = self.decoder_model.post_x(i) as usize;
                        if px <= k && px >= left_x {
                            left_x = px;
                            left_idx = i;
                        }
                        if px >= k && px <= right_x {
                            right_x = px;
                            right_idx = i;
                        }
                    }
                    if let Some(ly) = target_y.get_mut(left_idx)
                        && needed_y > *ly
                    {
                        *ly = needed_y;
                        adjusted = true;
                    }
                    if let Some(ry) = target_y.get_mut(right_idx)
                        && needed_y > *ry
                    {
                        *ry = needed_y;
                        adjusted = true;
                    }
                }
            }
            if !adjusted {
                break;
            }
            post_y = self.fold_posts(&target_y);
        }

        // 最終的なデコーダ再現曲線 F_dec を確定
        self.decoder_model
            .synthesize_from_post_y(&post_y, out_floor, scratch_db);

        // ビットストリームへ送出
        bw.write_bit(1);
        bw.write_bits(post_y.first().copied().unwrap_or(0) as u32, 8);
        bw.write_bits(post_y.get(1).copied().unwrap_or(0) as u32, 8);
        for &delta in post_y.iter().take(count).skip(2) {
            cb_delta.encode_symbol(bw, delta.clamp(0, FLOOR1_MAX_Y) as usize);
        }
        Ok(true)
    }
}
