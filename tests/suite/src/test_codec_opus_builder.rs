//! テスト専用 Opus 双方向 `TestRangeEncoder` およびパケット / Ogg Opus 合成ヘルパーです。

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio::codec::{OggMuxOptions, OggMuxer, VecWriter};

const EC_CODE_BITS: u32 = 32;
const EC_SYM_BITS: u32 = 8;
const EC_CODE_TOP: u32 = 1u32 << (EC_CODE_BITS - 1);
const EC_CODE_BOT: u32 = EC_CODE_TOP >> EC_SYM_BITS;
const EC_CODE_EXTRA: u32 = (EC_CODE_BITS - 2) % EC_SYM_BITS + 1;

/// RFC 6716 §4.1 に対応するテスト専用デュアルエンドレンジエンコーダです。
///
/// 前方算術レンジ符号と後方生ビットを単一バッファの両端から書き込み、
/// `finish()` で `RangeDecoder` が 1 ビット誤差なく復号できるスライスを生成します。
pub(crate) struct TestRangeEncoder {
    buf: Vec<u8>,
    rng: u32,
    val: u32,
    rem: i32,
    ext: u32,
    end_bits: u64,
    nend_bits: u32,
    end_buf: Vec<u8>,
    nbits_total: i32,
}

impl TestRangeEncoder {
    pub(crate) fn new() -> Self {
        Self {
            buf: Vec::new(),
            rng: EC_CODE_TOP,
            val: 0,
            rem: -1,
            ext: 0,
            end_bits: 0,
            nend_bits: 0,
            end_buf: Vec::new(),
            nbits_total: EC_CODE_BITS as i32,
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

    pub(crate) fn encode(&mut self, fl: u32, fh: u32, ft: u32) {
        if ft == 0 {
            return;
        }
        let r = self.rng / ft;
        if fl > 0 {
            self.val = self.val.wrapping_add(
                self.rng
                    .wrapping_sub(r.saturating_mul(ft.saturating_sub(fl))),
            );
            self.rng = r.saturating_mul(fh.saturating_sub(fl));
        } else {
            self.rng = self
                .rng
                .wrapping_sub(r.saturating_mul(ft.saturating_sub(fh)));
        }
        self.normalize();
    }

    pub(crate) fn encode_bin(&mut self, fl: u32, fh: u32, bits: u32) {
        let bits = bits.min(31);
        let r = self.rng >> bits;
        let ft = 1u32 << bits;
        if fl > 0 {
            self.val = self.val.wrapping_add(
                self.rng
                    .wrapping_sub(r.saturating_mul(ft.saturating_sub(fl))),
            );
            self.rng = r.saturating_mul(fh.saturating_sub(fl));
        } else {
            self.rng = self
                .rng
                .wrapping_sub(r.saturating_mul(ft.saturating_sub(fh)));
        }
        self.normalize();
    }

    pub(crate) fn encode_bit_logp(&mut self, val: u32, logp: u32) {
        let logp = logp.min(31);
        let r = self.rng;
        let l = r >> logp;
        if val != 0 {
            self.val = self.val.wrapping_add(r.wrapping_sub(l));
            self.rng = l;
        } else {
            self.rng = r.wrapping_sub(l);
        }
        self.normalize();
    }

    pub(crate) fn encode_icdf(&mut self, s: usize, icdf: &[u8], ftb: u32) {
        let ft = 1u32 << ftb.min(31);
        let fl = if s > 0 {
            icdf.get(s.saturating_sub(1)).copied().unwrap_or(0) as u32
        } else {
            ft
        };
        let fh = icdf.get(s).copied().unwrap_or(0) as u32;
        // 逆 CDF を通常累積頻度 [low, high) へ反転
        let low = ft.saturating_sub(fl);
        let high = ft.saturating_sub(fh);
        self.encode_bin(low, high, ftb);
    }

    pub(crate) fn encode_raw_bits(&mut self, fl: u32, bits: u32) {
        if bits == 0 {
            return;
        }
        let bits = bits.min(25);
        let mask = (1u64 << bits) - 1;
        let mut w = self.end_bits;
        let mut avail = self.nend_bits;
        w |= ((fl as u64) & mask) << avail;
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

    pub(crate) fn encode_uint(&mut self, fl: u32, ft: u32) {
        if ft <= 1 {
            return;
        }
        let ft_m1 = ft - 1;
        let ftb = 32 - ft_m1.leading_zeros();
        if ftb > 8 {
            let low_bits = ftb - 8;
            let top = (ft_m1 >> low_bits) + 1;
            self.encode(fl >> low_bits, (fl >> low_bits) + 1, top);
            let mask = (1u32 << low_bits) - 1;
            self.encode_raw_bits(fl & mask, low_bits);
        } else {
            self.encode(fl, fl + 1, ft);
        }
    }

    pub(crate) fn encode_laplace(&mut self, mut val: i32, mut fs: u32, decay: u32) {
        const LAPLACE_MINP: u32 = 1;
        if val != 0 {
            let s = if val < 0 { 1u32 } else { 0u32 };
            val = val.abs();
            let mut fl = fs;
            fs = (((fs as u64).saturating_mul(decay as u64)) >> 15) as u32;
            fs = fs.saturating_add(LAPLACE_MINP);
            let mut k = 1i32;
            while k < val && fs > LAPLACE_MINP {
                fl = fl.saturating_add(fs.saturating_mul(2));
                fs = ((((fs.saturating_sub(LAPLACE_MINP)) as u64).saturating_mul(decay as u64))
                    >> 15) as u32;
                fs = fs.saturating_add(LAPLACE_MINP);
                k = k.saturating_add(1);
            }
            if k < val {
                fl = fl.saturating_add(
                    ((val - k) as u32)
                        .saturating_mul(2)
                        .saturating_mul(LAPLACE_MINP),
                );
            }
            if s == 0 {
                fl = fl.saturating_add(fs);
            }
            let fh = fl.saturating_add(fs).min(32_768);
            self.encode_bin(fl.min(fh), fh, 15);
        } else {
            self.encode_bin(0, fs.min(32_768), 15);
        }
    }

    /// レンジ終端および後方生ビットを連結し、最小 `min_bytes` バイト以上の最終パケット切片を返します。
    pub(crate) fn finish(mut self, min_bytes: usize) -> Vec<u8> {
        // 最小レンジを確定してフラッシュ
        let mut l = EC_CODE_BITS as i32;
        let mut msk = EC_CODE_TOP - 1;
        let mut end = self.val.wrapping_add(msk) & !msk;
        if (end | msk) >= self.val.wrapping_add(self.rng) {
            l = l.saturating_sub(1);
            msk >>= 1;
            end = self.val.wrapping_add(msk) & !msk;
        }
        while l > 0 {
            self.carry_out((end >> (EC_CODE_BITS - EC_SYM_BITS - 1)) as i32);
            end = (end << EC_SYM_BITS) & (EC_CODE_TOP - 1);
            l = l.saturating_sub(EC_SYM_BITS as i32);
        }
        if self.rem >= 0 || self.ext > 0 {
            self.carry_out(0);
        }

        // 後方生ビット残余バイトをフラッシュ（逆順末尾配置）
        let mut tail = self.end_buf;
        if self.nend_bits > 0 {
            tail.push((self.end_bits & 0xFF) as u8);
        }
        let target_len = self.buf.len().saturating_add(tail.len()).max(min_bytes);
        let mut out = vec![0u8; target_len];
        for (i, &b) in self.buf.iter().enumerate() {
            if let Some(d) = out.get_mut(i) {
                *d = b;
            }
        }
        for (i, &b) in tail.iter().enumerate() {
            let idx = target_len.saturating_sub(1).saturating_sub(i);
            if let Some(d) = out.get_mut(idx) {
                *d = b;
            }
        }
        let _ = EC_CODE_EXTRA;
        out
    }
}

/// TOC バイト＋ペイロードから単一フレーム（Code 0）Opus パケットを組み立てます。
pub(crate) fn make_code0_packet(config: u8, stereo: bool, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len().saturating_add(1));
    out.push((config << 3) | (u8::from(stereo) << 2));
    out.extend_from_slice(payload);
    out
}

/// 自己区切り（Appendix B）Code 0 Opus パケットを組み立てます。
pub(crate) fn make_sd_code0_packet(config: u8, stereo: bool, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len().saturating_add(3));
    out.push((config << 3) | (u8::from(stereo) << 2));
    push_opus_len(&mut out, payload.len());
    out.extend_from_slice(payload);
    out
}

/// RFC 6716 §3.2.1 の 1 または 2 バイトフレーム長符号化を追記します。
pub(crate) fn push_opus_len(out: &mut Vec<u8>, len: usize) {
    if len < 252 {
        out.push(len as u8);
    } else {
        let rem = len.saturating_sub(252);
        let b1 = (rem / 4) as u8;
        let b0 = 252u8.saturating_add((rem % 4) as u8);
        out.push(b0);
        out.push(b1);
    }
}

/// 決定論的な疑似ペイロード（SILK / CELT / Hybrid 復号検証用）を生成します。
pub(crate) fn make_synth_payload(len: usize, seed: u32) -> Vec<u8> {
    let mut s = seed;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        out.push((s >> 24) as u8);
    }
    out
}

/// LBRR フラグを立てた決定論的 SILK WB Mono/Stereo（20ms）パケットを合成します。
pub(crate) fn make_silk_packet_with_lbrr(stereo: bool, seed: u32) -> Vec<u8> {
    let mut enc = TestRangeEncoder::new();
    let coded_ch = if stereo { 2usize } else { 1usize };
    // VAD=1, LBRR=1
    for _ in 0..coded_ch {
        enc.encode_bit_logp(1, 1); // VAD
        enc.encode_bit_logp(1, 1); // LBRR = true
    }
    // 残りの LBRR + 通常フレームペイロードを決定論ビットで充填
    let mut s = seed;
    for _ in 0..160 {
        s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        enc.encode_bit_logp((s >> 31) & 1, 1);
    }
    let payload = enc.finish(48);
    make_code0_packet(9, stereo, &payload)
}

/// `OpusHead` バイト列を組み立てます（Family 0 / 1 / 255 対応）。
pub(crate) fn make_opus_head_bytes(
    version: u8,
    channels: u8,
    pre_skip: u16,
    input_rate: u32,
    output_gain_q8: i16,
    mapping_family: u8,
    stream_count: u8,
    coupled_count: u8,
    mapping: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(21usize.saturating_add(mapping.len()));
    out.extend_from_slice(b"OpusHead");
    out.push(version);
    out.push(channels);
    out.extend_from_slice(&pre_skip.to_le_bytes());
    out.extend_from_slice(&input_rate.to_le_bytes());
    out.extend_from_slice(&output_gain_q8.to_le_bytes());
    out.push(mapping_family);
    if mapping_family != 0 {
        out.push(stream_count);
        out.push(coupled_count);
        out.extend_from_slice(mapping);
    }
    out
}

/// `OpusTags` バイト列を組み立てます。
pub(crate) fn make_opus_tags_bytes(vendor: &str, comments: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"OpusTags");
    out.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    out.extend_from_slice(vendor.as_bytes());
    out.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for &(k, v) in comments {
        let entry_len = k.len().saturating_add(1).saturating_add(v.len());
        out.extend_from_slice(&(entry_len as u32).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
        out.push(b'=');
        out.extend_from_slice(v.as_bytes());
    }
    out
}

/// RFC 7845 準拠の最小 Ogg Opus ストリーム（`OpusHead` 単独 BOS、`OpusTags` 専用ページ、音声ページ群）を合成します。
pub(crate) fn build_ogg_opus_stream(
    head: &[u8],
    tags: &[u8],
    audio_packets: &[(Vec<u8>, i64)],
    max_page_payload: usize,
) -> Result<Vec<u8>, String> {
    let opts = OggMuxOptions::new()
        .with_stream_serial(0x2026_0108)
        .with_max_page_payload_bytes(max_page_payload.clamp(64, 65_025));
    let mut writer = VecWriter::new(4 * 1024 * 1024);
    {
        let mut muxer = OggMuxer::new(&mut writer, opts);
        muxer
            .write_bos_packet(head, 0)
            .map_err(|_| String::from("テスト用 OpusHead BOS 書込失敗"))?;
        muxer
            .write_header_packet(tags)
            .map_err(|_| String::from("テスト用 OpusTags 書込失敗"))?;
        let last = audio_packets.len().saturating_sub(1);
        for (i, (pkt, granule)) in audio_packets.iter().enumerate() {
            muxer
                .write_packet(pkt, *granule, i == last)
                .map_err(|_| String::from("テスト用 Opus 音声パケット書込失敗"))?;
        }
    }
    Ok(writer.into_vec())
}

/// マルチストリーム（Family 1 / 255）用パケットを組み立てます（先頭 `S-1` 個は自己区切り）。
pub(crate) fn make_multistream_packet(
    stream_count: usize,
    coupled_count: usize,
    seed: u32,
) -> Vec<u8> {
    let mut out = Vec::new();
    for s in 0..stream_count {
        let stereo = s < coupled_count;
        let payload = make_synth_payload(28, seed.wrapping_add((s as u32).wrapping_mul(997)));
        if s.saturating_add(1) < stream_count {
            out.extend_from_slice(&make_sd_code0_packet(31, stereo, &payload)); // CELT FB 20ms
        } else {
            out.extend_from_slice(&make_code0_packet(31, stereo, &payload));
        }
    }
    out
}
