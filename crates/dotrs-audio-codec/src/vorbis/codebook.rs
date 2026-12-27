//! Xiph.Org Vorbis I 仕様 §3 コードブック（疎/密カノニカルハフマン木・VQ Lookup 1/2）です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;
use crate::vorbis::bitreader::{
    VorbisBitReader, lookup1_values, vorbis_float32_unpack, vorbis_ilog,
};

/// Vorbis I コードブック先頭 24-bit 同期パターン（`"BCV"` = `0x564342`）。
pub const VORBIS_CODEBOOK_SYNC: u32 = 0x564342;

const MAX_CODEBOOK_ENTRIES: u32 = 262_144;
const LEAF_BIT: u32 = 0x8000_0000;
const EMPTY_SLOT: u32 = 0xFFFF_FFFF;

/// Vorbis I VQ ルックアップ方式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VorbisLookupType {
    /// スカラー専用（VQ ベクトル展開なし）。
    None,
    /// Lookup Type 1（格子状乗数テーブル VQ）。
    Lattice,
    /// Lookup Type 2（直接乗数テーブル VQ）。
    Direct,
}

#[derive(Clone, Copy, Debug)]
struct HuffNode {
    branch0: u32,
    branch1: u32,
}

#[derive(Clone, Debug)]
enum HuffTree {
    Empty,
    Single(u32),
    Binary(Vec<HuffNode>),
}

/// Vorbis I コードブック（ハフマン復号木および VQ 逆量子化パラメータ）です。
#[derive(Clone, Debug)]
pub struct VorbisCodebook {
    dimensions: u16,
    entries: u32,
    tree: HuffTree,
    lookup_type: VorbisLookupType,
    minimum_value: f32,
    delta_value: f32,
    sequence_p: bool,
    lookup_values: usize,
    multiplicands: Vec<u16>,
}

fn insert_huffman_code(
    nodes: &mut Vec<HuffNode>,
    code: u32,
    len: u8,
    entry: u32,
) -> CodecResult<()> {
    let mut node_idx = 0usize;
    let mut step = len;
    while step > 1 {
        step = step.saturating_sub(1);
        let bit = (code >> step) & 1;
        let next_val = {
            let Some(node) = nodes.get(node_idx) else {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis ハフマン木ノード参照が範囲外です",
                ));
            };
            if bit == 0 { node.branch0 } else { node.branch1 }
        };
        if next_val == EMPTY_SLOT {
            let new_idx = nodes.len();
            if new_idx >= (LEAF_BIT as usize) {
                return Err(CodecError::new(
                    CodecErrorKind::QuotaExceeded,
                    "Vorbis ハフマン木ノード数が上限を超過しました",
                ));
            }
            nodes.push(HuffNode {
                branch0: EMPTY_SLOT,
                branch1: EMPTY_SLOT,
            });
            let Some(parent) = nodes.get_mut(node_idx) else {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
            };
            if bit == 0 {
                parent.branch0 = new_idx as u32;
            } else {
                parent.branch1 = new_idx as u32;
            }
            node_idx = new_idx;
        } else if (next_val & LEAF_BIT) != 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis ハフマン木に過剰割当（プレフィックス衝突）が検出されました",
            ));
        } else {
            node_idx = next_val as usize;
        }
    }

    let last_bit = code & 1;
    let Some(parent) = nodes.get_mut(node_idx) else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    };
    let slot = if last_bit == 0 {
        &mut parent.branch0
    } else {
        &mut parent.branch1
    };
    if *slot != EMPTY_SLOT {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "Vorbis ハフマン木の葉スロットが衝突しました",
        ));
    }
    *slot = LEAF_BIT | entry;
    Ok(())
}

fn build_huffman_tree(lengths: &[u8]) -> CodecResult<HuffTree> {
    let mut used_count = 0usize;
    let mut single_entry = 0u32;
    let mut single_len = 0u8;

    for (idx, &len) in lengths.iter().enumerate() {
        if len == 0 {
            continue;
        }
        if len > 32 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis コードブック符号長が 32 ビットを超過しています",
            ));
        }
        used_count = used_count.saturating_add(1);
        if used_count == 1 {
            single_entry = idx as u32;
            single_len = len;
        }
    }

    if used_count == 0 {
        return Ok(HuffTree::Empty);
    }
    if used_count == 1 {
        if single_len != 1 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis 単一エントリコードブックの符号長は 1 である必要があります",
            ));
        }
        return Ok(HuffTree::Single(single_entry));
    }

    // Spec §3.2.1 空きプレフィックス配列（avail[d] = 深さ d の未使用 MSB-first プレフィックス）
    let mut avail: [Option<u32>; 33] = [None; 33];
    if let Some(root_slot) = avail.first_mut() {
        *root_slot = Some(0);
    }

    let node_cap = used_count.saturating_mul(2).min(65_536);
    let mut nodes: Vec<HuffNode> = Vec::with_capacity(node_cap);
    nodes.push(HuffNode {
        branch0: EMPTY_SLOT,
        branch1: EMPTY_SLOT,
    });

    for (idx, &raw_len) in lengths.iter().enumerate() {
        if raw_len == 0 {
            continue;
        }
        let len = raw_len as usize;
        let mut found_depth: Option<(usize, u32)> = None;
        let mut d = len;
        loop {
            if let Some(Some(prefix)) = avail.get(d).copied() {
                found_depth = Some((d, prefix));
                break;
            }
            if d == 0 {
                break;
            }
            d = d.saturating_sub(1);
        }

        let Some((depth, prefix)) = found_depth else {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis ハフマン木が過剰割当（oversubscribed）です",
            ));
        };
        if let Some(slot) = avail.get_mut(depth) {
            *slot = None;
        }

        let shift = (len.saturating_sub(depth)) as u32;
        let code = if shift == 32 {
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

        insert_huffman_code(&mut nodes, code, raw_len, idx as u32)?;
    }

    if avail.iter().any(Option::is_some) {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "Vorbis ハフマン木が未完（undersubscribed）です",
        ));
    }

    Ok(HuffTree::Binary(nodes))
}

fn read_codeword_lengths(br: &mut VorbisBitReader<'_>, entries: u32) -> CodecResult<Vec<u8>> {
    let entries_usize = entries as usize;
    let ordered = br
        .read_bit()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;

    if ordered == 0 {
        let sparse = br
            .read_bool()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        if !sparse && br.remaining_bits() < entries_usize.saturating_mul(5) {
            return Err(CodecError::new(
                CodecErrorKind::UnexpectedEof,
                "Vorbis コードブック符号長データ長が不足しています",
            ));
        }
        let mut lengths = Vec::with_capacity(entries_usize.min(65_536));
        for _ in 0..entries_usize {
            if sparse {
                let flag = br
                    .read_bool()
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                if flag {
                    let len = br
                        .read_bits(5)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                        as u8;
                    lengths.push(len.saturating_add(1));
                } else {
                    lengths.push(0);
                }
            } else {
                let len = br
                    .read_bits(5)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                    as u8;
                lengths.push(len.saturating_add(1));
            }
        }
        return Ok(lengths);
    }

    let mut cur_len =
        (br.read_bits(5)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))? as u8)
            .saturating_add(1);
    let mut cur_entry = 0u32;
    let mut lengths = Vec::with_capacity(entries_usize.min(65_536));
    while cur_entry < entries {
        if cur_len > 32 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Ordered コードブック符号長が上限 32 を超過しました",
            ));
        }
        let rem = entries.saturating_sub(cur_entry);
        let bits = vorbis_ilog(rem as i64);
        let number = br
            .read_bits(bits)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        if number > rem {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Ordered コードブックの件数が総エントリ数を超過しました",
            ));
        }
        for _ in 0..number {
            lengths.push(cur_len);
        }
        cur_entry = cur_entry.saturating_add(number);
        cur_len = cur_len.saturating_add(1);
    }
    Ok(lengths)
}

impl VorbisCodebook {
    /// Setup パケットの現在ビット位置から 1 個のコードブックを解析します。
    pub fn parse(br: &mut VorbisBitReader<'_>, quota: &CodecQuota) -> CodecResult<Self> {
        let sync = br
            .read_bits(24)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        if sync != VORBIS_CODEBOOK_SYNC {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis コードブックの同期パターン 0x564342 が一致しません",
            ));
        }
        let dimensions = br
            .read_bits(16)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u16;
        let entries = br
            .read_bits(24)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        if entries > MAX_CODEBOOK_ENTRIES {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "Vorbis コードブックのエントリ数が上限を超過しました",
            ));
        }
        let entry_alloc = (entries as usize)
            .checked_mul(4)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        quota.validate_decode_alloc_bytes(entry_alloc)?;

        let lengths = read_codeword_lengths(br, entries)?;
        let tree = build_huffman_tree(&lengths)?;

        let lookup_raw = br
            .read_bits(4)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        let (lookup_type, minimum_value, delta_value, sequence_p, lookup_values, multiplicands) =
            match lookup_raw {
                0 => (VorbisLookupType::None, 0.0, 0.0, false, 0, Vec::new()),
                1 | 2 => {
                    if dimensions == 0 {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "Vorbis VQ コードブックの次元数が 0 です",
                        ));
                    }
                    let min_raw = br
                        .read_bits(32)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                    let delta_raw = br
                        .read_bits(32)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                    let min_val = vorbis_float32_unpack(min_raw);
                    let delta_val = vorbis_float32_unpack(delta_raw);
                    if !min_val.is_finite() || !delta_val.is_finite() {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "Vorbis VQ コードブックの浮動小数パラメータが非有限値です",
                        ));
                    }
                    let value_bits = (br
                        .read_bits(4)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                        as u8)
                        .saturating_add(1);
                    let seq_p = br
                        .read_bool()
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                    let lv = if lookup_raw == 1 {
                        lookup1_values(entries, dimensions) as usize
                    } else {
                        (entries as usize)
                            .checked_mul(dimensions as usize)
                            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?
                    };
                    if entries > 0 && lv == 0 {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "Vorbis VQ 乗数テーブル長が 0 です",
                        ));
                    }
                    let need_bits = lv
                        .checked_mul(value_bits as usize)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
                    if need_bits > br.remaining_bits() {
                        return Err(CodecError::new(
                            CodecErrorKind::UnexpectedEof,
                            "Vorbis VQ 乗数テーブルのビット数が不足しています",
                        ));
                    }
                    let mult_bytes = lv
                        .checked_mul(2)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
                    quota.validate_decode_alloc_bytes(mult_bytes)?;
                    let mut mults = Vec::with_capacity(lv);
                    for _ in 0..lv {
                        let m = br
                            .read_bits(value_bits)
                            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                            as u16;
                        mults.push(m);
                    }
                    let lt = if lookup_raw == 1 {
                        VorbisLookupType::Lattice
                    } else {
                        VorbisLookupType::Direct
                    };
                    (lt, min_val, delta_val, seq_p, lv, mults)
                }
                _ => {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "Vorbis コードブックの lookup_type が未対応です",
                    ));
                }
            };

        Ok(Self {
            dimensions,
            entries,
            tree,
            lookup_type,
            minimum_value,
            delta_value,
            sequence_p,
            lookup_values,
            multiplicands,
        })
    }

    /// テスト・検証用にコード長配列と任意の VQ 設定からコードブックを構築します。
    pub fn from_lengths_for_test(
        dimensions: u16,
        lengths: &[u8],
        lookup_type: VorbisLookupType,
        minimum_value: f32,
        delta_value: f32,
        sequence_p: bool,
        multiplicands: Vec<u16>,
    ) -> CodecResult<Self> {
        let entries = u32::try_from(lengths.len())
            .map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        let tree = build_huffman_tree(lengths)?;
        let lookup_values = match lookup_type {
            VorbisLookupType::None => 0,
            VorbisLookupType::Lattice => lookup1_values(entries, dimensions) as usize,
            VorbisLookupType::Direct => (entries as usize)
                .checked_mul(dimensions as usize)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?,
        };
        Ok(Self {
            dimensions,
            entries,
            tree,
            lookup_type,
            minimum_value,
            delta_value,
            sequence_p,
            lookup_values,
            multiplicands,
        })
    }

    /// ベクトル次元数を返します。
    pub const fn dimensions(&self) -> u16 {
        self.dimensions
    }

    /// エントリ数を返します。
    pub const fn entries(&self) -> u32 {
        self.entries
    }

    /// VQ ルックアップ方式を返します。
    pub const fn lookup_type(&self) -> VorbisLookupType {
        self.lookup_type
    }

    /// ビットリーダからスカラーシンボルを 1 個復号します（EOF は `Err(UnexpectedEof)`）。
    pub fn decode_scalar(&self, br: &mut VorbisBitReader<'_>) -> CodecResult<u32> {
        self.decode_scalar_or_eof(br)?
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))
    }

    /// ビットリーダからスカラーシンボルを 1 個復号します（EOF 到達時は `Ok(None)`）。
    pub fn decode_scalar_or_eof(&self, br: &mut VorbisBitReader<'_>) -> CodecResult<Option<u32>> {
        match &self.tree {
            HuffTree::Empty => Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "有効エントリ 0 件の Vorbis コードブックが復号時に参照されました",
            )),
            HuffTree::Single(sym) => {
                let Some(bit) = br.read_bit() else {
                    return Ok(None);
                };
                if bit == 0 {
                    Ok(Some(*sym))
                } else {
                    Err(CodecError::new(
                        CodecErrorKind::CorruptData,
                        "単一エントリ Vorbis コードブックで不正符号語 1 が検出されました",
                    ))
                }
            }
            HuffTree::Binary(nodes) => {
                let mut node_idx = 0usize;
                loop {
                    let Some(bit) = br.read_bit() else {
                        return Ok(None);
                    };
                    let Some(node) = nodes.get(node_idx) else {
                        return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
                    };
                    let next = if bit == 0 { node.branch0 } else { node.branch1 };
                    if next == EMPTY_SLOT {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptData,
                            "Vorbis ハフマン木の未定義枝へ到達しました",
                        ));
                    }
                    if (next & LEAF_BIT) != 0 {
                        return Ok(Some(next & !LEAF_BIT));
                    }
                    node_idx = next as usize;
                }
            }
        }
    }

    /// 指定シンボル番号に対応する VQ ベクトルを `out` へ上書き展開します。
    pub fn lookup_vq(&self, entry: u32, out: &mut [f32]) -> CodecResult<()> {
        let dim = self.dimensions as usize;
        if dim == 0 || out.len() < dim {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis VQ 出力バッファ長が次元数未満です",
            ));
        }
        if entry >= self.entries {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "Vorbis VQ エントリ番号が範囲外です",
            ));
        }
        let mut last = 0.0f32;
        match self.lookup_type {
            VorbisLookupType::None => {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "VQ 非対応の Vorbis コードブックがベクトル復号で参照されました",
                ));
            }
            VorbisLookupType::Lattice => {
                if self.lookup_values == 0 {
                    return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
                }
                let lv = self.lookup_values as u64;
                let mut q = entry as u64;
                for dst in out.iter_mut().take(dim) {
                    let mult_off = (q % lv) as usize;
                    q /= lv;
                    let &mult = self
                        .multiplicands
                        .get(mult_off)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                    let val = (mult as f32) * self.delta_value + self.minimum_value + last;
                    if self.sequence_p {
                        last = val;
                    }
                    *dst = val;
                }
            }
            VorbisLookupType::Direct => {
                let base = (entry as usize)
                    .checked_mul(dim)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                for (i, dst) in out.iter_mut().take(dim).enumerate() {
                    let &mult = self
                        .multiplicands
                        .get(base.saturating_add(i))
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                    let val = (mult as f32) * self.delta_value + self.minimum_value + last;
                    if self.sequence_p {
                        last = val;
                    }
                    *dst = val;
                }
            }
        }
        Ok(())
    }

    /// 指定シンボル番号に対応する VQ ベクトルを `out` へ加算展開します（Residue 用）。
    pub fn decode_vq_add(&self, entry: u32, out: &mut [f32]) -> CodecResult<()> {
        let dim = self.dimensions as usize;
        if dim == 0 || out.len() < dim {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis VQ 加算バッファ長が次元数未満です",
            ));
        }
        if entry >= self.entries {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "Vorbis VQ エントリ番号が範囲外です",
            ));
        }
        let mut last = 0.0f32;
        match self.lookup_type {
            VorbisLookupType::None => {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "VQ 非対応の Vorbis コードブックが加算復号で参照されました",
                ));
            }
            VorbisLookupType::Lattice => {
                if self.lookup_values == 0 {
                    return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
                }
                let lv = self.lookup_values as u64;
                let mut q = entry as u64;
                for dst in out.iter_mut().take(dim) {
                    let mult_off = (q % lv) as usize;
                    q /= lv;
                    let &mult = self
                        .multiplicands
                        .get(mult_off)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                    let val = (mult as f32) * self.delta_value + self.minimum_value + last;
                    if self.sequence_p {
                        last = val;
                    }
                    *dst += val;
                }
            }
            VorbisLookupType::Direct => {
                let base = (entry as usize)
                    .checked_mul(dim)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                for (i, dst) in out.iter_mut().take(dim).enumerate() {
                    let &mult = self
                        .multiplicands
                        .get(base.saturating_add(i))
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                    let val = (mult as f32) * self.delta_value + self.minimum_value + last;
                    if self.sequence_p {
                        last = val;
                    }
                    *dst += val;
                }
            }
        }
        Ok(())
    }
}
