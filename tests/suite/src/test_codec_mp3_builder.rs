//! テスト用 MP3（MPEG-1 / 2 / 2.5 Layer III）ビットストリームおよびタグ生成器です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio::codec::{
    COUNT1_A_HCOD, COUNT1_A_HLEN, HUFF_LINBITS, HUFF_TAB_INDEX, HUFF_TABS, Mp3ChannelMode,
    Mp3FrameHeader, MpegVersion, compute_frame_crc16,
};

/// MSB-first ビットライタです（テスト専用・完全 Panic-Free）。
pub struct BitWriter {
    bytes: Vec<u8>,
    bit_len: usize,
}

impl BitWriter {
    /// 空のビットライタを作成します。
    pub fn new() -> Self {
        Self {
            bytes: Vec::new(),
            bit_len: 0,
        }
    }

    /// 書き込み済みビット数を返します。
    pub fn bit_len(&self) -> usize {
        self.bit_len
    }

    /// 1 ビット書き込みます。
    pub fn write_bit(&mut self, bit: u32) {
        self.write_bits(bit & 1, 1);
    }

    /// 指定ビット幅（0..=32）を MSB-first で書き込みます。
    pub fn write_bits(&mut self, val: u32, count: usize) {
        if count == 0 {
            return;
        }
        let mut left = count.min(32);
        while left > 0 {
            let bit_off = self.bit_len & 7;
            if bit_off == 0 {
                self.bytes.push(0);
            }
            let space = 8usize.saturating_sub(bit_off);
            let take = left.min(space);
            let shift = left.saturating_sub(take);
            let mask = (1u32 << take).saturating_sub(1);
            let chunk = ((val >> shift) & mask) as u8;
            let dst_shift = space.saturating_sub(take);
            if let Some(last) = self.bytes.last_mut() {
                *last |= chunk << dst_shift;
            }
            self.bit_len = self.bit_len.saturating_add(take);
            left = left.saturating_sub(take);
        }
    }

    /// バイト境界まで 0 埋めしてバイト列を取り出します。
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// 1 テーブル分の `(x, y)` → `(code, len)` 逆引きエンコード表です。
pub struct ReverseHuffTable {
    codes: Vec<Option<(u32, u8)>>,
    pub linbits: u8,
}

impl ReverseHuffTable {
    /// 指定 `(x, y)` に対応する符号語と長さを返します。
    pub fn get_code(&self, x: usize, y: usize) -> Option<(u32, u8)> {
        if x >= 16 || y >= 16 {
            return None;
        }
        let idx = x.saturating_mul(16).saturating_add(y);
        self.codes.get(idx).copied().flatten()
    }
}

fn collect_table_codes(
    table_base: usize,
    node_rel: usize,
    width: usize,
    prefix_code: u32,
    prefix_bits: usize,
    out: &mut [Option<(u32, u8)>],
    depth: usize,
) -> Result<(), String> {
    if depth > 8 {
        return Err(String::from("ハフマン木の再帰深度が異常です"));
    }
    let slots = 1usize << width;
    for bits in 0..slots {
        let idx = table_base.saturating_add(node_rel).saturating_add(bits);
        let entry = *HUFF_TABS
            .get(idx)
            .ok_or_else(|| format!("HUFF_TABS 範囲外: {idx}"))?;
        let cur_code = (prefix_code << width) | (bits as u32);
        let cur_bits = prefix_bits.saturating_add(width);
        if entry >= 0 {
            let step_len = ((entry as u16) >> 8) as usize;
            if step_len == 0 || step_len > width {
                return Err(format!("不正な葉ノード長: {step_len} > {width}"));
            }
            let total_len = prefix_bits.saturating_add(step_len);
            let x = (entry & 0x0F) as usize;
            let y = ((entry >> 4) & 0x0F) as usize;
            let real_code = cur_code >> width.saturating_sub(step_len);
            let sym_idx = x.saturating_mul(16).saturating_add(y);
            if let Some(slot) = out.get_mut(sym_idx)
                && slot.is_none()
            {
                *slot = Some((real_code, total_len as u8));
            }
        } else {
            let e = entry as i32;
            let next_w = (e & 7) as usize;
            if next_w == 0 || next_w > 7 {
                return Err(format!("不正な内部ノード幅: {next_w}"));
            }
            let sub_rel = (-(e >> 3)) as usize;
            collect_table_codes(
                table_base,
                sub_rel,
                next_w,
                cur_code,
                cur_bits,
                out,
                depth.saturating_add(1),
            )?;
        }
    }
    Ok(())
}

/// `HUFF_TABS` から指定テーブル番号の逆引きエンコード表を構築します。
pub fn build_reverse_huff_table(table_num: usize) -> Result<ReverseHuffTable, String> {
    let base = *HUFF_TAB_INDEX
        .get(table_num)
        .ok_or_else(|| format!("不正なテーブル番号: {table_num}"))? as usize;
    let linbits = *HUFF_LINBITS.get(table_num).unwrap_or(&0);
    let mut codes = vec![None; 256];
    if base > 0 {
        collect_table_codes(base, 0, 5, 0, 0, &mut codes, 0)?;
    }
    Ok(ReverseHuffTable { codes, linbits })
}

/// Big-values ペア `(x, y)` を指定テーブルでビットライタへ符号化します。
pub fn write_big_values_pair(
    bw: &mut BitWriter,
    tab: &ReverseHuffTable,
    x: i32,
    y: i32,
) -> Result<(), String> {
    let ax = x.unsigned_abs() as usize;
    let ay = y.unsigned_abs() as usize;
    let tx = ax.min(15);
    let ty = ay.min(15);
    let (code, len) = tab
        .get_code(tx, ty)
        .ok_or_else(|| format!("未定義のハフマンペア: ({tx}, {ty})"))?;
    bw.write_bits(code, len as usize);
    if tx == 15 && tab.linbits > 0 {
        bw.write_bits((ax.saturating_sub(15)) as u32, tab.linbits as usize);
    }
    if x != 0 {
        bw.write_bit(if x < 0 { 1 } else { 0 });
    }
    if ty == 15 && tab.linbits > 0 {
        bw.write_bits((ay.saturating_sub(15)) as u32, tab.linbits as usize);
    }
    if y != 0 {
        bw.write_bit(if y < 0 { 1 } else { 0 });
    }
    Ok(())
}

/// Count1 4 値組（要素は `-1..=1`）を Table A または B で符号化します。
pub fn write_count1_quad(bw: &mut BitWriter, quad: [i32; 4], use_table_b: bool) {
    let [v, w, x, y] = quad;
    let sym = (if v != 0 { 8usize } else { 0 })
        | (if w != 0 { 4 } else { 0 })
        | (if x != 0 { 2 } else { 0 })
        | (if y != 0 { 1 } else { 0 });
    if use_table_b {
        bw.write_bits((sym ^ 0x0F) as u32, 4);
    } else {
        let len = *COUNT1_A_HLEN.get(sym).unwrap_or(&0) as usize;
        let code = *COUNT1_A_HCOD.get(sym).unwrap_or(&0) as u32;
        bw.write_bits(code, len);
    }
    for val in quad {
        if val != 0 {
            bw.write_bit(if val < 0 { 1 } else { 0 });
        }
    }
}

/// 4 バイト MPEG オーディオフレームヘッダを構築します。
#[allow(clippy::too_many_arguments)]
pub fn make_mpeg_header_bytes(
    version: MpegVersion,
    layer: u8,
    has_crc: bool,
    bitrate_idx: u8,
    sr_idx: u8,
    padding: bool,
    channel_mode: Mp3ChannelMode,
    mode_extension: u8,
) -> [u8; 4] {
    let v_bits = match version {
        MpegVersion::Mpeg1 => 0b11u8,
        MpegVersion::Mpeg2 => 0b10u8,
        MpegVersion::Mpeg2_5 => 0b00u8,
    };
    let l_bits = match layer {
        1 => 0b11u8,
        2 => 0b10u8,
        3 => 0b01u8,
        _ => 0b00u8,
    };
    let mode_bits = match channel_mode {
        Mp3ChannelMode::Stereo => 0b00u8,
        Mp3ChannelMode::JointStereo => 0b01u8,
        Mp3ChannelMode::DualChannel => 0b10u8,
        Mp3ChannelMode::Mono => 0b11u8,
    };
    let b1 = 0xE0 | (v_bits << 3) | (l_bits << 1) | u8::from(!has_crc);
    let b2 = ((bitrate_idx & 0x0F) << 4) | ((sr_idx & 0x03) << 2) | (u8::from(padding) << 1);
    let b3 = (mode_bits << 6) | ((mode_extension & 0x03) << 4);
    [0xFF, b1, b2, b3]
}

/// Synchsafe 4 バイト整数を符号化します。
pub fn encode_synchsafe_u32(val: u32) -> [u8; 4] {
    [
        ((val >> 21) & 0x7F) as u8,
        ((val >> 14) & 0x7F) as u8,
        ((val >> 7) & 0x7F) as u8,
        (val & 0x7F) as u8,
    ]
}

/// ID3v2.3 / v2.4 タグを構築します（Footer 対応）。
pub fn build_id3v2_tag(
    ver_major: u8,
    footer: bool,
    frames: &[(&[u8; 4], &[u8])],
    trailing_pad: usize,
) -> Vec<u8> {
    let mut body = Vec::new();
    for &(id, payload) in frames {
        body.extend_from_slice(id);
        let sz = payload.len() as u32;
        if ver_major == 4 {
            body.extend_from_slice(&encode_synchsafe_u32(sz));
        } else {
            body.extend_from_slice(&sz.to_be_bytes());
        }
        body.extend_from_slice(&[0u8, 0u8]);
        body.extend_from_slice(payload);
    }
    body.resize(body.len().saturating_add(trailing_pad), 0);

    let flags = if footer { 0x10u8 } else { 0x00u8 };
    let mut out = Vec::new();
    out.extend_from_slice(b"ID3");
    out.push(ver_major);
    out.push(0);
    out.push(flags);
    out.extend_from_slice(&encode_synchsafe_u32(body.len() as u32));
    out.extend_from_slice(&body);
    if footer {
        out.extend_from_slice(b"3DI");
        out.push(ver_major);
        out.push(0);
        out.push(flags);
        out.extend_from_slice(&encode_synchsafe_u32(body.len() as u32));
    }
    out
}

/// `COMM` フレーム用の `iTunSMPB` ペイロードを構築します（Latin-1）。
pub fn build_itun_smpb_comm_payload(delay: u16, padding: u16, valid_frames: u64) -> Vec<u8> {
    let mut p = Vec::new();
    p.push(0u8); // ISO-8859-1
    p.extend_from_slice(b"eng");
    p.extend_from_slice(b"iTunSMPB");
    p.push(0u8);
    let text = format!(" 00000000 {delay:08X} {padding:08X} {valid_frames:016X}");
    p.extend_from_slice(text.as_bytes());
    p
}

/// 末尾 ID3v1 タグ（128 バイト）を構築します。
pub fn build_id3v1_tag(title: &[u8]) -> Vec<u8> {
    let mut tag = vec![0u8; 128];
    if let Some(dst) = tag.get_mut(0..3) {
        dst.copy_from_slice(b"TAG");
    }
    let copy_len = title.len().min(30);
    if let (Some(src), Some(dst)) = (title.get(..copy_len), tag.get_mut(3..3 + copy_len)) {
        dst.copy_from_slice(src);
    }
    tag
}

/// 末尾 APEv2 タグ（ヘッダ＋本体＋フッタ）を構築します。
pub fn build_apev2_tag(body: &[u8], with_header: bool) -> Vec<u8> {
    let tag_size = (body.len().saturating_add(32)) as u32;
    let flags = if with_header { 1u32 << 31 } else { 0u32 };
    let mut footer = [0u8; 32];
    if let Some(dst) = footer.get_mut(0..8) {
        dst.copy_from_slice(b"APETAGEX");
    }
    if let Some(dst) = footer.get_mut(8..12) {
        dst.copy_from_slice(&2000u32.to_le_bytes());
    }
    if let Some(dst) = footer.get_mut(12..16) {
        dst.copy_from_slice(&tag_size.to_le_bytes());
    }
    if let Some(dst) = footer.get_mut(16..20) {
        dst.copy_from_slice(&1u32.to_le_bytes());
    }
    if let Some(dst) = footer.get_mut(20..24) {
        dst.copy_from_slice(&flags.to_le_bytes());
    }
    let mut out = Vec::new();
    if with_header {
        let mut hdr = footer;
        if let Some(dst) = hdr.get_mut(20..24) {
            dst.copy_from_slice(&(flags | (1u32 << 29)).to_le_bytes());
        }
        out.extend_from_slice(&hdr);
    }
    out.extend_from_slice(body);
    out.extend_from_slice(&footer);
    out
}

/// Xing / Info (+ 任意 LAME Info Tag) メタデータ専用 MP3 フレームを構築します。
#[allow(clippy::too_many_arguments)]
pub fn build_xing_lame_frame(
    hdr_bytes: [u8; 4],
    tag_id: &[u8; 4],
    vbr_frames: Option<u32>,
    vbr_bytes: Option<u32>,
    lame_tag: Option<(&[u8; 9], u16, u16)>,
) -> Result<Vec<u8>, String> {
    let hdr = Mp3FrameHeader::parse_layer3(&hdr_bytes)
        .ok_or_else(|| String::from("Xing フレームヘッダが不正です"))?;
    let mut frame = vec![0u8; hdr.frame_bytes];
    if let Some(dst) = frame.get_mut(0..4) {
        dst.copy_from_slice(&hdr_bytes);
    }
    let mut cur = hdr.main_data_offset();
    if let Some(dst) = frame.get_mut(cur..cur.saturating_add(4)) {
        dst.copy_from_slice(tag_id);
    }
    cur = cur.saturating_add(4);
    let mut flags = 0u32;
    if vbr_frames.is_some() {
        flags |= 0x01;
    }
    if vbr_bytes.is_some() {
        flags |= 0x02;
    }
    if let Some(dst) = frame.get_mut(cur..cur.saturating_add(4)) {
        dst.copy_from_slice(&flags.to_be_bytes());
    }
    cur = cur.saturating_add(4);
    if let Some(f) = vbr_frames {
        if let Some(dst) = frame.get_mut(cur..cur.saturating_add(4)) {
            dst.copy_from_slice(&f.to_be_bytes());
        }
        cur = cur.saturating_add(4);
    }
    if let Some(b) = vbr_bytes {
        if let Some(dst) = frame.get_mut(cur..cur.saturating_add(4)) {
            dst.copy_from_slice(&b.to_be_bytes());
        }
        cur = cur.saturating_add(4);
    }
    if let Some((enc9, delay, padding)) = lame_tag {
        if let Some(dst) = frame.get_mut(cur..cur.saturating_add(9)) {
            dst.copy_from_slice(enc9);
        }
        let g0 = ((delay >> 4) & 0xFF) as u8;
        let g1 = (((delay & 0x0F) << 4) | ((padding >> 8) & 0x0F)) as u8;
        let g2 = (padding & 0xFF) as u8;
        if let Some(dst) = frame.get_mut(cur.saturating_add(21)..cur.saturating_add(24)) {
            dst.copy_from_slice(&[g0, g1, g2]);
        }
    }
    Ok(frame)
}

/// Fraunhofer VBRI メタデータ専用 MP3 フレームを構築します。
pub fn build_vbri_frame(
    hdr_bytes: [u8; 4],
    quality: u16,
    vbr_bytes: u32,
    vbr_frames: u32,
) -> Result<Vec<u8>, String> {
    let hdr = Mp3FrameHeader::parse_layer3(&hdr_bytes)
        .ok_or_else(|| String::from("VBRI フレームヘッダが不正です"))?;
    let mut frame = vec![0u8; hdr.frame_bytes];
    if let Some(dst) = frame.get_mut(0..4) {
        dst.copy_from_slice(&hdr_bytes);
    }
    if let Some(dst) = frame.get_mut(36..40) {
        dst.copy_from_slice(b"VBRI");
    }
    if let Some(dst) = frame.get_mut(40..42) {
        dst.copy_from_slice(&1u16.to_be_bytes());
    }
    if let Some(dst) = frame.get_mut(42..44) {
        dst.copy_from_slice(&0u16.to_be_bytes());
    }
    if let Some(dst) = frame.get_mut(44..46) {
        dst.copy_from_slice(&quality.to_be_bytes());
    }
    if let Some(dst) = frame.get_mut(46..50) {
        dst.copy_from_slice(&vbr_bytes.to_be_bytes());
    }
    if let Some(dst) = frame.get_mut(50..54) {
        dst.copy_from_slice(&vbr_frames.to_be_bytes());
    }
    Ok(frame)
}

/// テスト用 1 グラニュール × 1 チャンネルの符号化パラメータです。
#[derive(Clone, Copy)]
pub struct SynthGranuleSpec {
    pub block_type: u8,
    pub mixed_block_flag: bool,
    pub global_gain: u8,
    pub table0: u8,
    pub first_pair: (i32, i32),
    pub scalefac_compress: u16,
    pub is_pos_long: u8,
}

impl SynthGranuleSpec {
    /// 標準 Long ブロック仕様を作成します。
    pub const fn long(global_gain: u8, table0: u8, first_pair: (i32, i32)) -> Self {
        Self {
            block_type: 0,
            mixed_block_flag: false,
            global_gain,
            table0,
            first_pair,
            scalefac_compress: 0,
            is_pos_long: 7,
        }
    }
}

fn write_granule_side_info(
    bw: &mut BitWriter,
    is_lsf: bool,
    spec: &SynthGranuleSpec,
    part2_3_length: u16,
    is_intensity_right: bool,
) {
    let big_values = if spec.first_pair == (0, 0) {
        0u32
    } else {
        1u32
    };
    let sfc = if is_lsf && is_intensity_right && spec.block_type == 0 {
        86u32 // r=43 => slen=[1,1,1,0], is_scale=0
    } else {
        u32::from(spec.scalefac_compress)
    };
    bw.write_bits(u32::from(part2_3_length), 12);
    bw.write_bits(big_values, 9);
    bw.write_bits(u32::from(spec.global_gain), 8);
    bw.write_bits(sfc, if is_lsf { 9 } else { 4 });
    let ws = spec.block_type != 0;
    bw.write_bit(u32::from(ws));
    if ws {
        bw.write_bits(u32::from(spec.block_type), 2);
        bw.write_bit(u32::from(spec.mixed_block_flag));
        bw.write_bits(u32::from(spec.table0), 5);
        bw.write_bits(0, 5);
        bw.write_bits(0, 9); // subblock_gain 3 窓分
    } else {
        bw.write_bits(u32::from(spec.table0), 5);
        bw.write_bits(0, 5);
        bw.write_bits(0, 5);
        bw.write_bits(0, 4); // region0_count
        bw.write_bits(0, 3); // region1_count
    }
    if !is_lsf {
        bw.write_bit(0); // preflag
    }
    bw.write_bit(0); // scalefac_scale
    bw.write_bit(0); // count1table_select
}

/// 複数フレームから成る仕様準拠 MP3 バイト列（ビットリザーバ `main_data_begin` 対応）を生成します。
pub fn build_mp3_frames(
    hdr_bytes_per_frame: &[[u8; 4]],
    specs: &[SynthGranuleSpec],
    use_bit_reservoir: bool,
) -> Result<Vec<u8>, String> {
    if hdr_bytes_per_frame.len() != specs.len() {
        return Err(String::from("ヘッダ配列長と仕様配列長が一致しません"));
    }
    let mut main_stream = Vec::new();
    let mut out = Vec::new();

    for (frame_idx, (&hdr_bytes, spec)) in hdr_bytes_per_frame.iter().zip(specs.iter()).enumerate()
    {
        let hdr = Mp3FrameHeader::parse_layer3(&hdr_bytes)
            .ok_or_else(|| String::from("フレームヘッダ構築失敗"))?;
        let is_lsf = hdr.version.is_lsf();
        let channels = hdr.channels() as usize;
        let granules = hdr.version.granules_per_frame();

        let mut frame_main_bw = BitWriter::new();
        let mut p23_lens = [[0u16; 2]; 2];
        for gr_idx in 0..granules {
            for ch in 0..channels {
                let is_ir = is_lsf && ch == 1 && hdr.intensity_stereo();
                let mut ch_spec = *spec;
                if ch == 1 && hdr.ms_stereo() && gr_idx == 0 {
                    ch_spec.first_pair = (0, 0);
                }
                if is_ir && gr_idx == 0 && ch_spec.block_type == 0 {
                    ch_spec.first_pair = (0, 0);
                }
                let start_bits = frame_main_bw.bit_len();
                if is_lsf && is_ir && ch_spec.block_type == 0 {
                    for _ in 0..21usize {
                        frame_main_bw.write_bit(u32::from(ch_spec.is_pos_long & 1));
                    }
                } else if !is_lsf && ch_spec.scalefac_compress == 4 && ch_spec.block_type == 0 {
                    for _ in 0..11usize {
                        frame_main_bw.write_bits(u32::from(ch_spec.is_pos_long & 7), 3);
                    }
                }
                let tab = build_reverse_huff_table(ch_spec.table0 as usize)?;
                if ch_spec.first_pair != (0, 0) {
                    write_big_values_pair(
                        &mut frame_main_bw,
                        &tab,
                        ch_spec.first_pair.0,
                        ch_spec.first_pair.1,
                    )?;
                }
                let len = frame_main_bw.bit_len().saturating_sub(start_bits) as u16;
                if let Some(row) = p23_lens.get_mut(gr_idx)
                    && let Some(slot) = row.get_mut(ch)
                {
                    *slot = len;
                }
            }
        }
        let frame_main_bytes = frame_main_bw.into_bytes();
        let avail_main = hdr.main_data_bytes();
        if frame_main_bytes.len() > avail_main {
            return Err(format!(
                "フレームメインデータ超過: {} > {avail_main}",
                frame_main_bytes.len()
            ));
        }

        // ビットリザーバ使用時、フレーム 1 以降は前フレーム末尾 8 バイトへ遡って配置する
        let mdb = if use_bit_reservoir && frame_idx > 0 && main_stream.len() >= 8 {
            8usize
        } else {
            0usize
        };
        let mut padded_main = vec![0u8; avail_main];
        let copy_start = mdb.min(avail_main);
        if mdb > 0 {
            let src_start = main_stream.len().saturating_sub(mdb);
            if let (Some(src), Some(dst)) = (main_stream.get(src_start..), padded_main.get_mut(..0))
            {
                let _ = (src, dst);
            }
            let _ = copy_start;
        }

        // 簡潔かつ完全に仕様整合な配置:
        // mdb=0 -> 当該フレームの main_data 先頭から frame_main_bytes を格納
        // mdb=8 -> 直前フレーム末尾 8 バイトの隙間へ frame_main_bytes の先頭 8 バイト（未満は全部）を格納し、残りを現フレーム先頭へ格納
        if mdb > 0 {
            let prev_len = out.len();
            let prev_tail_start = prev_len.saturating_sub(mdb);
            let first_chunk = frame_main_bytes.len().min(mdb);
            if let (Some(src), Some(dst)) = (
                frame_main_bytes.get(..first_chunk),
                out.get_mut(prev_tail_start..prev_tail_start.saturating_add(first_chunk)),
            ) {
                dst.copy_from_slice(src);
            }
            let rest = frame_main_bytes.get(first_chunk..).unwrap_or(&[]);
            if let Some(dst) = padded_main.get_mut(..rest.len()) {
                dst.copy_from_slice(rest);
            }
        } else if let Some(dst) = padded_main.get_mut(..frame_main_bytes.len()) {
            dst.copy_from_slice(&frame_main_bytes);
        }

        let mut si_bw = BitWriter::new();
        si_bw.write_bits(mdb as u32, hdr.version.main_data_begin_bits());
        let priv_bits = match (is_lsf, channels) {
            (false, 1) => 5,
            (false, _) => 3,
            (true, 1) => 1,
            (true, _) => 2,
        };
        si_bw.write_bits(0, priv_bits);
        if !is_lsf {
            for _ in 0..channels {
                si_bw.write_bits(0, 4); // scfsi
            }
        }
        for gr_idx in 0..granules {
            for ch in 0..channels {
                let is_ir = is_lsf && ch == 1 && hdr.intensity_stereo();
                let mut ch_spec = *spec;
                if ch == 1 && hdr.ms_stereo() && gr_idx == 0 {
                    ch_spec.first_pair = (0, 0);
                }
                if is_ir && gr_idx == 0 && ch_spec.block_type == 0 {
                    ch_spec.first_pair = (0, 0);
                }
                let p23 = p23_lens
                    .get(gr_idx)
                    .and_then(|r| r.get(ch))
                    .copied()
                    .unwrap_or(0);
                write_granule_side_info(&mut si_bw, is_lsf, &ch_spec, p23, is_ir);
            }
        }
        let mut side_bytes = si_bw.into_bytes();
        side_bytes.resize(hdr.side_info_bytes(), 0);

        out.extend_from_slice(&hdr_bytes);
        if hdr.has_crc {
            let [_, _, b2, b3] = hdr_bytes;
            let crc = compute_frame_crc16([b2, b3], &side_bytes);
            out.extend_from_slice(&crc.to_be_bytes());
        }
        out.extend_from_slice(&side_bytes);
        out.extend_from_slice(&padded_main);
        main_stream.extend_from_slice(&padded_main);
    }

    Ok(out)
}
