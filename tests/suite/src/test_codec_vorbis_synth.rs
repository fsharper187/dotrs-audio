//! テスト用決定論的 Ogg Vorbis I ストリーム生成器（LSB ビットパッカ・2 パス VQ）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    OggMuxOptions, OggMuxer, VecWriter, compute_vorbis_window_slope, vorbis_ilog,
};

struct LsbWriter {
    bytes: Vec<u8>,
    cur: u8,
    bits: u8,
}

impl LsbWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            cur: 0,
            bits: 0,
        }
    }

    fn write_bit(&mut self, bit: u8) {
        if (bit & 1) != 0 {
            self.cur |= 1u8 << self.bits;
        }
        self.bits = self.bits.saturating_add(1);
        if self.bits == 8 {
            self.bytes.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn write_bits(&mut self, val: u32, count: u8) {
        for i in 0..count {
            self.write_bit(((val >> i) & 1) as u8);
        }
    }

    fn write_huff(&mut self, code_msb: u32, len: u8) {
        let mut i = len;
        while i > 0 {
            i = i.saturating_sub(1);
            self.write_bit(((code_msb >> i) & 1) as u8);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.bytes.push(self.cur);
        }
        self.bytes
    }
}

fn float32_pack(val: f32) -> u32 {
    if val == 0.0f32 {
        return 0;
    }
    let sign = if val < 0.0f32 { 1u32 << 31 } else { 0 };
    let abs_v = MathF::abs(val);
    let exp = MathF::ilog_b(abs_v);
    let mut mant = MathF::round(MathF::scale_b(abs_v, 20 - exp)) as u32;
    let mut e = exp + 788 - 20;
    if mant >= (1u32 << 21) {
        mant >>= 1;
        e += 1;
    }
    sign | (((e as u32) & 0x3FF) << 21) | (mant & 0x001F_FFFF)
}

pub(crate) fn make_ident_packet(
    channels: u8,
    sample_rate: u32,
    exp0: u8,
    exp1: u8,
    nominal_bitrate: i32,
) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(30);
    pkt.extend_from_slice(&[0x01, b'v', b'o', b'r', b'b', b'i', b's']);
    pkt.extend_from_slice(&0u32.to_le_bytes());
    pkt.push(channels);
    pkt.extend_from_slice(&sample_rate.to_le_bytes());
    pkt.extend_from_slice(&0i32.to_le_bytes());
    pkt.extend_from_slice(&nominal_bitrate.to_le_bytes());
    pkt.extend_from_slice(&0i32.to_le_bytes());
    pkt.push((exp1 << 4) | (exp0 & 0x0F));
    pkt.push(0x01);
    pkt
}

pub(crate) fn make_comment_packet(vendor: &str, entries: &[&str]) -> Vec<u8> {
    let mut pkt = Vec::new();
    pkt.extend_from_slice(&[0x03, b'v', b'o', b'r', b'b', b'i', b's']);
    pkt.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    pkt.extend_from_slice(vendor.as_bytes());
    pkt.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for entry in entries {
        pkt.extend_from_slice(&(entry.len() as u32).to_le_bytes());
        pkt.extend_from_slice(entry.as_bytes());
    }
    pkt.push(0x01);
    pkt
}

fn write_single_entry_book(bw: &mut LsbWriter) {
    bw.write_bits(0x564342, 24);
    bw.write_bits(1, 16);
    bw.write_bits(1, 24);
    bw.write_bit(0);
    bw.write_bit(0);
    bw.write_bits(0, 5);
    bw.write_bits(0, 4);
}

fn write_256_scalar_vq_book(bw: &mut LsbWriter, min_val: f32, delta_val: f32) {
    bw.write_bits(0x564342, 24);
    bw.write_bits(1, 16);
    bw.write_bits(256, 24);
    bw.write_bit(0);
    bw.write_bit(0);
    for _ in 0..256 {
        bw.write_bits(7, 5);
    }
    bw.write_bits(2, 4);
    bw.write_bits(float32_pack(min_val), 32);
    bw.write_bits(float32_pack(delta_val), 32);
    bw.write_bits(7, 4);
    bw.write_bit(0);
    for i in 0..256u32 {
        bw.write_bits(i, 8);
    }
}

fn write_floor0_book(bw: &mut LsbWriter) {
    bw.write_bits(0x564342, 24);
    bw.write_bits(2, 16);
    bw.write_bits(1, 24);
    bw.write_bit(0);
    bw.write_bit(0);
    bw.write_bits(0, 5);
    bw.write_bits(2, 4);
    let lsp0 = MathF::PI / 3.0f32;
    bw.write_bits(float32_pack(lsp0), 32);
    bw.write_bits(float32_pack(lsp0), 32);
    bw.write_bits(0, 4);
    bw.write_bit(0);
    // 1 番目の LSP 角は PI/3、2 番目は 2*PI/3
    bw.write_bits(0, 1);
    bw.write_bits(1, 1);
}

#[derive(Clone, Copy)]
pub(crate) struct SynthVorbisConfig {
    pub(crate) channels: u8,
    pub(crate) sample_rate: u32,
    pub(crate) exp0: u8,
    pub(crate) exp1: u8,
    pub(crate) use_floor0: bool,
    pub(crate) residue_type: u16,
    pub(crate) use_coupling: bool,
    pub(crate) hybrid_modes: bool,
    pub(crate) partition_size: u32,
    pub(crate) end_limit: u32,
    pub(crate) max_page_payload: usize,
    pub(crate) serial: u32,
}

pub(crate) fn make_setup_packet(cfg: &SynthVorbisConfig) -> Vec<u8> {
    let mut bw = LsbWriter::new();
    let num_books = if cfg.use_floor0 { 4u32 } else { 3u32 };
    bw.write_bits(num_books.saturating_sub(1), 8);
    write_single_entry_book(&mut bw);
    write_256_scalar_vq_book(&mut bw, -4.0f32, 1.0f32 / 32.0f32);
    write_256_scalar_vq_book(&mut bw, -1.0f32 / 64.0f32, 1.0f32 / 8192.0f32);
    if cfg.use_floor0 {
        write_floor0_book(&mut bw);
    }

    bw.write_bits(0, 6);
    bw.write_bits(0, 16);

    bw.write_bits(0, 6);
    if cfg.use_floor0 {
        bw.write_bits(0, 16);
        bw.write_bits(2, 8);
        bw.write_bits(cfg.sample_rate, 16);
        bw.write_bits(64, 16);
        bw.write_bits(8, 6);
        bw.write_bits(64, 8);
        bw.write_bits(0, 4);
        bw.write_bits(3, 8);
    } else {
        bw.write_bits(1, 16);
        bw.write_bits(0, 5);
        bw.write_bits(0, 2);
        bw.write_bits(8, 4);
    }

    bw.write_bits(0, 6);
    bw.write_bits(cfg.residue_type as u32, 16);
    bw.write_bits(0, 24);
    bw.write_bits(cfg.end_limit, 24);
    bw.write_bits(cfg.partition_size.saturating_sub(1), 24);
    bw.write_bits(0, 6);
    bw.write_bits(0, 8);
    bw.write_bits(0b011, 3);
    bw.write_bit(0);
    bw.write_bits(1, 8);
    bw.write_bits(2, 8);

    bw.write_bits(0, 6);
    bw.write_bits(0, 16);
    bw.write_bit(0);
    if cfg.use_coupling && cfg.channels >= 2 {
        bw.write_bit(1);
        bw.write_bits(0, 8);
        let ch_bits = vorbis_ilog((cfg.channels as i64).saturating_sub(1));
        bw.write_bits(0, ch_bits);
        bw.write_bits(1, ch_bits);
    } else {
        bw.write_bit(0);
    }
    bw.write_bits(0, 2);
    bw.write_bits(0, 8);
    bw.write_bits(0, 8);
    bw.write_bits(0, 8);

    if cfg.hybrid_modes {
        bw.write_bits(1, 6);
        bw.write_bit(0);
        bw.write_bits(0, 16);
        bw.write_bits(0, 16);
        bw.write_bits(0, 8);
        bw.write_bit(1);
        bw.write_bits(0, 16);
        bw.write_bits(0, 16);
        bw.write_bits(0, 8);
    } else {
        bw.write_bits(0, 6);
        bw.write_bit(0);
        bw.write_bits(0, 16);
        bw.write_bits(0, 16);
        bw.write_bits(0, 8);
    }
    bw.write_bit(1);

    let mut pkt = Vec::from([0x05u8, b'v', b'o', b'r', b'b', b'i', b's']);
    pkt.extend_from_slice(&bw.finish());
    pkt
}

fn forward_mdct(samples: &[f32], win: &[f32], out_spec: &mut [f32], max_bins: usize) {
    let n = samples.len();
    let half = n / 2;
    let factor = MathF::PI / (2.0f32 * (n as f32));
    let scale = 4.0f32 / (n as f32);
    for (k, dst) in out_spec.iter_mut().take(half.min(max_bins)).enumerate() {
        let fk = (2.0f32 * (k as f32)) + 1.0f32;
        let mut acc = 0.0f32;
        for (i, (&s, &w)) in samples.iter().zip(win.iter()).enumerate() {
            let ti = (2.0f32 * (i as f32)) + 1.0f32 + (half as f32);
            acc += (s * w) * MathF::cos(factor * ti * fk);
        }
        *dst = acc * scale;
    }
}

fn make_win(n0: usize, n1: usize, prev_long: bool, curr_long: bool, next_long: bool) -> Vec<f32> {
    let n = if curr_long { n1 } else { n0 };
    let half = n / 2;
    let mut win = vec![0.0f32; n];
    let short_s = compute_vorbis_window_slope(n0 / 2);
    let long_s = compute_vorbis_window_slope(n1 / 2);
    if !curr_long {
        for i in 0..half {
            if let Some(d) = win.get_mut(i) {
                *d = short_s.get(i).copied().unwrap_or(0.0);
            }
            if let Some(d) = win.get_mut(n.saturating_sub(1).saturating_sub(i)) {
                *d = short_s.get(i).copied().unwrap_or(0.0);
            }
        }
        return win;
    }
    if prev_long {
        for (i, &w) in long_s.iter().enumerate() {
            if let Some(d) = win.get_mut(i) {
                *d = w;
            }
        }
    } else {
        let skip = (n1.saturating_sub(n0)) / 4;
        for (i, &w) in short_s.iter().enumerate() {
            if let Some(d) = win.get_mut(skip.saturating_add(i)) {
                *d = w;
            }
        }
        for i in skip.saturating_add(n0 / 2)..half {
            if let Some(d) = win.get_mut(i) {
                *d = 1.0f32;
            }
        }
    }
    if next_long {
        for (i, &w) in long_s.iter().enumerate() {
            if let Some(d) = win.get_mut(n1.saturating_sub(1).saturating_sub(i)) {
                *d = w;
            }
        }
    } else {
        let flat = (n1.saturating_sub(n0)) / 4;
        for i in 0..flat {
            if let Some(d) = win.get_mut(half.saturating_add(i)) {
                *d = 1.0f32;
            }
        }
        for i in 0..short_s.len() {
            let p = half.saturating_add(flat).saturating_add(i);
            if let Some(d) = win.get_mut(p) {
                *d = short_s
                    .get((n0 / 2).saturating_sub(1).saturating_sub(i))
                    .copied()
                    .unwrap_or(0.0);
            }
        }
    }
    win
}

fn quantize_two_pass(val: f32) -> (u32, u32) {
    let clamped = val.clamp(-4.0f32, 3.968_75f32);
    let q0 = MathF::round((clamped + 4.0f32) * 32.0f32).clamp(0.0f32, 255.0f32) as u32;
    let rec0 = -4.0f32 + (q0 as f32) * (1.0f32 / 32.0f32);
    let rem = val - rec0;
    let q1 = MathF::round((rem + (1.0f32 / 64.0f32)) * 8192.0f32).clamp(0.0f32, 255.0f32) as u32;
    (q0, q1)
}

fn forward_couple(l: f32, r: f32) -> (f32, f32) {
    if MathF::abs(l) > MathF::abs(r) {
        (l, if l > 0.0f32 { l - r } else { r - l })
    } else {
        (r, if r > 0.0f32 { l - r } else { r - l })
    }
}

fn encode_audio_packet(
    cfg: &SynthVorbisConfig,
    is_long: bool,
    prev_long: bool,
    next_long: bool,
    ch_specs: &[Vec<f32>],
) -> Vec<u8> {
    let ch = cfg.channels as usize;
    let n = if is_long {
        1usize << (cfg.exp1 as u32)
    } else {
        1usize << (cfg.exp0 as u32)
    };
    let half_n = n / 2;
    let mut bw = LsbWriter::new();
    bw.write_bit(0);
    if cfg.hybrid_modes {
        bw.write_bits(if is_long { 1 } else { 0 }, 1);
    }
    if is_long {
        bw.write_bit(if prev_long { 1 } else { 0 });
        bw.write_bit(if next_long { 1 } else { 0 });
    }

    for _ in 0..ch {
        if cfg.use_floor0 {
            bw.write_bits(255, 8);
            bw.write_bits(0, 1);
            bw.write_huff(0, 1);
        } else {
            // 平坦 0 dB のため先頭・末尾の 2 ポスト値をともに 255 に設定
            bw.write_bit(1);
            bw.write_bits(255, 8);
            bw.write_bits(255, 8);
        }
    }

    let mut res_vecs: Vec<Vec<f32>> = ch_specs.to_vec();
    if cfg.use_coupling && ch >= 2 {
        for j in 0..half_n {
            let l = res_vecs
                .first()
                .and_then(|v| v.get(j))
                .copied()
                .unwrap_or(0.0);
            let r = res_vecs
                .get(1)
                .and_then(|v| v.get(j))
                .copied()
                .unwrap_or(0.0);
            let (m, a) = forward_couple(l, r);
            if let Some(d) = res_vecs.first_mut().and_then(|v| v.get_mut(j)) {
                *d = m;
            }
            if let Some(d) = res_vecs.get_mut(1).and_then(|v| v.get_mut(j)) {
                *d = a;
            }
        }
    }

    let part_size = cfg.partition_size as usize;
    if cfg.residue_type == 2 {
        let total = ch.saturating_mul(half_n).min(cfg.end_limit as usize);
        let part_count = total / part_size;
        let mut inter = Vec::with_capacity(total);
        for i in 0..half_n {
            for c in 0..ch {
                inter.push(
                    res_vecs
                        .get(c)
                        .and_then(|v| v.get(i))
                        .copied()
                        .unwrap_or(0.0),
                );
            }
        }
        let mut q0s = Vec::with_capacity(part_count.saturating_mul(part_size));
        let mut q1s = Vec::with_capacity(part_count.saturating_mul(part_size));
        for &v in inter.iter().take(part_count.saturating_mul(part_size)) {
            let (q0, q1) = quantize_two_pass(v);
            q0s.push(q0);
            q1s.push(q1);
        }
        for p in 0..part_count {
            bw.write_huff(0, 1);
            let base = p.saturating_mul(part_size);
            for &q0 in q0s.get(base..base.saturating_add(part_size)).unwrap_or(&[]) {
                bw.write_huff(q0, 8);
            }
        }
        for &q1 in &q1s {
            bw.write_huff(q1, 8);
        }
    } else {
        let limit = half_n.min(cfg.end_limit as usize);
        let part_count = limit / part_size;
        let mut q0s = vec![vec![0u32; part_count.saturating_mul(part_size)]; ch];
        let mut q1s = vec![vec![0u32; part_count.saturating_mul(part_size)]; ch];
        for c in 0..ch {
            for i in 0..part_count.saturating_mul(part_size) {
                let v = res_vecs
                    .get(c)
                    .and_then(|vec| vec.get(i))
                    .copied()
                    .unwrap_or(0.0);
                let (q0, q1) = quantize_two_pass(v);
                if let Some(d) = q0s.get_mut(c).and_then(|vec| vec.get_mut(i)) {
                    *d = q0;
                }
                if let Some(d) = q1s.get_mut(c).and_then(|vec| vec.get_mut(i)) {
                    *d = q1;
                }
            }
        }
        for p in 0..part_count {
            for _ in 0..ch {
                bw.write_huff(0, 1);
            }
            let base = p.saturating_mul(part_size);
            for c in 0..ch {
                for &q0 in q0s
                    .get(c)
                    .and_then(|v| v.get(base..base.saturating_add(part_size)))
                    .unwrap_or(&[])
                {
                    bw.write_huff(q0, 8);
                }
            }
        }
        for p in 0..part_count {
            let base = p.saturating_mul(part_size);
            for c in 0..ch {
                for &q1 in q1s
                    .get(c)
                    .and_then(|v| v.get(base..base.saturating_add(part_size)))
                    .unwrap_or(&[])
                {
                    bw.write_huff(q1, 8);
                }
            }
        }
    }

    bw.finish()
}

pub(crate) struct GeneratedOggVorbis {
    pub(crate) ogg_bytes: Vec<u8>,
    pub(crate) expected_pcm: Vec<f32>,
    pub(crate) total_frames: u64,
}

pub(crate) fn build_vorbis_stream(
    cfg: &SynthVorbisConfig,
    block_flags: &[bool],
    comments: &[&str],
    initial_trim: u64,
    eos_trim_frames: u64,
) -> Result<GeneratedOggVorbis, String> {
    let n0 = 1usize << (cfg.exp0 as u32);
    let n1 = 1usize << (cfg.exp1 as u32);
    let ch = cfg.channels as usize;

    let mut centers = Vec::with_capacity(block_flags.len());
    let mut cur_center = (if block_flags.first().copied().unwrap_or(false) {
        n1
    } else {
        n0
    }) / 2;
    centers.push(cur_center);
    for i in 1..block_flags.len() {
        let prev_n = if block_flags
            .get(i.saturating_sub(1))
            .copied()
            .unwrap_or(false)
        {
            n1
        } else {
            n0
        };
        let curr_n = if block_flags.get(i).copied().unwrap_or(false) {
            n1
        } else {
            n0
        };
        cur_center = cur_center.saturating_add((prev_n.saturating_add(curr_n)) / 4);
        centers.push(cur_center);
    }
    let last_n = if block_flags.last().copied().unwrap_or(false) {
        n1
    } else {
        n0
    };
    let signal_len = cur_center.saturating_add(last_n);
    let mut signal = vec![vec![0.0f32; signal_len]; ch];
    let sr_f = cfg.sample_rate as f32;
    for (c, ch_buf) in signal.iter_mut().enumerate() {
        let freq = if c == 0 { 440.0f32 } else { 660.0f32 };
        let phase_off = if c == 0 { 0.0f32 } else { 0.4f32 };
        for (i, dst) in ch_buf.iter_mut().enumerate() {
            let t = (i as f32) / sr_f;
            *dst = 0.45f32 * MathF::sin(MathF::TAU * freq * t + phase_off);
        }
    }

    let ident = make_ident_packet(cfg.channels, cfg.sample_rate, cfg.exp0, cfg.exp1, 128_000);
    let comment = make_comment_packet("dotrs-test", comments);
    let setup = make_setup_packet(cfg);

    let mut data_packets: Vec<(Vec<u8>, i64)> = Vec::with_capacity(block_flags.len());
    let mut raw_granule = 0u64;
    let first_center = centers.first().copied().unwrap_or(0);
    let mut last_center = first_center;

    for (idx, &is_long) in block_flags.iter().enumerate() {
        let prev_long = if idx == 0 {
            false
        } else {
            block_flags
                .get(idx.saturating_sub(1))
                .copied()
                .unwrap_or(false)
        };
        let next_long = block_flags
            .get(idx.saturating_add(1))
            .copied()
            .unwrap_or(false);
        let n = if is_long { n1 } else { n0 };
        let half = n / 2;
        let center = centers.get(idx).copied().unwrap_or(0);
        if idx > 0 {
            let prev_n = if prev_long { n1 } else { n0 };
            raw_granule = raw_granule.saturating_add(((prev_n.saturating_add(n)) / 4) as u64);
            last_center = center;
        }
        let start = center.saturating_sub(half);
        let win = make_win(n0, n1, prev_long, is_long, next_long);
        let mut ch_specs = Vec::with_capacity(ch);
        for c in 0..ch {
            let blk = signal
                .get(c)
                .and_then(|v| v.get(start..start.saturating_add(n)))
                .unwrap_or(&[]);
            let mut spec = vec![0.0f32; half];
            forward_mdct(blk, &win, &mut spec, cfg.end_limit as usize);
            ch_specs.push(spec);
        }
        let pkt = encode_audio_packet(cfg, is_long, prev_long, next_long, &ch_specs);
        let is_last = idx.saturating_add(1) == block_flags.len();
        let pkt_g = if idx == 0 {
            0i64
        } else if is_last {
            raw_granule
                .saturating_sub(initial_trim)
                .saturating_sub(eos_trim_frames) as i64
        } else {
            raw_granule.saturating_sub(initial_trim) as i64
        };
        data_packets.push((pkt, pkt_g));
    }

    let valid_end = last_center.saturating_sub(eos_trim_frames as usize);
    let valid_start = first_center.saturating_add(initial_trim as usize);
    let total_frames = valid_end.saturating_sub(valid_start) as u64;
    let mut expected_pcm = Vec::with_capacity((total_frames as usize).saturating_mul(ch));
    for frame in valid_start..valid_end {
        for c in 0..ch {
            expected_pcm.push(
                signal
                    .get(c)
                    .and_then(|v| v.get(frame))
                    .copied()
                    .unwrap_or(0.0),
            );
        }
    }

    let mut writer = VecWriter::new(4 * 1024 * 1024);
    {
        let mut muxer = OggMuxer::new(
            &mut writer,
            OggMuxOptions::new()
                .with_stream_serial(cfg.serial)
                .with_max_page_payload_bytes(cfg.max_page_payload),
        );
        muxer
            .write_bos_packet(&ident, 0)
            .map_err(|e| format!("BOS 書込失敗: {}", e.message()))?;
        muxer
            .write_header_packet(&comment)
            .map_err(|e| format!("Comment 書込失敗: {}", e.message()))?;
        muxer
            .write_header_packet(&setup)
            .map_err(|e| format!("Setup 書込失敗: {}", e.message()))?;
        let last_idx = data_packets.len().saturating_sub(1);
        for (idx, (pkt, g)) in data_packets.iter().enumerate() {
            muxer
                .write_packet(pkt, *g, idx == last_idx)
                .map_err(|e| format!("Audio pkt {idx} 書込失敗: {}", e.message()))?;
        }
    }

    Ok(GeneratedOggVorbis {
        ogg_bytes: writer.into_vec(),
        expected_pcm,
        total_frames,
    })
}
