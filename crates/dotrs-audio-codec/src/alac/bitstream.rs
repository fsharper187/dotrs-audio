//! ALAC MSB-first ビットストリームリーダー・ライター（Panic-Free / 添字ゼロ）です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};

/// MSB-first ビット読み取り器です。
pub struct AlacBitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
    total_bits: usize,
}

impl<'a> AlacBitReader<'a> {
    /// バイトスライスからリーダーを構築します。
    pub const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            bit_pos: 0,
            total_bits: data.len().saturating_mul(8),
        }
    }

    /// 残りの未読ビット数を返します。
    pub const fn remaining_bits(&self) -> usize {
        self.total_bits.saturating_sub(self.bit_pos)
    }

    /// 現在のビット位置を返します。
    pub const fn bit_position(&self) -> usize {
        self.bit_pos
    }

    /// 1 ビットを読み取ります（終端超過時は `UnexpectedEof`）。
    pub fn read_bit(&mut self) -> CodecResult<u32> {
        if self.bit_pos >= self.total_bits {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        let byte_idx = self.bit_pos >> 3;
        let shift = 7u32.saturating_sub((self.bit_pos & 7) as u32);
        let b = self
            .data
            .get(byte_idx)
            .copied()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        self.bit_pos = self.bit_pos.saturating_add(1);
        Ok((u32::from(b) >> shift) & 1)
    }

    /// 指定ビット幅 `0..=32` の無符号整数を MSB-first で読み取ります。
    pub fn read_bits(&mut self, bits: u32) -> CodecResult<u32> {
        if bits == 0 {
            return Ok(0);
        }
        if bits > 32 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "ALAC ビット読み取り幅が 32 を超過しました",
            ));
        }
        if self.remaining_bits() < (bits as usize) {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        let mut left = bits;
        let mut acc = 0u32;
        while left > 0 {
            let byte_idx = self.bit_pos >> 3;
            let bit_off = (self.bit_pos & 7) as u32;
            let avail_in_byte = 8u32.saturating_sub(bit_off);
            let take = left.min(avail_in_byte);
            let b = self
                .data
                .get(byte_idx)
                .copied()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let shift = avail_in_byte.saturating_sub(take);
            let mask = (1u32 << take).saturating_sub(1);
            let chunk = (u32::from(b) >> shift) & mask;
            acc = if take == 32 {
                chunk
            } else {
                (acc << take) | chunk
            };
            self.bit_pos = self.bit_pos.saturating_add(take as usize);
            left = left.saturating_sub(take);
        }
        Ok(acc)
    }

    /// 指定ビット幅 `1..=32` の 2 の補数符号付き整数を MSB-first で読み取ります。
    pub fn read_signed_bits(&mut self, bits: u32) -> CodecResult<i32> {
        let raw = self.read_bits(bits)?;
        if bits == 0 || bits >= 32 {
            return Ok(raw as i32);
        }
        let shift = 32u32.saturating_sub(bits);
        Ok(((raw << shift) as i32) >> shift)
    }

    /// 次のバイト境界へ位置を揃えます（すでに境界上なら移動しません）。
    pub fn align_to_byte(&mut self) -> CodecResult<()> {
        let rem = self.bit_pos & 7;
        if rem != 0 {
            let skip = 8usize.saturating_sub(rem);
            if self.remaining_bits() < skip {
                return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
            }
            self.bit_pos = self.bit_pos.saturating_add(skip);
        }
        Ok(())
    }

    /// 指定バイト数だけスキップします（境界超過時は `UnexpectedEof`）。
    pub fn skip_bytes(&mut self, count: usize) -> CodecResult<()> {
        let skip_bits = count
            .checked_mul(8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if self.remaining_bits() < skip_bits {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        self.bit_pos = self.bit_pos.saturating_add(skip_bits);
        Ok(())
    }

    /// 現在の位置から先頭連続 `1` ビット個数を `max_count` 上限でカウントします。
    ///
    /// 戻り値は `(count, hit_zero)` です（`count == max_count` で止まった場合は `hit_zero = false`）。
    pub fn read_unary_ones(&mut self, max_count: u32) -> CodecResult<(u32, bool)> {
        let mut count = 0u32;
        while count < max_count {
            if self.read_bit()? == 0 {
                return Ok((count, true));
            }
            count = count.saturating_add(1);
        }
        Ok((count, false))
    }
}

/// MSB-first ビット書き込み器です。
pub struct AlacBitWriter {
    buf: Vec<u8>,
    bit_cache: u64,
    cache_bits: u32,
}

impl Default for AlacBitWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl AlacBitWriter {
    /// 空のライターを構築します。
    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            bit_cache: 0,
            cache_bits: 0,
        }
    }

    /// 指定バイト容量ヒントでライターを構築します。
    pub fn with_capacity(bytes: usize) -> Self {
        Self {
            buf: Vec::with_capacity(bytes),
            bit_cache: 0,
            cache_bits: 0,
        }
    }

    /// 内部バッファをリセットします（確保済みメモリは再利用）。
    pub fn clear(&mut self) {
        self.buf.clear();
        self.bit_cache = 0;
        self.cache_bits = 0;
    }

    /// 現在の書き込み済み総ビット数を返します。
    pub const fn bit_len(&self) -> usize {
        self.buf
            .len()
            .saturating_mul(8)
            .saturating_add(self.cache_bits as usize)
    }

    /// バイト境界までゼロパディングした後のバイト長を返します。
    pub const fn byte_len_aligned(&self) -> usize {
        self.bit_len().div_ceil(8)
    }

    /// `bits`（`0..=32`）ビットを MSB-first で書き込みます。
    pub fn write_bits(&mut self, value: u32, bits: u32) {
        if bits == 0 {
            return;
        }
        let mask = if bits >= 32 {
            u64::from(u32::MAX)
        } else {
            (1u64 << bits).saturating_sub(1)
        };
        let v = u64::from(value) & mask;
        self.bit_cache = (self.bit_cache << bits) | v;
        self.cache_bits = self.cache_bits.saturating_add(bits);
        while self.cache_bits >= 8 {
            let shift = self.cache_bits.saturating_sub(8);
            let out_byte = ((self.bit_cache >> shift) & 0xFF) as u8;
            self.buf.push(out_byte);
            self.cache_bits = shift;
            if shift == 0 {
                self.bit_cache = 0;
            } else {
                self.bit_cache &= (1u64 << shift).saturating_sub(1);
            }
        }
    }

    /// 1 ビット（`0` または `1`）を書き込みます。
    #[inline]
    pub fn write_bit(&mut self, bit: u32) {
        self.write_bits(bit & 1, 1);
    }

    /// `bits`（`1..=32`）ビットの符号付き 2 の補数値を書き込みます。
    #[inline]
    pub fn write_signed_bits(&mut self, value: i32, bits: u32) {
        self.write_bits(value as u32, bits);
    }

    /// 未満バイトをゼロパディングしてバイト境界へ揃えます。
    pub fn align_to_byte_zero(&mut self) {
        if self.cache_bits > 0 {
            let pad = 8u32.saturating_sub(self.cache_bits);
            self.buf.push((self.bit_cache << pad) as u8);
            self.bit_cache = 0;
            self.cache_bits = 0;
        }
    }

    /// バイト境界へ揃えた後、出力バイト列を消費して返します。
    pub fn into_bytes(mut self) -> Vec<u8> {
        self.align_to_byte_zero();
        self.buf
    }

    /// バイト境界へ揃えた後の参照を返します。
    pub fn finish_slice(&mut self) -> &[u8] {
        self.align_to_byte_zero();
        &self.buf
    }
}
