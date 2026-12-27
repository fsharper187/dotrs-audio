//! MSB-first ビットリーダおよび固定容量 MP3 ビットリザーバです。

/// MP3 ビットリザーバの固定容量（バイト）です。
pub const MP3_BIT_RESERVOIR_BYTES: usize = 4_096;

/// MSB-first の安全ビットリーダです（境界超過・パニックゼロ）。
pub struct Mp3BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> Mp3BitReader<'a> {
    /// 先頭ビット位置 0 から読み取りを開始するリーダを作成します。
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    /// 現在のビット位置を返します。
    pub const fn bit_pos(&self) -> usize {
        self.bit_pos
    }

    /// バッファ全体のビット長を返します。
    pub const fn total_bits(&self) -> usize {
        self.data.len().saturating_mul(8)
    }

    /// 末尾までの残りビット数を返します。
    pub const fn remaining_bits(&self) -> usize {
        self.total_bits().saturating_sub(self.bit_pos)
    }

    /// 指定終端ビット位置までの残りビット数を返します。
    pub const fn remaining_bits_to(&self, end_bit: usize) -> usize {
        end_bit.saturating_sub(self.bit_pos)
    }

    /// ビット位置を指定位置へ移動します（バッファ長上限でクランプ）。
    pub fn seek_bit(&mut self, pos: usize) {
        self.bit_pos = pos.min(self.total_bits());
    }

    /// ビット位置を前進させます（バッファ長上限でクランプ）。
    pub fn advance_bits(&mut self, count: usize) {
        self.bit_pos = self.bit_pos.saturating_add(count).min(self.total_bits());
    }

    /// 1 ビット（0 または 1）を読み取ります。終端到達時は `None` を返します。
    pub fn read_bit(&mut self) -> Option<u32> {
        let byte_idx = self.bit_pos >> 3;
        let bit_off = 7u32.saturating_sub((self.bit_pos & 7) as u32);
        let byte = *self.data.get(byte_idx)?;
        self.bit_pos = self.bit_pos.saturating_add(1);
        Some(((byte as u32) >> bit_off) & 1)
    }

    /// 指定ビット数（0..=32）を読み取ります。不足時は `None` を返します。
    pub fn read_bits(&mut self, count: usize) -> Option<u32> {
        if count == 0 {
            return Some(0);
        }
        if count > 32 || self.remaining_bits() < count {
            return None;
        }
        let mut val = 0u32;
        let mut left = count;
        while left > 0 {
            let byte_idx = self.bit_pos >> 3;
            let bit_in_byte = self.bit_pos & 7;
            let take = left.min(8usize.saturating_sub(bit_in_byte));
            let byte = *self.data.get(byte_idx)? as u32;
            let shift = 8usize.saturating_sub(bit_in_byte).saturating_sub(take);
            let mask = (1u32 << take).saturating_sub(1);
            val = (val << take) | ((byte >> shift) & mask);
            self.bit_pos = self.bit_pos.saturating_add(take);
            left = left.saturating_sub(take);
        }
        Some(val)
    }

    /// `end_bit` を超える部分を LSB 側ゼロ埋めして先読みします（位置は進めません）。
    pub fn peek_bits_zero_padded(&self, count: usize, end_bit: usize) -> u32 {
        if count == 0 || count > 32 {
            return 0;
        }
        let limit = end_bit.min(self.total_bits());
        let avail = limit.saturating_sub(self.bit_pos);
        let to_read = count.min(avail);
        let mut val = 0u32;
        let mut pos = self.bit_pos;
        let mut left = to_read;
        while left > 0 {
            let byte_idx = pos >> 3;
            let bit_in_byte = pos & 7;
            let take = left.min(8usize.saturating_sub(bit_in_byte));
            let Some(&byte_u8) = self.data.get(byte_idx) else {
                break;
            };
            let byte = byte_u8 as u32;
            let shift = 8usize.saturating_sub(bit_in_byte).saturating_sub(take);
            let mask = (1u32 << take).saturating_sub(1);
            val = (val << take) | ((byte >> shift) & mask);
            pos = pos.saturating_add(take);
            left = left.saturating_sub(take);
        }
        let pad = count.saturating_sub(to_read);
        if pad > 0 {
            val <<= pad;
        }
        val
    }

    /// `end_bit` 境界でクランプしつつ指定ビット数を読み取ります（不足分はゼロ埋め）。
    pub fn read_bits_clamped(&mut self, count: usize, end_bit: usize) -> u32 {
        let val = self.peek_bits_zero_padded(count, end_bit);
        let limit = end_bit.min(self.total_bits());
        let avail = limit.saturating_sub(self.bit_pos);
        self.bit_pos = self.bit_pos.saturating_add(count.min(avail));
        val
    }
}

/// ヒープ再確保を行わない固定容量 MP3 ビットリザーバです。
pub struct Mp3BitReservoir {
    buf: [u8; MP3_BIT_RESERVOIR_BYTES],
    len: usize,
}

impl Default for Mp3BitReservoir {
    fn default() -> Self {
        Self::new()
    }
}

impl Mp3BitReservoir {
    /// 空のビットリザーバを生成します。
    pub const fn new() -> Self {
        Self {
            buf: [0u8; MP3_BIT_RESERVOIR_BYTES],
            len: 0,
        }
    }

    /// リザーバ内容をゼロクリアして空にします。
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// 現在の蓄積バイト数を返します。
    pub const fn len(&self) -> usize {
        self.len
    }

    /// 空かどうかを返します。
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 蓄積済みバイト列スライスを返します。
    pub fn as_slice(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or(&[])
    }

    /// メインデータのみをリザーバへ追記します（シーク事前充填用）。
    pub fn push_main_data(&mut self, main_data: &[u8]) {
        if main_data.is_empty() {
            return;
        }
        if main_data.len() >= MP3_BIT_RESERVOIR_BYTES {
            let skip = main_data.len().saturating_sub(MP3_BIT_RESERVOIR_BYTES);
            if let Some(src) = main_data.get(skip..) {
                self.buf.copy_from_slice(src);
                self.len = MP3_BIT_RESERVOIR_BYTES;
            }
            return;
        }
        let max_keep = MP3_BIT_RESERVOIR_BYTES.saturating_sub(main_data.len());
        let keep = self.len.min(max_keep);
        let drop_bytes = self.len.saturating_sub(keep);
        if drop_bytes > 0 {
            self.buf.copy_within(drop_bytes..self.len, 0);
        }
        let write_end = keep.saturating_add(main_data.len());
        if let Some(dst) = self.buf.get_mut(keep..write_end) {
            dst.copy_from_slice(main_data);
            self.len = write_end;
        }
    }

    /// 現フレームのメインデータを追記し、`main_data_begin` 遡り開始位置を返します。
    ///
    /// 蓄積量不足（ストリーム途中開始等）の場合は蓄積のみ進めて `None` を返します。
    pub fn prepare_frame(
        &mut self,
        main_data_begin: usize,
        main_data: &[u8],
    ) -> Option<(&[u8], usize)> {
        let prev_len = self.len;
        if main_data_begin > prev_len {
            self.push_main_data(main_data);
            return None;
        }
        let orig_start = prev_len.saturating_sub(main_data_begin);
        let drop_bytes = if main_data.len() >= MP3_BIT_RESERVOIR_BYTES {
            prev_len
        } else {
            let max_keep = MP3_BIT_RESERVOIR_BYTES.saturating_sub(main_data.len());
            prev_len.saturating_sub(prev_len.min(max_keep))
        };
        self.push_main_data(main_data);
        if orig_start < drop_bytes {
            return None;
        }
        let start_offset = orig_start.saturating_sub(drop_bytes);
        let slice = self.buf.get(..self.len)?;
        Some((slice, start_offset))
    }
}
