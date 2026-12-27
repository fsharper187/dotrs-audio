//! `test_codec_flac.rs` 用の RFC 9639 ビットストリーム生成・検証補助モジュールです。

use alloc::vec::Vec;
use dotrs_audio::codec::{
    FLAC_MAGIC, FLAC_SEEKPOINT_PLACEHOLDER, FlacMd5, FlacSeekPoint, FlacStreamInfo, flac_crc8,
    flac_crc16,
};

/// テスト用 MSB-first ビットライター（Panic-Free・直接添字ゼロ）。
pub struct BitWriter {
    bytes: Vec<u8>,
    cur: u8,
    bits: u32,
}

impl BitWriter {
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            cur: 0,
            bits: 0,
        }
    }

    pub fn write_bits_u64(&mut self, value: u64, mut count: u32) {
        while count > 0 {
            count = count.saturating_sub(1);
            let bit = ((value >> count) & 1) as u8;
            self.cur = (self.cur << 1) | bit;
            self.bits = self.bits.saturating_add(1);
            if self.bits == 8 {
                self.bytes.push(self.cur);
                self.cur = 0;
                self.bits = 0;
            }
        }
    }

    pub fn write_bits_i64(&mut self, value: i64, count: u32) {
        let mask = if count >= 64 {
            u64::MAX
        } else {
            (1u64 << count).wrapping_sub(1)
        };
        self.write_bits_u64((value as u64) & mask, count);
    }

    pub fn write_unary_zeros(&mut self, zeros: u32) {
        for _ in 0..zeros {
            self.write_bits_u64(0, 1);
        }
        self.write_bits_u64(1, 1);
    }

    pub fn write_byte(&mut self, b: u8) {
        if self.bits == 0 {
            self.bytes.push(b);
        } else {
            self.write_bits_u64(b as u64, 8);
        }
    }

    pub fn write_bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.write_byte(b);
        }
    }

    pub fn align_zero(&mut self) {
        if self.bits > 0 {
            let rem = 8u32.saturating_sub(self.bits);
            self.write_bits_u64(0, rem);
        }
    }

    pub fn align_with_one_bit(&mut self) {
        if self.bits > 0 {
            let rem = 8u32.saturating_sub(self.bits);
            self.write_bits_u64(1, rem);
        }
    }

    pub fn into_bytes(mut self) -> Vec<u8> {
        self.align_zero();
        self.bytes
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }
}

/// RFC 9639 §9.1.5 UTF-8 風可変長整数（1..=7 バイト）を書き込みます。
pub fn encode_utf8_number(value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    if value < (1u64 << 7) {
        out.push(value as u8);
    } else if value < (1u64 << 11) {
        out.push(0xC0 | ((value >> 6) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    } else if value < (1u64 << 16) {
        out.push(0xE0 | ((value >> 12) as u8));
        out.push(0x80 | (((value >> 6) & 0x3F) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    } else if value < (1u64 << 21) {
        out.push(0xF0 | ((value >> 18) as u8));
        out.push(0x80 | (((value >> 12) & 0x3F) as u8));
        out.push(0x80 | (((value >> 6) & 0x3F) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    } else if value < (1u64 << 26) {
        out.push(0xF8 | ((value >> 24) as u8));
        out.push(0x80 | (((value >> 18) & 0x3F) as u8));
        out.push(0x80 | (((value >> 12) & 0x3F) as u8));
        out.push(0x80 | (((value >> 6) & 0x3F) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    } else if value < (1u64 << 31) {
        out.push(0xFC | ((value >> 30) as u8));
        out.push(0x80 | (((value >> 24) & 0x3F) as u8));
        out.push(0x80 | (((value >> 18) & 0x3F) as u8));
        out.push(0x80 | (((value >> 12) & 0x3F) as u8));
        out.push(0x80 | (((value >> 6) & 0x3F) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    } else {
        out.push(0xFE);
        out.push(0x80 | (((value >> 30) & 0x3F) as u8));
        out.push(0x80 | (((value >> 24) & 0x3F) as u8));
        out.push(0x80 | (((value >> 18) & 0x3F) as u8));
        out.push(0x80 | (((value >> 12) & 0x3F) as u8));
        out.push(0x80 | (((value >> 6) & 0x3F) as u8));
        out.push(0x80 | ((value & 0x3F) as u8));
    }
    out
}

/// テスト用サブフレーム指定です。
#[derive(Clone)]
pub enum SubframeSpec<'a> {
    Constant {
        val: i64,
        wasted: u32,
    },
    Verbatim {
        samples: &'a [i64],
        wasted: u32,
    },
    Fixed {
        order: usize,
        samples: &'a [i64],
        rice2: bool,
        partition_order: u32,
        wasted: u32,
        escape_raw_bps: Option<u32>,
    },
    Lpc {
        order: usize,
        qlp_prec: u32,
        qlp_shift: u32,
        coeffs: &'a [i32],
        samples: &'a [i64],
        rice2: bool,
        partition_order: u32,
        wasted: u32,
    },
}

fn write_residuals(
    bw: &mut BitWriter,
    residuals: &[i64],
    block_size: usize,
    order: usize,
    rice2: bool,
    partition_order: u32,
    escape_raw_bps: Option<u32>,
) {
    bw.write_bits_u64(if rice2 { 1 } else { 0 }, 2);
    bw.write_bits_u64(partition_order as u64, 4);

    let num_parts = 1usize << partition_order;
    let part_size = if partition_order == 0 {
        block_size
    } else {
        block_size >> partition_order
    };
    let param_bits = if rice2 { 5u32 } else { 4u32 };
    let escape_code = if rice2 { 0x1Fu64 } else { 0x0Fu64 };

    let mut off = 0usize;
    for p in 0..num_parts {
        let count = if p == 0 {
            part_size.saturating_sub(order)
        } else {
            part_size
        };
        let end = off.saturating_add(count);
        let slice = residuals.get(off..end).unwrap_or(&[]);

        if let Some(raw_bps) = escape_raw_bps {
            bw.write_bits_u64(escape_code, param_bits);
            bw.write_bits_u64(raw_bps as u64, 5);
            if raw_bps > 0 {
                for &r in slice {
                    bw.write_bits_i64(r, raw_bps);
                }
            }
        } else {
            let max_abs = slice
                .iter()
                .map(|&v| v.unsigned_abs())
                .max()
                .unwrap_or(0u64);
            let max_folded = max_abs.saturating_mul(2);
            let mut param = 0u32;
            let max_p = if rice2 { 30u32 } else { 14u32 };
            while param < max_p && (max_folded >> param) > 12 {
                param = param.saturating_add(1);
            }
            bw.write_bits_u64(param as u64, param_bits);
            for &r in slice {
                let folded = if r >= 0 {
                    (r as u64) << 1
                } else {
                    ((-r) as u64).wrapping_mul(2).saturating_sub(1)
                };
                let q = folded >> param;
                let rem_mask = (1u64 << param).wrapping_sub(1);
                let rem = folded & rem_mask;
                bw.write_unary_zeros(q as u32);
                bw.write_bits_u64(rem, param);
            }
        }
        off = end;
    }
}

fn write_subframe(bw: &mut BitWriter, subframe_bps: u32, spec: &SubframeSpec<'_>) {
    bw.write_bits_u64(0, 1); // zero pad
    let (type_code, wasted) = match spec {
        SubframeSpec::Constant { wasted, .. } => (0u64, *wasted),
        SubframeSpec::Verbatim { wasted, .. } => (1u64, *wasted),
        SubframeSpec::Fixed { order, wasted, .. } => (8u64 | (*order as u64), *wasted),
        SubframeSpec::Lpc { order, wasted, .. } => {
            (32u64 | (order.saturating_sub(1) as u64), *wasted)
        }
    };
    bw.write_bits_u64(type_code, 6);
    if wasted > 0 {
        bw.write_bits_u64(1, 1);
        bw.write_unary_zeros(wasted.saturating_sub(1));
    } else {
        bw.write_bits_u64(0, 1);
    }
    let coded_bps = subframe_bps.saturating_sub(wasted);

    match spec {
        SubframeSpec::Constant { val, .. } => {
            bw.write_bits_i64(*val >> wasted, coded_bps);
        }
        SubframeSpec::Verbatim { samples, .. } => {
            for &s in *samples {
                bw.write_bits_i64(s >> wasted, coded_bps);
            }
        }
        SubframeSpec::Fixed {
            order,
            samples,
            rice2,
            partition_order,
            escape_raw_bps,
            ..
        } => {
            let ord = *order;
            let shifted: Vec<i64> = samples.iter().map(|&s| s >> wasted).collect();
            for &s in shifted.get(..ord).unwrap_or(&[]) {
                bw.write_bits_i64(s, coded_bps);
            }
            let mut res: Vec<i64> = Vec::with_capacity(shifted.len().saturating_sub(ord));
            for i in ord..shifted.len() {
                let cur = shifted.get(i).copied().unwrap_or(0) as i128;
                let pred = match ord {
                    0 => 0i128,
                    1 => shifted.get(i.saturating_sub(1)).copied().unwrap_or(0) as i128,
                    2 => {
                        let p1 = shifted.get(i.saturating_sub(1)).copied().unwrap_or(0) as i128;
                        let p2 = shifted.get(i.saturating_sub(2)).copied().unwrap_or(0) as i128;
                        2 * p1 - p2
                    }
                    3 => {
                        let p1 = shifted.get(i.saturating_sub(1)).copied().unwrap_or(0) as i128;
                        let p2 = shifted.get(i.saturating_sub(2)).copied().unwrap_or(0) as i128;
                        let p3 = shifted.get(i.saturating_sub(3)).copied().unwrap_or(0) as i128;
                        3 * p1 - 3 * p2 + p3
                    }
                    _ => {
                        let p1 = shifted.get(i.saturating_sub(1)).copied().unwrap_or(0) as i128;
                        let p2 = shifted.get(i.saturating_sub(2)).copied().unwrap_or(0) as i128;
                        let p3 = shifted.get(i.saturating_sub(3)).copied().unwrap_or(0) as i128;
                        let p4 = shifted.get(i.saturating_sub(4)).copied().unwrap_or(0) as i128;
                        4 * p1 - 6 * p2 + 4 * p3 - p4
                    }
                };
                res.push((cur - pred) as i64);
            }
            write_residuals(
                bw,
                &res,
                shifted.len(),
                ord,
                *rice2,
                *partition_order,
                *escape_raw_bps,
            );
        }
        SubframeSpec::Lpc {
            order,
            qlp_prec,
            qlp_shift,
            coeffs,
            samples,
            rice2,
            partition_order,
            ..
        } => {
            let ord = *order;
            let shifted: Vec<i64> = samples.iter().map(|&s| s >> wasted).collect();
            for &s in shifted.get(..ord).unwrap_or(&[]) {
                bw.write_bits_i64(s, coded_bps);
            }
            bw.write_bits_u64(qlp_prec.saturating_sub(1) as u64, 4);
            bw.write_bits_u64(*qlp_shift as u64, 5);
            for &c in coeffs.get(..ord).unwrap_or(&[]) {
                bw.write_bits_i64(c as i64, *qlp_prec);
            }
            let mut res: Vec<i64> = Vec::with_capacity(shifted.len().saturating_sub(ord));
            let active_coeffs = coeffs.get(..ord).unwrap_or(&[]);
            for i in ord..shifted.len() {
                let win = shifted.get(i.saturating_sub(ord)..i).unwrap_or(&[]);
                let mut sum = 0i128;
                for (&c, &p) in active_coeffs.iter().zip(win.iter().rev()) {
                    sum += (c as i128) * (p as i128);
                }
                let pred = sum >> *qlp_shift;
                let cur = shifted.get(i).copied().unwrap_or(0) as i128;
                res.push((cur - pred) as i64);
            }
            write_residuals(bw, &res, shifted.len(), ord, *rice2, *partition_order, None);
        }
    }
}

/// 1 FLAC フレーム（ヘッダ CRC-8 + サブフレーム群 + ゼロパディング + CRC-16）を生成します。
pub fn build_flac_frame(
    variable_bs: bool,
    block_size: u32,
    sample_rate: u32,
    ch_assign_code: u8,
    bps: u8,
    coded_number: u64,
    subframes: &[SubframeSpec<'_>],
) -> Vec<u8> {
    let mut bw = BitWriter::new();
    bw.write_byte(0xFF);
    bw.write_byte(if variable_bs { 0xF9 } else { 0xF8 });

    let (bs_code, ext_bs): (u8, Option<(u32, u32)>) = match block_size {
        192 => (0b0001, None),
        576 => (0b0010, None),
        1152 => (0b0011, None),
        2304 => (0b0100, None),
        4608 => (0b0101, None),
        256 => (0b1000, None),
        512 => (0b1001, None),
        1024 => (0b1010, None),
        2048 => (0b1011, None),
        4096 => (0b1100, None),
        8192 => (0b1101, None),
        16384 => (0b1110, None),
        32768 => (0b1111, None),
        1..=256 => (0b0110, Some((block_size.saturating_sub(1), 8))),
        _ => (0b0111, Some((block_size.saturating_sub(1), 16))),
    };

    let (sr_code, ext_sr): (u8, Option<(u32, u32)>) = match sample_rate {
        88_200 => (0b0001, None),
        176_400 => (0b0010, None),
        192_000 => (0b0011, None),
        8_000 => (0b0100, None),
        16_000 => (0b0101, None),
        22_050 => (0b0110, None),
        24_000 => (0b0111, None),
        32_000 => (0b1000, None),
        44_100 => (0b1001, None),
        48_000 => (0b1010, None),
        96_000 => (0b1011, None),
        r if r <= 65_535 => (0b1101, Some((r, 16))),
        r if r % 10 == 0 && (r / 10) <= 65_535 => (0b1110, Some((r / 10, 16))),
        _ => (0b0000, None),
    };

    let bps_code = match bps {
        8 => 0b001,
        12 => 0b010,
        16 => 0b100,
        20 => 0b101,
        24 => 0b110,
        32 => 0b111,
        _ => 0b000,
    };

    bw.write_byte((bs_code << 4) | sr_code);
    bw.write_byte((ch_assign_code << 4) | (bps_code << 1));
    let utf8 = encode_utf8_number(coded_number);
    bw.write_bytes(&utf8);
    if let Some((v, bits)) = ext_bs {
        bw.write_bits_u64(v as u64, bits);
    }
    if let Some((v, bits)) = ext_sr {
        bw.write_bits_u64(v as u64, bits);
    }
    let crc8 = flac_crc8(bw.as_slice());
    bw.write_byte(crc8);

    for (idx, spec) in subframes.iter().enumerate() {
        let is_side = (matches!(ch_assign_code, 0b1000 | 0b1010) && idx == 1)
            || (ch_assign_code == 0b1001 && idx == 0);
        let sub_bps = (bps as u32).saturating_add(u32::from(is_side));
        write_subframe(&mut bw, sub_bps, spec);
    }
    bw.align_zero();
    let crc16 = flac_crc16(bw.as_slice());
    bw.write_bytes(&crc16.to_be_bytes());
    bw.into_bytes()
}

/// メタデータブロックを 1 個追記します。
pub fn push_meta_block(out: &mut Vec<u8>, is_last: bool, block_type: u8, payload: &[u8]) {
    let b0 = if is_last {
        0x80 | (block_type & 0x7F)
    } else {
        block_type & 0x7F
    };
    out.push(b0);
    let [_, l1, l2, l3] = (payload.len() as u32).to_be_bytes();
    out.extend_from_slice(&[l1, l2, l3]);
    out.extend_from_slice(payload);
}

/// `VORBIS_COMMENT` ペイロード（Little-Endian 長さ）を構築します。
pub fn build_vorbis_comment_payload(vendor: &str, comments: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    out.extend_from_slice(vendor.as_bytes());
    out.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for &c in comments {
        out.extend_from_slice(&(c.len() as u32).to_le_bytes());
        out.extend_from_slice(c.as_bytes());
    }
    out
}

/// `SEEKTABLE` ペイロードを構築します（`None` はプレースホルダポイント）。
pub fn build_seektable_payload(points: &[Option<FlacSeekPoint>]) -> Vec<u8> {
    let mut out = Vec::new();
    for pt in points {
        match pt {
            Some(p) => {
                out.extend_from_slice(&p.sample_number.to_be_bytes());
                out.extend_from_slice(&p.stream_offset.to_be_bytes());
                out.extend_from_slice(&p.frame_samples.to_be_bytes());
            }
            None => {
                out.extend_from_slice(&FLAC_SEEKPOINT_PLACEHOLDER.to_be_bytes());
                out.extend_from_slice(&0u64.to_be_bytes());
                out.extend_from_slice(&0u16.to_be_bytes());
            }
        }
    }
    out
}

/// 単一または複数フレームとインターリーブ元波形から完全な FLAC バイナリを組み立てます。
pub fn assemble_flac(
    sample_rate: u32,
    channels: u8,
    bps: u8,
    min_bs: u16,
    max_bs: u16,
    total_samples: u64,
    interleaved_for_md5: Option<&[i32]>,
    extra_blocks: &[(u8, Vec<u8>)],
    frames: &[Vec<u8>],
) -> Vec<u8> {
    let md5_sig = match interleaved_for_md5 {
        Some(samples) => {
            let mut h = FlacMd5::new();
            h.update_samples_i32(samples, bps);
            h.finalize()
        }
        None => [0u8; 16],
    };
    let si = FlacStreamInfo {
        min_block_size: min_bs,
        max_block_size: max_bs,
        min_frame_size: 0,
        max_frame_size: 0,
        sample_rate,
        channels,
        bits_per_sample: bps,
        total_samples,
        md5_signature: md5_sig,
    };
    let mut out = Vec::new();
    out.extend_from_slice(&FLAC_MAGIC);
    push_meta_block(&mut out, extra_blocks.is_empty(), 0, &si.encode_bytes());
    for (idx, (bt, payload)) in extra_blocks.iter().enumerate() {
        let is_last = idx.saturating_add(1) == extra_blocks.len();
        push_meta_block(&mut out, is_last, *bt, payload);
    }
    for f in frames {
        out.extend_from_slice(f);
    }
    out
}

/// 独立チャンネル `Verbatim` のステレオ相関変換補助（テスト入力生成用）。
pub fn split_stereo_correlated(left: &[i64], right: &[i64], mode: u8) -> (Vec<i64>, Vec<i64>) {
    let mut c0 = Vec::with_capacity(left.len());
    let mut c1 = Vec::with_capacity(left.len());
    for (&l, &r) in left.iter().zip(right.iter()) {
        match mode {
            0b1000 => {
                c0.push(l);
                c1.push(l - r);
            }
            0b1001 => {
                c0.push(l - r);
                c1.push(r);
            }
            0b1010 => {
                c0.push((l + r) >> 1);
                c1.push(l - r);
            }
            _ => {
                c0.push(l);
                c1.push(r);
            }
        }
    }
    (c0, c1)
}
