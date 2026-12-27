//! RFC 9639 FLAC MSB-first ビットライタです。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};

/// RFC 9639 の 36-bit 符号化上限（`2^36 - 1`）です。
const MAX_UTF8_CODED_NUMBER: u64 = (1u64 << 36) - 1;

/// MSB-first のビットライタ（Unary 一括ゼロ出力・UTF-8 可変長番号対応）です。
pub struct FlacBitWriter {
    bytes: Vec<u8>,
    bit_buf: u64,
    bits_in_buf: u32,
}

impl Default for FlacBitWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl FlacBitWriter {
    /// 空のビットライタを構築します。
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            bit_buf: 0,
            bits_in_buf: 0,
        }
    }

    /// 初期バイト容量ヒント付きでビットライタを構築します。
    pub fn with_capacity(byte_cap: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(byte_cap),
            bit_buf: 0,
            bits_in_buf: 0,
        }
    }

    /// バッファ内容を消去して再利用可能な状態に戻します。
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.bit_buf = 0;
        self.bits_in_buf = 0;
    }

    /// 現在までに書き込んだ総ビット数を返します。
    pub fn bit_len(&self) -> usize {
        self.bytes
            .len()
            .saturating_mul(8)
            .saturating_add(self.bits_in_buf as usize)
    }

    /// 現在バイト境界に整列しているかを返します。
    pub const fn is_byte_aligned(&self) -> bool {
        self.bits_in_buf == 0
    }

    /// 確定済みのバイト列参照を返します。
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// 残余ビットを `0` パディングでフラッシュし、所有バイト列を返します。
    pub fn into_bytes(mut self) -> Vec<u8> {
        self.align_to_byte_zero();
        self.bytes
    }

    /// 1 バイトを書き込みます。
    #[inline]
    pub fn write_u8(&mut self, byte: u8) {
        if self.bits_in_buf == 0 {
            self.bytes.push(byte);
        } else {
            self.write_bits_u64(byte as u64, 8);
        }
    }

    /// 16-bit Big-Endian 整数を書き込みます。
    #[inline]
    pub fn write_u16_be(&mut self, val: u16) {
        let [hi, lo] = val.to_be_bytes();
        self.write_u8(hi);
        self.write_u8(lo);
    }

    /// バイト列を順番に書き込みます。
    pub fn write_bytes(&mut self, data: &[u8]) {
        if self.bits_in_buf == 0 {
            self.bytes.extend_from_slice(data);
        } else {
            for &b in data {
                self.write_bits_u64(b as u64, 8);
            }
        }
    }

    /// 最大 32 ビットまでの符号なし整数を MSB-first で書き込みます。
    #[inline]
    fn write_bits_low32(&mut self, val: u64, bits: u32) {
        if bits == 0 {
            return;
        }
        let mask = if bits >= 64 {
            u64::MAX
        } else {
            (1u64 << bits).wrapping_sub(1)
        };
        let masked = val & mask;
        self.bit_buf = (self.bit_buf << bits) | masked;
        self.bits_in_buf = self.bits_in_buf.saturating_add(bits);
        while self.bits_in_buf >= 8 {
            let shift = self.bits_in_buf.saturating_sub(8);
            let out_byte = ((self.bit_buf >> shift) & 0xFF) as u8;
            self.bytes.push(out_byte);
            self.bits_in_buf = shift;
            let rem_mask = if shift == 0 {
                0
            } else {
                (1u64 << shift).wrapping_sub(1)
            };
            self.bit_buf &= rem_mask;
        }
    }

    /// `0..=64` ビットの符号なし整数を MSB-first で書き込みます。
    #[inline]
    pub fn write_bits_u64(&mut self, val: u64, bits: u32) {
        if bits == 0 {
            return;
        }
        let clamped = bits.min(64);
        if clamped > 32 {
            let hi_bits = clamped.saturating_sub(32);
            self.write_bits_low32(val >> 32, hi_bits);
            self.write_bits_low32(val, 32);
        } else {
            self.write_bits_low32(val, clamped);
        }
    }

    /// `1..=64` ビットの符号付き 2 の補数整数を MSB-first で書き込みます。
    #[inline]
    pub fn write_bits_i64(&mut self, val: i64, bits: u32) {
        if bits == 0 {
            return;
        }
        let clamped = bits.min(64);
        if clamped >= 64 {
            self.write_bits_u64(val as u64, 64);
        } else {
            let mask = (1u64 << clamped).wrapping_sub(1);
            self.write_bits_u64((val as u64) & mask, clamped);
        }
    }

    /// 単項符号（`zeros` 個の `0` ビット＋終端 `1` ビット）を高速出力します。
    pub fn write_unary_zeros(&mut self, mut zeros: u32) {
        if self.bits_in_buf > 0 {
            let pad = 8u32.saturating_sub(self.bits_in_buf);
            if zeros >= pad {
                let out_byte = ((self.bit_buf << pad) & 0xFF) as u8;
                self.bytes.push(out_byte);
                self.bit_buf = 0;
                self.bits_in_buf = 0;
                zeros = zeros.saturating_sub(pad);
            }
        }
        while zeros >= 64 {
            self.bytes.extend_from_slice(&[0u8; 8]);
            zeros = zeros.saturating_sub(64);
        }
        while zeros >= 8 {
            self.bytes.push(0u8);
            zeros = zeros.saturating_sub(8);
        }
        self.write_bits_low32(1, zeros.saturating_add(1));
    }

    /// 残余ビットがある場合に `0` ビットでバイト境界へ整列します。
    pub fn align_to_byte_zero(&mut self) {
        if self.bits_in_buf > 0 {
            let rem = 8u32.saturating_sub(self.bits_in_buf);
            let out_byte = ((self.bit_buf << rem) & 0xFF) as u8;
            self.bytes.push(out_byte);
            self.bit_buf = 0;
            self.bits_in_buf = 0;
        }
    }

    /// 別のビットライタの内容をビット境界の隙間なく連結します。
    pub fn append_bitwriter(&mut self, other: &Self) {
        self.write_bytes(&other.bytes);
        if other.bits_in_buf > 0 {
            self.write_bits_low32(other.bit_buf, other.bits_in_buf);
        }
    }

    /// RFC 9639 §9.1.5 の UTF-8 風可変長整数（1..=7 バイト、`0..=2^36-1`）を出力します。
    pub fn write_utf8_number(&mut self, val: u64) -> CodecResult<()> {
        if val > MAX_UTF8_CODED_NUMBER {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "FLAC UTF-8 風可変長番号が 36-bit 上限を超過しました",
            ));
        }
        if val < (1u64 << 7) {
            self.write_u8(val as u8);
        } else if val < (1u64 << 11) {
            self.write_u8(0xC0 | ((val >> 6) as u8));
            self.write_u8(0x80 | ((val & 0x3F) as u8));
        } else if val < (1u64 << 16) {
            self.write_u8(0xE0 | ((val >> 12) as u8));
            self.write_u8(0x80 | (((val >> 6) & 0x3F) as u8));
            self.write_u8(0x80 | ((val & 0x3F) as u8));
        } else if val < (1u64 << 21) {
            self.write_u8(0xF0 | ((val >> 18) as u8));
            self.write_u8(0x80 | (((val >> 12) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 6) & 0x3F) as u8));
            self.write_u8(0x80 | ((val & 0x3F) as u8));
        } else if val < (1u64 << 26) {
            self.write_u8(0xF8 | ((val >> 24) as u8));
            self.write_u8(0x80 | (((val >> 18) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 12) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 6) & 0x3F) as u8));
            self.write_u8(0x80 | ((val & 0x3F) as u8));
        } else if val < (1u64 << 31) {
            self.write_u8(0xFC | ((val >> 30) as u8));
            self.write_u8(0x80 | (((val >> 24) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 18) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 12) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 6) & 0x3F) as u8));
            self.write_u8(0x80 | ((val & 0x3F) as u8));
        } else {
            self.write_u8(0xFE);
            self.write_u8(0x80 | (((val >> 30) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 24) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 18) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 12) & 0x3F) as u8));
            self.write_u8(0x80 | (((val >> 6) & 0x3F) as u8));
            self.write_u8(0x80 | ((val & 0x3F) as u8));
        }
        Ok(())
    }
}
