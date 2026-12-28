//! Xiph.Org Vorbis I 仕様 §7 / §10.1 Floor Type 1（近傍予測・Bresenham・逆 dB 表）です。

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::vorbis::bitreader::{VorbisBitReader, vorbis_ilog};
use crate::vorbis::codebook::VorbisCodebook;

/// Vorbis I 仕様 §7.2 で許可される Floor 1 の最大 X 座標ポスト数です。
pub const VORBIS_FLOOR1_MAX_POSTS: usize = 65;

pub use crate::vorbis::floor1_table::FLOOR1_INVERSE_DB_TABLE;

const FLOOR1_RANGES: [i32; 4] = [256, 128, 86, 64];

#[derive(Clone, Copy, Debug)]
struct Floor1Class {
    dimensions: u8,
    subclasses: u8,
    masterbook: u8,
    subclass_books: [i16; 8],
}

/// Vorbis I Floor Type 1 構成です。
#[derive(Clone, Debug)]
pub struct VorbisFloor1 {
    partitions: u8,
    partition_class_list: [u8; 32],
    classes: [Floor1Class; 16],
    multiplier: u8,
    range: i32,
    rangebits: u8,
    values: usize,
    x_list: [u16; VORBIS_FLOOR1_MAX_POSTS],
    low_neighbors: [u8; VORBIS_FLOOR1_MAX_POSTS],
    high_neighbors: [u8; VORBIS_FLOOR1_MAX_POSTS],
    sorted_indices: [u8; VORBIS_FLOOR1_MAX_POSTS],
}

/// Vorbis I 仕様 §9.2.4 `render_point(x0, y0, x1, y1, X)` の厳密整数補間です。
pub const fn floor1_render_point(x0: i32, y0: i32, x1: i32, y1: i32, x: i32) -> i32 {
    let adx = (x1 as i64) - (x0 as i64);
    if adx == 0 {
        return y0;
    }
    let dy = (y1 as i64) - (y0 as i64);
    let ady = if dy < 0 { -dy } else { dy };
    let err = ady * ((x as i64) - (x0 as i64));
    let off = err / adx;
    let res = if dy < 0 {
        (y0 as i64) - off
    } else {
        (y0 as i64) + off
    };
    res as i32
}

/// Vorbis I 仕様 §9.2.5 `render_line(x0, y0, x1, y1, v)` の Bresenham 整数線分補間です。
///
/// `0 <= x < n` の区間のみ `out_db` へ `[0, 255]` クランプ済み dB インデックスを書き込みます。
pub fn floor1_render_line(n: usize, x0: i32, y0: i32, x1: i32, y1: i32, out_db: &mut [u8]) {
    let limit = n.min(out_db.len());
    if limit == 0 || x1 <= x0 {
        return;
    }
    let dy = y1.saturating_sub(y0);
    let adx = x1.saturating_sub(x0);
    let ady_raw = dy.abs();
    let base = dy / adx;
    let sy = if dy < 0 {
        base.saturating_sub(1)
    } else {
        base.saturating_add(1)
    };
    let ady = ady_raw.saturating_sub(base.abs().saturating_mul(adx));
    let mut err = 0i32;
    let mut y = y0;

    if x0 >= 0 && (x0 as usize) < limit {
        let clamped = y.clamp(0, 255) as u8;
        if let Some(dst) = out_db.get_mut(x0 as usize) {
            *dst = clamped;
        }
    }

    let mut x = x0.saturating_add(1);
    while x < x1 {
        err = err.saturating_add(ady);
        if err >= adx {
            err = err.saturating_sub(adx);
            y = y.saturating_add(sy);
        } else {
            y = y.saturating_add(base);
        }
        if x >= 0 && (x as usize) < limit {
            let clamped = y.clamp(0, 255) as u8;
            if let Some(dst) = out_db.get_mut(x as usize) {
                *dst = clamped;
            }
        }
        x = x.saturating_add(1);
    }
}

fn compute_floor1_topology(
    x_list: &[u16; VORBIS_FLOOR1_MAX_POSTS],
    values: usize,
) -> (
    [u8; VORBIS_FLOOR1_MAX_POSTS],
    [u8; VORBIS_FLOOR1_MAX_POSTS],
    [u8; VORBIS_FLOOR1_MAX_POSTS],
) {
    let mut low = [0u8; VORBIS_FLOOR1_MAX_POSTS];
    let mut high = [0u8; VORBIS_FLOOR1_MAX_POSTS];
    let mut sorted = [0u8; VORBIS_FLOOR1_MAX_POSTS];

    for (i, slot) in sorted.iter_mut().take(values).enumerate() {
        *slot = i as u8;
    }
    // 安定挿入ソート（最大 65 要素）
    let mut i = 1usize;
    while i < values {
        let key_idx = sorted.get(i).copied().unwrap_or(0);
        let key_x = x_list.get(key_idx as usize).copied().unwrap_or(0);
        let mut j = i;
        while j > 0 {
            let prev_idx = sorted.get(j.saturating_sub(1)).copied().unwrap_or(0);
            let prev_x = x_list.get(prev_idx as usize).copied().unwrap_or(0);
            if prev_x <= key_x {
                break;
            }
            if let Some(dst) = sorted.get_mut(j) {
                *dst = prev_idx;
            }
            j = j.saturating_sub(1);
        }
        if let Some(dst) = sorted.get_mut(j) {
            *dst = key_idx;
        }
        i = i.saturating_add(1);
    }

    let mut idx = 2usize;
    while idx < values {
        let xi = x_list.get(idx).copied().unwrap_or(0);
        let mut best_lo_idx = 0usize;
        let mut best_lo_x = 0u16;
        let mut has_lo = false;
        let mut best_hi_idx = 1usize;
        let mut best_hi_x = u16::MAX;
        let mut has_hi = false;

        for j in 0..idx {
            let xj = x_list.get(j).copied().unwrap_or(0);
            if xj < xi && (!has_lo || xj > best_lo_x) {
                best_lo_idx = j;
                best_lo_x = xj;
                has_lo = true;
            }
            if xj > xi && (!has_hi || xj < best_hi_x) {
                best_hi_idx = j;
                best_hi_x = xj;
                has_hi = true;
            }
        }
        if let Some(slot) = low.get_mut(idx) {
            *slot = best_lo_idx as u8;
        }
        if let Some(slot) = high.get_mut(idx) {
            *slot = best_hi_idx as u8;
        }
        idx = idx.saturating_add(1);
    }

    (low, high, sorted)
}

impl VorbisFloor1 {
    /// Setup パケットの現在ビット位置から Floor Type 1 構成を解析します。
    pub fn parse(br: &mut VorbisBitReader<'_>, codebooks: &[VorbisCodebook]) -> CodecResult<Self> {
        let partitions = br
            .read_bits(5)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u8;
        let mut partition_class_list = [0u8; 32];
        let mut max_class: Option<u8> = None;

        for slot in partition_class_list.iter_mut().take(partitions as usize) {
            let cls = br
                .read_bits(4)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                as u8;
            *slot = cls;
            max_class = Some(max_class.map_or(cls, |m| m.max(cls)));
        }

        let mut classes = [Floor1Class {
            dimensions: 0,
            subclasses: 0,
            masterbook: 0,
            subclass_books: [-1; 8],
        }; 16];

        if let Some(mc) = max_class {
            for cls in classes.iter_mut().take((mc as usize).saturating_add(1)) {
                let dimensions = (br
                    .read_bits(3)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                    as u8)
                    .saturating_add(1);
                let sub_bits = br
                    .read_bits(2)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                    as u8;
                let masterbook = if sub_bits != 0 {
                    let mb = br
                        .read_bits(8)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                        as u8;
                    if (mb as usize) >= codebooks.len() {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "Vorbis Floor 1 の masterbook 番号が範囲外です",
                        ));
                    }
                    mb
                } else {
                    0
                };
                let sub_count = 1usize << (sub_bits as usize);
                let mut subclass_books = [-1i16; 8];
                for sb_slot in subclass_books.iter_mut().take(sub_count) {
                    let raw = br
                        .read_bits(8)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                        as i16;
                    let book = raw.saturating_sub(1);
                    if book >= 0 && (book as usize) >= codebooks.len() {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "Vorbis Floor 1 の subclass_book 番号が範囲外です",
                        ));
                    }
                    *sb_slot = book;
                }
                *cls = Floor1Class {
                    dimensions,
                    subclasses: sub_bits,
                    masterbook,
                    subclass_books,
                };
            }
        }

        let multiplier = (br
            .read_bits(2)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u8)
            .saturating_add(1);
        let range = FLOOR1_RANGES
            .get((multiplier.saturating_sub(1)) as usize)
            .copied()
            .unwrap_or(256);
        let rangebits = br
            .read_bits(4)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u8;

        let mut x_list = [0u16; VORBIS_FLOOR1_MAX_POSTS];
        if let Some(slot1) = x_list.get_mut(1) {
            *slot1 = 1u16 << (rangebits as u32);
        }
        let mut values = 2usize;

        for p in 0..(partitions as usize) {
            let class_idx = partition_class_list.get(p).copied().unwrap_or(0) as usize;
            let dim = classes
                .get(class_idx)
                .map(|c| c.dimensions as usize)
                .unwrap_or(0);
            for _ in 0..dim {
                if values >= VORBIS_FLOOR1_MAX_POSTS {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "Vorbis Floor 1 の X 座標ポスト数が上限 65 を超過しました",
                    ));
                }
                let x = br
                    .read_bits(rangebits)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                    as u16;
                if let Some(dst) = x_list.get_mut(values) {
                    *dst = x;
                }
                values = values.saturating_add(1);
            }
        }

        // X 座標の重複禁止検証（Spec §7.2.2）
        for i in 0..values {
            let xi = x_list.get(i).copied().unwrap_or(0);
            for j in i.saturating_add(1)..values {
                let xj = x_list.get(j).copied().unwrap_or(0);
                if xi == xj {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "Vorbis Floor 1 の X 座標ポストに重複値が検出されました",
                    ));
                }
            }
        }

        let (low_neighbors, high_neighbors, sorted_indices) =
            compute_floor1_topology(&x_list, values);

        Ok(Self {
            partitions,
            partition_class_list,
            classes,
            multiplier,
            range,
            rangebits,
            values,
            x_list,
            low_neighbors,
            high_neighbors,
            sorted_indices,
        })
    }

    /// X 座標ポスト総数を返します。
    pub const fn values(&self) -> usize {
        self.values
    }

    /// `multiplier`（1..=4）を返します。
    pub const fn multiplier(&self) -> u8 {
        self.multiplier
    }

    /// `rangebits` を返します。
    pub const fn rangebits(&self) -> u8 {
        self.rangebits
    }

    #[cfg(feature = "vorbis")]
    pub(crate) fn from_encoder_posts(rangebits: u8, x_posts: &[u16]) -> CodecResult<Self> {
        let count = x_posts.len();
        if !(2..=VORBIS_FLOOR1_MAX_POSTS).contains(&count) {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidParameter));
        }
        let mut x_list = [0u16; VORBIS_FLOOR1_MAX_POSTS];
        for (i, &x) in x_posts.iter().enumerate() {
            if let Some(dst) = x_list.get_mut(i) {
                *dst = x;
            }
        }
        let internal_count = count.saturating_sub(2);
        let mut partition_class_list = [0u8; 32];
        for slot in partition_class_list.iter_mut().take(internal_count) {
            *slot = 0;
        }
        let mut classes = [Floor1Class {
            dimensions: 0,
            subclasses: 0,
            masterbook: 0,
            subclass_books: [-1; 8],
        }; 16];
        if let Some(c0) = classes.first_mut() {
            *c0 = Floor1Class {
                dimensions: 1,
                subclasses: 0,
                masterbook: 0,
                subclass_books: [0, -1, -1, -1, -1, -1, -1, -1],
            };
        }
        let (low_neighbors, high_neighbors, sorted_indices) =
            compute_floor1_topology(&x_list, count);
        Ok(Self {
            partitions: internal_count as u8,
            partition_class_list,
            classes,
            multiplier: 1,
            range: 256,
            rangebits,
            values: count,
            x_list,
            low_neighbors,
            high_neighbors,
            sorted_indices,
        })
    }

    pub(crate) fn post_x(&self, idx: usize) -> u16 {
        self.x_list.get(idx).copied().unwrap_or(0)
    }

    pub(crate) fn low_neighbor(&self, idx: usize) -> usize {
        self.low_neighbors.get(idx).copied().unwrap_or(0) as usize
    }

    pub(crate) fn high_neighbor(&self, idx: usize) -> usize {
        self.high_neighbors.get(idx).copied().unwrap_or(1) as usize
    }

    /// `post_y` 配列（未アンフォールド）から線形 Floor カーブを合成します。
    pub fn synthesize_from_post_y(
        &self,
        post_y: &[i32; VORBIS_FLOOR1_MAX_POSTS],
        out_floor: &mut [f32],
        out_db: &mut [u8],
    ) {
        let n = out_floor.len().min(out_db.len());
        let mut final_y = [0i32; VORBIS_FLOOR1_MAX_POSTS];
        let mut step2_flag = [false; VORBIS_FLOOR1_MAX_POSTS];

        if let (Some(f0), Some(p0)) = (final_y.get_mut(0), post_y.get(0)) {
            *f0 = *p0;
        }
        if let (Some(f1), Some(p1)) = (final_y.get_mut(1), post_y.get(1)) {
            *f1 = *p1;
        }
        if let Some(s0) = step2_flag.get_mut(0) {
            *s0 = true;
        }
        if let Some(s1) = step2_flag.get_mut(1) {
            *s1 = true;
        }

        // Step 1: 近傍線形予測とアンフォールド（Spec §7.2.2）
        let mut i = 2usize;
        while i < self.values {
            let lo = self.low_neighbors.get(i).copied().unwrap_or(0) as usize;
            let hi = self.high_neighbors.get(i).copied().unwrap_or(1) as usize;
            let x_lo = self.x_list.get(lo).copied().unwrap_or(0) as i32;
            let y_lo = final_y.get(lo).copied().unwrap_or(0);
            let x_hi = self.x_list.get(hi).copied().unwrap_or(0) as i32;
            let y_hi = final_y.get(hi).copied().unwrap_or(0);
            let x_i = self.x_list.get(i).copied().unwrap_or(0) as i32;
            let predicted = floor1_render_point(x_lo, y_lo, x_hi, y_hi, x_i);

            let val = post_y.get(i).copied().unwrap_or(0);
            let highroom = self.range.saturating_sub(predicted);
            let lowroom = predicted;
            let room = if highroom < lowroom {
                highroom.saturating_mul(2)
            } else {
                lowroom.saturating_mul(2)
            };

            if val != 0 {
                if let Some(s) = step2_flag.get_mut(lo) {
                    *s = true;
                }
                if let Some(s) = step2_flag.get_mut(hi) {
                    *s = true;
                }
                if let Some(s) = step2_flag.get_mut(i) {
                    *s = true;
                }
                let decoded_y = if val >= room {
                    if highroom > lowroom {
                        val.saturating_sub(lowroom).saturating_add(predicted)
                    } else {
                        predicted
                            .saturating_sub(val)
                            .saturating_add(highroom)
                            .saturating_sub(1)
                    }
                } else if (val & 1) != 0 {
                    predicted.saturating_sub((val.saturating_add(1)) / 2)
                } else {
                    predicted.saturating_add(val / 2)
                };
                if let Some(fy) = final_y.get_mut(i) {
                    *fy = decoded_y;
                }
            } else {
                if let Some(s) = step2_flag.get_mut(i) {
                    *s = false;
                }
                if let Some(fy) = final_y.get_mut(i) {
                    *fy = predicted;
                }
            }
            i = i.saturating_add(1);
        }

        // Step 2: 曲線描画（Spec §7.2.2）
        let max_y = self.range.saturating_sub(1);
        let mult = self.multiplier as i32;
        let mut lx = 0i32;
        let mut ly = final_y.first().copied().unwrap_or(0).clamp(0, max_y);
        let mut hx = 0i32;

        let mut pos = 1usize;
        while pos < self.values {
            let idx = self.sorted_indices.get(pos).copied().unwrap_or(0) as usize;
            if step2_flag.get(idx).copied().unwrap_or(false) {
                let hy = final_y.get(idx).copied().unwrap_or(0).clamp(0, max_y);
                hx = self.x_list.get(idx).copied().unwrap_or(0) as i32;
                floor1_render_line(
                    n,
                    lx,
                    ly.saturating_mul(mult),
                    hx,
                    hy.saturating_mul(mult),
                    out_db,
                );
                lx = hx;
                ly = hy;
            }
            pos = pos.saturating_add(1);
        }

        let fill_db = ly.saturating_mul(mult).clamp(0, 255) as u8;
        if hx < (n as i32) {
            let start = if hx < 0 { 0usize } else { hx as usize };
            if let Some(tail) = out_db.get_mut(start..n) {
                tail.fill(fill_db);
            }
        }

        for (dst, &db_idx) in out_floor.iter_mut().take(n).zip(out_db.iter().take(n)) {
            *dst = FLOOR1_INVERSE_DB_TABLE
                .get(db_idx as usize)
                .copied()
                .unwrap_or(0.0f32);
        }
        for slot in out_floor.iter_mut().skip(n) {
            *slot = 0.0f32;
        }
    }

    /// オーディオパケットから Floor Type 1 を復号し、使用中であれば `Ok(true)` を返します。
    pub fn decode_packet(
        &self,
        br: &mut VorbisBitReader<'_>,
        codebooks: &[VorbisCodebook],
        out_floor: &mut [f32],
        scratch_db: &mut [u8],
    ) -> CodecResult<bool> {
        let Some(nonzero) = br.read_bit() else {
            for slot in out_floor.iter_mut() {
                *slot = 0.0f32;
            }
            return Ok(false);
        };
        if nonzero == 0 {
            for slot in out_floor.iter_mut() {
                *slot = 0.0f32;
            }
            return Ok(false);
        }

        let range_bits = vorbis_ilog((self.range as i64).saturating_sub(1));
        let mut post_y = [0i32; VORBIS_FLOOR1_MAX_POSTS];
        if let Some(y0) = post_y.get_mut(0) {
            *y0 = br
                .read_bits(range_bits)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?
                as i32;
        }
        if let Some(y1) = post_y.get_mut(1) {
            *y1 = br
                .read_bits(range_bits)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?
                as i32;
        }

        let mut offset = 2usize;
        for p in 0..(self.partitions as usize) {
            let class_idx = self.partition_class_list.get(p).copied().unwrap_or(0) as usize;
            let Some(cls) = self.classes.get(class_idx) else {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
            };
            let cdim = cls.dimensions as usize;
            let cbits = cls.subclasses;
            let csub = 1u32 << (cbits as u32);
            let mut cval = 0u32;
            if cbits > 0 {
                let mb = codebooks
                    .get(cls.masterbook as usize)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                cval = mb.decode_scalar(br)?;
            }
            for _ in 0..cdim {
                let sub_idx = (cval & (csub.saturating_sub(1))) as usize;
                cval >>= cbits as u32;
                let book = cls.subclass_books.get(sub_idx).copied().unwrap_or(-1);
                let val = if book >= 0 {
                    let cb = codebooks
                        .get(book as usize)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                    cb.decode_scalar(br)? as i32
                } else {
                    0i32
                };
                if let Some(dst) = post_y.get_mut(offset) {
                    *dst = val;
                }
                offset = offset.saturating_add(1);
            }
        }

        self.synthesize_from_post_y(&post_y, out_floor, scratch_db);
        Ok(true)
    }
}
