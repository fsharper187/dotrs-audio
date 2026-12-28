//! Xiph.Org Vorbis I 仕様準拠の LSB-first ビットパッカおよび数値変換ヘルパーです。

use alloc::vec::Vec;

/// Vorbis パケット向け LSB-first（最下位ビット先行）ビットライターです。
#[derive(Clone, Debug, Default)]
pub struct VorbisBitWriter {
    bytes: Vec<u8>,
    cur: u8,
    bit_pos: u8,
}

impl VorbisBitWriter {
    /// 空のビットライターを構築します。
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            cur: 0,
            bit_pos: 0,
        }
    }

    /// 指定バイト容量を事前予約してビットライターを構築します。
    pub fn with_capacity(byte_cap: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(byte_cap),
            cur: 0,
            bit_pos: 0,
        }
    }

    /// 書き込み状態を消去してバッファを再利用します。
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.cur = 0;
        self.bit_pos = 0;
    }

    /// すでに書き込んだ総ビット数を返します。
    pub const fn bits_written(&self) -> usize {
        self.bytes
            .len()
            .saturating_mul(8)
            .saturating_add(self.bit_pos as usize)
    }

    /// 未確定末尾バイトを 0 パディングした際の総バイト長を返します。
    pub const fn byte_len(&self) -> usize {
        if self.bit_pos > 0 {
            self.bytes.len().saturating_add(1)
        } else {
            self.bytes.len()
        }
    }

    /// 1 ビット（`bit & 1`）を LSB-first で書き込みます。
    pub fn write_bit(&mut self, bit: u8) {
        if (bit & 1) != 0 {
            self.cur |= 1u8 << self.bit_pos;
        }
        self.bit_pos = self.bit_pos.saturating_add(1);
        if self.bit_pos >= 8 {
            self.bytes.push(self.cur);
            self.cur = 0;
            self.bit_pos = 0;
        }
    }

    /// 真偽値を 1 ビットとして書き込みます。
    pub fn write_bool(&mut self, flag: bool) {
        self.write_bit(u8::from(flag));
    }

    /// 最大 32 ビットを LSB-first で書き込みます。
    pub fn write_bits(&mut self, mut val: u32, mut count: u8) {
        if count == 0 {
            return;
        }
        if count > 32 {
            count = 32;
        }
        while count > 0 {
            let avail = 8u8.saturating_sub(self.bit_pos);
            let take = if count < avail { count } else { avail };
            let mask = if take == 8 {
                0xFFu32
            } else {
                (1u32 << take).saturating_sub(1)
            };
            self.cur |= ((val & mask) as u8) << self.bit_pos;
            val >>= take;
            count = count.saturating_sub(take);
            self.bit_pos = self.bit_pos.saturating_add(take);
            if self.bit_pos >= 8 {
                self.bytes.push(self.cur);
                self.cur = 0;
                self.bit_pos = 0;
            }
        }
    }

    /// 最大 64 ビットを LSB-first で書き込みます。
    pub fn write_bits_u64(&mut self, val: u64, count: u8) {
        if count == 0 {
            return;
        }
        if count <= 32 {
            self.write_bits(val as u32, count);
            return;
        }
        let clamped = count.min(64);
        self.write_bits(val as u32, 32);
        self.write_bits((val >> 32) as u32, clamped.saturating_sub(32));
    }

    /// MSB-first カノニカルハフマン符号語を先頭ビットから順に LSB-first パケットへ書き込みます。
    pub fn write_huffman_msb(&mut self, code_msb: u32, len: u8) {
        if len == 0 {
            return;
        }
        let clamped = len.min(32);
        let reversed = code_msb.reverse_bits() >> (32u8.saturating_sub(clamped));
        self.write_bits(reversed, clamped);
    }

    /// 確定バイト列を `out` へ書き込み、内部状態を初期化します（末尾未確定ビットは 0 パディング）。
    pub fn finish_into(&mut self, out: &mut Vec<u8>) {
        out.clear();
        out.extend_from_slice(&self.bytes);
        if self.bit_pos > 0 {
            out.push(self.cur);
        }
        self.clear();
    }

    /// 末尾未確定ビットを 0 パディングして最終バイト列を取り出します。
    pub fn into_bytes(mut self) -> Vec<u8> {
        if self.bit_pos > 0 {
            self.bytes.push(self.cur);
        }
        self.bytes
    }
}

/// Vorbis I 仕様 §9.2.1 の非負整数 `ilog(x)` を算出します。
pub const fn vorbis_ilog_u32(x: u32) -> u8 {
    if x == 0 {
        0
    } else {
        (32u32.saturating_sub(x.leading_zeros())) as u8
    }
}

/// Vorbis I 仕様 §9.2.2 の独自 32-bit 浮動小数点形式へ純粋整数ビット演算のみで変換します。
///
/// 符号ビット 1・指数 10（バイアス 788）・仮数 21 の形式で、FPU / libm 非依存です。
pub const fn vorbis_float32_pack(val: f32) -> u32 {
    let bits = val.to_bits();
    let sign = bits >> 31;
    let exp_bits = (bits >> 23) & 0xFF;
    let frac = bits & 0x007F_FFFF;

    // NaN・Inf・ゼロは 0 に正規化
    if exp_bits == 0xFF || (exp_bits == 0 && frac == 0) {
        return 0;
    }

    let (mut sig24, mut exp2) = if exp_bits == 0 {
        let lz = frac.leading_zeros();
        let shift = lz.saturating_sub(8);
        (frac << shift, -149i32 - (shift as i32))
    } else {
        ((1u32 << 23) | frac, (exp_bits as i32) - 150)
    };

    // 24-bit 仮数を 21-bit 仮数へ最近接偶数丸め
    let rem = sig24 & 0x07;
    let mut mant = sig24 >> 3;
    if rem > 4 || (rem == 4 && (mant & 1) != 0) {
        mant = mant.saturating_add(1);
    }
    let mut v_exp = exp2 + 791;
    if mant >= (1u32 << 21) {
        mant >>= 1;
        v_exp += 1;
    }
    let _ = &mut sig24;
    let _ = &mut exp2;

    if v_exp <= 0 {
        return 0;
    }
    if v_exp > 1023 {
        return (sign << 31) | (1023u32 << 21) | 0x001F_FFFF;
    }
    (sign << 31) | ((v_exp as u32) << 21) | (mant & 0x001F_FFFF)
}
