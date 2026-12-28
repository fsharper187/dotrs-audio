//! Xiph.Org Vorbis I Square-Polar ステレオ結合および多段 2D Lattice VQ Residue 符号化です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::CodecResult;
use crate::vorbis::bitwriter::VorbisBitWriter;
use crate::vorbis::enc_codebooks::{
    CB_RESIDUE_CLASS, CB_RESIDUE_COARSE, CB_RESIDUE_FINE, CB_RESIDUE_MEDIUM, EncCodebook,
    VORBIS_ENC_CODEBOOK_COUNT,
};

/// Residue パーティションサイズ（2D Lattice VQ 次元 2 の倍数）。
pub const RESIDUE_ENC_PARTITION_SIZE: usize = 16;

/// Vorbis I 仕様 §4.3.5 Square-Polar ステレオ逆結合（`(M, A) -> (L, R)`）です。
#[inline]
pub fn vorbis_stereo_decouple(m: f32, a: f32) -> (f32, f32) {
    if m > 0.0f32 {
        if a > 0.0f32 { (m, m - a) } else { (m + a, m) }
    } else if a > 0.0f32 {
        (m, m + a)
    } else {
        (m - a, m)
    }
}

/// Vorbis I 仕様 §4.3.4 / §4.3.5 Square-Polar ステレオ順結合（`(L, R) -> (M, A)`）です。
///
/// `vorbis_stereo_decouple` の 4 象限・軸上を含む厳密逆写像です。
#[inline]
pub fn vorbis_stereo_couple(l: f32, r: f32) -> (f32, f32) {
    let abs_l = MathF::abs(l);
    let abs_r = MathF::abs(r);
    if abs_l >= abs_r {
        let m = l;
        let a = if m > 0.0f32 { m - r } else { r - m };
        (m, a)
    } else {
        let m = r;
        let a = if m > 0.0f32 { l - m } else { m - l };
        (m, a)
    }
}

/// Residue Type 1 / Type 2 エンコーダ設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResidueEncoder {
    is_type2: bool,
    end: u32,
}

impl ResidueEncoder {
    /// チャンネル数と半ブロック長 `half_n` から Residue 設定を構築します。
    ///
    /// 2ch ステレオは `Type 2`（インターリーブ結合）、1ch および 3..=8ch は `Type 1` を選択します。
    pub const fn new(channels: usize, half_n: usize) -> Self {
        let is_type2 = channels == 2;
        let end = if is_type2 {
            half_n.saturating_mul(2) as u32
        } else {
            half_n as u32
        };
        Self { is_type2, end }
    }

    /// `Type 2`（インターリーブ）かどうかを返します。
    pub const fn is_type2(&self) -> bool {
        self.is_type2
    }

    /// Setup ヘッダ（Vorbis I §8.6.1）へこの Residue 定義を書き出します。
    pub fn write_to_setup(&self, bw: &mut VorbisBitWriter) {
        let rtype = if self.is_type2 { 2u32 } else { 1u32 };
        bw.write_bits(rtype, 16);
        bw.write_bits(0, 24); // begin
        bw.write_bits(self.end, 24); // end
        bw.write_bits((RESIDUE_ENC_PARTITION_SIZE as u32).saturating_sub(1), 24);
        bw.write_bits(3, 6); // classifications - 1 = 3 (4 クラス)
        bw.write_bits(CB_RESIDUE_CLASS as u32, 8);

        // クラス 0..=3 の cascade マスク:
        // 0: スキップ (0b000), 1: Coarse (0b001), 2: Coarse+Medium (0b011), 3: Coarse+Medium+Fine (0b111)
        let cascades: [u8; 4] = [0b000, 0b001, 0b011, 0b111];
        for &casc in &cascades {
            bw.write_bits((casc & 0x07) as u32, 3);
            bw.write_bit(0); // high_bits = 0
        }
        // class 0: なし
        // class 1: stage0=Coarse
        bw.write_bits(CB_RESIDUE_COARSE as u32, 8);
        // class 2: stage0=Coarse, stage1=Medium
        bw.write_bits(CB_RESIDUE_COARSE as u32, 8);
        bw.write_bits(CB_RESIDUE_MEDIUM as u32, 8);
        // class 3: stage0=Coarse, stage1=Medium, stage2=Fine
        bw.write_bits(CB_RESIDUE_COARSE as u32, 8);
        bw.write_bits(CB_RESIDUE_MEDIUM as u32, 8);
        bw.write_bits(CB_RESIDUE_FINE as u32, 8);
    }
}

/// 品質パラメータ（`-0.1..=1.0`）に応じた各パーティションの量子化クラス（`0..=3`）を決定します。
fn classify_partition(part: &[f32], quality: f32, freq_ratio: f32, rel_energy_ratio: f32) -> usize {
    let mut peak = 0.0f32;
    for &v in part {
        let av = MathF::abs(v);
        if av > peak {
            peak = av;
        }
    }
    let q_norm = ((quality + 0.1f32) / 1.1f32).clamp(0.0f32, 1.0f32);
    // 品質に応じた帯域制限・量子化デッドゾーン
    let deadzone = 0.09f32 * (1.0f32 - q_norm) + 0.0005f32;
    let cutoff_ratio = 0.28f32 + q_norm * 0.72f32;
    if peak < deadzone || (freq_ratio > cutoff_ratio && rel_energy_ratio < 0.02f32) {
        return 0;
    }
    if q_norm < 0.22f32 {
        if peak > 0.20f32 && freq_ratio < 0.35f32 {
            2
        } else {
            1
        }
    } else if q_norm < 0.58f32 {
        if rel_energy_ratio > 0.08f32 || freq_ratio < 0.22f32 {
            3
        } else if freq_ratio < 0.65f32 {
            2
        } else {
            1
        }
    } else if freq_ratio <= 0.88f32 || rel_energy_ratio > 0.005f32 {
        3
    } else {
        2
    }
}

fn encode_partition_pass(bw: &mut VorbisBitWriter, cb: &EncCodebook, part_buf: &mut [f32]) {
    let mut i = 0usize;
    while i.saturating_add(1) < part_buf.len() {
        let v0 = part_buf.get(i).copied().unwrap_or(0.0f32);
        let v1 = part_buf.get(i.saturating_add(1)).copied().unwrap_or(0.0f32);
        let (r0, r1) = cb.quantize_encode_2d(bw, v0, v1);
        if let Some(d0) = part_buf.get_mut(i) {
            *d0 = v0 - r0;
        }
        if let Some(d1) = part_buf.get_mut(i.saturating_add(1)) {
            *d1 = v1 - r1;
        }
        i = i.saturating_add(2);
    }
}

/// Floor 除算・ステレオ結合・多段 2D Lattice VQ 符号化を実行してパケットへ追記します。
pub fn encode_residue_packet(
    bw: &mut VorbisBitWriter,
    books: &[EncCodebook; VORBIS_ENC_CODEBOOK_COUNT],
    res_cfg: &ResidueEncoder,
    channels: usize,
    half_n: usize,
    quality: f32,
    specs: &[Vec<f32>],
    floors: &[Vec<f32>],
    floor_used: &[bool],
) -> CodecResult<()> {
    let any_active = floor_used.iter().take(channels).any(|&u| u);
    if !any_active || half_n == 0 {
        return Ok(());
    }
    let Some(cb_class) = books.get(CB_RESIDUE_CLASS) else {
        return Ok(());
    };
    let (Some(cb_coarse), Some(cb_medium), Some(cb_fine)) = (
        books.get(CB_RESIDUE_COARSE),
        books.get(CB_RESIDUE_MEDIUM),
        books.get(CB_RESIDUE_FINE),
    ) else {
        return Ok(());
    };
    let stage_books = [cb_coarse, cb_medium, cb_fine];

    // Step 1: Floor 除算により正規化残差 u[c][k] を算出
    let mut norm = vec![vec![0.0f32; half_n]; channels];
    let mut max_floor_amp = 0.0f32;
    for c in 0..channels {
        if !floor_used.get(c).copied().unwrap_or(false) {
            continue;
        }
        let sp = specs.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
        let fl = floors.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
        let Some(dst) = norm.get_mut(c) else {
            continue;
        };
        for k in 0..half_n {
            let f = fl.get(k).copied().unwrap_or(0.0f32);
            if f > max_floor_amp {
                max_floor_amp = f;
            }
            if f > 0.0f32 {
                let s = sp.get(k).copied().unwrap_or(0.0f32);
                if let Some(slot) = dst.get_mut(k) {
                    *slot = (s / f).clamp(-4.0f32, 4.0f32);
                }
            }
        }
    }
    let max_floor_safe = max_floor_amp.max(1.0e-6f32);

    // Step 2: Type 2（2ch インターリーブ Square-Polar 結合）または Type 1（各チャンネル独立）
    if res_cfg.is_type2 && channels == 2 {
        let total = half_n.saturating_mul(2);
        let part_count = total / RESIDUE_ENC_PARTITION_SIZE;
        let mut inter = vec![0.0f32; total];
        let mut part_rel_energy = vec![0.0f32; part_count];

        for k in 0..half_n {
            let ul = norm.first().and_then(|v| v.get(k)).copied().unwrap_or(0.0);
            let ur = norm.get(1).and_then(|v| v.get(k)).copied().unwrap_or(0.0);
            let (m, a) = vorbis_stereo_couple(ul, ur);
            let row = k.saturating_mul(2);
            if let Some(d0) = inter.get_mut(row) {
                *d0 = m;
            }
            if let Some(d1) = inter.get_mut(row.saturating_add(1)) {
                *d1 = a;
            }
            let fl_l = floors
                .first()
                .and_then(|v| v.get(k))
                .copied()
                .unwrap_or(0.0);
            let fl_r = floors.get(1).and_then(|v| v.get(k)).copied().unwrap_or(0.0);
            let rel = (fl_l.max(fl_r)) / max_floor_safe;
            let p_idx = row / RESIDUE_ENC_PARTITION_SIZE;
            if let Some(pr) = part_rel_energy.get_mut(p_idx)
                && rel > *pr
            {
                *pr = rel;
            }
        }

        let mut classes = vec![0usize; part_count];
        for p in 0..part_count {
            let base = p.saturating_mul(RESIDUE_ENC_PARTITION_SIZE);
            let slice = inter
                .get(base..base.saturating_add(RESIDUE_ENC_PARTITION_SIZE))
                .unwrap_or(&[]);
            let freq_ratio = (p as f32) / (part_count.max(1) as f32);
            let rel = part_rel_energy.get(p).copied().unwrap_or(0.0);
            if let Some(dst) = classes.get_mut(p) {
                *dst = classify_partition(slice, quality, freq_ratio, rel);
            }
        }

        for pass in 0..3usize {
            let Some(&cb_stage) = stage_books.get(pass) else {
                break;
            };
            for p in 0..part_count {
                let cls = classes.get(p).copied().unwrap_or(0);
                if pass == 0 {
                    cb_class.encode_symbol(bw, cls);
                }
                if pass < cls {
                    let base = p.saturating_mul(RESIDUE_ENC_PARTITION_SIZE);
                    if let Some(part_mut) =
                        inter.get_mut(base..base.saturating_add(RESIDUE_ENC_PARTITION_SIZE))
                    {
                        encode_partition_pass(bw, cb_stage, part_mut);
                    }
                }
            }
        }
        return Ok(());
    }

    // Type 1: 有効チャンネルのみ（デコーダと厳密に pass -> partition -> active_ch 順）
    let active_chs: Vec<usize> = (0..channels)
        .filter(|&c| floor_used.get(c).copied().unwrap_or(false))
        .collect();
    let part_count = half_n / RESIDUE_ENC_PARTITION_SIZE;
    let mut classes = vec![vec![0usize; part_count]; active_chs.len()];

    for (j, &ch_idx) in active_chs.iter().enumerate() {
        let ch_norm = norm.get(ch_idx).map(|v| v.as_slice()).unwrap_or(&[]);
        let ch_fl = floors.get(ch_idx).map(|v| v.as_slice()).unwrap_or(&[]);
        for p in 0..part_count {
            let base = p.saturating_mul(RESIDUE_ENC_PARTITION_SIZE);
            let end = base.saturating_add(RESIDUE_ENC_PARTITION_SIZE);
            let slice = ch_norm.get(base..end).unwrap_or(&[]);
            let mut rel = 0.0f32;
            for &f in ch_fl.get(base..end).unwrap_or(&[]) {
                let r = f / max_floor_safe;
                if r > rel {
                    rel = r;
                }
            }
            let freq_ratio = (p as f32) / (part_count.max(1) as f32);
            if let Some(dst) = classes.get_mut(j).and_then(|v| v.get_mut(p)) {
                *dst = classify_partition(slice, quality, freq_ratio, rel);
            }
        }
    }

    for pass in 0..3usize {
        let Some(&cb_stage) = stage_books.get(pass) else {
            break;
        };
        for p in 0..part_count {
            if pass == 0 {
                for j in 0..active_chs.len() {
                    let cls = classes.get(j).and_then(|v| v.get(p)).copied().unwrap_or(0);
                    cb_class.encode_symbol(bw, cls);
                }
            }
            for (j, &ch_idx) in active_chs.iter().enumerate() {
                let cls = classes.get(j).and_then(|v| v.get(p)).copied().unwrap_or(0);
                if pass < cls {
                    let base = p.saturating_mul(RESIDUE_ENC_PARTITION_SIZE);
                    if let Some(part_mut) = norm.get_mut(ch_idx).and_then(|v| {
                        v.get_mut(base..base.saturating_add(RESIDUE_ENC_PARTITION_SIZE))
                    }) {
                        encode_partition_pass(bw, cb_stage, part_mut);
                    }
                }
            }
        }
    }
    Ok(())
}
