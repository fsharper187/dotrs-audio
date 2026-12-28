//! WavPack LSB-first ビットストリーム・3-Median 適応 Golomb-Rice・ゼロラン・Hybrid 量子化です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::wavpack::subblocks::{ID_ENTROPY_VARS, ID_HYBRID_PROFILE, write_subblock};
use crate::wavpack::tables::{wp_exp2_u16, wp_log2_u32};

const MEDIAN_INIT: [u32; 3] = [0, 0, 0];
const MAX_ZERO_RUN: u32 = 1 << 20;

/// LSB-first ビットリーダーです。
pub struct WvBitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u64,
    bits_in_buf: u32,
}

impl<'a> WvBitReader<'a> {
    /// スライスから LSB-first ビットリーダーを構築します。
    pub const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_buf: 0,
            bits_in_buf: 0,
        }
    }

    #[inline]
    fn refill(&mut self) {
        while self.bits_in_buf <= 56 {
            let Some(&b) = self.data.get(self.byte_pos) else {
                break;
            };
            self.bit_buf |= (b as u64) << self.bits_in_buf;
            self.bits_in_buf = self.bits_in_buf.saturating_add(8);
            self.byte_pos = self.byte_pos.saturating_add(1);
        }
    }

    /// 1 ビットを読み取ります。
    #[inline]
    pub fn read_bit(&mut self) -> CodecResult<u32> {
        if self.bits_in_buf == 0 {
            self.refill();
        }
        if self.bits_in_buf == 0 {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        let bit = (self.bit_buf & 1) as u32;
        self.bit_buf >>= 1;
        self.bits_in_buf = self.bits_in_buf.saturating_sub(1);
        Ok(bit)
    }

    /// 1 ビットを読み取ります（終端時は `None`）。
    #[inline]
    pub fn try_read_bit(&mut self) -> Option<u32> {
        if self.bits_in_buf == 0 {
            self.refill();
        }
        if self.bits_in_buf == 0 {
            return None;
        }
        let bit = (self.bit_buf & 1) as u32;
        self.bit_buf >>= 1;
        self.bits_in_buf = self.bits_in_buf.saturating_sub(1);
        Some(bit)
    }

    /// 最大 32 ビットを読み取ります（LSB-first）。
    #[inline]
    pub fn read_bits(&mut self, count: u32) -> CodecResult<u32> {
        if count == 0 {
            return Ok(0);
        }
        if count > 32 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidParameter));
        }
        if self.bits_in_buf < count {
            self.refill();
        }
        if self.bits_in_buf < count {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        let mask = if count == 32 {
            u32::MAX as u64
        } else {
            (1u64 << count) - 1
        };
        let val = (self.bit_buf & mask) as u32;
        self.bit_buf >>= count;
        self.bits_in_buf = self.bits_in_buf.saturating_sub(count);
        Ok(val)
    }

    /// `[0, limit]` の打ち切り二進符号（Truncated Binary）を読み取ります。
    pub fn read_code(&mut self, maxcode: u32) -> CodecResult<u32> {
        if maxcode == 0 {
            return Ok(0);
        }
        let bits = 32u32.saturating_sub(maxcode.leading_zeros());
        let extra = (1u64 << bits)
            .saturating_sub(1)
            .saturating_sub(maxcode as u64) as u32;
        let low_bits = bits.saturating_sub(1);
        let mut val = self.read_bits(low_bits)?;
        if val >= extra {
            let next_bit = self.read_bit()?;
            val = (val << 1).wrapping_add(next_bit).wrapping_sub(extra);
        }
        Ok(val)
    }

    /// `0` 終端の単進数（Unary）＋ バイナリ尾部の Elias gamma 符号を読み取ります。
    pub fn read_elias_gamma(&mut self) -> CodecResult<u32> {
        let mut ones = 0u32;
        while self.read_bit()? == 1 {
            ones = ones.saturating_add(1);
            if ones > 28 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "WavPack Elias gamma 符号長が上限を超過しました",
                ));
            }
        }
        if ones == 0 {
            return Ok(0);
        }
        let tail = self.read_bits(ones)?;
        Ok(((1u32 << ones) | tail).saturating_sub(1))
    }
}

/// LSB-first ビットライターです。
pub struct WvBitWriter {
    out: Vec<u8>,
    bit_buf: u64,
    bits_in_buf: u32,
}

impl Default for WvBitWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl WvBitWriter {
    /// 空の LSB-first ビットライターを構築します。
    pub const fn new() -> Self {
        Self {
            out: Vec::new(),
            bit_buf: 0,
            bits_in_buf: 0,
        }
    }

    #[inline]
    fn flush_full_bytes(&mut self) {
        while self.bits_in_buf >= 8 {
            self.out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bits_in_buf = self.bits_in_buf.saturating_sub(8);
        }
    }

    /// 1 ビットを書き込みます。
    #[inline]
    pub fn write_bit(&mut self, bit: u32) {
        self.bit_buf |= ((bit & 1) as u64) << self.bits_in_buf;
        self.bits_in_buf = self.bits_in_buf.saturating_add(1);
        if self.bits_in_buf >= 32 {
            self.flush_full_bytes();
        }
    }

    /// 最大 32 ビットを書き込みます（LSB-first）。
    #[inline]
    pub fn write_bits(&mut self, val: u32, count: u32) {
        if count == 0 {
            return;
        }
        let mask = if count >= 32 {
            u32::MAX as u64
        } else {
            (1u64 << count) - 1
        };
        let v = (val as u64) & mask;
        if self.bits_in_buf.saturating_add(count) > 64 {
            self.flush_full_bytes();
        }
        self.bit_buf |= v << self.bits_in_buf;
        self.bits_in_buf = self.bits_in_buf.saturating_add(count);
        self.flush_full_bytes();
    }

    /// `[0, maxcode]` の打ち切り二進符号（Truncated Binary）を書き込みます。
    pub fn write_code(&mut self, value: u32, maxcode: u32) {
        if maxcode == 0 {
            return;
        }
        let bits = 32u32.saturating_sub(maxcode.leading_zeros());
        let extra = (1u64 << bits)
            .saturating_sub(1)
            .saturating_sub(maxcode as u64) as u32;
        if value < extra {
            self.write_bits(value, bits.saturating_sub(1));
        } else {
            let shifted = value.saturating_add(extra);
            self.write_bits(shifted >> 1, bits.saturating_sub(1));
            self.write_bit(shifted & 1);
        }
    }

    /// Elias gamma 符号（0 以上の整数）を書き込みます。
    pub fn write_elias_gamma(&mut self, value: u32) {
        let v = value.saturating_add(1);
        let bits = 31u32.saturating_sub(v.leading_zeros());
        for _ in 0..bits {
            self.write_bit(1);
        }
        self.write_bit(0);
        if bits > 0 {
            self.write_bits(v & ((1u32 << bits) - 1), bits);
        }
    }

    /// 残余ビットを 0 埋めしてバイト列を取り出します。
    pub fn finish(mut self) -> Vec<u8> {
        self.flush_full_bytes();
        if self.bits_in_buf > 0 {
            self.out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf = 0;
            self.bits_in_buf = 0;
        }
        self.out
    }

    /// 現在のバイト長が偶数かどうか（未フラッシュ分含む概算）。
    pub const fn is_empty(&self) -> bool {
        self.out.is_empty() && self.bits_in_buf == 0
    }
}

/// チャンネル単位の 3-Median 適応 Golomb-Rice 状態です。
#[derive(Clone, Copy, Debug)]
pub struct EntropyChannelState {
    pub median: [u32; 3],
}

impl Default for EntropyChannelState {
    fn default() -> Self {
        Self::new()
    }
}

impl EntropyChannelState {
    /// ゼロ初期化した状態を構築します。
    pub const fn new() -> Self {
        Self {
            median: MEDIAN_INIT,
        }
    }

    #[inline]
    fn get_median(&self, idx: usize) -> u32 {
        (self.median.get(idx).copied().unwrap_or(0) >> 4).saturating_add(1)
    }

    #[inline]
    fn inc_median(&mut self, idx: usize, div: u32) {
        if let Some(m) = self.median.get_mut(idx) {
            let add = (*m).wrapping_add(div).wrapping_div(div);
            *m = m.saturating_add(add.max(1));
        }
    }

    #[inline]
    fn dec_median(&mut self, idx: usize, div: u32) {
        if let Some(m) = self.median.get_mut(idx) {
            let sub = (*m).wrapping_add(div).wrapping_div(div);
            *m = m.saturating_sub(sub.max(1));
        }
    }

    /// 3-Median 変数で符号なし値 `mag` を符号化します。
    pub fn write_magnitude(&mut self, writer: &mut WvBitWriter, mut mag: u32) {
        let m0 = self.get_median(0);
        if mag < m0 {
            writer.write_bit(0);
            writer.write_code(mag, m0.saturating_sub(1));
            self.dec_median(0, 128);
            return;
        }
        writer.write_bit(1);
        mag = mag.saturating_sub(m0);
        self.inc_median(0, 16);

        let m1 = self.get_median(1);
        if mag < m1 {
            writer.write_bit(0);
            writer.write_code(mag, m1.saturating_sub(1));
            self.dec_median(1, 64);
            return;
        }
        writer.write_bit(1);
        mag = mag.saturating_sub(m1);
        self.inc_median(1, 8);

        let m2 = self.get_median(2);
        if mag < m2 {
            writer.write_bit(0);
            writer.write_code(mag, m2.saturating_sub(1));
            self.dec_median(2, 32);
            return;
        }
        writer.write_bit(1);
        mag = mag.saturating_sub(m2);
        self.inc_median(2, 4);

        let q = mag / m2;
        let r = mag % m2;
        writer.write_elias_gamma(q);
        writer.write_code(r, m2.saturating_sub(1));
    }

    /// 3-Median 変数で符号なし値を復号します。
    pub fn read_magnitude(&mut self, reader: &mut WvBitReader<'_>) -> CodecResult<u32> {
        let m0 = self.get_median(0);
        if reader.read_bit()? == 0 {
            let val = reader.read_code(m0.saturating_sub(1))?;
            self.dec_median(0, 128);
            return Ok(val);
        }
        let mut base = m0;
        self.inc_median(0, 16);

        let m1 = self.get_median(1);
        if reader.read_bit()? == 0 {
            let val = reader.read_code(m1.saturating_sub(1))?;
            self.dec_median(1, 64);
            return Ok(base.saturating_add(val));
        }
        base = base.saturating_add(m1);
        self.inc_median(1, 8);

        let m2 = self.get_median(2);
        if reader.read_bit()? == 0 {
            let val = reader.read_code(m2.saturating_sub(1))?;
            self.dec_median(2, 32);
            return Ok(base.saturating_add(val));
        }
        base = base.saturating_add(m2);
        self.inc_median(2, 4);

        let q = reader.read_elias_gamma()?;
        let r = reader.read_code(m2.saturating_sub(1))?;
        let extra = q
            .checked_mul(m2)
            .and_then(|v| v.checked_add(r))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        base.checked_add(extra)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))
    }

    /// 符号付き 32-bit 残差（`i32::MIN` 安全）を書き込みます。
    #[inline]
    pub fn write_residual_i32(&mut self, writer: &mut WvBitWriter, value: i32) {
        if value == 0 {
            self.write_magnitude(writer, 0);
        } else if value > 0 {
            self.write_magnitude(writer, value as u32);
            writer.write_bit(0);
        } else {
            // 負値は `abs - 1` ではなくそのまま `unsigned_abs()` を送り sign=1 とする（`i32::MIN` も安全）
            self.write_magnitude(writer, value.unsigned_abs());
            writer.write_bit(1);
        }
    }

    /// 符号付き 32-bit 残差（`i32::MIN` 安全）を読み取ります。
    #[inline]
    pub fn read_residual_i32(&mut self, reader: &mut WvBitReader<'_>) -> CodecResult<i32> {
        let mag = self.read_magnitude(reader)?;
        if mag == 0 {
            return Ok(0);
        }
        let sign = reader.read_bit()?;
        if sign == 0 {
            Ok(mag as i32)
        } else if mag == (i32::MAX as u32).wrapping_add(1) {
            Ok(i32::MIN)
        } else {
            Ok((mag as i32).wrapping_neg())
        }
    }
}

/// ゼロラン長付きで残差スライス全体をエンコードします（`ID_WV_BITSTREAM` / `ID_WVC_BITSTREAM` 共通）。
pub fn encode_residuals_with_zero_runs(
    values: &[i32],
    channels: usize,
    states: &mut [EntropyChannelState; 2],
    writer: &mut WvBitWriter,
) {
    let ch_count = channels.clamp(1, 2);
    let mut i = 0usize;
    while i < values.len() {
        let v = values.get(i).copied().unwrap_or(0);
        if v == 0 {
            let mut run = 0u32;
            let mut j = i;
            while j < values.len() && run < MAX_ZERO_RUN && values.get(j).copied().unwrap_or(1) == 0
            {
                run = run.saturating_add(1);
                j = j.saturating_add(1);
            }
            if run >= 4 {
                writer.write_bit(1);
                writer.write_elias_gamma(run.saturating_sub(4));
                i = j;
                continue;
            }
        }
        writer.write_bit(0);
        let ch = i % ch_count;
        if let Some(st) = states.get_mut(ch) {
            st.write_residual_i32(writer, v);
        }
        i = i.saturating_add(1);
    }
}

/// ゼロラン長付きで指定サンプル数の残差を復号します。
pub fn decode_residuals_with_zero_runs(
    reader: &mut WvBitReader<'_>,
    total_samples: usize,
    channels: usize,
    states: &mut [EntropyChannelState; 2],
    out: &mut [i32],
) -> CodecResult<()> {
    let ch_count = channels.clamp(1, 2);
    let mut i = 0usize;
    while i < total_samples {
        let is_run = reader.read_bit()? == 1;
        if is_run {
            let run = reader.read_elias_gamma()?.saturating_add(4) as usize;
            let end = i.saturating_add(run);
            if end > total_samples {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "WavPack ゼロラン長がブロックサンプル数を超過しました",
                ));
            }
            if let Some(dst) = out.get_mut(i..end) {
                dst.fill(0);
            }
            i = end;
            continue;
        }
        let ch = i % ch_count;
        let val = match states.get_mut(ch) {
            Some(st) => st.read_residual_i32(reader)?,
            None => 0,
        };
        if let Some(slot) = out.get_mut(i) {
            *slot = val;
        }
        i = i.saturating_add(1);
    }
    Ok(())
}

/// `ID_ENTROPY_VARS` サブブロックを読み取ります。
pub fn read_entropy_vars(
    bytes: Option<&[u8]>,
    is_mono: bool,
) -> CodecResult<[EntropyChannelState; 2]> {
    let mut states = [EntropyChannelState::new(); 2];
    let Some(b) = bytes else {
        return Ok(states);
    };
    let count = if is_mono { 3 } else { 6 };
    let mut idx = 0usize;
    while idx < count {
        let off = idx.saturating_mul(2);
        let (Some(&lo), Some(&hi)) = (b.get(off), b.get(off.saturating_add(1))) else {
            break;
        };
        let val = wp_exp2_u16(u16::from_le_bytes([lo, hi]));
        let ch = idx / 3;
        let m = idx % 3;
        if let Some(st) = states.get_mut(ch)
            && let Some(slot) = st.median.get_mut(m)
        {
            *slot = val;
        }
        idx = idx.saturating_add(1);
    }
    Ok(states)
}

/// `ID_ENTROPY_VARS` サブブロックを書き出します。
pub fn write_entropy_vars(
    out: &mut Vec<u8>,
    states: &[EntropyChannelState; 2],
    is_mono: bool,
) -> CodecResult<()> {
    let ch_count: usize = if is_mono { 1 } else { 2 };
    let mut payload = Vec::with_capacity(ch_count.saturating_mul(6));
    let mut ch = 0usize;
    while ch < ch_count {
        if let Some(st) = states.get(ch) {
            for &m in &st.median {
                payload.extend_from_slice(&wp_log2_u32(m).to_le_bytes());
            }
        }
        ch = ch.saturating_add(1);
    }
    write_subblock(out, ID_ENTROPY_VARS, &payload)
}

/// ハイブリッド量子化制御プロファイル（`ID_HYBRID_PROFILE`）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HybridProfile {
    pub target_bps_q8: u16,
    pub step_shift: u8,
    pub noise_shaping: bool,
}

impl HybridProfile {
    /// 指定された目標 bits/sample（Q8 固定小数点）と量子化レベルから構築します。
    pub const fn new(target_bps_q8: u16, step_shift: u8, noise_shaping: bool) -> Self {
        Self {
            target_bps_q8,
            step_shift,
            noise_shaping,
        }
    }

    /// `ID_HYBRID_PROFILE` サブブロック（4 バイト）から解析します。
    pub fn from_bytes(bytes: &[u8]) -> CodecResult<Self> {
        let (Some(&b0), Some(&b1), Some(&b2), Some(&b3)) =
            (bytes.first(), bytes.get(1), bytes.get(2), bytes.get(3))
        else {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack ID_HYBRID_PROFILE サブブロック長が不足しています",
            ));
        };
        Ok(Self {
            target_bps_q8: u16::from_le_bytes([b0, b1]),
            step_shift: b2.min(20),
            noise_shaping: (b3 & 1) != 0,
        })
    }

    /// `ID_HYBRID_PROFILE` サブブロックを書き出します。
    pub fn write_subblock(&self, out: &mut Vec<u8>) -> CodecResult<()> {
        let [b0, b1] = self.target_bps_q8.to_le_bytes();
        let flags = u8::from(self.noise_shaping);
        write_subblock(
            out,
            ID_HYBRID_PROFILE,
            &[b0, b1, self.step_shift.min(20), flags],
        )
    }

    /// ビット幅・目標 bps から一様な量子化ステップ幅シフト量（`>= 1`）を算出します。
    pub fn compute_step_shift(effective_bits: u8, target_bps_q8: u16) -> u8 {
        let target_bits = (target_bps_q8.saturating_add(128)) >> 8;
        let eff = effective_bits.clamp(4, 24) as u16;
        let drop = eff.saturating_sub(target_bits.clamp(1, 24));
        drop.clamp(1, 14) as u8
    }

    /// 量子化ステップ幅（`1 << step_shift`）を返します。
    pub const fn step_size(&self) -> i64 {
        1i64 << (self.step_shift as u32)
    }
}

/// 閉ループ量子化残差 `res` をステップ幅 `step` で量子化し、`(q_res, dequant_res, err)` を返します。
#[inline]
pub fn hybrid_quantize_residual(
    res: i32,
    step: i64,
    shaping_err: i64,
    use_shaping: bool,
) -> (i32, i32, i64) {
    let shaped = if use_shaping {
        (res as i64).saturating_add(shaping_err >> 1)
    } else {
        res as i64
    };
    let half = step >> 1;
    let q = if shaped >= 0 {
        shaped.saturating_add(half) / step
    } else {
        shaped.saturating_sub(half) / step
    };
    let deq = q
        .saturating_mul(step)
        .clamp(i32::MIN as i64, i32::MAX as i64);
    let err = (res as i64).saturating_sub(deq);
    (
        q.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        deq as i32,
        err,
    )
}
