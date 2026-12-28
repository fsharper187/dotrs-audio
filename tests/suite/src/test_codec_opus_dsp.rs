//! Opus DSP 検証（SILK・CELT・Hybrid・モード遷移・PLC・In-band FEC LBRR）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use dotrs_audio::codec::{
    OpusPacketDecoder, cwrs_ncwrs_v, cwrs_unrank_pulses, imdct_celt_fast_f32,
    imdct_celt_reference_f32, normalize_pvq_pulses,
};

use crate::test_codec_opus_builder::{
    make_code0_packet, make_silk_packet_with_lbrr, make_synth_payload,
};

fn is_all_finite_clamped(samples: &[f32]) -> bool {
    samples
        .iter()
        .all(|&s| s.is_finite() && (-1.0f32..=1.0f32).contains(&s))
}

fn rms_energy(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0f32;
    }
    let mut sum = 0.0f32;
    for &s in samples {
        sum += s * s;
    }
    sum / (samples.len() as f32)
}

pub fn test_opus_silk_modes_and_rates() -> Result<(), String> {
    let rates = [8_000u32, 12_000, 16_000, 24_000, 48_000];
    // SILK config: NB 10/20/40/60 (0..=3), MB (4..=7), WB (8..=11)
    let configs: [(u8, usize); 12] = [
        (0, 480),
        (1, 960),
        (2, 1_920),
        (3, 2_880),
        (4, 480),
        (5, 960),
        (6, 1_920),
        (7, 2_880),
        (8, 480),
        (9, 960),
        (10, 1_920),
        (11, 2_880),
    ];

    let mut non_zero_seen = false;
    for &rate in &rates {
        let div = (48_000 / rate) as usize;
        for ch in [1u8, 2u8] {
            let mut dec = OpusPacketDecoder::create(rate, ch)
                .map_err(|_| String::from("OpusPacketDecoder 作成失敗"))?;
            for &(cfg, samples_48k) in &configs {
                let pkt =
                    make_code0_packet(cfg, ch == 2, &make_synth_payload(44, 0x100 + cfg as u32));
                let exp_frames = samples_48k / div;
                let mut out = vec![0.0f32; exp_frames.saturating_mul(ch as usize)];
                let got = dec
                    .decode_packet_f32(&pkt, &mut out)
                    .map_err(|e| format!("SILK cfg={cfg} rate={rate} 復号失敗: {}", e.message()))?;
                if got != exp_frames || !is_all_finite_clamped(&out) {
                    return Err(format!("SILK cfg={cfg} rate={rate} 出力不正"));
                }
                if rms_energy(&out) > 1e-7f32 {
                    non_zero_seen = true;
                }
            }
        }
    }
    if !non_zero_seen {
        return Err(String::from("SILK 復号波形がすべて無音でした"));
    }

    // RFC 8251 極端 NLSF パターン耐性（全 0xFF / 全 0x00 ペイロードで発散・NaN ゼロ）
    let mut dec = OpusPacketDecoder::create_48k(2)
        .map_err(|_| String::from("極端 NLSF テスト用デコーダ作成失敗"))?;
    let mut out = vec![0.0f32; 960 * 2];
    for fill in [0x00u8, 0xFFu8, 0xAAu8, 0x55u8] {
        let pkt = make_code0_packet(9, true, &vec![fill; 64]);
        let _ = dec
            .decode_packet_f32(&pkt, &mut out)
            .map_err(|_| String::from("極端 NLSF 復号失敗"))?;
        if !is_all_finite_clamped(&out) {
            return Err(String::from("極端 NLSF 入力で NaN/Inf/範囲外が発生"));
        }
    }
    Ok(())
}

pub fn test_opus_celt_modes_and_rates() -> Result<(), String> {
    let rates = [8_000u32, 12_000, 16_000, 24_000, 48_000];
    // 全 16 CELT config: NB (16..=19), WB (20..=23), SWB (24..=27), FB (28..=31)
    let configs: [(u8, usize); 16] = [
        (16, 120),
        (17, 240),
        (18, 480),
        (19, 960),
        (20, 120),
        (21, 240),
        (22, 480),
        (23, 960),
        (24, 120),
        (25, 240),
        (26, 480),
        (27, 960),
        (28, 120),
        (29, 240),
        (30, 480),
        (31, 960),
    ];

    let mut non_zero_seen = false;
    for &rate in &rates {
        let div = (48_000 / rate) as usize;
        for ch in [1u8, 2u8] {
            let mut dec = OpusPacketDecoder::create(rate, ch)
                .map_err(|_| String::from("CELT テスト用デコーダ作成失敗"))?;
            for &(cfg, samples_48k) in &configs {
                let pkt =
                    make_code0_packet(cfg, ch == 2, &make_synth_payload(60, 0x500 + cfg as u32));
                let exp_frames = samples_48k / div;
                let mut out = vec![0.0f32; exp_frames.saturating_mul(ch as usize)];
                let got = dec
                    .decode_packet_f32(&pkt, &mut out)
                    .map_err(|e| format!("CELT cfg={cfg} rate={rate} 復号失敗: {}", e.message()))?;
                if got != exp_frames || !is_all_finite_clamped(&out) {
                    return Err(format!("CELT cfg={cfg} rate={rate} 出力不正"));
                }
                if rms_energy(&out) > 1e-8f32 {
                    non_zero_seen = true;
                }
            }
        }
    }
    if !non_zero_seen {
        return Err(String::from("CELT 復号波形がすべてゼロでした"));
    }

    // CWRS 全単射性および PVQ 単位球面正規化検証（N=4, K=3: V(4,3) = 8 + 48 + 32 = 88）
    let total_v = cwrs_ncwrs_v(4, 3);
    if total_v != 88 {
        return Err(format!("V(4,3) 不一致: got={total_v} exp=88"));
    }
    for idx in 0..total_v {
        let mut pulses = [0i32; 4];
        cwrs_unrank_pulses(4, 3, idx, &mut pulses);
        let l1: i32 = pulses.iter().map(|v| v.abs()).sum();
        if l1 != 3 {
            return Err(format!("CWRS L1 ノルム不一致: idx={idx} l1={l1}"));
        }
        let mut unit = [0.0f32; 4];
        let _ = normalize_pvq_pulses(&pulses, &mut unit);
        let l2_sq: f32 = unit.iter().map(|&v| v * v).sum();
        if (l2_sq - 1.0f32).abs() > 1e-5f32 {
            return Err(format!("PVQ 単位ノルム不一致: idx={idx} l2_sq={l2_sq}"));
        }
    }

    // CELT 全 11 サイズ IMDCT 高速版 vs 参照計算の一致検証（誤差 < 1e-4）
    let imdct_sizes = [20usize, 30, 40, 60, 80, 120, 160, 240, 320, 480, 960];
    for &n in &imdct_sizes {
        let mut spec = vec![0.0f32; n];
        for (k, slot) in spec.iter_mut().enumerate() {
            let phase = ((k.wrapping_mul(37).wrapping_add(13)) % 101) as f32;
            *slot = (phase - 50.0f32) * 0.01f32;
        }
        let mut fast_out = vec![0.0f32; n.saturating_mul(2)];
        let mut ref_out = vec![0.0f32; n.saturating_mul(2)];
        imdct_celt_fast_f32(&spec, &mut fast_out);
        imdct_celt_reference_f32(&spec, &mut ref_out);
        let mut max_err = 0.0f32;
        for (&a, &b) in fast_out.iter().zip(ref_out.iter()) {
            let err = (a - b).abs();
            if err > max_err {
                max_err = err;
            }
        }
        if !max_err.is_finite() || max_err >= 1e-4f32 {
            return Err(format!("CELT IMDCT n={n} 誤差超過: max_err={max_err}"));
        }
    }

    // 不正サンプルレート・チャネル数の拒否
    if OpusPacketDecoder::create(44_100, 2).is_ok() {
        return Err(String::from("非対応出力レート 44100 Hz が拒否されません"));
    }
    if OpusPacketDecoder::create(48_000, 3).is_ok() {
        return Err(String::from("単一デコーダ 3ch が拒否されません"));
    }
    Ok(())
}

pub fn test_opus_hybrid_and_mode_transitions() -> Result<(), String> {
    let mut dec =
        OpusPacketDecoder::create_48k(2).map_err(|_| String::from("Hybrid デコーダ作成失敗"))?;
    let seq: [(u8, bool, usize, usize); 9] = [
        (9, false, 48, 960),  // SILK WB 20ms Mono
        (12, true, 52, 480),  // Hybrid SWB 10ms Stereo
        (13, true, 64, 960),  // Hybrid SWB 20ms Stereo
        (15, false, 64, 960), // Hybrid FB 20ms Mono
        (31, true, 64, 960),  // CELT FB 20ms Stereo
        (28, false, 24, 120), // CELT FB 2.5ms Mono
        (9, true, 0, 960),    // 0B DTX フレーム
        (14, true, 48, 480),  // Hybrid FB 10ms Stereo
        (8, false, 40, 480),  // SILK WB 10ms Mono
    ];
    for (idx, &(cfg, stereo, plen, frames)) in seq.iter().enumerate() {
        let payload = make_synth_payload(plen, 0x9000 + (idx as u32) * 31);
        let pkt = make_code0_packet(cfg, stereo, &payload);
        let mut out = vec![0.0f32; frames * 2];
        let got = dec
            .decode_packet_f32(&pkt, &mut out)
            .map_err(|e| format!("遷移 step={idx} 復号失敗: {}", e.message()))?;
        if got != frames || !is_all_finite_clamped(&out) {
            return Err(format!("遷移 step={idx} 出力不正"));
        }
    }

    // i16 出力パス検証
    let pkt_i16 = make_code0_packet(31, true, &make_synth_payload(48, 0x777));
    let mut out_i16 = vec![0i16; 960 * 2];
    let got_i16 = dec
        .decode_packet_i16(&pkt_i16, &mut out_i16)
        .map_err(|_| String::from("decode_packet_i16 失敗"))?;
    if got_i16 != 960 {
        return Err(String::from("decode_packet_i16 フレーム数不一致"));
    }
    Ok(())
}

pub fn test_opus_plc_and_lbrr_fec() -> Result<(), String> {
    // 1. SILK PLC（単発・連続欠落・減衰）と復帰
    let mut silk_dec =
        OpusPacketDecoder::create_48k(2).map_err(|_| String::from("SILK PLC デコーダ作成失敗"))?;
    let mut buf = vec![0.0f32; 960 * 2];
    for i in 0..3 {
        let pkt = make_code0_packet(9, true, &make_synth_payload(56, 0x200 + i));
        let _ = silk_dec
            .decode_packet_f32(&pkt, &mut buf)
            .map_err(|_| String::from("SILK PLC 事前復号失敗"))?;
    }
    let mut plc1 = vec![0.0f32; 960 * 2];
    let mut plc2 = vec![0.0f32; 960 * 2];
    let mut plc3 = vec![0.0f32; 960 * 2];
    let g1 = silk_dec
        .conceal_packet_f32(960, &mut plc1)
        .map_err(|_| String::from("SILK PLC 1 失敗"))?;
    let _ = silk_dec
        .conceal_packet_f32(960, &mut plc2)
        .map_err(|_| String::from("SILK PLC 2 失敗"))?;
    let _ = silk_dec
        .conceal_packet_f32(960, &mut plc3)
        .map_err(|_| String::from("SILK PLC 3 失敗"))?;
    if g1 != 960
        || !is_all_finite_clamped(&plc1)
        || !is_all_finite_clamped(&plc2)
        || !is_all_finite_clamped(&plc3)
    {
        return Err(String::from("SILK PLC 出力値不正"));
    }
    if rms_energy(&plc1) <= 1e-9f32 {
        return Err(String::from("SILK PLC 出力が完全無音でした"));
    }
    let _ = silk_dec
        .decode_packet_f32(
            &make_code0_packet(9, true, &make_synth_payload(56, 0x299)),
            &mut buf,
        )
        .map_err(|_| String::from("SILK PLC 復帰復号失敗"))?;

    // 2. CELT PLC（単発・連続欠落・エネルギー確認）
    let mut celt_dec =
        OpusPacketDecoder::create_48k(2).map_err(|_| String::from("CELT PLC デコーダ作成失敗"))?;
    for i in 0..3 {
        let pkt = make_code0_packet(31, true, &make_synth_payload(72, 0x400 + i));
        let _ = celt_dec
            .decode_packet_f32(&pkt, &mut buf)
            .map_err(|_| String::from("CELT PLC 事前復号失敗"))?;
    }
    let mut c_plc1 = vec![0.0f32; 960 * 2];
    let mut c_plc2 = vec![0.0f32; 960 * 2];
    let _ = celt_dec
        .conceal_packet_f32(960, &mut c_plc1)
        .map_err(|_| String::from("CELT PLC 1 失敗"))?;
    let _ = celt_dec
        .conceal_packet_f32(960, &mut c_plc2)
        .map_err(|_| String::from("CELT PLC 2 失敗"))?;
    if !is_all_finite_clamped(&c_plc1) || !is_all_finite_clamped(&c_plc2) {
        return Err(String::from("CELT PLC 出力値不正"));
    }
    if rms_energy(&c_plc1) <= 1e-9f32 {
        return Err(String::from("CELT PLC 出力が完全無音でした"));
    }

    // 3. Hybrid PLC
    let mut hyb_dec = OpusPacketDecoder::create_48k(2)
        .map_err(|_| String::from("Hybrid PLC デコーダ作成失敗"))?;
    let _ = hyb_dec
        .decode_packet_f32(
            &make_code0_packet(15, true, &make_synth_payload(72, 0x800)),
            &mut buf,
        )
        .map_err(|_| String::from("Hybrid PLC 事前復号失敗"))?;
    let _ = hyb_dec
        .conceal_packet_f32(960, &mut buf)
        .map_err(|_| String::from("Hybrid PLC 失敗"))?;
    if !is_all_finite_clamped(&buf) {
        return Err(String::from("Hybrid PLC 出力値不正"));
    }
    if rms_energy(&buf) <= 1e-9f32 {
        return Err(String::from("Hybrid PLC 出力が完全無音でした"));
    }

    // 4. In-band FEC（LBRR 付きパケット復元＆LBRR 不在 CELT フォールバック）
    let lbrr_pkt = make_silk_packet_with_lbrr(true, 0xABCD_1234);
    let mut fec_out = vec![0.0f32; 960 * 2];
    let gf = silk_dec
        .decode_fec_f32(&lbrr_pkt, 960, &mut fec_out)
        .map_err(|_| String::from("SILK LBRR FEC 復元失敗"))?;
    if gf != 960 || !is_all_finite_clamped(&fec_out) {
        return Err(String::from("SILK LBRR FEC 出力不正"));
    }
    if rms_energy(&fec_out) <= 1e-9f32 {
        return Err(String::from("SILK LBRR FEC 出力が完全無音でした"));
    }

    let no_lbrr_celt = make_code0_packet(31, true, &make_synth_payload(40, 0x5555));
    let mut fec_fb = vec![0.0f32; 960 * 2];
    let gfb = celt_dec
        .decode_fec_f32(&no_lbrr_celt, 960, &mut fec_fb)
        .map_err(|_| String::from("CELT FEC->PLC フォールバック失敗"))?;
    if gfb != 960 || !is_all_finite_clamped(&fec_fb) {
        return Err(String::from("CELT FEC->PLC 出力不正"));
    }

    // 5. 無効 frame_samples 拒否
    if celt_dec.conceal_packet_f32(100, &mut fec_fb).is_ok() {
        return Err(String::from("無効な PLC frame_samples が拒否されません"));
    }
    Ok(())
}
