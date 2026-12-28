//! Ogg Vorbis I エンコーダコア検証（ビットパッカ・コードブック・ヘッダ・MDCT・Floor 1・結合・音質）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    AudioDecoder, CodecQuota, FLOOR1_INVERSE_DB_TABLE, Floor1Encoder, OggDemuxOptions, OggDemuxer,
    OggSyncReader, ResidueEncoder, SliceReader, VorbisBitReader, VorbisBitWriter, VorbisBlockMode,
    VorbisComment, VorbisDecoder, VorbisEncodeOptions, VorbisIdentHeader, VorbisImdct, VorbisMdct,
    VorbisOverlapState, VorbisSetup, VorbisWindow, apply_vorbis_hybrid_window,
    build_comment_packet, build_encoder_codebooks, build_ident_packet, build_setup_packet,
    decode_vorbis_bytes_f32, encode_vorbis_bytes_f32, floor1_fold_delta, floor1_render_point,
    forward_mdct_reference_f32, vorbis_float32_pack, vorbis_float32_unpack, vorbis_ilog,
    vorbis_ilog_u32, vorbis_stereo_couple, vorbis_stereo_decouple,
};

fn compute_snr_db(expected: &[f32], actual: &[f32]) -> f32 {
    let n = expected.len().min(actual.len());
    let mut sig_pow = 0.0f32;
    let mut err_pow = 0.0f32;
    for (&e, &a) in expected.iter().take(n).zip(actual.iter().take(n)) {
        let diff = e - a;
        sig_pow += e * e;
        err_pow += diff * diff;
    }
    if err_pow <= 1.0e-12f32 {
        return 120.0f32;
    }
    10.0f32 * MathF::log10(sig_pow / err_pow)
}

fn make_multi_sine(sample_rate: u32, channels: usize, frames: usize, amp: f32) -> Vec<f32> {
    let sr_f = sample_rate as f32;
    let nyquist = sr_f * 0.5f32;
    let f1 = 440.0f32.min(nyquist * 0.2f32);
    let f2 = 1_000.0f32.min(nyquist * 0.4f32);
    let mut out = Vec::with_capacity(frames.saturating_mul(channels));
    for i in 0..frames {
        let t = (i as f32) / sr_f;
        for c in 0..channels {
            let phase = (c as f32) * 0.45f32;
            let freq_shift = 1.0f32 + (c as f32) * 0.05f32;
            let s = amp
                * (0.65f32 * MathF::sin(MathF::TAU * f1 * freq_shift * t + phase)
                    + 0.35f32 * MathF::sin(MathF::TAU * f2 * t + phase * 0.5f32));
            out.push(s);
        }
    }
    out
}

/// ビットパッカ往復・`vorbis_float32_pack` 往復・完全ハフマン木・3 種ヘッダ＆Ogg ページ境界を検証します。
pub fn test_vorbis_bitwriter_codebooks_and_headers() -> Result<(), String> {
    // 1. LSB-first ビットパッカ往復
    let seq: [(u32, u8); 9] = [
        (0x5, 3),
        (0x3F, 6),
        (0x0, 1),
        (0x1, 1),
        (0xABC, 12),
        (0x1234_5678, 32),
        (0x7, 4),
        (0x0, 5),
        (0x1F, 5),
    ];
    let mut bw = VorbisBitWriter::new();
    for &(val, bits) in &seq {
        bw.write_bits(val, bits);
    }
    bw.write_bits_u64(0x1234_5678_9ABC_DEF0, 61);
    bw.write_huffman_msb(0b10110, 5);
    let packed = bw.into_bytes();

    let mut br = VorbisBitReader::new(&packed);
    for &(exp, bits) in &seq {
        let got = br.read_bits(bits);
        if got != Some(exp) {
            return Err(format!(
                "VorbisBitWriter/Reader 往復不一致 bits={bits}: got={got:?} exp={exp}"
            ));
        }
    }
    let exp_u64 = 0x1234_5678_9ABC_DEF0u64 & ((1u64 << 61) - 1);
    if br.read_bits_u64(61) != Some(exp_u64) {
        return Err(String::from("61-bit LSB-first 往復不一致"));
    }
    for exp_b in [1u8, 0, 1, 1, 0] {
        if br.read_bit() != Some(exp_b) {
            return Err(String::from("write_huffman_msb 往復不一致"));
        }
    }

    // 2. ilog / float32_pack 往復（VQ 刻み値は 0 ULP 完全一致）
    for x in [0u32, 1, 2, 3, 4, 7, 8, 15, 16, 255, 256, 65_535, u32::MAX] {
        if vorbis_ilog_u32(x) != vorbis_ilog(x as i64) {
            return Err(format!("vorbis_ilog_u32({x}) がデコーダ側 ilog と不一致"));
        }
    }
    for &v in &[
        0.0f32,
        -4.0f32,
        0.5f32,
        -0.25f32,
        1.0f32 / 32.0f32,
        -1.0f32 / 64.0f32,
        1.0f32 / 512.0f32,
        1.0f32,
        8.0f32,
    ] {
        let bits = vorbis_float32_pack(v);
        let unpacked = vorbis_float32_unpack(bits);
        if unpacked.to_bits() != (if v == 0.0f32 { 0u32 } else { v.to_bits() }) {
            return Err(format!(
                "vorbis_float32_pack 0 ULP 往復不一致: v={v} unpacked={unpacked}"
            ));
        }
    }
    if vorbis_float32_pack(f32::NAN) != 0
        || vorbis_float32_pack(f32::INFINITY) != 0
        || vorbis_float32_pack(-0.0f32) != 0
    {
        return Err(String::from("非有限または -0.0 の pack が 0 になりません"));
    }

    // 3. 全 5 コードブックの Kraft 等式（完全二分ハフマン木）とヘッダ受理
    let cbs = build_encoder_codebooks()
        .map_err(|e| format!("エンコード用コードブック構築失敗: {}", e.message()))?;
    for (idx, cb) in cbs.iter().enumerate() {
        let mut kraft = 0u64;
        for &len in cb.lengths() {
            if len == 0 || len > 32 {
                return Err(format!("codebook {idx} の符号長が範囲外です: {len}"));
            }
            kraft = kraft.saturating_add(1u64 << (32u8.saturating_sub(len)));
        }
        if kraft != (1u64 << 32) {
            return Err(format!(
                "codebook {idx} が Kraft 等式を満たしません: kraft={kraft}"
            ));
        }
        if idx >= 2 && cb.lookup_type() != 1 {
            return Err(format!(
                "Residue ステージ帳 {idx} の lookup_type が Lattice(1) ではありません"
            ));
        }
    }

    let quota = CodecQuota::new();
    let opts = VorbisEncodeOptions::new()
        .with_comment("TITLE", "Header Check")
        .with_loop_region(128, 512);
    let (id_pkt, _) = build_ident_packet(2, 48_000, 256, 2_048, 128_000);
    let (cm_pkt, _) =
        build_comment_packet(&opts).map_err(|e| format!("Comment 生成失敗: {}", e.message()))?;
    let f_s = Floor1Encoder::create(128, 48_000)
        .map_err(|e| format!("Floor short 失敗: {}", e.message()))?;
    let f_l = Floor1Encoder::create(1_024, 48_000)
        .map_err(|e| format!("Floor long 失敗: {}", e.message()))?;
    let r_s = ResidueEncoder::new(2, 128);
    let r_l = ResidueEncoder::new(2, 1_024);
    let st_pkt = build_setup_packet(2, true, &cbs, &f_s, &f_l, &r_s, &r_l);

    let ident = VorbisIdentHeader::parse_packet(&id_pkt, &quota)
        .map_err(|e| format!("ID ヘッダ再解析失敗: {}", e.message()))?;
    let comment = VorbisComment::parse_packet(&cm_pkt, &quota)
        .map_err(|e| format!("Comment ヘッダ再解析失敗: {}", e.message()))?;
    let setup = VorbisSetup::parse_packet(&st_pkt, &ident, &quota)
        .map_err(|e| format!("Setup ヘッダ再解析失敗: {}", e.message()))?;
    if comment.get_first("TITLE") != Some("Header Check")
        || comment
            .loop_info()
            .map(|l| (l.start_frame, l.length_frames))
            != Some((128, Some(512)))
        || setup.codebooks.len() != 5
        || setup.modes.len() != 2
    {
        return Err(String::from("3 種ヘッダ再解析結果の属性が不一致です"));
    }

    // 4. Ogg ページ境界（Packet 1 は BOS 単独、Packet 3 直後でフラッシュされ音声ページと非混在）
    let pcm = make_multi_sine(48_000, 2, 1_024, 0.35f32);
    let ogg = encode_vorbis_bytes_f32(&pcm, 48_000, 2, &opts)
        .map_err(|e| format!("境界確認用エンコード失敗: {}", e.message()))?;
    let mut sync = OggSyncReader::new(SliceReader::new(&ogg));
    let p0 = sync
        .read_next_page(false, 0, true, false)
        .map_err(|_| String::from("BOS ページ読取失敗"))?
        .ok_or_else(|| String::from("BOS ページが存在しません"))?;
    if !p0.header.flags.is_bos() || p0.header.page_segments != 1 || p0.header.granule_position != 0
    {
        return Err(String::from("Packet 1 が単独 BOS ページになっていません"));
    }
    let p1 = sync
        .read_next_page(false, 0, true, false)
        .map_err(|_| String::from("ヘッダページ読取失敗"))?
        .ok_or_else(|| String::from("ヘッダページが存在しません"))?;
    if p1.header.granule_position != 0 {
        return Err(String::from(
            "Packet 2/3 ヘッダページの granule が 0 ではありません",
        ));
    }
    // デマルチプレクサでも Packet 1..3 が先頭に来ること
    let mut dm = OggDemuxer::open(SliceReader::new(&ogg), OggDemuxOptions::new())
        .map_err(|_| String::from("OggDemuxer open 失敗"))?;
    let pkt1 = dm.next_packet().ok().flatten();
    let pkt2 = dm.next_packet().ok().flatten();
    let pkt3 = dm.next_packet().ok().flatten();
    if pkt1.as_ref().map(|p| p.data.first().copied()) != Some(Some(0x01))
        || pkt2.as_ref().map(|p| p.data.first().copied()) != Some(Some(0x03))
        || pkt3.as_ref().map(|p| p.data.first().copied()) != Some(Some(0x05))
    {
        return Err(String::from("先頭 3 パケット種別順序が不正です"));
    }
    Ok(())
}

/// 4 形状ハイブリッド窓および高速順方向 MDCT ↔ 既存 IMDCT の Unity Gain TDAC を検証します。
pub fn test_vorbis_mdct_unity_gain_and_four_windows() -> Result<(), String> {
    // 1. 高速順方向 MDCT と参照定義式の一致
    for &n in &[64usize, 256, 2_048] {
        let half = n / 2;
        let m = n / 4;
        let mut time_in = Vec::with_capacity(n);
        for i in 0..n {
            time_in.push(0.5f32 * MathF::sin((i as f32) * 0.19f32 + 0.3f32));
        }
        let mut ref_spec = vec![0.0f32; half];
        forward_mdct_reference_f32(&time_in, &mut ref_spec);

        let mdct = VorbisMdct::create(n).map_err(|_| String::from("VorbisMdct 構築失敗"))?;
        let mut re = vec![0.0f32; m];
        let mut im = vec![0.0f32; m];
        let mut wc = vec![0.0f32; half];
        let mut fast_spec = vec![0.0f32; half];
        mdct.transform(&time_in, &mut re, &mut im, &mut wc, &mut fast_spec);

        let mut max_err = 0.0f32;
        for (&r, &f) in ref_spec.iter().zip(fast_spec.iter()) {
            let e = MathF::abs(r - f);
            if e > max_err {
                max_err = e;
            }
        }
        if max_err > 1.0e-4f32 {
            return Err(format!(
                "高速順方向 MDCT (N={n}) と定義式の誤差過大: {max_err}"
            ));
        }
    }

    // 2. Long->Long, Long->Short, Short->Short, Short->Long 全 4 遷移 Unity Gain 検証
    let n0 = 256usize;
    let n1 = 2_048usize;
    let total_len = 8_192usize;
    let mut signal = Vec::with_capacity(total_len);
    for i in 0..total_len {
        let t = (i as f32) * 0.073f32;
        signal.push(0.45f32 * MathF::sin(t) + 0.25f32 * MathF::cos(t * 2.7f32));
    }

    let window = VorbisWindow::new(n0 as u16, n1 as u16);
    let mdct0 = VorbisMdct::create(n0).map_err(|_| String::from("mdct0 失敗"))?;
    let mdct1 = VorbisMdct::create(n1).map_err(|_| String::from("mdct1 失敗"))?;
    let imdct0 = VorbisImdct::create(n0).map_err(|_| String::from("imdct0 失敗"))?;
    let imdct1 = VorbisImdct::create(n1).map_err(|_| String::from("imdct1 失敗"))?;
    let mut overlap = VorbisOverlapState::new(1, n1 as u16);

    let seq: [bool; 7] = [true, true, false, false, true, true, false];
    let mut centers = Vec::with_capacity(seq.len());
    let mut cur = n1 / 2;
    centers.push(cur);
    for idx in 1..seq.len() {
        let p_n = if seq.get(idx.saturating_sub(1)).copied().unwrap_or(false) {
            n1
        } else {
            n0
        };
        let c_n = if seq.get(idx).copied().unwrap_or(false) {
            n1
        } else {
            n0
        };
        cur = cur.saturating_add((p_n.saturating_add(c_n)) / 4);
        centers.push(cur);
    }

    let mut re = vec![0.0f32; n1 / 4];
    let mut im = vec![0.0f32; n1 / 4];
    let mut wc = vec![0.0f32; n1 / 2];
    let mut windowed = vec![0.0f32; n1];
    let mut spec = vec![0.0f32; n1 / 2];
    let mut imdct_out = vec![vec![0.0f32; n1]];
    let mut reconstructed = Vec::new();
    let mut expected = Vec::new();

    for (idx, &is_long) in seq.iter().enumerate() {
        let prev_long = if idx == 0 {
            true
        } else {
            seq.get(idx.saturating_sub(1)).copied().unwrap_or(false)
        };
        let next_long = seq.get(idx.saturating_add(1)).copied().unwrap_or(false);
        let n = if is_long { n1 } else { n0 };
        let half = n / 2;
        let center = centers.get(idx).copied().unwrap_or(0);
        let start = center.saturating_sub(half);
        let blk = signal.get(start..start.saturating_add(n)).unwrap_or(&[]);
        if let Some(w_dst) = windowed.get_mut(..n) {
            apply_vorbis_hybrid_window(&window, is_long, prev_long, next_long, blk, w_dst);
        }
        let f_eng = if is_long { &mdct1 } else { &mdct0 };
        let i_eng = if is_long { &imdct1 } else { &imdct0 };
        if let (Some(w_src), Some(sp_dst)) = (windowed.get(..n), spec.get_mut(..half)) {
            f_eng.transform(w_src, &mut re, &mut im, &mut wc, sp_dst);
        }
        if let (Some(sp_src), Some(y_dst)) = (
            spec.get(..half),
            imdct_out.first_mut().and_then(|v| v.get_mut(..n)),
        ) {
            i_eng.transform(sp_src, &mut re, &mut im, &mut wc, y_dst);
        }
        let produced = overlap.overlap_add(&window, n as u16, &imdct_out, &mut reconstructed);
        if produced > 0 {
            let prev_c = centers
                .get(idx.saturating_sub(1))
                .copied()
                .unwrap_or(center);
            if let Some(exp_seg) = signal.get(prev_c..center) {
                expected.extend_from_slice(exp_seg);
            }
        }
    }

    if reconstructed.len() != expected.len() {
        return Err(String::from("4 形状窓 TDAC 出力長が一致しません"));
    }
    let mut max_err = 0.0f32;
    for (&g, &e) in reconstructed.iter().zip(expected.iter()) {
        let diff = MathF::abs(g - e);
        if diff > max_err {
            max_err = diff;
        }
    }
    if max_err > 1.0e-4f32 {
        return Err(format!("4 形状窓 Unity Gain 誤差過大: {max_err}"));
    }
    Ok(())
}

/// Floor 1 折り返し全単射・曲線フィッティング・Square-Polar 結合 4 象限可逆性を検証します。
pub fn test_vorbis_floor1_fitting_and_square_polar_coupling() -> Result<(), String> {
    // 1. floor1_fold_delta 全 256x256 通り完全逆写像検証
    const RANGE: i32 = 256;
    for pred in 0..RANGE {
        let highroom = RANGE - pred;
        let lowroom = pred;
        let room = if highroom < lowroom {
            highroom * 2
        } else {
            lowroom * 2
        };
        for target in 0..RANGE {
            let val = floor1_fold_delta(RANGE, pred, target);
            let decoded = if val == 0 {
                pred
            } else if val >= room {
                if highroom > lowroom {
                    val - lowroom + pred
                } else {
                    pred - val + highroom - 1
                }
            } else if (val & 1) != 0 {
                pred - (val + 1) / 2
            } else {
                pred + val / 2
            };
            if decoded != target {
                return Err(format!(
                    "floor1_fold_delta 不一致: pred={pred} target={target} val={val} decoded={decoded}"
                ));
            }
        }
    }

    // 2. Floor 1 フィッティング + 同一曲線再合成（ピーク飽和なし）
    let cbs = build_encoder_codebooks().map_err(|_| String::from("codebook 構築失敗"))?;
    let cb_delta = cbs.first().ok_or_else(|| String::from("cb_delta 不在"))?;
    let f_enc = Floor1Encoder::create(128, 48_000).map_err(|_| String::from("Floor1 失敗"))?;
    let mut spec = vec![0.0f32; 128];
    if let Some(s) = spec.get_mut(12) {
        *s = 0.85f32;
    }
    if let Some(s) = spec.get_mut(40) {
        *s = -0.30f32;
    }
    let mut bw = VorbisBitWriter::new();
    let mut floor_out = vec![0.0f32; 128];
    let mut db_sc = vec![0u8; 128];
    let used = f_enc
        .fit_and_encode(&mut bw, cb_delta, &spec, &mut floor_out, &mut db_sc)
        .map_err(|_| String::from("fit_and_encode 失敗"))?;
    if !used {
        return Err(String::from(
            "有音スペクトルで Floor 1 が未使用になりました",
        ));
    }
    for (k, (&sp, &fl)) in spec.iter().zip(floor_out.iter()).enumerate() {
        if fl <= 0.0f32 || MathF::abs(sp) > fl * 1.9f32 {
            return Err(format!(
                "Floor 1 包絡がピークを下回りました: k={k} sp={sp} fl={fl}"
            ));
        }
    }
    // 完全無音 -> unused
    let zero_spec = vec![0.0f32; 128];
    let mut bw_z = VorbisBitWriter::new();
    let z_used = f_enc
        .fit_and_encode(&mut bw_z, cb_delta, &zero_spec, &mut floor_out, &mut db_sc)
        .map_err(|_| String::from("無音 fit_and_encode 失敗"))?;
    if z_used || floor_out.iter().any(|&v| v != 0.0f32) {
        return Err(String::from(
            "無音スペクトルで Floor 1 が使用扱いになりました",
        ));
    }
    let _ = floor1_render_point(0, 10, 10, 20, 5);
    let _ = FLOOR1_INVERSE_DB_TABLE.first();

    // 3. Square-Polar 結合 <-> 分離の 4 象限・軸上・原点無誤差復元
    let pairs: [(f32, f32); 13] = [
        (0.0, 0.0),
        (1.0, 0.0),
        (-1.0, 0.0),
        (0.0, 1.0),
        (0.0, -1.0),
        (0.75, 0.75),
        (-0.75, -0.75),
        (0.75, -0.75),
        (-0.75, 0.75),
        (1.2, 0.3),
        (0.3, 1.2),
        (-1.2, 0.4),
        (0.4, -1.2),
    ];
    for &(l, r) in &pairs {
        let (m, a) = vorbis_stereo_couple(l, r);
        let (gl, gr) = vorbis_stereo_decouple(m, a);
        if MathF::abs(gl - l) > 1.0e-6f32 || MathF::abs(gr - r) > 1.0e-6f32 {
            return Err(format!(
                "Square-Polar 結合往復誤差: ({l}, {r}) -> ({m}, {a}) -> ({gl}, {gr})"
            ));
        }
    }
    Ok(())
}

/// モノラル・ステレオ・多ch・多サンプルレート音響忠実度および品質スケーリング単調性を検証します。
pub fn test_vorbis_acoustic_fidelity_quality_and_multichannel() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. 多チャンネル (1ch, 2ch, 4ch, 6ch) 往復
    for &ch in &[1u16, 2, 4, 6] {
        let pcm = make_multi_sine(48_000, ch as usize, 4_096, 0.45f32);
        let opts = VorbisEncodeOptions::new().with_quality(0.5f32);
        let ogg = encode_vorbis_bytes_f32(&pcm, 48_000, ch, &opts)
            .map_err(|e| format!("{ch}ch エンコード失敗: {}", e.message()))?;
        let (info, decoded) = decode_vorbis_bytes_f32(&ogg, &quota)
            .map_err(|e| format!("{ch}ch デコード失敗: {}", e.message()))?;
        if info.channels != ch || decoded.len() != pcm.len() {
            return Err(format!(
                "{ch}ch 往復サイズ不一致: info={info:?} got={} exp={}",
                decoded.len(),
                pcm.len()
            ));
        }
        let snr = compute_snr_db(&pcm, &decoded);
        if snr < 25.0f32 {
            return Err(format!("{ch}ch SNR が基準未満です: {snr} dB"));
        }
    }

    // 2. 多サンプルレート往復
    for &sr in &[8_000u32, 16_000, 22_050, 44_100, 48_000, 96_000] {
        let pcm = make_multi_sine(sr, 2, 2_048, 0.45f32);
        let opts = VorbisEncodeOptions::new()
            .with_quality(0.5f32)
            .with_block_mode(VorbisBlockMode::Auto);
        let ogg = encode_vorbis_bytes_f32(&pcm, sr, 2, &opts)
            .map_err(|e| format!("{sr}Hz エンコード失敗: {}", e.message()))?;
        let (info, decoded) = decode_vorbis_bytes_f32(&ogg, &quota)
            .map_err(|e| format!("{sr}Hz デコード失敗: {}", e.message()))?;
        if info.sample_rate != sr || decoded.len() != pcm.len() {
            return Err(format!("{sr}Hz 往復不一致"));
        }
        let snr = compute_snr_db(&pcm, &decoded);
        if snr < 25.0f32 {
            return Err(format!("{sr}Hz SNR が基準未満です: {snr} dB"));
        }
    }

    // 3. 品質スケーリング（q=0.0 < q=0.5 < q=0.9 でサイズおよび SNR が単調増加）
    let q_pcm = make_multi_sine(48_000, 2, 8_192, 0.45f32);
    let mut prev_len = 0usize;
    let mut prev_snr = -100.0f32;
    for &(q, min_snr) in &[(0.0f32, 10.0f32), (0.5f32, 25.0f32), (0.9f32, 32.0f32)] {
        let opts = VorbisEncodeOptions::new().with_quality(q);
        let ogg = encode_vorbis_bytes_f32(&q_pcm, 48_000, 2, &opts)
            .map_err(|e| format!("q={q} エンコード失敗: {}", e.message()))?;
        let mut dec = VorbisDecoder::open_with_quota(SliceReader::new(&ogg), quota)
            .map_err(|_| format!("q={q} open 失敗"))?;
        let mut got = Vec::with_capacity(q_pcm.len());
        let mut buf = [0.0f32; 512];
        loop {
            let n = dec
                .decode_frames_f32(&mut buf)
                .map_err(|_| format!("q={q} decode 失敗"))?;
            if n == 0 {
                break;
            }
            if let Some(valid) = buf.get(..n.saturating_mul(2)) {
                got.extend_from_slice(valid);
            }
        }
        let snr = compute_snr_db(&q_pcm, &got);
        if snr < min_snr {
            return Err(format!("q={q} SNR 不足: got={snr} dB < min={min_snr} dB"));
        }
        if ogg.len() <= prev_len {
            return Err(format!(
                "品質上昇で出力サイズが単調増加しません: q={q} len={} prev={prev_len}",
                ogg.len()
            ));
        }
        if snr <= prev_snr {
            return Err(format!(
                "品質上昇で SNR が単調増加しません: q={q} snr={snr} prev={prev_snr}"
            ));
        }
        prev_len = ogg.len();
        prev_snr = snr;
    }
    Ok(())
}
