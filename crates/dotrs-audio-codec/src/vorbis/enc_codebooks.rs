//! Xiph.Org Vorbis I エンコーダ用完全ハフマン木コードブックおよび 2D Lattice VQ 量子化器です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::vorbis::bitwriter::{VorbisBitWriter, vorbis_float32_pack, vorbis_ilog_u32};

/// エンコーダが Setup パケットに格納するコードブック総数です。
pub const VORBIS_ENC_CODEBOOK_COUNT: usize = 5;

/// Book 0: Floor 1 予測差分スカラ帳（`dim=1`, `entries=256`, `lookup=0`）。
pub const CB_FLOOR1_DELTA: usize = 0;

/// Book 1: Residue パーティション分類スカラ帳（`dim=1`, `entries=4`, `lookup=0`）。
pub const CB_RESIDUE_CLASS: usize = 1;

/// Book 2: Residue Pass 0 Coarse Lattice VQ 帳（`dim=2`, `17x17=289`, `[-4.0, +4.0]`, step `0.5`）。
pub const CB_RESIDUE_COARSE: usize = 2;

/// Book 3: Residue Pass 1 Medium Lattice VQ 帳（`dim=2`, `17x17=289`, `[-0.25, +0.25]`, step `1/32`）。
pub const CB_RESIDUE_MEDIUM: usize = 3;

/// Book 4: Residue Pass 2 Fine Lattice VQ 帳（`dim=2`, `17x17=289`, `[-1/64, +1/64]`, step `1/512`）。
pub const CB_RESIDUE_FINE: usize = 4;

/// 2D Lattice VQ 1 軸あたりの基底数（`-8..=+8` の 17 値）。
pub const LATTICE_BASE: u32 = 17;

/// 2D Lattice VQ の総エントリ数（`17^2 = 289`）。
pub const LATTICE_ENTRIES: usize = 289;

/// エンコード用カノニカルハフマン符号表（LSB-first 送出用ビット反転済み符号語）。
#[derive(Clone, Debug)]
pub struct EncCodebook {
    dimensions: u16,
    entries: u32,
    lengths: Vec<u8>,
    codes_lsb: Vec<u32>,
    ordered: bool,
    lookup_type: u8,
    min_val: f32,
    delta_val: f32,
    inv_delta: f32,
    multiplicands: Vec<u16>,
}

/// Vorbis I §3.2.1 の空きプレフィックス割当規則に従い、MSB-first カノニカル符号語を生成します。
///
/// Kraft 等式を満たさない（過剰割当／未完）符号長列は `Err` を返します。
pub fn assign_canonical_codes_msb(lengths: &[u8]) -> CodecResult<Vec<u32>> {
    let mut used = 0usize;
    let mut single_idx = 0usize;
    let mut single_len = 0u8;
    for (i, &len) in lengths.iter().enumerate() {
        if len == 0 {
            continue;
        }
        if len > 32 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis エンコード用コードブック符号長が 32 を超過しています",
            ));
        }
        used = used.saturating_add(1);
        if used == 1 {
            single_idx = i;
            single_len = len;
        }
    }
    let mut codes = vec![0u32; lengths.len()];
    if used == 0 {
        return Ok(codes);
    }
    if used == 1 {
        if single_len != 1 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis 単一エントリ符号長は 1 である必要があります",
            ));
        }
        if let Some(dst) = codes.get_mut(single_idx) {
            *dst = 0;
        }
        return Ok(codes);
    }

    let mut avail: [Option<u32>; 33] = [None; 33];
    if let Some(root) = avail.first_mut() {
        *root = Some(0);
    }
    for (idx, &raw_len) in lengths.iter().enumerate() {
        if raw_len == 0 {
            continue;
        }
        let len = raw_len as usize;
        let mut found: Option<(usize, u32)> = None;
        let mut d = len;
        loop {
            if let Some(Some(prefix)) = avail.get(d).copied() {
                found = Some((d, prefix));
                break;
            }
            if d == 0 {
                break;
            }
            d = d.saturating_sub(1);
        }
        let Some((depth, prefix)) = found else {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis エンコード用ハフマン木が過剰割当です",
            ));
        };
        if let Some(slot) = avail.get_mut(depth) {
            *slot = None;
        }
        let shift = (len.saturating_sub(depth)) as u32;
        let code_msb = if shift == 32 {
            0u32
        } else {
            ((prefix as u64) << shift) as u32
        };
        let mut k = depth.saturating_add(1);
        while k <= len {
            let k_shift = (k.saturating_sub(depth)) as u32;
            let right_prefix = (((prefix as u64) << k_shift) | 1u64) as u32;
            if let Some(slot) = avail.get_mut(k) {
                *slot = Some(right_prefix);
            }
            k = k.saturating_add(1);
        }
        if let Some(dst) = codes.get_mut(idx) {
            *dst = code_msb;
        }
    }
    if avail.iter().any(Option::is_some) {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "Vorbis エンコード用ハフマン木が未完（Kraft 和 < 1）です",
        ));
    }
    Ok(codes)
}

fn reverse_code_lsb(code_msb: u32, len: u8) -> u32 {
    if len == 0 {
        0
    } else {
        code_msb.reverse_bits() >> (32u8.saturating_sub(len))
    }
}

impl EncCodebook {
    fn from_scalar_spec(lengths: Vec<u8>, ordered: bool) -> CodecResult<Self> {
        let codes_msb = assign_canonical_codes_msb(&lengths)?;
        let codes_lsb = lengths
            .iter()
            .zip(codes_msb.iter())
            .map(|(&l, &c)| reverse_code_lsb(c, l))
            .collect();
        let entries = lengths.len() as u32;
        Ok(Self {
            dimensions: 1,
            entries,
            lengths,
            codes_lsb,
            ordered,
            lookup_type: 0,
            min_val: 0.0,
            delta_val: 0.0,
            inv_delta: 0.0,
            multiplicands: Vec::new(),
        })
    }

    fn from_lattice_2d(lengths: Vec<u8>, min_val: f32, delta_val: f32) -> CodecResult<Self> {
        let codes_msb = assign_canonical_codes_msb(&lengths)?;
        let codes_lsb = lengths
            .iter()
            .zip(codes_msb.iter())
            .map(|(&l, &c)| reverse_code_lsb(c, l))
            .collect();
        let multiplicands: Vec<u16> = (0..LATTICE_BASE).map(|i| i as u16).collect();
        Ok(Self {
            dimensions: 2,
            entries: lengths.len() as u32,
            lengths,
            codes_lsb,
            ordered: false,
            lookup_type: 1,
            min_val,
            delta_val,
            inv_delta: 1.0f32 / delta_val,
            multiplicands,
        })
    }

    /// 符号長列を返します。
    pub fn lengths(&self) -> &[u8] {
        &self.lengths
    }

    /// VQ Lookup 種別（`0`=None, `1`=Lattice）を返します。
    pub const fn lookup_type(&self) -> u8 {
        self.lookup_type
    }

    /// エントリ数を返します。
    pub const fn entries(&self) -> u32 {
        self.entries
    }

    /// 指定シンボル番号を LSB-first でビットライターへ高速出力します。
    #[inline]
    pub fn encode_symbol(&self, bw: &mut VorbisBitWriter, sym: usize) {
        if let (Some(&code_lsb), Some(&len)) = (self.codes_lsb.get(sym), self.lengths.get(sym)) {
            bw.write_bits(code_lsb, len);
        }
    }

    /// 2 次元残差 `(v0, v1)` を `O(1)` 格子量子化して符号出し、再構成値を返します。
    #[inline]
    pub fn quantize_encode_2d(&self, bw: &mut VorbisBitWriter, v0: f32, v1: f32) -> (f32, f32) {
        let max_q = (LATTICE_BASE.saturating_sub(1)) as f32;
        let q0 = MathF::round((v0 - self.min_val) * self.inv_delta).clamp(0.0f32, max_q) as u32;
        let q1 = MathF::round((v1 - self.min_val) * self.inv_delta).clamp(0.0f32, max_q) as u32;
        let entry = q0.saturating_add(q1.saturating_mul(LATTICE_BASE)) as usize;
        self.encode_symbol(bw, entry);
        let r0 = self.min_val + (q0 as f32) * self.delta_val;
        let r1 = self.min_val + (q1 as f32) * self.delta_val;
        (r0, r1)
    }

    /// Setup ヘッダ（Vorbis I §3.2）へこのコードブック定義を書き出します。
    pub fn write_to_setup(&self, bw: &mut VorbisBitWriter) {
        bw.write_bits(0x564342, 24);
        bw.write_bits(self.dimensions as u32, 16);
        bw.write_bits(self.entries, 24);

        if self.ordered {
            bw.write_bit(1);
            let first_len = self.lengths.first().copied().unwrap_or(1);
            bw.write_bits(first_len.saturating_sub(1) as u32, 5);
            let mut cur_len = first_len;
            let mut idx = 0usize;
            while idx < self.lengths.len() {
                let mut count = 0u32;
                while idx.saturating_add(count as usize) < self.lengths.len() {
                    let l = self
                        .lengths
                        .get(idx.saturating_add(count as usize))
                        .copied()
                        .unwrap_or(0);
                    if l != cur_len {
                        break;
                    }
                    count = count.saturating_add(1);
                }
                let rem = self.entries.saturating_sub(idx as u32);
                let bits = vorbis_ilog_u32(rem);
                bw.write_bits(count, bits);
                idx = idx.saturating_add(count as usize);
                cur_len = cur_len.saturating_add(1);
            }
        } else {
            bw.write_bit(0);
            bw.write_bit(0);
            for &len in &self.lengths {
                bw.write_bits(len.saturating_sub(1) as u32, 5);
            }
        }

        bw.write_bits(self.lookup_type as u32, 4);
        if self.lookup_type == 1 {
            bw.write_bits(vorbis_float32_pack(self.min_val), 32);
            bw.write_bits(vorbis_float32_pack(self.delta_val), 32);
            // multiplicands は 0..=16 なので 5 ビット（value_bits - 1 = 4）
            let max_mult = self.multiplicands.iter().copied().max().unwrap_or(0);
            let value_bits = vorbis_ilog_u32(max_mult as u32).max(1);
            bw.write_bits(value_bits.saturating_sub(1) as u32, 4);
            bw.write_bit(0);
            for &m in &self.multiplicands {
                bw.write_bits(m as u32, value_bits);
            }
        }
    }
}

/// Floor 1 予測差分用 256 エントリ完全木符号長列（単調非減少・Ordered、Kraft 和 = 1）。
fn floor1_delta_lengths() -> Vec<u8> {
    let mut lengths = Vec::with_capacity(256);
    lengths.resize(1, 2u8);
    lengths.resize(1 + 2, 3u8);
    lengths.resize(1 + 2 + 4, 4u8);
    lengths.resize(1 + 2 + 4 + 8, 6u8);
    lengths.resize(1 + 2 + 4 + 8 + 16, 8u8);
    lengths.resize(1 + 2 + 4 + 8 + 16 + 32, 10u8);
    lengths.resize(1 + 2 + 4 + 8 + 16 + 32 + 63, 12u8);
    lengths.resize(256, 13u8);
    lengths
}

/// 17x17 2D Lattice VQ 用完全木符号長列（中心 (8, 8) からのマンハッタン距離順、Kraft 和 = 1）。
fn lattice_2d_lengths() -> Vec<u8> {
    let mut lengths = vec![10u8; LATTICE_ENTRIES];
    let mut outer: Vec<(u32, usize)> = Vec::with_capacity(248);
    for q1 in 0..LATTICE_BASE {
        for q0 in 0..LATTICE_BASE {
            let entry = q0.saturating_add(q1.saturating_mul(LATTICE_BASE)) as usize;
            let d0 = q0.abs_diff(8);
            let d1 = q1.abs_diff(8);
            let dist = d0.saturating_add(d1);
            let assigned = match dist {
                0 => Some(2u8),
                1 => Some(4u8),
                2 => Some(6u8),
                3 => Some(7u8),
                4 => Some(8u8),
                _ => None,
            };
            if let Some(len) = assigned {
                if let Some(dst) = lengths.get_mut(entry) {
                    *dst = len;
                }
            } else {
                outer.push((dist, entry));
            }
        }
    }
    outer.sort_unstable();
    // 残り 248 件: 先頭 200 件 = 長 10, 末尾 48 件 = 長 11
    for &(_, entry) in outer.iter().skip(200) {
        if let Some(dst) = lengths.get_mut(entry) {
            *dst = 11u8;
        }
    }
    lengths
}

/// エンコーダで使用する全 5 個の完全ハフマン木コードブックを生成します。
pub fn build_encoder_codebooks() -> CodecResult<[EncCodebook; VORBIS_ENC_CODEBOOK_COUNT]> {
    let lat_lens = lattice_2d_lengths();
    let cb0 = EncCodebook::from_scalar_spec(floor1_delta_lengths(), true)?;
    let cb1 = EncCodebook::from_scalar_spec(vec![1u8, 2, 3, 3], true)?;
    let cb2 = EncCodebook::from_lattice_2d(lat_lens.clone(), -4.0f32, 0.5f32)?;
    let cb3 = EncCodebook::from_lattice_2d(lat_lens.clone(), -0.25f32, 1.0f32 / 32.0f32)?;
    let cb4 = EncCodebook::from_lattice_2d(lat_lens, -1.0f32 / 64.0f32, 1.0f32 / 512.0f32)?;
    Ok([cb0, cb1, cb2, cb3, cb4])
}
