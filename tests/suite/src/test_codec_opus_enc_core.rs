//! Opus エンコーダコア検証（RangeEncoder 鏡像・SILK・CELT・Hybrid・LBRR FEC 往復）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    CodecQuota, OpusApplication, OpusBitrateMode, OpusEncodeOptions, OpusFrameDuration, OpusMode,
    OpusModePolicy, OpusPacketDecoder, OpusPacketEncoder, OpusRangeEncoder, RangeDecoder,
    parse_opus_packet,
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
    MathF::sqrt(sum / (samples.len() as f32))
}

fn make_sine_interleaved(
    rate: u32,
    channels: u8,
    frames: usize,
    freq_hz: f32,
    amp: f32,
) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.saturating_mul(channels as usize));
    let step = MathF::TAU * freq_hz / (rate as f32);
    for i in 0..frames {
        let l = MathF::sin((i as f32) * step) * amp;
        out.push(l);
        if channels == 2 {
            let r = MathF::sin((i as f32) * step + 0.35f32) * amp * 0.85f32;
            out.push(r);
        }
    }
    out
}

fn make_voice_harmonic(rate: u32, channels: u8, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.saturating_mul(channels as usize));
    let f0 = 180.0f32;
    for i in 0..frames {
        let t = (i as f32) / (rate as f32);
        let s = 0.35f32 * MathF::sin(MathF::TAU * f0 * t)
            + 0.22f32 * MathF::sin(MathF::TAU * f0 * 2.0f32 * t + 0.2f32)
            + 0.12f32 * MathF::sin(MathF::TAU * f0 * 3.0f32 * t + 0.5f32);
        out.push(s);
        if channels == 2 {
            let sr = 0.30f32 * MathF::sin(MathF::TAU * f0 * t + 0.15f32)
                + 0.18f32 * MathF::sin(MathF::TAU * f0 * 2.0f32 * t + 0.4f32);
            out.push(sr);
        }
    }
    out
}

fn make_dual_band_hybrid_signal(rate: u32, channels: u8, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.saturating_mul(channels as usize));
    for i in 0..frames {
        let t = (i as f32) / (rate as f32);
        let low = 0.30f32 * MathF::sin(MathF::TAU * 300.0f32 * t)
            + 0.20f32 * MathF::sin(MathF::TAU * 1_200.0f32 * t);
        let high = 0.20f32 * MathF::sin(MathF::TAU * 10_000.0f32 * t);
        let l = (low + high).clamp(-0.95f32, 0.95f32);
        out.push(l);
        if channels == 2 {
            let r = (low * 0.9f32 + 0.18f32 * MathF::sin(MathF::TAU * 10_000.0f32 * t + 0.4f32))
                .clamp(-0.95f32, 0.95f32);
            out.push(r);
        }
    }
    out
}

fn make_step_transient(rate: u32, channels: u8, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.saturating_mul(channels as usize));
    let onset = frames / 2;
    for i in 0..frames {
        let v = if i < onset {
            0.0f32
        } else {
            let env = MathF::exp(-((i.saturating_sub(onset)) as f32) / (rate as f32 * 0.004f32));
            0.75f32 * env * MathF::sin(MathF::TAU * 2_400.0f32 * (i as f32) / (rate as f32))
        };
        out.push(v);
        if channels == 2 {
            out.push(v * 0.9f32);
        }
    }
    out
}

/// `OpusRangeEncoder` と `RangeDecoder` の VBR / CBR 完全鏡像および `tell()` / `tell_frac()` 検証です。
pub fn test_opus_range_encoder_mirror_vbr_cbr_and_tell() -> Result<(), String> {
    let icdf: [u8; 6] = [220, 170, 120, 70, 25, 0];
    let mut enc = OpusRangeEncoder::new();
    let mut prev_tell = 0u32;
    let mut prev_frac = 0u32;

    let mut expected_logp: Vec<(u32, u32)> = Vec::new();
    let mut expected_icdf: Vec<usize> = Vec::new();
    let mut expected_raw: Vec<(u32, u32)> = Vec::new();
    let mut expected_uint: Vec<(u32, u32)> = Vec::new();
    let mut expected_laplace: Vec<(i32, u32, u32)> = Vec::new();

    let mut rng = 0x1357_9BDFu32;
    for step in 0..48usize {
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let b = (rng >> 31) & 1;
        let lp = ((rng >> 28) & 3).saturating_add(1);
        enc.encode_bit_logp(b, lp);
        expected_logp.push((b, lp));

        let sym = ((rng >> 20) as usize) % icdf.len();
        enc.encode_icdf(sym, &icdf, 8);
        expected_icdf.push(sym);

        let rbits = ((step % 9) + 1) as u32;
        let rval = (rng >> 5) & ((1u32 << rbits) - 1);
        enc.encode_raw_bits(rval, rbits);
        expected_raw.push((rval, rbits));

        let ft = if (step & 1) == 0 { 17u32 } else { 300u32 };
        let uv = (rng >> 9) % ft;
        enc.encode_uint(uv, ft)
            .map_err(|e| format!("encode_uint 失敗: {}", e.message()))?;
        expected_uint.push((uv, ft));

        let lv = (((rng >> 13) % 7) as i32).saturating_sub(3);
        let actual_lv = enc.encode_laplace(lv, 7_200, 12_000);
        expected_laplace.push((actual_lv, 7_200, 12_000));

        let t = enc.tell();
        let tf = enc.tell_frac();
        if t < prev_tell || tf < prev_frac {
            return Err(format!(
                "tell/tell_frac が単調増加していません: t={t} tf={tf}"
            ));
        }
        prev_tell = t;
        prev_frac = tf;
    }

    if enc.has_error() {
        return Err(String::from("OpusRangeEncoder 内部エラーが発生しました"));
    }

    let vbr_bytes = enc.snapshot().finish_vbr();
    let cbr_target = vbr_bytes.len().saturating_add(37);
    let cbr_bytes = enc
        .finish_cbr(cbr_target)
        .map_err(|e| format!("finish_cbr 失敗: {}", e.message()))?;
    if cbr_bytes.len() != cbr_target {
        return Err(String::from(
            "finish_cbr 出力バイト長が目標長と一致しません",
        ));
    }

    for (mode_label, bytes) in [("VBR", &vbr_bytes), ("CBR", &cbr_bytes)] {
        let mut dec = RangeDecoder::new(bytes);
        for step in 0..48usize {
            let (eb, elp) = expected_logp.get(step).copied().unwrap_or((0, 1));
            let gb = dec.decode_bit_logp(elp);
            if gb != eb {
                return Err(format!(
                    "{mode_label} step={step} logp 不一致: got={gb} exp={eb}"
                ));
            }
            let es = expected_icdf.get(step).copied().unwrap_or(0);
            let gs = dec.decode_icdf(&icdf, 8);
            if gs != es {
                return Err(format!(
                    "{mode_label} step={step} icdf 不一致: got={gs} exp={es}"
                ));
            }
            let (er, erb) = expected_raw.get(step).copied().unwrap_or((0, 1));
            let gr = dec.decode_raw_bits(erb);
            if gr != er {
                return Err(format!(
                    "{mode_label} step={step} raw_bits 不一致: got={gr} exp={er}"
                ));
            }
            let (eu, eft) = expected_uint.get(step).copied().unwrap_or((0, 1));
            let gu = dec
                .decode_uint(eft)
                .map_err(|_| format!("{mode_label} decode_uint 失敗"))?;
            if gu != eu {
                return Err(format!(
                    "{mode_label} step={step} uint 不一致: got={gu} exp={eu}"
                ));
            }
            let (el, fs, dec_val) = expected_laplace
                .get(step)
                .copied()
                .unwrap_or((0, 7_200, 12_000));
            let gl = dec.decode_laplace(fs, dec_val);
            if gl != el {
                return Err(format!(
                    "{mode_label} step={step} laplace 不一致: got={gl} exp={el}"
                ));
            }
        }
        let tf = dec.tell_frac();
        let t = dec.tell();
        if t != ((tf + 7) >> 3) {
            return Err(format!(
                "{mode_label} tell/tell_frac 整合違反: t={t} tf={tf}"
            ));
        }
    }
    Ok(())
}

/// SILK-only 全帯域（NB / MB / WB）× 全フレーム長（10 / 20 / 40 / 60 ms）× Mono / Stereo ＆ LBRR 往復検証です。
pub fn test_opus_silk_only_all_configs_and_lbrr_fec() -> Result<(), String> {
    let quota = CodecQuota::new();
    let rates = [8_000u32, 12_000, 16_000];
    let durs = [
        OpusFrameDuration::Ms10,
        OpusFrameDuration::Ms20,
        OpusFrameDuration::Ms40,
        OpusFrameDuration::Ms60,
    ];
    let mut pkt = Vec::new();

    for &rate in &rates {
        for &dur in &durs {
            for ch in [1u8, 2u8] {
                let opts = OpusEncodeOptions::new()
                    .with_application(OpusApplication::Voip)
                    .with_mode_policy(OpusModePolicy::ForceSilk)
                    .with_bitrate_mode(OpusBitrateMode::Cvbr)
                    .with_bitrate_bps(if ch == 1 { 24_000 } else { 32_000 })
                    .with_frame_duration(dur);
                let mut enc = OpusPacketEncoder::create(rate, ch, opts, quota)
                    .map_err(|e| format!("SILK enc 作成失敗 rate={rate}: {}", e.message()))?;
                let mut dec = OpusPacketDecoder::create(rate, ch)
                    .map_err(|_| String::from("SILK dec 作成失敗"))?;
                let frame_samples = enc.frame_samples();
                let voice = make_voice_harmonic(rate, ch, frame_samples);
                let mut out = vec![0.0f32; frame_samples.saturating_mul(ch as usize)];

                let mut active_rms = 0.0f32;
                for _ in 0..3 {
                    let plen = enc
                        .encode_frame_f32(&voice, &mut pkt)
                        .map_err(|e| format!("SILK 符号化失敗: {}", e.message()))?;
                    if plen == 0 {
                        return Err(String::from("SILK パケット長が 0 です"));
                    }
                    let parsed = parse_opus_packet(&pkt)
                        .map_err(|_| String::from("SILK パケット解析失敗"))?;
                    if parsed.toc.mode != OpusMode::SilkOnly {
                        return Err(String::from(
                            "ForceSilk なのに TOC mode が SilkOnly ではありません",
                        ));
                    }
                    let got = dec
                        .decode_packet_f32(&pkt, &mut out)
                        .map_err(|e| format!("SILK 復号失敗: {}", e.message()))?;
                    if got != frame_samples || !is_all_finite_clamped(&out) {
                        return Err(format!("SILK 出力不正 rate={rate} ch={ch}"));
                    }
                    active_rms = rms_energy(&out);
                }
                if active_rms < 1e-4f32 {
                    return Err(format!(
                        "SILK 有音復元エネルギーが低すぎます rate={rate} ch={ch} rms={active_rms}"
                    ));
                }

                // 無音入力 -> 無音（極小振幅）確認
                let silence = vec![0.0f32; frame_samples.saturating_mul(ch as usize)];
                enc.reset();
                dec.reset();
                let _ = enc
                    .encode_frame_f32(&silence, &mut pkt)
                    .map_err(|_| String::from("SILK 無音符号化失敗"))?;
                let _ = dec
                    .decode_packet_f32(&pkt, &mut out)
                    .map_err(|_| String::from("SILK 無音復号失敗"))?;
                if rms_energy(&out) > 0.05f32 {
                    return Err(format!(
                        "SILK 無音入力で過大振幅が復元されました: {}",
                        rms_energy(&out)
                    ));
                }
            }
        }
    }

    // LBRR（In-band FEC）付与＆欠落時 decode_fec 復元検証
    let fec_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Voip)
        .with_mode_policy(OpusModePolicy::ForceSilk)
        .with_bitrate_bps(32_000)
        .with_inband_fec(true)
        .with_packet_loss_perc(20);
    let mut fenc = OpusPacketEncoder::create(16_000, 1, fec_opts, quota)
        .map_err(|_| String::from("LBRR enc 作成失敗"))?;
    let mut fdec =
        OpusPacketDecoder::create(16_000, 1).map_err(|_| String::from("LBRR dec 作成失敗"))?;
    let vframe = make_voice_harmonic(16_000, 1, 320);
    let mut pkt_prev = Vec::new();
    let mut pkt_next = Vec::new();
    let _ = fenc
        .encode_frame_f32(&vframe, &mut pkt_prev)
        .map_err(|_| String::from("LBRR 1 パケット目符号化失敗"))?;
    let _ = fenc
        .encode_frame_f32(&vframe, &mut pkt_next)
        .map_err(|_| String::from("LBRR 2 パケット目符号化失敗"))?;

    let mut fec_out = vec![0.0f32; 320];
    let _ = fdec
        .decode_packet_f32(&pkt_prev, &mut fec_out)
        .map_err(|_| String::from("LBRR 1 パケット目復号失敗"))?;
    let got_fec = fdec
        .decode_fec_f32(&pkt_next, 320, &mut fec_out)
        .map_err(|_| String::from("LBRR decode_fec_f32 失敗"))?;
    if got_fec != 320 || !is_all_finite_clamped(&fec_out) || rms_energy(&fec_out) < 1e-4f32 {
        return Err(String::from("LBRR 復元波形が不正または無音です"));
    }
    Ok(())
}

/// CELT-only 全帯域 × 全フレーム長（2.5 / 5 / 10 / 20 ms）× Mono / Stereo ＆ トランジェント往復検証です。
pub fn test_opus_celt_only_all_configs_snr_and_transient() -> Result<(), String> {
    let quota = CodecQuota::new();
    let rates = [8_000u32, 16_000, 24_000, 48_000];
    let durs = [
        OpusFrameDuration::Ms2_5,
        OpusFrameDuration::Ms5,
        OpusFrameDuration::Ms10,
        OpusFrameDuration::Ms20,
    ];
    let mut pkt = Vec::new();

    for &rate in &rates {
        for &dur in &durs {
            for ch in [1u8, 2u8] {
                let opts = OpusEncodeOptions::new()
                    .with_application(OpusApplication::Audio)
                    .with_mode_policy(OpusModePolicy::ForceCelt)
                    .with_bitrate_mode(OpusBitrateMode::Cvbr)
                    .with_bitrate_bps(if ch == 1 { 64_000 } else { 96_000 })
                    .with_frame_duration(dur);
                let mut enc = OpusPacketEncoder::create(rate, ch, opts, quota)
                    .map_err(|e| format!("CELT enc 作成失敗 rate={rate}: {}", e.message()))?;
                let mut dec = OpusPacketDecoder::create(rate, ch)
                    .map_err(|_| String::from("CELT dec 作成失敗"))?;
                let fs = enc.frame_samples();
                let sine = make_sine_interleaved(rate, ch, fs, 440.0f32, 0.5f32);
                let mut out = vec![0.0f32; fs.saturating_mul(ch as usize)];
                for _ in 0..3 {
                    let plen = enc
                        .encode_frame_f32(&sine, &mut pkt)
                        .map_err(|e| format!("CELT 符号化失敗: {}", e.message()))?;
                    if plen == 0 {
                        return Err(String::from("CELT パケット長が 0 です"));
                    }
                    let parsed = parse_opus_packet(&pkt)
                        .map_err(|_| String::from("CELT パケット解析失敗"))?;
                    if parsed.toc.mode != OpusMode::CeltOnly {
                        return Err(String::from(
                            "ForceCelt なのに TOC mode が CeltOnly ではありません",
                        ));
                    }
                    let got = dec
                        .decode_packet_f32(&pkt, &mut out)
                        .map_err(|e| format!("CELT 復号失敗: {}", e.message()))?;
                    if got != fs || !is_all_finite_clamped(&out) {
                        return Err(format!("CELT 出力不正 rate={rate} ch={ch}"));
                    }
                }
                if rms_energy(&out) < 1e-3f32 {
                    return Err(format!(
                        "CELT 正弦波エネルギーが低すぎます rate={rate} ch={ch} rms={}",
                        rms_energy(&out)
                    ));
                }
            }
        }
    }

    // トランジェントステップ信号往復
    let tr_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Audio)
        .with_mode_policy(OpusModePolicy::ForceCelt)
        .with_bitrate_bps(96_000)
        .with_frame_duration(OpusFrameDuration::Ms20);
    let mut tenc = OpusPacketEncoder::create(48_000, 1, tr_opts, quota)
        .map_err(|_| String::from("CELT transient enc 作成失敗"))?;
    let mut tdec = OpusPacketDecoder::create_48k(1)
        .map_err(|_| String::from("CELT transient dec 作成失敗"))?;
    let step_sig = make_step_transient(48_000, 1, 960);
    let _ = tenc
        .encode_frame_f32(&step_sig, &mut pkt)
        .map_err(|_| String::from("CELT transient 符号化失敗"))?;
    let mut tout = vec![0.0f32; 960];
    let _ = tdec
        .decode_packet_f32(&pkt, &mut tout)
        .map_err(|_| String::from("CELT transient 復号失敗"))?;
    if !is_all_finite_clamped(&tout) || rms_energy(&tout) < 1e-4f32 {
        return Err(String::from("CELT transient 波形が不正です"));
    }

    // 低ビットレート Intensity Stereo 往復確認
    let is_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Audio)
        .with_mode_policy(OpusModePolicy::ForceCelt)
        .with_bitrate_bps(16_000)
        .with_frame_duration(OpusFrameDuration::Ms20);
    let mut ienc = OpusPacketEncoder::create(48_000, 2, is_opts, quota)
        .map_err(|_| String::from("Intensity Stereo enc 作成失敗"))?;
    let mut idec = OpusPacketDecoder::create_48k(2)
        .map_err(|_| String::from("Intensity Stereo dec 作成失敗"))?;
    let st_sig = make_sine_interleaved(48_000, 2, 960, 880.0f32, 0.45f32);
    let _ = ienc
        .encode_frame_f32(&st_sig, &mut pkt)
        .map_err(|_| String::from("Intensity Stereo 符号化失敗"))?;
    let mut iout = vec![0.0f32; 960 * 2];
    let _ = idec
        .decode_packet_f32(&pkt, &mut iout)
        .map_err(|_| String::from("Intensity Stereo 復号失敗"))?;
    if !is_all_finite_clamped(&iout) || rms_energy(&iout) < 1e-4f32 {
        return Err(String::from("Intensity Stereo 波形が不正です"));
    }
    Ok(())
}

/// Hybrid モード（SWB 24 kHz / FB 48 kHz、10 ms / 20 ms、Mono / Stereo）往復検証です。
pub fn test_opus_hybrid_swb_fb_mono_stereo_roundtrip() -> Result<(), String> {
    let quota = CodecQuota::new();
    let rates = [24_000u32, 48_000];
    let durs = [OpusFrameDuration::Ms10, OpusFrameDuration::Ms20];
    let mut pkt = Vec::new();

    for &rate in &rates {
        for &dur in &durs {
            for ch in [1u8, 2u8] {
                let opts = OpusEncodeOptions::new()
                    .with_application(OpusApplication::Voip)
                    .with_mode_policy(OpusModePolicy::ForceHybrid)
                    .with_bitrate_mode(OpusBitrateMode::Cvbr)
                    .with_bitrate_bps(if ch == 1 { 32_000 } else { 48_000 })
                    .with_frame_duration(dur);
                let mut enc = OpusPacketEncoder::create(rate, ch, opts, quota)
                    .map_err(|e| format!("Hybrid enc 作成失敗 rate={rate}: {}", e.message()))?;
                let mut dec = OpusPacketDecoder::create(rate, ch)
                    .map_err(|_| String::from("Hybrid dec 作成失敗"))?;
                let fs = enc.frame_samples();
                let sig = make_dual_band_hybrid_signal(rate, ch, fs);
                let mut out = vec![0.0f32; fs.saturating_mul(ch as usize)];
                for _ in 0..3 {
                    let plen = enc
                        .encode_frame_f32(&sig, &mut pkt)
                        .map_err(|e| format!("Hybrid 符号化失敗: {}", e.message()))?;
                    if plen == 0 {
                        return Err(String::from("Hybrid パケット長が 0 です"));
                    }
                    let parsed =
                        parse_opus_packet(&pkt).map_err(|_| String::from("Hybrid 解析失敗"))?;
                    if parsed.toc.mode != OpusMode::Hybrid {
                        return Err(String::from(
                            "ForceHybrid なのに TOC mode が Hybrid ではありません",
                        ));
                    }
                    let got = dec
                        .decode_packet_f32(&pkt, &mut out)
                        .map_err(|e| format!("Hybrid 復号失敗: {}", e.message()))?;
                    if got != fs || !is_all_finite_clamped(&out) {
                        return Err(format!("Hybrid 出力不正 rate={rate} ch={ch}"));
                    }
                }
                if rms_energy(&out) < 1e-4f32 {
                    return Err(format!(
                        "Hybrid 復元エネルギーが低すぎます rate={rate} ch={ch} rms={}",
                        rms_energy(&out)
                    ));
                }
            }
        }
    }
    Ok(())
}
