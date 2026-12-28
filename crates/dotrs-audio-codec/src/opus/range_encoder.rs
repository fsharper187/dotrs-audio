//! RFC 6716 §4.1 双方向エントロピー符号化器（前方レンジ符号＋後方生ビット共有）です。
//!
//! `range_coder.rs` の `RangeDecoder` と確率区間分割式・整数除算・`nbits_total` 初期値・
//! `tell()` / `tell_frac()` 精度において 1 ビット誤差なく完全鏡像一致します。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::opus::range_coder::ec_ilog;

const EC_SYM_BITS: u32 = 8;
const EC_CODE_BITS: u32 = 32;
const EC_CODE_TOP: u32 = 1u32 << (EC_CODE_BITS - 1);
const EC_CODE_BOT: u32 = EC_CODE_TOP >> EC_SYM_BITS;
const BITRES: u32 = 3;

/// RFC 6716 §4.1.6 `tell_frac` 1/8 ビット精度補正テーブル（`range_coder.rs` と完全同一）。
static TELL_FRAC_CORRECTION: [u32; 8] = [
    35_733, 38_967, 42_495, 46_340, 50_535, 55_109, 60_097, 65_535,
];

/// RFC 6716 §4.1 準拠のデュアルエンド `OpusRangeEncoder` です。
pub struct OpusRangeEncoder {
    buf: Vec<u8>,
    rng: u32,
    val: u32,
    rem: i32,
    ext: u32,
    end_bits: u64,
    nend_bits: u32,
    end_buf: Vec<u8>,
    nbits_total: i32,
    error: bool,
}

impl Default for OpusRangeEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl OpusRangeEncoder {
    /// 既定容量でレンジエンコーダを初期化します（RFC 6716 §4.1.1）。
    pub fn new() -> Self {
        Self::with_capacity(256)
    }

    /// 初期バッファ容量ヒント付きでレンジエンコーダを初期化します。
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
            rng: EC_CODE_TOP,
            val: 0,
            rem: -1,
            ext: 0,
            end_bits: 0,
            nend_bits: 0,
            end_buf: Vec::new(),
            nbits_total: EC_CODE_BITS as i32,
            error: false,
        }
    }

    /// 内部状態をクリアして再利用可能にします。
    pub fn reset(&mut self) {
        self.buf.clear();
        self.rng = EC_CODE_TOP;
        self.val = 0;
        self.rem = -1;
        self.ext = 0;
        self.end_bits = 0;
        self.nend_bits = 0;
        self.end_buf.clear();
        self.nbits_total = EC_CODE_BITS as i32;
        self.error = false;
    }

    /// これまでに書き込んだ概算ビット数上限 `tell()` を返します。
    pub const fn tell(&self) -> u32 {
        let bits = self.nbits_total.saturating_sub(ec_ilog(self.rng));
        if bits < 0 { 0 } else { bits as u32 }
    }

    /// 現在の消費ビット数上限を 1/8 ビット単位で返します（`RangeDecoder::tell_frac` と鏡像）。
    pub fn tell_frac(&self) -> u32 {
        let nbits = self.nbits_total << BITRES;
        let mut l = ec_ilog(self.rng);
        let shift = l - 16;
        let r = if shift >= 0 {
            self.rng >> (shift as u32)
        } else {
            self.rng << ((-shift) as u32)
        };
        let mut b = ((r >> 12) as usize).saturating_sub(8);
        if b > 7 {
            b = 7;
        }
        let corr = TELL_FRAC_CORRECTION.get(b).copied().unwrap_or(65_535);
        if r > corr {
            b = b.saturating_add(1);
        }
        l = (l << BITRES) + (b as i32);
        let frac = nbits.saturating_sub(l);
        if frac < 0 { 0 } else { frac as u32 }
    }

    /// 現在の内部エラーフラグを返します。
    pub const fn has_error(&self) -> bool {
        self.error
    }

    /// 前方と後方の合計確定済みバイト長（目安）を返します。
    pub fn approx_bytes(&self) -> usize {
        self.tell().saturating_add(7) as usize / 8
    }

    /// 現在の状態のスナップショットを作成します（レート制御バックトラック用）。
    pub fn snapshot(&self) -> Self {
        Self {
            buf: self.buf.clone(),
            rng: self.rng,
            val: self.val,
            rem: self.rem,
            ext: self.ext,
            end_bits: self.end_bits,
            nend_bits: self.nend_bits,
            end_buf: self.end_buf.clone(),
            nbits_total: self.nbits_total,
            error: self.error,
        }
    }

    fn carry_out(&mut self, c: i32) {
        if c != 0xFF {
            let carry = c >> (EC_SYM_BITS as i32);
            if self.rem >= 0 {
                let b = ((self.rem + carry) & 0xFF) as u8;
                self.buf.push(b);
            }
            if self.ext > 0 {
                let fill = ((0xFF + carry) & 0xFF) as u8;
                for _ in 0..self.ext {
                    self.buf.push(fill);
                }
                self.ext = 0;
            }
            self.rem = c & 0xFF;
        } else {
            self.ext = self.ext.saturating_add(1);
        }
    }

    fn normalize(&mut self) {
        while self.rng <= EC_CODE_BOT {
            self.carry_out((self.val >> (EC_CODE_BITS - EC_SYM_BITS - 1)) as i32);
            self.val = (self.val << EC_SYM_BITS) & (EC_CODE_TOP - 1);
            self.rng <<= EC_SYM_BITS;
            self.nbits_total = self.nbits_total.saturating_add(EC_SYM_BITS as i32);
        }
    }

    /// 累積頻度区間 `[fl, fh) / ft` のシンボルを前方レンジ符号化します。
    pub fn encode_symbol(&mut self, fl: u32, fh: u32, ft: u32) {
        if ft == 0 || fl >= fh || fh > ft {
            self.error = true;
            return;
        }
        let r = self.rng / ft;
        if r == 0 {
            self.error = true;
            return;
        }
        let s = r.saturating_mul(ft.saturating_sub(fh));
        if fl > 0 {
            self.val = self.val.wrapping_add(
                self.rng
                    .wrapping_sub(r.saturating_mul(ft.saturating_sub(fl))),
            );
            self.rng = r.saturating_mul(fh.saturating_sub(fl));
        } else {
            self.rng = self.rng.wrapping_sub(s);
        }
        if self.rng == 0 {
            self.error = true;
            self.rng = 1;
        }
        self.normalize();
    }

    /// 総周波数 `2^bits` の累積頻度区間 `[fl, fh)` を前方レンジ符号化します。
    pub fn encode_bin(&mut self, fl: u32, fh: u32, bits: u32) {
        let bits = bits.min(31);
        let ft = 1u32 << bits;
        if fl >= fh || fh > ft {
            self.error = true;
            return;
        }
        let r = self.rng >> bits;
        if r == 0 {
            self.error = true;
            return;
        }
        let s = r.saturating_mul(ft.saturating_sub(fh));
        if fl > 0 {
            self.val = self.val.wrapping_add(
                self.rng
                    .wrapping_sub(r.saturating_mul(ft.saturating_sub(fl))),
            );
            self.rng = r.saturating_mul(fh.saturating_sub(fl));
        } else {
            self.rng = self.rng.wrapping_sub(s);
        }
        if self.rng == 0 {
            self.error = true;
            self.rng = 1;
        }
        self.normalize();
    }

    /// 確率 `P(1) = 2^(-logp)` の 1 ビットシンボルを符号化します。
    pub fn encode_logp(&mut self, val: bool, logp: u32) {
        self.encode_bit_logp(u32::from(val), logp);
    }

    /// 確率 `P(1) = 2^(-logp)` の 1 ビット整数（`0` / 非 `0`）を符号化します。
    pub fn encode_bit_logp(&mut self, val: u32, logp: u32) {
        let logp = logp.min(31);
        let r = self.rng;
        let l = r >> logp;
        if val != 0 {
            self.val = self.val.wrapping_add(r.wrapping_sub(l));
            self.rng = l;
        } else {
            self.rng = r.wrapping_sub(l);
        }
        if self.rng == 0 {
            self.error = true;
            self.rng = 1;
        }
        self.normalize();
    }

    /// 8-bit 逆 CDF 表 `icdf`（末尾 `0`、総周波数 `2^ftb`）でシンボル `s` を符号化します。
    pub fn encode_icdf(&mut self, s: usize, icdf: &[u8], ftb: u32) {
        if icdf.is_empty() || s >= icdf.len() {
            self.error = true;
            return;
        }
        let ftb = ftb.min(31);
        let ft = 1u32 << ftb;
        let fl_i = if s > 0 {
            icdf.get(s.saturating_sub(1)).copied().unwrap_or(0) as u32
        } else {
            ft
        };
        let fh_i = icdf.get(s).copied().unwrap_or(0) as u32;
        let low = ft.saturating_sub(fl_i);
        let high = ft.saturating_sub(fh_i);
        self.encode_bin(low, high, ftb);
    }

    /// 16-bit 逆 CDF 表 `icdf`（末尾 `0`、総周波数 `2^ftb`）でシンボル `s` を符号化します。
    pub fn encode_icdf16(&mut self, s: usize, icdf: &[u16], ftb: u32) {
        if icdf.is_empty() || s >= icdf.len() {
            self.error = true;
            return;
        }
        let ftb = ftb.min(31);
        let ft = 1u32 << ftb;
        let fl_i = if s > 0 {
            icdf.get(s.saturating_sub(1)).copied().unwrap_or(0) as u32
        } else {
            ft
        };
        let fh_i = icdf.get(s).copied().unwrap_or(0) as u32;
        let low = ft.saturating_sub(fl_i);
        let high = ft.saturating_sub(fh_i);
        self.encode_bin(low, high, ftb);
    }

    /// 後方生ビット列 `bits` ビット（`0..=25`、LSB-first）を末尾ストリームへ追記します。
    pub fn encode_raw_bits(&mut self, val: u32, bits: u32) {
        if bits == 0 {
            return;
        }
        let bits = bits.min(25);
        let mask = (1u64 << bits) - 1;
        let mut w = self.end_bits;
        let mut avail = self.nend_bits;
        w |= ((val as u64) & mask) << avail;
        avail = avail.saturating_add(bits);
        while avail >= 8 {
            self.end_buf.push((w & 0xFF) as u8);
            w >>= 8;
            avail = avail.saturating_sub(8);
        }
        self.end_bits = w;
        self.nend_bits = avail;
        self.nbits_total = self.nbits_total.saturating_add(bits as i32);
    }

    /// `[0, ft)` の一様分布整数を符号化します（RFC 6716 §4.1.5）。
    pub fn encode_uint(&mut self, val: u32, ft: u32) -> CodecResult<()> {
        if ft == 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "encode_uint の上限 ft は 1 以上である必要があります",
            ));
        }
        if ft == 1 {
            return Ok(());
        }
        if val >= ft {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "encode_uint の値が上限 ft 以上です",
            ));
        }
        let ft_m1 = ft - 1;
        let ftb = ec_ilog(ft_m1) as u32;
        if ftb > 8 {
            let low_bits = ftb - 8;
            let top = (ft_m1 >> low_bits) + 1;
            let hi = val >> low_bits;
            self.encode_symbol(hi, hi.saturating_add(1), top);
            let mask = (1u32 << low_bits) - 1;
            self.encode_raw_bits(val & mask, low_bits);
        } else {
            self.encode_symbol(val, val.saturating_add(1), ft);
        }
        Ok(())
    }

    /// ラプラス分布シンボルを符号化し、実際に符号化した値（クランプ後）を返します。
    ///
    /// `RangeDecoder::decode_laplace`（`LAPLACE_MINP = 1`, `LAPLACE_NMIN = 16`）と完全鏡像です。
    pub fn encode_laplace(&mut self, raw_val: i32, mut fs: u32, decay: u32) -> i32 {
        const LAPLACE_MINP: u32 = 1;
        const LAPLACE_NMIN: u32 = 16;

        let clamped_in = raw_val.clamp(-32_767, 32_767);
        if clamped_in == 0 {
            let fh = fs.min(32_768).max(1);
            self.encode_bin(0, fh, 15);
            return 0;
        }
        let is_neg = clamped_in < 0;
        let target_mag = clamped_in.unsigned_abs();
        let mut fl = fs;
        fs = (((fs as u64).saturating_mul(decay as u64)) >> 15) as u32;
        fs = fs.saturating_add(LAPLACE_MINP);
        let mut k = 1u32;
        while k < target_mag && fs > LAPLACE_MINP {
            let two_fs = fs.saturating_mul(2);
            if fl.saturating_add(two_fs).saturating_add(two_fs) > 32_768 {
                break;
            }
            fl = fl.saturating_add(two_fs);
            fs = ((((fs.saturating_sub(LAPLACE_MINP)) as u64).saturating_mul(decay as u64)) >> 15)
                as u32;
            fs = fs.saturating_add(LAPLACE_MINP);
            k = k.saturating_add(1);
        }
        let mut encoded_mag = k;
        if fs <= LAPLACE_MINP && k < target_mag {
            let rem_room = 32_768u32.saturating_sub(fl).saturating_sub(2);
            let max_di = (rem_room / 2).min(LAPLACE_NMIN);
            let di = target_mag.saturating_sub(k).min(max_di);
            fl = fl.saturating_add(di.saturating_mul(2).saturating_mul(LAPLACE_MINP));
            encoded_mag = k.saturating_add(di);
        }
        if !is_neg {
            if fl.saturating_add(fs.saturating_mul(2)) <= 32_768 {
                fl = fl.saturating_add(fs);
            } else {
                // 正負ペア末尾の保護：負符号へ倒す代わりに正方向へ安全な終端幅を選ぶ
                let fh = fl.saturating_add(fs).min(32_768);
                if fh > fl {
                    self.encode_bin(fl, fh, 15);
                    return -(encoded_mag as i32);
                }
            }
        }
        let fh = fl.saturating_add(fs).min(32_768);
        if fh > fl {
            self.encode_bin(fl, fh, 15);
        } else {
            self.error = true;
        }
        if is_neg {
            -(encoded_mag as i32)
        } else {
            encoded_mag as i32
        }
    }

    fn flush_end_tail(&self) -> Vec<u8> {
        let mut tail = self.end_buf.clone();
        if self.nend_bits > 0 {
            tail.push((self.end_bits & 0xFF) as u8);
        }
        tail
    }

    /// VBR 最小バイト長で終端確定してバイト列を返します。
    pub fn finish_vbr(mut self) -> Vec<u8> {
        let mut l = (EC_CODE_BITS as i32).saturating_sub(ec_ilog(self.rng));
        if l < 0 {
            l = 0;
        }
        let mut msk = (EC_CODE_TOP - 1) >> (l as u32);
        let mut end = self.val.wrapping_add(msk) & !msk;
        if (end | msk) >= self.val.wrapping_add(self.rng) {
            l = l.saturating_add(1);
            msk >>= 1;
            end = self.val.wrapping_add(msk) & !msk;
        }
        let mut rem_bits = l;
        while rem_bits > 0 {
            self.carry_out((end >> (EC_CODE_BITS - EC_SYM_BITS - 1)) as i32);
            end = (end << EC_SYM_BITS) & (EC_CODE_TOP - 1);
            rem_bits = rem_bits.saturating_sub(EC_SYM_BITS as i32);
        }
        if self.rem >= 0 || self.ext > 0 {
            self.carry_out(0);
        }

        let tail = self.flush_end_tail();
        let unused_fwd_bits = if rem_bits < 0 { (-rem_bits) as u32 } else { 0 };

        let mut out = self.buf;
        if !tail.is_empty() {
            if self.nend_bits > 0 && !out.is_empty() && unused_fwd_bits >= self.nend_bits {
                // 最終前方バイトの未使用下位ビットと後方部分バイトを 1 バイト共有可能
                if let (Some(last_fwd), Some(&last_tail)) = (out.last_mut(), tail.last()) {
                    *last_fwd |= last_tail;
                }
                for &b in tail.iter().rev().skip(1) {
                    out.push(b);
                }
            } else {
                for &b in tail.iter().rev() {
                    out.push(b);
                }
            }
        }
        if out.is_empty() {
            out.push(0);
        }
        out
    }

    /// 目標バイト長 `target_bytes` へ正確にパディング確定してバイト列を返します。
    ///
    /// 後方生ビットを末尾へ先に配置し、前方レンジ終了ビットは区間 `[val, val + rng)` 内の
    /// 末尾バイトと整合する値に確定するため、CBR / 固定長パケットでも 100% 厳密復号されます。
    pub fn finish_cbr(mut self, target_bytes: usize) -> CodecResult<Vec<u8>> {
        if target_bytes == 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "OpusRangeEncoder::finish_cbr の target_bytes は 1 以上である必要があります",
            ));
        }
        let tail = self.flush_end_tail();
        if tail.len() > target_bytes {
            return Err(CodecError::new(
                CodecErrorKind::InvalidDataLength,
                "後方生ビット列が目標パケット長を超過しました",
            ));
        }

        let mut raw_out = vec![0u8; target_bytes];
        for (i, &b) in tail.iter().enumerate() {
            let idx = target_bytes.saturating_sub(1).saturating_sub(i);
            if let Some(dst) = raw_out.get_mut(idx) {
                *dst = b;
            }
        }

        let mut l = (EC_CODE_BITS as i32).saturating_sub(ec_ilog(self.rng));
        if l < 0 {
            l = 0;
        }
        let mut msk = (EC_CODE_TOP - 1) >> (l as u32);
        let mut end = self.val.wrapping_add(msk) & !msk;
        if (end | msk) >= self.val.wrapping_add(self.rng) {
            l = l.saturating_add(1);
            msk >>= 1;
            end = self.val.wrapping_add(msk) & !msk;
        }

        let mut rem_bits = l;
        while rem_bits > 0 {
            self.carry_out((end >> (EC_CODE_BITS - EC_SYM_BITS - 1)) as i32);
            end = (end << EC_SYM_BITS) & (EC_CODE_TOP - 1);
            rem_bits = rem_bits.saturating_sub(EC_SYM_BITS as i32);
        }
        if self.rem >= 0 || self.ext > 0 {
            self.carry_out(0);
        }

        let fwd_len = self.buf.len();
        let tail_start = target_bytes.saturating_sub(tail.len());
        if fwd_len > tail_start {
            // 1 バイトだけ共有可能かチェック（後方部分バイトのビットが未使用下位ビットに収まる場合）
            let unused_fwd_bits = if rem_bits < 0 { (-rem_bits) as u32 } else { 0 };
            let overlap_ok = fwd_len == tail_start.saturating_add(1)
                && self.nend_bits > 0
                && unused_fwd_bits >= self.nend_bits;
            if !overlap_ok {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidDataLength,
                    "前方レンジ符号と後方生ビットが目標パケット長内で衝突しました",
                ));
            }
        }

        for (i, &b) in self.buf.iter().enumerate() {
            if let Some(dst) = raw_out.get_mut(i) {
                *dst |= b;
            }
        }
        Ok(raw_out)
    }

    /// `target_bytes` 指定時は固定長確定、未指定時は最小 VBR 確定します。
    pub fn finish(self, target_bytes: Option<usize>) -> CodecResult<Vec<u8>> {
        match target_bytes {
            Some(n) => self.finish_cbr(n),
            None => Ok(self.finish_vbr()),
        }
    }
}
