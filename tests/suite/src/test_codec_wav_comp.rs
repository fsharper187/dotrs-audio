use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::{Console, Math, MathF};
use dotrs_audio::codec::{
    CodecQuota, WavEncodeOptions, WaveSampleEncoding, alaw_decode_i16, alaw_encode_i16,
    decode_bytes_to_f32, decode_bytes_to_f64, encode_wav_bytes_f32, encode_wav_bytes_f64,
    mulaw_decode_i16, mulaw_encode_i16, open_decoder_from_bytes,
};

fn make_sine_wave(frames: usize, channels: u16, sample_rate: u32) -> Vec<f32> {
    let ch = channels as usize;
    let mut out = Vec::with_capacity(frames.saturating_mul(ch));
    let sr = sample_rate as f32;
    for i in 0..frames {
        let t = (i as f32) / sr;
        let l = 0.65f32 * MathF::sin(MathF::TAU * 440.0f32 * t);
        out.push(l);
        if ch > 1 {
            let r = 0.60f32 * MathF::sin(MathF::TAU * 660.0f32 * t);
            out.push(r);
            for _ in 2..ch {
                out.push(0.5f32 * l);
            }
        }
    }
    out
}

fn compute_snr_db(orig: &[f32], recon: &[f32]) -> f64 {
    let mut sig = 0.0f64;
    let mut noise = 0.0f64;
    for (&o, &r) in orig.iter().zip(recon.iter()) {
        let od = o as f64;
        let diff = od - (r as f64);
        sig += od * od;
        noise += diff * diff;
    }
    if noise <= 1e-18 {
        return 120.0;
    }
    10.0 * Math::log10(sig / noise)
}

fn hash_f32_bits_xxh64(samples: &[f32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_bits().to_le_bytes());
    }
    h.finalize()
}

pub fn test_g711_all_codes_and_wav_roundtrip() -> Result<(), String> {
    // 全 256 コード恒等往復検証
    for code in 0u8..=255u8 {
        let back_a = alaw_encode_i16(alaw_decode_i16(code));
        if back_a != code {
            return Err(format!(
                "G.711 A-law コード 0x{code:02X} の往復が不一致です"
            ));
        }
        let back_mu = mulaw_encode_i16(mulaw_decode_i16(code));
        let expected_mu = if code == 0x7F { 0xFF } else { code };
        if back_mu != expected_mu {
            return Err(format!(
                "G.711 mu-law コード 0x{code:02X} の往復が不一致です"
            ));
        }
    }

    let quota = CodecQuota::new();
    let wave = make_sine_wave(512, 2, 16_000);
    for enc in [WaveSampleEncoding::G711ALaw, WaveSampleEncoding::G711MuLaw] {
        let opts = WavEncodeOptions::new(16_000, 2, enc);
        let bytes = encode_wav_bytes_f32(&wave, &opts)
            .map_err(|_| String::from("G.711 WAV エンコード失敗"))?;
        let (info, decoded) = decode_bytes_to_f32(&bytes, &quota)
            .map_err(|_| String::from("G.711 WAV デコード失敗"))?;
        if info.total_frames != Some(512) || decoded.len() != wave.len() {
            return Err(String::from("G.711 WAV フレーム数が一致しません"));
        }
        let snr = compute_snr_db(&wave, &decoded);
        if snr < 30.0 {
            return Err(format!("G.711 SNR が基準未満です: {snr:.2} dB"));
        }
        let h_bytes = XxHash64::hash_to_u64(&bytes);
        let h_f32 = hash_f32_bits_xxh64(&decoded);
        let c_bytes = Crc32::hash_to_u32(&bytes);
        Console::write_line(&format!(
            "  INFO: {enc:?} SNR={snr:.2}dB bytes_xxh64=0x{h_bytes:016X} crc32=0x{c_bytes:08X} f32_xxh64=0x{h_f32:016X}"
        ));
    }
    Ok(())
}

pub fn test_adpcm_ima_and_ms_multiblock_roundtrip() -> Result<(), String> {
    let quota = CodecQuota::new();
    let frames = 1_234usize;

    for enc in [WaveSampleEncoding::ImaAdpcm, WaveSampleEncoding::MsAdpcm] {
        for ch in [1u16, 2u16] {
            let wave = make_sine_wave(frames, ch, 22_050);
            let opts = WavEncodeOptions::new(22_050, ch, enc);
            let bytes = encode_wav_bytes_f32(&wave, &opts)
                .map_err(|_| format!("{enc:?} ({ch}ch) エンコード失敗"))?;
            let (info, decoded) = decode_bytes_to_f32(&bytes, &quota)
                .map_err(|_| format!("{enc:?} ({ch}ch) デコード失敗"))?;
            if info.total_frames != Some(frames as u64)
                || decoded.len() != frames.saturating_mul(ch as usize)
            {
                return Err(format!(
                    "{enc:?} ({ch}ch) fact 端数トリム不一致: got={:?}, exp={frames}",
                    info.total_frames
                ));
            }
            let snr = compute_snr_db(&wave, &decoded);
            if snr < 25.0 {
                return Err(format!("{enc:?} ({ch}ch) SNR 基準未満: {snr:.2} dB"));
            }
            let h_bytes = XxHash64::hash_to_u64(&bytes);
            let h_f32 = hash_f32_bits_xxh64(&decoded);
            let c_bytes = Crc32::hash_to_u32(&bytes);
            Console::write_line(&format!(
                "  INFO: {enc:?} {ch}ch SNR={snr:.2}dB bytes_xxh64=0x{h_bytes:016X} crc32=0x{c_bytes:08X} f32_xxh64=0x{h_f32:016X}"
            ));
        }
    }
    Ok(())
}

pub fn test_sample_accurate_seek_all_encodings() -> Result<(), String> {
    let quota = CodecQuota::new();
    let frames = 1_234usize;
    let ch = 2usize;
    let wave = make_sine_wave(frames, ch as u16, 24_000);
    let encodings = [
        WaveSampleEncoding::LpcmI24Le,
        WaveSampleEncoding::IeeeFloat64Le,
        WaveSampleEncoding::G711ALaw,
        WaveSampleEncoding::G711MuLaw,
        WaveSampleEncoding::ImaAdpcm,
        WaveSampleEncoding::MsAdpcm,
    ];

    for enc in encodings {
        let opts = WavEncodeOptions::new(24_000, ch as u16, enc);
        let bytes = if enc == WaveSampleEncoding::IeeeFloat64Le {
            let wave64: Vec<f64> = wave.iter().map(|&x| x as f64).collect();
            encode_wav_bytes_f64(&wave64, &opts)
        } else {
            encode_wav_bytes_f32(&wave, &opts)
        }
        .map_err(|_| format!("{enc:?} シークテスト用エンコード失敗"))?;

        let (_, full_f64) =
            decode_bytes_to_f64(&bytes, &quota).map_err(|_| format!("{enc:?} 連続復号失敗"))?;
        let mut dec = open_decoder_from_bytes(&bytes, &quota)
            .map_err(|_| format!("{enc:?} デコーダオープン失敗"))?;

        let targets = [777u64, 15u64, 1_233u64, 0u64, 505u64];
        let mut frame_buf = vec![0.0f64; ch];
        for target in targets {
            let moved = dec
                .seek_to_frame(target)
                .map_err(|_| format!("{enc:?} seek({target}) 失敗"))?;
            if moved != target {
                return Err(format!("{enc:?} seek 位置不一致"));
            }
            let got = dec
                .decode_frames_f64(&mut frame_buf)
                .map_err(|_| format!("{enc:?} seek 後復号失敗"))?;
            if got != 1 {
                return Err(format!("{enc:?} seek 後 1 フレーム復号失敗"));
            }
            let base = (target as usize).saturating_mul(ch);
            for c in 0..ch {
                let exp = full_f64.get(base.saturating_add(c)).copied().unwrap_or(0.0);
                let act = frame_buf.get(c).copied().unwrap_or(0.0);
                if exp.to_bits() != act.to_bits() {
                    return Err(format!("{enc:?} frame={target} ch={c} シーク一致失敗"));
                }
            }
        }
        dec.reset().map_err(|_| format!("{enc:?} reset 失敗"))?;
        if dec.position_frames() != 0 {
            return Err(format!("{enc:?} reset 後の位置が 0 ではありません"));
        }
    }
    Ok(())
}
