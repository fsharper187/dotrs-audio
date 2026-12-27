//! Ogg Vorbis I 高速 IMDCT・TDAC 窓・Comment ＆ ループタグ検証テストです。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    CodecErrorKind, CodecQuota, VorbisComment, VorbisImdct, VorbisOverlapState, VorbisWindow,
    compute_vorbis_window_slope, imdct_reference_f32,
};

fn build_comment_packet(vendor: &str, entries: &[&str]) -> Vec<u8> {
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

fn forward_mdct_windowed(samples: &[f32], win: &[f32], out_spec: &mut [f32]) {
    let n = samples.len();
    let half_n = n / 2;
    let factor = MathF::PI / (2.0f32 * (n as f32));
    let scale = 4.0f32 / (n as f32);
    for (k, dst) in out_spec.iter_mut().take(half_n).enumerate() {
        let fk = (2.0f32 * (k as f32)) + 1.0f32;
        let mut acc = 0.0f32;
        for (i, (&s, &w)) in samples.iter().zip(win.iter()).enumerate() {
            let ti = (2.0f32 * (i as f32)) + 1.0f32 + (half_n as f32);
            acc += (s * w) * MathF::cos(factor * ti * fk);
        }
        *dst = acc * scale;
    }
}

fn make_hybrid_window(
    n0: usize,
    n1: usize,
    prev_long: bool,
    curr_long: bool,
    next_long: bool,
) -> Vec<f32> {
    let n = if curr_long { n1 } else { n0 };
    let half = n / 2;
    let mut win = vec![0.0f32; n];
    let short_slope = compute_vorbis_window_slope(n0 / 2);
    let long_slope = compute_vorbis_window_slope(n1 / 2);

    if !curr_long {
        for i in 0..half {
            if let Some(dst) = win.get_mut(i) {
                *dst = short_slope.get(i).copied().unwrap_or(0.0);
            }
            if let Some(dst) = win.get_mut(n.saturating_sub(1).saturating_sub(i)) {
                *dst = short_slope.get(i).copied().unwrap_or(0.0);
            }
        }
        return win;
    }

    if prev_long {
        for (i, &w) in long_slope.iter().enumerate() {
            if let Some(dst) = win.get_mut(i) {
                *dst = w;
            }
        }
    } else {
        let left_skip = (n1.saturating_sub(n0)) / 4;
        for (i, &w) in short_slope.iter().enumerate() {
            if let Some(dst) = win.get_mut(left_skip.saturating_add(i)) {
                *dst = w;
            }
        }
        for i in left_skip.saturating_add(n0 / 2)..half {
            if let Some(dst) = win.get_mut(i) {
                *dst = 1.0f32;
            }
        }
    }

    if next_long {
        for (i, &w) in long_slope.iter().enumerate() {
            if let Some(dst) = win.get_mut(n1.saturating_sub(1).saturating_sub(i)) {
                *dst = w;
            }
        }
    } else {
        let right_flat = (n1.saturating_sub(n0)) / 4;
        for i in 0..right_flat {
            if let Some(dst) = win.get_mut(half.saturating_add(i)) {
                *dst = 1.0f32;
            }
        }
        for i in 0..short_slope.len() {
            let pos = half.saturating_add(right_flat).saturating_add(i);
            if let Some(dst) = win.get_mut(pos) {
                *dst = short_slope
                    .get((n0 / 2).saturating_sub(1).saturating_sub(i))
                    .copied()
                    .unwrap_or(0.0);
            }
        }
    }
    win
}

pub fn test_vorbis_fast_imdct_and_tdac_windows() -> Result<(), String> {
    for &n in &[64usize, 256, 2048] {
        let half_n = n / 2;
        let m = n / 4;
        let mut spec = Vec::with_capacity(half_n);
        for k in 0..half_n {
            spec.push(MathF::sin((k as f32) * 0.37f32 + 0.1f32) * 0.25f32);
        }
        let mut ref_out = vec![0.0f32; n];
        imdct_reference_f32(&spec, &mut ref_out);

        let fast = VorbisImdct::create(n).map_err(|_| String::from("VorbisImdct 構築失敗"))?;
        let mut re = vec![0.0f32; m];
        let mut im = vec![0.0f32; m];
        let mut wc = vec![0.0f32; half_n];
        let mut fast_out = vec![0.0f32; n];
        fast.transform(&spec, &mut re, &mut im, &mut wc, &mut fast_out);

        let mut max_err = 0.0f32;
        for (&r, &f) in ref_out.iter().zip(fast_out.iter()) {
            let e = MathF::abs(r - f);
            if e > max_err {
                max_err = e;
            }
        }
        if max_err > 1.0e-4f32 {
            return Err(format!(
                "高速 IMDCT (N={n}) と定義式の最大誤差が過大です: {max_err}"
            ));
        }
    }

    let slope = compute_vorbis_window_slope(128);
    for i in 0..128usize {
        let wl = slope.get(i).copied().unwrap_or(0.0);
        let wr = slope
            .get(127usize.saturating_sub(i))
            .copied()
            .unwrap_or(0.0);
        let sum = wl * wl + wr * wr;
        if MathF::abs(sum - 1.0f32) > 1.0e-6f32 {
            return Err(format!("Vorbis 窓直交条件違反 i={i}: sum={sum}"));
        }
    }

    let n0 = 64usize;
    let n1 = 256usize;
    let total_len = 1024usize;
    let mut signal = Vec::with_capacity(total_len);
    for i in 0..total_len {
        let t = (i as f32) * 0.13f32;
        signal.push(0.4f32 * MathF::sin(t) + 0.2f32 * MathF::cos(t * 2.3f32));
    }
    let window = VorbisWindow::new(n0 as u16, n1 as u16);
    let mut overlap = VorbisOverlapState::new(1, n1 as u16);
    let imdct0 = VorbisImdct::create(n0).map_err(|_| String::from("imdct0 構築失敗"))?;
    let imdct1 = VorbisImdct::create(n1).map_err(|_| String::from("imdct1 構築失敗"))?;
    let mut re = vec![0.0f32; n1 / 4];
    let mut im = vec![0.0f32; n1 / 4];
    let mut wc = vec![0.0f32; n1 / 2];
    let mut imdct_out = vec![vec![0.0f32; n1]];

    let blocks: [(usize, bool); 6] = [
        (128, true),
        (208, false),
        (240, false),
        (272, false),
        (352, true),
        (480, true),
    ];
    let mut reconstructed = Vec::new();
    let mut expected_slice = Vec::new();
    for (idx, &(center, is_long)) in blocks.iter().enumerate() {
        let n = if is_long { n1 } else { n0 };
        let half = n / 2;
        let prev_long = if idx == 0 {
            true
        } else {
            blocks
                .get(idx.saturating_sub(1))
                .map(|b| b.1)
                .unwrap_or(true)
        };
        let next_long = blocks
            .get(idx.saturating_add(1))
            .map(|b| b.1)
            .unwrap_or(true);
        let win = make_hybrid_window(n0, n1, prev_long, is_long, next_long);
        let start = center.saturating_sub(half);
        let blk = signal.get(start..start.saturating_add(n)).unwrap_or(&[]);
        let mut spec = vec![0.0f32; half];
        forward_mdct_windowed(blk, &win, &mut spec);
        let engine = if is_long { &imdct1 } else { &imdct0 };
        if let Some(dst) = imdct_out.first_mut() {
            engine.transform(&spec, &mut re, &mut im, &mut wc, dst);
        }
        let produced = overlap.overlap_add(&window, n as u16, &imdct_out, &mut reconstructed);
        if produced > 0 {
            let prev_center = blocks
                .get(idx.saturating_sub(1))
                .map(|b| b.0)
                .unwrap_or(center);
            if let Some(src) = signal.get(prev_center..center) {
                expected_slice.extend_from_slice(src);
            }
        }
    }

    if reconstructed.len() != expected_slice.len() {
        return Err(format!(
            "TDAC 出力長不一致: got={} exp={}",
            reconstructed.len(),
            expected_slice.len()
        ));
    }
    let mut max_tdac_err = 0.0f32;
    for (&got, &exp) in reconstructed.iter().zip(expected_slice.iter()) {
        let e = MathF::abs(got - exp);
        if e > max_tdac_err {
            max_tdac_err = e;
        }
    }
    if max_tdac_err > 1.0e-4f32 {
        return Err(format!(
            "長短ハイブリッド TDAC 再構成誤差過大: {max_tdac_err}"
        ));
    }
    Ok(())
}

pub fn test_vorbis_comments_and_game_loop_tags() -> Result<(), String> {
    let quota = CodecQuota::new();

    let pkt1 = build_comment_packet(
        "dotrs-audio",
        &["Title=Stage 1", "loopstart= 44100 ", "LoopLength=88200"],
    );
    let c1 = VorbisComment::parse_packet(&pkt1, &quota)
        .map_err(|e| format!("Comment 1 解析失敗: {}", e.message()))?;
    if c1.vendor() != "dotrs-audio" || c1.get_first("TITLE") != Some("Stage 1") {
        return Err(String::from(
            "VorbisComment vendor または大文字小文字非依存検索が不一致",
        ));
    }
    let l1 = c1
        .loop_info()
        .ok_or_else(|| String::from("LOOPSTART+LOOPLENGTH が抽出されません"))?;
    if l1.start_frame != 44_100 || l1.length_frames != Some(88_200) || l1.end_frame != Some(132_300)
    {
        return Err(format!("ループ情報 1 不一致: {l1:?}"));
    }

    let pkt2 = build_comment_packet("v", &["LOOP_START=1000", "LOOP_END=5000"]);
    let c2 =
        VorbisComment::parse_packet(&pkt2, &quota).map_err(|_| String::from("Comment 2 失敗"))?;
    let l2 = c2
        .loop_info()
        .ok_or_else(|| String::from("LOOP_START+LOOP_END 未抽出"))?;
    if l2.start_frame != 1_000 || l2.end_frame != Some(5_000) || l2.length_frames != Some(4_000) {
        return Err(format!("ループ情報 2 不一致: {l2:?}"));
    }

    let pkt3 = build_comment_packet("v", &["looppoint=250"]);
    let c3 =
        VorbisComment::parse_packet(&pkt3, &quota).map_err(|_| String::from("Comment 3 失敗"))?;
    let l3 = c3
        .loop_info()
        .ok_or_else(|| String::from("LOOPPOINT 未抽出"))?;
    if l3.resolve_for_total_frames(1_000) != Some((250, 1_000))
        || l3.resolve_for_total_frames(200).is_some()
    {
        return Err(String::from("resolve_for_total_frames 結果が不正"));
    }

    for bad in [
        &["LOOPSTART=abc"][..],
        &["LOOPSTART=-10"][..],
        &["LOOPSTART=100", "LOOPLENGTH=0"][..],
        &["LOOPSTART=500", "LOOPEND=400"][..],
        &["LOOPSTART=500", "LOOPEND=500"][..],
    ] {
        let pkt = build_comment_packet("v", bad);
        let parsed = VorbisComment::parse_packet(&pkt, &quota)
            .map_err(|_| String::from("不正ループタグ付き Comment 自体の解析が失敗しました"))?;
        if parsed.loop_info().is_some() {
            return Err(format!("不正ループタグ {bad:?} が None になりません"));
        }
    }

    let mut bomb = Vec::new();
    bomb.extend_from_slice(&[0x03, b'v', b'o', b'r', b'b', b'i', b's']);
    bomb.extend_from_slice(&0u32.to_le_bytes());
    bomb.extend_from_slice(&u32::MAX.to_le_bytes());
    bomb.push(0x01);
    if VorbisComment::parse_packet(&bomb, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "巨大コメント件数偽装が QuotaExceeded で拒否されません",
        ));
    }
    Ok(())
}
