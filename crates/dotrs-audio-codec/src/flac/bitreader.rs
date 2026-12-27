//! RFC 9639 FLAC ストリーミング MSB-first ビットリーダです。
//!
//! 各ビット読み取り完了時点で `bits_in_buf` を常に `0..=7` に維持し、
//! 先読みバッファから 1 バイトを実際に消費した瞬間にのみ CRC-8 / CRC-16 を更新します。
//! これにより CRC-16 フッタや次フレーム先頭バイトの誤積算を構造的に防止します。

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::flac::crc_md5::{flac_crc8_byte, flac_crc16_byte};
use crate::io::CodecRead;

const READ_BUF_BYTES: usize = 512;

/// MSB-first ストリーミングビットリーダ（CRC-8 / CRC-16 自動積算付き）。
pub struct FlacBitReader {
    buf: [u8; READ_BUF_BYTES],
    buf_pos: usize,
    buf_len: usize,
    bit_buf: u64,
    bits_in_buf: u32,
    crc8: u8,
    crc16: u16,
}

impl Default for FlacBitReader {
    fn default() -> Self {
        Self::new()
    }
}

impl FlacBitReader {
    /// 空のビットリーダを構築します。
    pub const fn new() -> Self {
        Self {
            buf: [0u8; READ_BUF_BYTES],
            buf_pos: 0,
            buf_len: 0,
            bit_buf: 0,
            bits_in_buf: 0,
            crc8: 0,
            crc16: 0,
        }
    }

    /// シーク後などに内部先読みバッファとビット状態・CRC を完全にリセットします。
    pub fn reset(&mut self) {
        self.buf_pos = 0;
        self.buf_len = 0;
        self.bit_buf = 0;
        self.bits_in_buf = 0;
        self.crc8 = 0;
        self.crc16 = 0;
    }

    /// バイト境界時の正確な基底ストリーム位置を返します。
    pub const fn stream_position(&self, reader_pos: u64) -> u64 {
        let buffered = self.buf_len.saturating_sub(self.buf_pos) as u64;
        reader_pos.saturating_sub(buffered)
    }

    /// 新しいフレーム先頭で CRC-8 / CRC-16 アキュムレータを初期化します。
    pub fn begin_frame(&mut self) {
        self.crc8 = 0;
        self.crc16 = 0;
    }

    /// 現在のフレームヘッダ CRC-8 積算値を返します。
    pub const fn crc8(&self) -> u8 {
        self.crc8
    }

    /// 現在のフレーム CRC-16 積算値を返します。
    pub const fn crc16(&self) -> u16 {
        self.crc16
    }

    /// 内部先読みバッファを補充します（`false` は EOF）。
    fn refill(&mut self, reader: &mut dyn CodecRead) -> CodecResult<bool> {
        if self.buf_pos < self.buf_len {
            return Ok(true);
        }
        let n = reader.read_up_to(&mut self.buf)?;
        if n == 0 {
            self.buf_pos = 0;
            self.buf_len = 0;
            return Ok(false);
        }
        self.buf_pos = 0;
        self.buf_len = n;
        Ok(true)
    }

    /// 先読みバッファから 1 バイトを非消費で覗き見し、EOF かどうかを返します。
    pub fn peek_is_eof(&mut self, reader: &mut dyn CodecRead) -> CodecResult<bool> {
        if self.bits_in_buf > 0 {
            return Ok(false);
        }
        Ok(!self.refill(reader)?)
    }

    /// 先読みバッファから 1 バイトを CRC 更新なしで取り出します。
    pub fn read_u8_raw_no_crc(&mut self, reader: &mut dyn CodecRead) -> CodecResult<u8> {
        if self.bits_in_buf != 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "非バイト境界での生バイト読み取りが要求されました",
            ));
        }
        if !self.refill(reader)? {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        let byte = self
            .buf
            .get(self.buf_pos)
            .copied()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        self.buf_pos = self.buf_pos.saturating_add(1);
        Ok(byte)
    }

    /// CRC-16 フッタ読み取り用に 2 バイト BE 値を CRC 更新なしで取得します。
    pub fn read_u16_be_no_crc(&mut self, reader: &mut dyn CodecRead) -> CodecResult<u16> {
        let hi = self.read_u8_raw_no_crc(reader)?;
        let lo = self.read_u8_raw_no_crc(reader)?;
        Ok(u16::from_be_bytes([hi, lo]))
    }

    /// 内部先読みから 1 バイトを引き出し、CRC-8 と CRC-16 を両方更新します。
    fn consume_byte(&mut self, reader: &mut dyn CodecRead) -> CodecResult<u8> {
        if !self.refill(reader)? {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        let byte = self
            .buf
            .get(self.buf_pos)
            .copied()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        self.buf_pos = self.buf_pos.saturating_add(1);
        self.crc8 = flac_crc8_byte(self.crc8, byte);
        self.crc16 = flac_crc16_byte(self.crc16, byte);
        Ok(byte)
    }

    /// バイト境界で 1 バイトを読み取り、CRC-8 と CRC-16 を更新します。
    pub fn read_u8(&mut self, reader: &mut dyn CodecRead) -> CodecResult<u8> {
        if self.bits_in_buf == 0 {
            return self.consume_byte(reader);
        }
        Ok(self.read_bits_u64(reader, 8)? as u8)
    }

    /// バイト境界で 2 バイト BE 整数を読み取り、CRC-8 と CRC-16 を更新します。
    pub fn read_u16_be(&mut self, reader: &mut dyn CodecRead) -> CodecResult<u16> {
        let hi = self.read_u8(reader)?;
        let lo = self.read_u8(reader)?;
        Ok(u16::from_be_bytes([hi, lo]))
    }

    /// `0..=33` ビットの符号なし整数を MSB-first で読み取ります。
    ///
    /// 完了時 `self.bits_in_buf` は常に `0..=7` に収まります。
    pub fn read_bits_u64(&mut self, reader: &mut dyn CodecRead, mut bits: u32) -> CodecResult<u64> {
        if bits == 0 {
            return Ok(0);
        }
        if bits > 33 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "FLAC ビット読み取り幅が上限（33 bits）を超過しました",
            ));
        }

        let mut out = 0u64;
        if self.bits_in_buf > 0 {
            let take = bits.min(self.bits_in_buf);
            let rem = self.bits_in_buf.saturating_sub(take);
            let mask = if take == 64 {
                u64::MAX
            } else {
                (1u64 << take).wrapping_sub(1)
            };
            out = (self.bit_buf >> rem) & mask;
            let rem_mask = if rem == 0 {
                0
            } else {
                (1u64 << rem).wrapping_sub(1)
            };
            self.bit_buf &= rem_mask;
            self.bits_in_buf = rem;
            bits = bits.saturating_sub(take);
        }

        while bits >= 8 {
            let byte = self.consume_byte(reader)?;
            out = (out << 8) | (byte as u64);
            bits = bits.saturating_sub(8);
        }

        if bits > 0 {
            let byte = self.consume_byte(reader)?;
            let rem = 8u32.saturating_sub(bits);
            out = (out << bits) | ((byte as u64) >> rem);
            let rem_mask = (1u64 << rem).wrapping_sub(1);
            self.bit_buf = (byte as u64) & rem_mask;
            self.bits_in_buf = rem;
        }

        Ok(out)
    }

    /// `1..=33` ビットの符号付き 2 の補数整数を MSB-first で読み取ります。
    pub fn read_bits_i64(&mut self, reader: &mut dyn CodecRead, bits: u32) -> CodecResult<i64> {
        if bits == 0 || bits > 33 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "FLAC 符号付きビット読み取り幅が範囲（1..=33 bits）外です",
            ));
        }
        let raw = self.read_bits_u64(reader, bits)?;
        let shift = 64u32.saturating_sub(bits);
        Ok(((raw << shift) as i64) >> shift)
    }

    /// 単項符号の連続 `0` ビット数をカウントし、終端の `1` ビットを消費します。
    pub fn read_unary_zeros(
        &mut self,
        reader: &mut dyn CodecRead,
        max_zeros: u32,
    ) -> CodecResult<u32> {
        let mut zeros = 0u32;
        loop {
            if self.bits_in_buf == 0 {
                let byte = self.consume_byte(reader)?;
                if byte == 0 {
                    zeros = zeros
                        .checked_add(8)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                    if zeros > max_zeros {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptData,
                            "FLAC 単項符号の連続ゼロ長が許容上限を超過しました",
                        ));
                    }
                    continue;
                }
                let lz = byte.leading_zeros();
                zeros = zeros
                    .checked_add(lz)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                if zeros > max_zeros {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptData,
                        "FLAC 単項符号の連続ゼロ長が許容上限を超過しました",
                    ));
                }
                let rem = 7u32.saturating_sub(lz);
                let rem_mask = if rem == 0 {
                    0
                } else {
                    (1u64 << rem).wrapping_sub(1)
                };
                self.bit_buf = (byte as u64) & rem_mask;
                self.bits_in_buf = rem;
                return Ok(zeros);
            }

            let avail = self.bits_in_buf;
            let val = (self.bit_buf as u8) & ((1u8 << avail).wrapping_sub(1));
            if val == 0 {
                zeros = zeros
                    .checked_add(avail)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                self.bit_buf = 0;
                self.bits_in_buf = 0;
                if zeros > max_zeros {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptData,
                        "FLAC 単項符号の連続ゼロ長が許容上限を超過しました",
                    ));
                }
                continue;
            }
            let aligned = val << (8u32.saturating_sub(avail));
            let lz = aligned.leading_zeros();
            zeros = zeros
                .checked_add(lz)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            if zeros > max_zeros {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "FLAC 単項符号の連続ゼロ長が許容上限を超過しました",
                ));
            }
            let consumed = lz.saturating_add(1);
            let rem = avail.saturating_sub(consumed);
            let rem_mask = if rem == 0 {
                0
            } else {
                (1u64 << rem).wrapping_sub(1)
            };
            self.bit_buf &= rem_mask;
            self.bits_in_buf = rem;
            return Ok(zeros);
        }
    }

    /// 残余パディングビットがすべて `0` であることを検証してバイト境界へ整列します。
    pub fn align_to_byte_zero(&mut self) -> CodecResult<()> {
        if self.bits_in_buf > 0 {
            let mask = (1u64 << self.bits_in_buf).wrapping_sub(1);
            if (self.bit_buf & mask) != 0 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "FLAC フレーム終端のパディングビットに非ゼロ値が検出されました",
                ));
            }
            self.bit_buf = 0;
            self.bits_in_buf = 0;
        }
        Ok(())
    }

    /// RFC 9639 §9.1.5 の UTF-8 風可変長整数（1..=7 バイト）を復号します。
    ///
    /// 冗長表現（Overlong Encoding）および不正プレフィックス／後続バイトを拒否します。
    pub fn read_utf8_coded_number(
        &mut self,
        reader: &mut dyn CodecRead,
        max_bytes: usize,
    ) -> CodecResult<u64> {
        let first = self.read_u8(reader)?;
        let (total_bytes, mut value): (usize, u64) = if (first & 0x80) == 0 {
            (1, first as u64)
        } else if (first & 0xE0) == 0xC0 {
            (2, (first & 0x1F) as u64)
        } else if (first & 0xF0) == 0xE0 {
            (3, (first & 0x0F) as u64)
        } else if (first & 0xF8) == 0xF0 {
            (4, (first & 0x07) as u64)
        } else if (first & 0xFC) == 0xF8 {
            (5, (first & 0x03) as u64)
        } else if (first & 0xFE) == 0xFC {
            (6, (first & 0x01) as u64)
        } else if first == 0xFE {
            (7, 0)
        } else {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "FLAC UTF-8 風可変長番号の先頭バイトが不正です",
            ));
        };

        if total_bytes > max_bytes {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "FLAC UTF-8 風可変長番号のバイト長が許容上限を超過しました",
            ));
        }

        let mut i = 1usize;
        while i < total_bytes {
            let cont = self.read_u8(reader)?;
            if (cont & 0xC0) != 0x80 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "FLAC UTF-8 風可変長番号の後続バイトが不正です",
                ));
            }
            value = (value << 6) | ((cont & 0x3F) as u64);
            i = i.saturating_add(1);
        }

        let min_value = match total_bytes {
            1 => 0u64,
            2 => 1u64 << 7,
            3 => 1u64 << 11,
            4 => 1u64 << 16,
            5 => 1u64 << 21,
            6 => 1u64 << 26,
            7 => 1u64 << 31,
            _ => return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader)),
        };
        if value < min_value {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "FLAC UTF-8 風可変長番号に冗長表現が検出されました",
            ));
        }
        Ok(value)
    }
}
