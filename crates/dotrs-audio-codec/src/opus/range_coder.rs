//! RFC 6716 §4.1 双方向エントロピー復号器（前方レンジ復号＋後方生ビット共有）です。

use crate::error::{CodecError, CodecErrorKind, CodecResult};

const EC_SYM_BITS: u32 = 8;
const EC_CODE_BITS: u32 = 32;
const EC_CODE_TOP: u32 = 1u32 << (EC_CODE_BITS - 1);
const EC_CODE_BOT: u32 = EC_CODE_TOP >> EC_SYM_BITS;
const EC_CODE_EXTRA: u32 = (EC_CODE_BITS - 2) % EC_SYM_BITS + 1;
const BITRES: u32 = 3;

/// RFC 6716 §4.1.6 `tell_frac` 1/8 ビット精度補正テーブル（Q16 閾値）。
static TELL_FRAC_CORRECTION: [u32; 8] = [
    35_733, 38_967, 42_495, 46_340, 50_535, 55_109, 60_097, 65_535,
];

/// 32-bit 符号なし整数の `floor(log2(v)) + 1`（`v == 0` は `0`）を返します。
pub const fn ec_ilog(v: u32) -> i32 {
    (32 - v.leading_zeros()) as i32
}

/// RFC 6716 §4.1 準拠のデュアルエンド `RangeDecoder` です。
///
/// 単一スライス先頭から前方算術レンジ符号を読み進め、末尾から後方生ビットを読み進めます。
/// バッファ境界を越えた読み出しは RFC 6716 §4.1.1 の規定に従い仮想 `0x00` バイトを無限供給します。
pub struct RangeDecoder<'a> {
    buf: &'a [u8],
    storage: usize,
    end_offs: usize,
    end_window: u64,
    nend_bits: u32,
    nbits_total: i32,
    offs: usize,
    rng: u32,
    val: u32,
    ext: u32,
    rem: i32,
    error: bool,
}

impl<'a> RangeDecoder<'a> {
    /// バイトスライスからレンジデコーダを初期化します（RFC 6716 §4.1.1）。
    pub fn new(buf: &'a [u8]) -> Self {
        let mut dec = Self {
            buf,
            storage: buf.len(),
            end_offs: 0,
            end_window: 0,
            nend_bits: 0,
            nbits_total: (EC_CODE_BITS as i32) + 1 - (EC_CODE_BITS - EC_CODE_EXTRA) as i32,
            offs: 0,
            rng: 1u32 << EC_CODE_EXTRA,
            val: 0,
            ext: 0,
            rem: 0,
            error: false,
        };
        let b0 = i32::from(dec.read_byte());
        dec.rem = b0;
        let sym = (dec.rem >> (EC_SYM_BITS - EC_CODE_EXTRA)) as u32;
        dec.val = (dec.rng - 1) - sym;
        dec.normalize();
        dec
    }

    /// 内部ストレージ長を縮小します（Hybrid / SILK 5ms CELT 冗長フレーム切分用）。
    pub fn shrink_storage(&mut self, new_storage: usize) {
        if new_storage < self.storage {
            self.storage = new_storage;
        }
    }

    /// 現在のストレージ長（バイト）を返します。
    pub const fn storage(&self) -> usize {
        self.storage
    }

    /// 前方読み出しオフセット（バイト）を返します。
    pub const fn forward_offset(&self) -> usize {
        self.offs
    }

    /// 後方生ビット読み出し消費バイト数を返します。
    pub const fn end_offset(&self) -> usize {
        self.end_offs
    }

    /// レンジデコーダがオーバーリードまたは内部エラー状態かを返します。
    pub const fn has_error(&self) -> bool {
        self.error
    }

    /// 現在の `rng` 内部値を返します。
    pub const fn rng(&self) -> u32 {
        self.rng
    }

    fn read_byte(&mut self) -> u8 {
        if self.offs < self.storage {
            let b = self.buf.get(self.offs).copied().unwrap_or(0);
            self.offs = self.offs.saturating_add(1);
            b
        } else {
            0
        }
    }

    fn read_byte_from_end(&mut self) -> u8 {
        if self.end_offs < self.storage {
            self.end_offs = self.end_offs.saturating_add(1);
            let idx = self.storage.saturating_sub(self.end_offs);
            self.buf.get(idx).copied().unwrap_or(0)
        } else {
            0
        }
    }

    fn normalize(&mut self) {
        while self.rng <= EC_CODE_BOT {
            self.nbits_total = self.nbits_total.saturating_add(EC_SYM_BITS as i32);
            self.rng <<= EC_SYM_BITS;
            let mut sym = self.rem << EC_CODE_EXTRA;
            let next = i32::from(self.read_byte());
            self.rem = next;
            sym |= next >> (EC_SYM_BITS - EC_CODE_EXTRA);
            let low = ((1u32 << EC_SYM_BITS) - 1) - ((sym as u32) & ((1u32 << EC_SYM_BITS) - 1));
            self.val = ((self.val << EC_SYM_BITS).wrapping_add(low)) & (EC_CODE_TOP - 1);
        }
    }

    /// 現在の消費済み整数ビット数上限 `tell()` を返します（RFC 6716 §4.1.6.1）。
    pub const fn tell(&self) -> i32 {
        self.nbits_total.saturating_sub(ec_ilog(self.rng))
    }

    /// 現在の消費済みビット数上限を 1/8 ビット単位で返します（RFC 6716 §4.1.6.2）。
    pub fn tell_frac(&self) -> i32 {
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
        nbits.saturating_sub(l)
    }

    /// 総周波数 `ft` に対する現在シンボル累積頻度を返します（`update` と対で使用）。
    pub fn decode(&mut self, ft: u32) -> u32 {
        if ft == 0 {
            self.error = true;
            return 0;
        }
        let ext = self.rng / ft;
        self.ext = ext;
        if ext == 0 {
            self.error = true;
            return 0;
        }
        let s = self.val / ext;
        ft.saturating_sub(s.saturating_add(1).min(ft))
    }

    /// 総周波数 `2^bits` に対する現在シンボル累積頻度を返します。
    pub fn decode_bin(&mut self, bits: u32) -> u32 {
        let bits = bits.min(31);
        let ext = self.rng >> bits;
        self.ext = ext;
        if ext == 0 {
            self.error = true;
            return 0;
        }
        let s = self.val / ext;
        let ft = 1u32 << bits;
        ft.saturating_sub(s.saturating_add(1).min(ft))
    }

    /// 選択されたシンボル区間 `[fl, fh) / ft` でレンジ状態を更新して正規化します。
    pub fn update(&mut self, fl: u32, fh: u32, ft: u32) {
        let s = self.ext.saturating_mul(ft.saturating_sub(fh));
        self.val = self.val.wrapping_sub(s);
        self.rng = if fl > 0 {
            self.ext.saturating_mul(fh.saturating_sub(fl))
        } else {
            self.rng.wrapping_sub(s)
        };
        if self.rng == 0 {
            self.error = true;
            self.rng = 1;
        }
        self.normalize();
    }

    /// 確率 `P(1) = 2^(-logp)` の 1 ビットシンボルを復号します（RFC 6716 §4.1.3.2）。
    pub fn decode_bit_logp(&mut self, logp: u32) -> u32 {
        let logp = logp.min(31);
        let r = self.rng;
        let d = self.val;
        let s = r >> logp;
        if d < s {
            self.rng = s;
            self.normalize();
            1
        } else {
            self.rng = r.wrapping_sub(s);
            self.val = d.wrapping_sub(s);
            if self.rng == 0 {
                self.error = true;
                self.rng = 1;
            }
            self.normalize();
            0
        }
    }

    /// 8-bit 逆 CDF 表 `icdf`（末尾 `0`、総周波数 `2^ftb`）でシンボルインデックスを復号します。
    pub fn decode_icdf(&mut self, icdf: &[u8], ftb: u32) -> usize {
        if icdf.is_empty() {
            self.error = true;
            return 0;
        }
        let s = self.rng;
        let d = self.val;
        let r = s >> ftb.min(31);
        let mut ret = 0usize;
        let mut t: u32;
        let mut u: u32 = s;
        loop {
            t = u;
            let c = icdf.get(ret).copied().unwrap_or(0) as u32;
            u = r.saturating_mul(c);
            if d >= u {
                break;
            }
            ret = ret.saturating_add(1);
            if ret >= icdf.len() {
                ret = icdf.len().saturating_sub(1);
                u = 0;
                break;
            }
        }
        self.val = d.wrapping_sub(u);
        self.rng = t.wrapping_sub(u);
        if self.rng == 0 {
            self.error = true;
            self.rng = 1;
        }
        self.normalize();
        ret
    }

    /// 16-bit 逆 CDF 表 `icdf`（末尾 `0`、総周波数 `2^ftb`）でシンボルインデックスを復号します。
    pub fn decode_icdf16(&mut self, icdf: &[u16], ftb: u32) -> usize {
        if icdf.is_empty() {
            self.error = true;
            return 0;
        }
        let s = self.rng;
        let d = self.val;
        let r = s >> ftb.min(31);
        let mut ret = 0usize;
        let mut t: u32;
        let mut u: u32 = s;
        loop {
            t = u;
            let c = icdf.get(ret).copied().unwrap_or(0) as u32;
            u = r.saturating_mul(c);
            if d >= u {
                break;
            }
            ret = ret.saturating_add(1);
            if ret >= icdf.len() {
                ret = icdf.len().saturating_sub(1);
                u = 0;
                break;
            }
        }
        self.val = d.wrapping_sub(u);
        self.rng = t.wrapping_sub(u);
        if self.rng == 0 {
            self.error = true;
            self.rng = 1;
        }
        self.normalize();
        ret
    }

    /// パケット末尾から後方生ビット列 `bits` ビット（`0..=25`）を復号します（RFC 6716 §4.1.4）。
    pub fn decode_raw_bits(&mut self, bits: u32) -> u32 {
        if bits == 0 {
            return 0;
        }
        let bits = bits.min(25);
        let mut w = self.end_window;
        let mut avail = self.nend_bits;
        if avail < bits {
            loop {
                let b = self.read_byte_from_end() as u64;
                w |= b << avail;
                avail = avail.saturating_add(EC_SYM_BITS);
                if avail > 64 - EC_SYM_BITS {
                    break;
                }
            }
        }
        let mask = (1u64 << bits) - 1;
        let ret = (w & mask) as u32;
        self.end_window = w >> bits;
        self.nend_bits = avail.saturating_sub(bits);
        self.nbits_total = self.nbits_total.saturating_add(bits as i32);
        ret
    }

    /// `[0, ft)` の一様分布整数を復号します（RFC 6716 §4.1.5）。
    pub fn decode_uint(&mut self, ft: u32) -> CodecResult<u32> {
        if ft == 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "decode_uint の範囲上限 ft は 1 以上である必要があります",
            ));
        }
        if ft == 1 {
            return Ok(0);
        }
        let ft_m1 = ft - 1;
        let mut ftb = ec_ilog(ft_m1) as u32;
        if ftb > 8 {
            ftb -= 8;
            let top = (ft_m1 >> ftb) + 1;
            let hi = self.decode(top);
            self.update(hi, hi + 1, top);
            let lo = self.decode_raw_bits(ftb);
            let t = (hi << ftb) | lo;
            if t >= ft {
                self.error = true;
                return Ok(ft_m1);
            }
            Ok(t)
        } else {
            let t = self.decode(ft);
            self.update(t, t + 1, ft);
            Ok(t)
        }
    }

    /// ラプラス分布シンボルを復号します（RFC 6716 §4.1.3.3 / Appendix A `laplace.c`）。
    pub fn decode_laplace(&mut self, mut fs: u32, decay: u32) -> i32 {
        const LAPLACE_MINP: u32 = 1;
        const LAPLACE_NMIN: u32 = 16;

        let fm = self.decode_bin(15);
        let mut val = 0i32;
        if fm >= fs {
            val = 1;
            let mut fl = fs;
            fs = (((fs as u64).saturating_mul(decay as u64)) >> 15) as u32;
            fs = fs.saturating_add(LAPLACE_MINP);
            while fs > LAPLACE_MINP && fm >= fl.saturating_add(fs.saturating_mul(2)) {
                let two_fs = fs.saturating_mul(2);
                fl = fl.saturating_add(two_fs);
                fs = ((((fs.saturating_sub(LAPLACE_MINP)) as u64).saturating_mul(decay as u64))
                    >> 15) as u32;
                fs = fs.saturating_add(LAPLACE_MINP);
                val = val.saturating_add(1);
                if val >= 32_767 {
                    break;
                }
            }
            if fs <= LAPLACE_MINP {
                let mut di = (fm.saturating_sub(fl)) >> 1;
                if di > LAPLACE_NMIN {
                    di = LAPLACE_NMIN;
                }
                val = val.saturating_add(di as i32);
                fl = fl.saturating_add(di.saturating_mul(2).saturating_mul(LAPLACE_MINP));
            }
            if fm < fl.saturating_add(fs) {
                val = -val;
            } else {
                fl = fl.saturating_add(fs);
            }
            let fh = fl.saturating_add(fs).min(32_768);
            self.update(fl.min(fh), fh, 32_768);
        } else {
            self.update(0, fs.min(32_768), 32_768);
        }
        val
    }
}
