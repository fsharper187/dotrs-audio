//! Xiph.Org Vorbis I 仕様準拠の LSB-first ビットリーダおよび基本数値ヘルパーです。

use dotrs::System::MathF;

/// Vorbis パケット向け LSB-first（最下位ビット先行）ビットリーダです。
#[derive(Clone, Copy, Debug)]
pub struct VorbisBitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u8,
}

impl<'a> VorbisBitReader<'a> {
    /// バイトスライス先頭を指すビットリーダを構築します。
    pub const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_pos: 0,
        }
    }

    /// 入力パケットの総ビット数を返します。
    pub const fn total_bits(&self) -> usize {
        self.data.len().saturating_mul(8)
    }

    /// すでに消費したビット数を返します。
    pub const fn bits_read(&self) -> usize {
        self.byte_pos
            .saturating_mul(8)
            .saturating_add(self.bit_pos as usize)
    }

    /// 残りの未読ビット数を返します。
    pub const fn remaining_bits(&self) -> usize {
        self.total_bits().saturating_sub(self.bits_read())
    }

    /// 終端へ到達しているかを返します。
    pub const fn is_eof(&self) -> bool {
        self.byte_pos >= self.data.len()
    }

    /// 1 ビット（`0` または `1`）を読み取ります。終端到達時は `None` を返します。
    pub fn read_bit(&mut self) -> Option<u8> {
        let &byte = self.data.get(self.byte_pos)?;
        let bit = (byte >> self.bit_pos) & 1;
        if self.bit_pos == 7 {
            self.bit_pos = 0;
            self.byte_pos = self.byte_pos.saturating_add(1);
        } else {
            self.bit_pos = self.bit_pos.saturating_add(1);
        }
        Some(bit)
    }

    /// 1 ビットを真偽値として読み取ります。
    pub fn read_bool(&mut self) -> Option<bool> {
        self.read_bit().map(|b| b != 0)
    }

    /// 最大 32 ビットを LSB-first で読み取ります（`count == 0` は終端時でも `Some(0)`）。
    pub fn read_bits(&mut self, count: u8) -> Option<u32> {
        if count > 32 {
            return None;
        }
        self.read_bits_u64(count).map(|v| v as u32)
    }

    /// 最大 64 ビットを LSB-first で読み取ります（`count == 0` は終端時でも `Some(0)`）。
    ///
    /// 残余ビット数が不足している場合はリーダを終端へ進め `None` を返します。
    pub fn read_bits_u64(&mut self, count: u8) -> Option<u64> {
        if count == 0 {
            return Some(0);
        }
        if count > 64 {
            return None;
        }
        if self.remaining_bits() < (count as usize) {
            self.byte_pos = self.data.len();
            self.bit_pos = 0;
            return None;
        }
        let mut out = 0u64;
        let mut filled = 0u8;
        let mut remain = count;
        while remain > 0 {
            let Some(&byte) = self.data.get(self.byte_pos) else {
                self.byte_pos = self.data.len();
                self.bit_pos = 0;
                return None;
            };
            let avail_in_byte = 8u8.saturating_sub(self.bit_pos);
            let take = if remain < avail_in_byte {
                remain
            } else {
                avail_in_byte
            };
            let mask = if take == 8 {
                0xFFu8
            } else {
                (1u8 << take).saturating_sub(1)
            };
            let chunk = ((byte >> self.bit_pos) & mask) as u64;
            out |= chunk << filled;
            filled = filled.saturating_add(take);
            remain = remain.saturating_sub(take);
            let next_bit = self.bit_pos.saturating_add(take);
            if next_bit >= 8 {
                self.bit_pos = 0;
                self.byte_pos = self.byte_pos.saturating_add(1);
            } else {
                self.bit_pos = next_bit;
            }
        }
        Some(out)
    }

    /// 残余ビットを 1 バイトずつ読み捨てるのではなく先頭バイト境界まで進めます。
    pub fn remaining_bytes(&self) -> usize {
        self.data.len().saturating_sub(self.byte_pos)
    }
}

/// Vorbis I 仕様 §9.2.1 の `ilog(x)` を算出します。
///
/// `x <= 0` のとき `0`、それ以外は最上位セットビットの 1-based 位置を返します。
pub const fn vorbis_ilog(x: i64) -> u8 {
    if x <= 0 {
        0
    } else {
        (64u32.saturating_sub((x as u64).leading_zeros())) as u8
    }
}

/// Vorbis I 仕様 §9.2.2 の `float32_unpack(x)` を純粋 2 べき乗スケーリングで算出します。
///
/// 21-bit 符号付き仮数部が IEEE-754 `f32`（24-bit 仮数）に誤差ゼロで収まるため、
/// `MathF::scale_b` を用いて全 3 環境で 0 ULP 完全一致を保証します。
pub const fn vorbis_float32_unpack(x: u32) -> f32 {
    let mantissa = (x & 0x001F_FFFF) as i32;
    if mantissa == 0 {
        return f32::from_bits(0);
    }
    let sign = (x & 0x8000_0000) != 0;
    let exponent = ((x & 0x7FE0_0000) >> 21) as i32;
    let signed_mant = if sign { -mantissa } else { mantissa };
    let val = MathF::scale_b(signed_mant as f32, exponent - 788);
    if val == 0.0f32 {
        f32::from_bits(0)
    } else {
        val
    }
}

const fn pow_u64_le(base: u32, exp: u16, limit: u64) -> bool {
    let mut acc = 1u64;
    let mut b = base as u64;
    let mut e = exp;
    while e > 0 {
        if (e & 1) != 0 {
            match acc.checked_mul(b) {
                Some(v) if v <= limit => acc = v,
                _ => return false,
            }
        }
        e >>= 1;
        if e > 0 {
            match b.checked_mul(b) {
                Some(v) if v <= limit => b = v,
                _ => return false,
            }
        }
    }
    acc <= limit
}

/// Vorbis I 仕様 §9.2.3 の `lookup1_values(entries, dimensions)` を厳密整数二分探索で算出します。
///
/// `r^dimensions <= entries` を満たす最大の非負整数 `r` を返します。
pub const fn lookup1_values(entries: u32, dimensions: u16) -> u32 {
    if entries == 0 || dimensions == 0 {
        return 0;
    }
    if dimensions == 1 {
        return entries;
    }
    let limit = entries as u64;
    let mut lo = 1u32;
    let mut hi = entries;
    let mut best = 1u32;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        if pow_u64_le(mid, dimensions, limit) {
            best = mid;
            if mid == u32::MAX {
                break;
            }
            lo = mid + 1;
        } else {
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        }
    }
    best
}
