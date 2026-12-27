//! MP3 DSP 単体検証（ハフマン木・リザーバ・LSF/MPEG-1 スケールファクタ・逆量子化・IS/MS・IMDCT・ポリフェーズ合成）です。

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    GranuleInfo, HUFF_LINBITS, HUFF_TAB_INDEX, HUFF_TABS, Mp3BitReader, Mp3BitReservoir,
    Mp3ChannelMode, Mp3ChannelSynthState, Mp3FrameHeader, Mp3SynthTables, MpegVersion,
    ScaleFactors, apply_alias_reduction, apply_joint_stereo, decode_big_values_pair,
    decode_count1_quad, decode_scalefactors_lsf, decode_scalefactors_mpeg1, imdct_36_windowed,
    imdct_short_windowed, mixed_long_lines, polyphase_synth_step, reorder_short_block,
    requantize_sample, synth_window_d,
};

use crate::test_codec_mp3_builder::{
    BitWriter, build_reverse_huff_table, make_mpeg_header_bytes, write_big_values_pair,
    write_count1_quad,
};

fn verify_huff_node(
    table_base: usize,
    node_rel: usize,
    width: usize,
    prefix_code: u32,
    depth_bits: usize,
    kraft_acc: &mut u64,
    seen_codes: &mut Vec<(usize, u32, usize)>,
    seen_xy: &mut [bool],
    depth: usize,
) -> Result<(), String> {
    if depth > 8 || width == 0 || width > 7 {
        return Err(format!("ハフマン木不正ノード: depth={depth} width={width}"));
    }
    let slots = 1usize << width;
    let next_bits = depth_bits.saturating_add(width);
    if next_bits > 20 {
        return Err(format!("ハフマン符号長超過: {next_bits}"));
    }
    for bits in 0..slots {
        let idx = table_base.saturating_add(node_rel).saturating_add(bits);
        let entry = *HUFF_TABS
            .get(idx)
            .ok_or_else(|| format!("HUFF_TABS 範囲外: {idx}"))?;
        let cur_code = (prefix_code << width) | (bits as u32);
        if entry >= 0 {
            let step_len = ((entry as u16) >> 8) as usize;
            if step_len == 0 || step_len > width {
                return Err(format!("不正な葉ビット長: {step_len} (width={width})"));
            }
            let total_len = depth_bits.saturating_add(step_len);
            let x = (entry & 0x0F) as usize;
            let y = ((entry >> 4) & 0x0F) as usize;
            let sym_idx = x.saturating_mul(16).saturating_add(y);
            let real_code = cur_code >> width.saturating_sub(step_len);
            if let Some(&(_, _, prev_sym)) = seen_codes
                .iter()
                .find(|&&(l, c, _)| l == total_len && c == real_code)
            {
                if prev_sym != sym_idx {
                    return Err(format!(
                        "同一符号語に別シンボルが割当: len={total_len} code={real_code}"
                    ));
                }
                continue;
            }
            seen_codes.push((total_len, real_code, sym_idx));
            if let Some(s) = seen_xy.get_mut(sym_idx) {
                *s = true;
            }
            *kraft_acc = kraft_acc.saturating_add(1u64 << (20usize.saturating_sub(total_len)));
        } else {
            let e = entry as i32;
            let next_w = (e & 7) as usize;
            let sub_rel = (-(e >> 3)) as usize;
            if sub_rel <= node_rel {
                return Err(format!("DAG 非単調遷移: {node_rel} -> {sub_rel}"));
            }
            verify_huff_node(
                table_base,
                sub_rel,
                next_w,
                cur_code,
                next_bits,
                kraft_acc,
                seen_codes,
                seen_xy,
                depth.saturating_add(1),
            )?;
        }
    }
    Ok(())
}

pub fn test_mp3_huffman_tables_kraft_and_roundtrip() -> Result<(), String> {
    let tables = [1usize, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 16, 24];
    for t in tables {
        let base = *HUFF_TAB_INDEX.get(t).unwrap_or(&0) as usize;
        let mut kraft = 0u64;
        let mut seen_codes = Vec::new();
        let mut seen = [false; 256];
        verify_huff_node(base, 0, 5, 0, 0, &mut kraft, &mut seen_codes, &mut seen, 0)?;
        if kraft != (1u64 << 20) {
            return Err(format!("Table {t} の Kraft 和が不一致: got={kraft}"));
        }
        let rev = build_reverse_huff_table(t)?;
        let lin = *HUFF_LINBITS.get(t).unwrap_or(&0);
        let max_lin = if lin > 0 {
            (1i32 << lin).saturating_sub(1)
        } else {
            0
        };
        let test_pairs: [(i32, i32); 4] = [
            (0, 0),
            (1, -1),
            (-1, 1),
            (
                15i32.saturating_add(max_lin),
                -(15i32.saturating_add(max_lin)),
            ),
        ];
        for (px, py) in test_pairs {
            let max_mag = if lin > 0 {
                15i32.saturating_add(max_lin)
            } else {
                match t {
                    1 => 1,
                    2 | 3 => 2,
                    5 | 6 => 3,
                    7 | 8 | 9 => 5,
                    10 | 11 | 12 => 7,
                    13 | 15 => 15,
                    _ => 15,
                }
            };
            if px.abs() > max_mag || py.abs() > max_mag {
                continue;
            }
            let mut bw = BitWriter::new();
            write_big_values_pair(&mut bw, &rev, px, py)?;
            let end_bit = bw.bit_len();
            // stuffing 1 ビット付与
            bw.write_bits(0xFF, 8);
            let bytes = bw.into_bytes();
            let mut br = Mp3BitReader::new(&bytes);
            let (dx, dy) = decode_big_values_pair(&mut br, t, end_bit)
                .map_err(|e| format!("Table {t} 復号失敗: {}", e.message()))?;
            if (dx, dy) != (px, py) || br.bit_pos() != end_bit {
                return Err(format!(
                    "Table {t} 往復不一致: in=({px},{py}) out=({dx},{dy}) bits={}/{}",
                    br.bit_pos(),
                    end_bit
                ));
            }
        }
    }

    // Count1 Table A / B 往復検証
    let quads: [[i32; 4]; 5] = [
        [0, 0, 0, 0],
        [1, 0, -1, 0],
        [-1, 1, -1, 1],
        [0, -1, 0, 1],
        [1, 1, 1, -1],
    ];
    for use_b in [false, true] {
        let mut bw = BitWriter::new();
        for &q in &quads {
            write_count1_quad(&mut bw, q, use_b);
        }
        let end_bit = bw.bit_len();
        bw.write_bits(0xAA, 8);
        let bytes = bw.into_bytes();
        let mut br = Mp3BitReader::new(&bytes);
        for &expected in &quads {
            let Some(got) = decode_count1_quad(&mut br, use_b, end_bit) else {
                return Err(String::from("Count1 復号が None を返しました"));
            };
            if got != expected {
                return Err(format!("Count1 不一致: got={got:?} exp={expected:?}"));
            }
        }
    }
    Ok(())
}

pub fn test_mp3_reservoir_and_scalefactors() -> Result<(), String> {
    let mut res = Mp3BitReservoir::new();
    // アンダーフロー時は None を返し、蓄積は進める
    if res.prepare_frame(16, &[0x11, 0x22, 0x33, 0x44]).is_some() {
        return Err(String::from("リザーバ不足が検出されませんでした"));
    }
    let Some((slice, start)) = res.prepare_frame(2, &[0x55, 0x66]) else {
        return Err(String::from("リザーバ正常遡り読み出しが失敗しました"));
    };
    if slice.get(start..start.saturating_add(4)) != Some(&[0x33, 0x44, 0x55, 0x66]) {
        return Err(String::from("リザーバ結合バイト列が不一致です"));
    }

    // MPEG-1 scfsi 共有テスト
    let mut gr = GranuleInfo::zeroed();
    gr.scalefac_compress = 4; // slen1=3, slen2=0
    let mut bw = BitWriter::new();
    for i in 0..11u32 {
        bw.write_bits(i & 7, 3);
    }
    let gr0_end = bw.bit_len();
    let gr1_val = 5u32;
    for _ in 0..5usize {
        bw.write_bits(gr1_val, 3);
    }
    let total_end = bw.bit_len();
    let bytes = bw.into_bytes();
    let mut br = Mp3BitReader::new(&bytes);
    let mut sf = ScaleFactors::zeroed();
    let scfsi = [true, false, true, true];
    let _ = decode_scalefactors_mpeg1(&mut br, &gr, &scfsi, 0, gr0_end, &mut sf);
    let _ = decode_scalefactors_mpeg1(&mut br, &gr, &scfsi, 1, total_end, &mut sf);
    if sf.long.first() != Some(&0) || sf.long.get(6) != Some(&5) {
        return Err(String::from("MPEG-1 scfsi 共有結果が不正です"));
    }

    // LSF 9-bit scalefac_compress 全 6 レンジ検証
    let lsf_cases: [(u16, bool, bool, u8); 6] = [
        (0, false, false, 0),   // Row 0
        (400, false, false, 0), // Row 1
        (500, false, true, 0),  // Row 2 (implicit preflag)
        (2, true, false, 0),    // Row 3 (IS)
        (361, true, false, 1),  // Row 4 (IS, is_scale=1)
        (490, true, false, 0),  // Row 5 (IS)
    ];
    for (sfc, is_ir, exp_preflag, exp_is_scale) in lsf_cases {
        let mut lgr = GranuleInfo::zeroed();
        lgr.scalefac_compress = sfc;
        let zeros = [0xAAu8; 32];
        let mut lbr = Mp3BitReader::new(&zeros);
        let mut lsf = ScaleFactors::zeroed();
        let _ = decode_scalefactors_lsf(&mut lbr, &lgr, is_ir, 256, &mut lsf);
        if lsf.implicit_preflag != exp_preflag || lsf.is_scale != (exp_is_scale != 0) {
            return Err(format!("LSF sfc={sfc} フラグ不一致"));
        }
    }
    Ok(())
}

pub fn test_mp3_requant_stereo_reorder_alias_imdct_polyphase() -> Result<(), String> {
    // 逆量子化
    let q0 = requantize_sample(0, 0);
    let q1 = requantize_sample(1, 0);
    let qm = requantize_sample(-8, 4); // -(8^(4/3)) * 2 = -32.0
    if q0 != 0.0f32 || (q1 - 1.0f32).abs() > 1.0e-5f32 || (qm + 32.0f32).abs() > 1.0e-4f32 {
        return Err(format!("逆量子化値が不正です: q0={q0} q1={q1} qm={qm}"));
    }

    // MS Stereo エネルギー保存
    let m1_hdr = Mp3FrameHeader::parse_layer3(&make_mpeg_header_bytes(
        MpegVersion::Mpeg1,
        3,
        false,
        9,
        0,
        false,
        Mp3ChannelMode::JointStereo,
        0b11,
    ))
    .ok_or_else(|| String::from("JS ヘッダ作成失敗"))?;
    let mut left = [0.0f32; 576];
    let mut right = [0.0f32; 576];
    if let (Some(l), Some(r)) = (left.first_mut(), right.first_mut()) {
        *l = 1.0;
        *r = 0.5;
    }
    let gr_r = GranuleInfo::zeroed();
    let mut sf_r = ScaleFactors::zeroed();
    sf_r.long = [7; 22]; // 非 IS
    apply_joint_stereo(&m1_hdr, &gr_r, &sf_r, 576, 0, &mut left, &mut right);
    let (l0, r0) = (
        left.first().copied().unwrap_or(0.0),
        right.first().copied().unwrap_or(0.0),
    );
    let energy = l0 * l0 + r0 * r0;
    if (energy - 1.25f32).abs() > 1.0e-5f32 {
        return Err(format!("MS Stereo エネルギー非保存: {energy}"));
    }

    // MPEG-1 IS 比率 (is_pos = 0, 3, 6)
    let mut is_l = [1.0f32; 576];
    let mut is_r = [0.0f32; 576];
    sf_r.long = [0; 22];
    if let Some(s) = sf_r.long.get_mut(1) {
        *s = 3;
    }
    if let Some(s) = sf_r.long.get_mut(2) {
        *s = 6;
    }
    apply_joint_stereo(&m1_hdr, &gr_r, &sf_r, 0, 0, &mut is_l, &mut is_r);
    if (is_l.first().copied().unwrap_or(1.0)).abs() > 1.0e-5f32
        || (is_r.first().copied().unwrap_or(0.0) - 1.0f32).abs() > 1.0e-5f32
        || (is_l.get(4).copied().unwrap_or(0.0) - 0.5f32).abs() > 1.0e-5f32
        || (is_l.get(8).copied().unwrap_or(0.0) - 1.0f32).abs() > 1.0e-5f32
        || (is_r.get(8).copied().unwrap_or(1.0)).abs() > 1.0e-5f32
    {
        return Err(String::from("MPEG-1 IS 比率が不正です"));
    }

    // 8000 Hz Mixed block Long 境界 (72 線 = 4 サブバンド)
    if mixed_long_lines(8, MpegVersion::Mpeg2_5) != 72
        || mixed_long_lines(0, MpegVersion::Mpeg1) != 36
    {
        return Err(String::from("Mixed block 境界が不正です"));
    }
    let mut short_xr = [0.0f32; 576];
    for (i, slot) in short_xr.iter_mut().enumerate().take(12) {
        *slot = i as f32;
    }
    reorder_short_block(&mut short_xr, false, 0, MpegVersion::Mpeg1);
    if short_xr.first() != Some(&0.0)
        || short_xr.get(1) != Some(&4.0)
        || short_xr.get(2) != Some(&8.0)
    {
        return Err(String::from("Short Reordering が不正です"));
    }

    // Alias Reduction 回転ノルム保存
    let mut aa_xr = [0.0f32; 576];
    if let Some(a) = aa_xr.get_mut(17) {
        *a = 1.0;
    }
    if let Some(b) = aa_xr.get_mut(18) {
        *b = -0.5;
    }
    apply_alias_reduction(&mut aa_xr, 0, false, 0, MpegVersion::Mpeg1);
    let (na, nb) = (
        aa_xr.get(17).copied().unwrap_or(0.0),
        aa_xr.get(18).copied().unwrap_or(0.0),
    );
    if ((na * na + nb * nb) - 1.25f32).abs() > 1.0e-5f32 {
        return Err(String::from("Alias Reduction ノルムが保存されませんでした"));
    }

    // IMDCT Type 0 -> 1 -> 2 -> 3 遷移 + Table B.3 合成窓対称性 + ポリフェーズ単一トーン復元
    let tables = Mp3SynthTables::build();
    let mut x18 = [0.0f32; 18];
    if let Some(x) = x18.first_mut() {
        *x = 1.0;
    }
    let mut out36 = [0.0f32; 36];
    for kind in 0..3usize {
        imdct_36_windowed(&tables, &x18, kind, &mut out36);
        if !out36.iter().all(|v| v.is_finite()) {
            return Err(String::from("IMDCT 36 出力に非有限値が含まれます"));
        }
    }
    imdct_short_windowed(&tables, &x18, &mut out36);
    if !out36.iter().all(|v| v.is_finite()) {
        return Err(String::from("IMDCT 12 Short 出力に非有限値が含まれます"));
    }

    let d = synth_window_d();
    for j in 1..=255usize {
        let a = *d.get(j).unwrap_or(&0.0);
        let b = *d.get(512usize.saturating_sub(j)).unwrap_or(&0.0);
        let expected = if (j & 63) == 0 { a } else { -a };
        if (b - expected).abs() > 1.0e-7f32 {
            return Err(format!("Table B.3 対称性違反: j={j}"));
        }
    }

    let mut st = Mp3ChannelSynthState::new();
    let mut sb_in = [0.0f32; 32];
    if let Some(s) = sb_in.first_mut() {
        *s = 0.01f32; // サブバンド 0 へ DC 注入
    }
    let mut step_pcm = [0.0f32; 32];
    for _ in 0..24usize {
        polyphase_synth_step(&tables, &mut st.v_fifo, &sb_in, &mut step_pcm);
    }
    let mean = step_pcm.iter().copied().sum::<f32>() / 32.0f32;
    let peak = step_pcm
        .iter()
        .copied()
        .map(MathF::abs)
        .fold(0.0f32, f32::max);
    if peak < 1.0e-3f32 || mean.abs() < 1.0e-4f32 {
        return Err(format!("ポリフェーズ DC 応答異常: mean={mean} peak={peak}"));
    }
    Ok(())
}
