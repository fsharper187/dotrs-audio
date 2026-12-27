use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::{Console, Math, MathF};
use dotrs_audio::codec::{
    AIFC_VERSION_1, AiffContainerMode, AiffDecoder, AiffEncodeOptions, AiffEncoder,
    AiffSampleEncoding, AudioDecoder, AudioEncoder, CodecError, CodecErrorKind, CodecQuota,
    CodecReadSeek, CodecSeek, CodecWrite, CodecWriteSeek, ContainerFormat, SliceReader,
    decode_audio_file_to_f32, decode_bytes_to_f32, decode_bytes_to_f64, decode_bytes_to_i16,
    decode_bytes_to_i32, decode_ieee80_f64, decode_ieee80_sample_rate, encode_aiff_bytes_f32,
    encode_aiff_bytes_f64, encode_aiff_bytes_i16, encode_aiff_bytes_i32, encode_ieee80_f64,
    encode_ieee80_u32, open_decoder_from_bytes, probe_container, pump_decoder_to_stream,
    write_aiff_file_with_options,
};
use dotrs_audio::{AudioOutputOptions, AudioOutputStream, AudioQuota, OutputTarget};

struct VirtualAiffSink {
    pos: u64,
    logical_len: u64,
}

impl VirtualAiffSink {
    const fn new() -> Self {
        Self {
            pos: 0,
            logical_len: 0,
        }
    }
}

impl CodecWrite for VirtualAiffSink {
    fn write_all_bytes(&mut self, data: &[u8]) -> Result<(), CodecError> {
        self.pos = self
            .pos
            .checked_add(data.len() as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if self.pos > self.logical_len {
            self.logical_len = self.pos;
        }
        Ok(())
    }

    fn write_zero_bytes(&mut self, count: u64) -> Result<(), CodecError> {
        self.pos = self
            .pos
            .checked_add(count)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if self.pos > self.logical_len {
            self.logical_len = self.pos;
        }
        Ok(())
    }

    fn flush_bytes(&mut self) -> Result<(), CodecError> {
        Ok(())
    }
}

impl CodecSeek for VirtualAiffSink {
    fn position(&mut self) -> Result<u64, CodecError> {
        Ok(self.pos)
    }

    fn seek_abs(&mut self, pos: u64) -> Result<u64, CodecError> {
        self.pos = pos;
        if pos > self.logical_len {
            self.logical_len = pos;
        }
        Ok(pos)
    }

    fn stream_len(&mut self) -> Result<Option<u64>, CodecError> {
        Ok(Some(self.logical_len))
    }
}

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

fn push_iff_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    if (payload.len() & 1) == 1 {
        out.push(0);
    }
}

fn finalize_form_size(buf: &mut [u8]) {
    let sz = buf.len().saturating_sub(8) as u32;
    if let Some(dst) = buf.get_mut(4..8) {
        dst.copy_from_slice(&sz.to_be_bytes());
    }
}

pub fn test_ieee80_golden_vectors_rounding_and_rejections() -> Result<(), String> {
    let quota = CodecQuota::new();
    let vectors: [(u32, [u8; 10]); 10] = [
        (8_000, [0x40, 0x0B, 0xFA, 0x00, 0, 0, 0, 0, 0, 0]),
        (11_025, [0x40, 0x0C, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]),
        (16_000, [0x40, 0x0C, 0xFA, 0x00, 0, 0, 0, 0, 0, 0]),
        (22_050, [0x40, 0x0D, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]),
        (44_100, [0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]),
        (48_000, [0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]),
        (88_200, [0x40, 0x0F, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]),
        (96_000, [0x40, 0x0F, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]),
        (192_000, [0x40, 0x10, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]),
        (384_000, [0x40, 0x11, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]),
    ];

    for (rate, golden) in vectors {
        let enc_u = encode_ieee80_u32(rate);
        if enc_u != golden {
            return Err(format!("IEEE80 u32 黄金ベクタ不一致: {rate} Hz"));
        }
        let enc_f = encode_ieee80_f64(rate as f64);
        if enc_f != golden {
            return Err(format!("IEEE80 f64 黄金ベクタ不一致: {rate} Hz"));
        }
        let dec_r = decode_ieee80_sample_rate(&golden, &quota)
            .map_err(|_| format!("IEEE80 サンプルレート復号失敗: {rate} Hz"))?;
        if dec_r != rate {
            return Err(format!("IEEE80 往復値不一致: got={dec_r}, exp={rate}"));
        }
        let dec_f = decode_ieee80_f64(&golden);
        if dec_f.to_bits() != (rate as f64).to_bits() {
            return Err(format!("IEEE80 f64 往復ビット不一致: {rate} Hz"));
        }
    }

    // 端数丸めと f64 往復（正規化・サブノーマル・負ゼロ・±Inf）
    let frac_up = encode_ieee80_f64(44_100.6);
    if decode_ieee80_sample_rate(&frac_up, &quota) != Ok(44_101) {
        return Err(String::from("IEEE80 端数 44100.6 の丸め結果が不正です"));
    }
    let frac_even = encode_ieee80_f64(44_100.5);
    if decode_ieee80_sample_rate(&frac_even, &quota) != Ok(44_100) {
        return Err(String::from(
            "IEEE80 端数 44100.5 の最近接偶数丸めが不正です",
        ));
    }
    let subnormal = f64::from_bits(1);
    let sub_enc = encode_ieee80_f64(subnormal);
    if decode_ieee80_f64(&sub_enc).to_bits() != subnormal.to_bits() {
        return Err(String::from("IEEE80 f64 サブノーマル往復に失敗しました"));
    }
    if decode_ieee80_f64(&encode_ieee80_f64(-0.0f64)).to_bits() != (-0.0f64).to_bits() {
        return Err(String::from("IEEE80 -0.0 符号保持に失敗しました"));
    }
    if !decode_ieee80_f64(&encode_ieee80_f64(f64::INFINITY)).is_infinite()
        || !decode_ieee80_f64(&encode_ieee80_f64(f64::NAN)).is_nan()
    {
        return Err(String::from("IEEE80 Inf/NaN 往復に失敗しました"));
    }

    // 異常入力拒否（0, 負値, +Inf, -Inf, NaN, 非正規化極小値, u32 超過, クォータ超過）
    let bad_values = [
        encode_ieee80_u32(0),
        encode_ieee80_f64(-44_100.0),
        encode_ieee80_f64(f64::INFINITY),
        encode_ieee80_f64(f64::NEG_INFINITY),
        encode_ieee80_f64(f64::NAN),
        [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01],
        encode_ieee80_f64(5_000_000_000.0),
    ];
    for (idx, bytes) in bad_values.iter().enumerate() {
        if decode_ieee80_sample_rate(bytes, &quota)
            .err()
            .map(|e| e.kind())
            != Some(CodecErrorKind::InvalidSampleRate)
        {
            return Err(format!(
                "IEEE80 異常値 #{idx} が InvalidSampleRate で拒否されません"
            ));
        }
    }
    let over_quota = encode_ieee80_u32(500_000);
    if decode_ieee80_sample_rate(&over_quota, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "IEEE80 クォータ超過サンプルレートが QuotaExceeded で拒否されません",
        ));
    }
    Ok(())
}

pub fn test_aiff_and_aifc_all_encodings_roundtrip_and_seek() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. 標準 AIFF 8-bit は WAV u8 (無音 128) ではなく signed i8 (無音 0) であること
    let src_i8 = [-128i32 << 24, 0i32, 127i32 << 24, -1i32 << 24];
    let opts_i8 = AiffEncodeOptions::new(44_100, 1, AiffSampleEncoding::LpcmI8);
    let bytes_i8 = encode_aiff_bytes_i32(&src_i8, &opts_i8)
        .map_err(|_| String::from("AIFF LpcmI8 エンコード失敗"))?;
    if probe_container(&bytes_i8) != ContainerFormat::Aiff {
        return Err(String::from("AIFF LpcmI8 が標準 AIFF になりません"));
    }
    if let Some(ssnd_pos) = bytes_i8.windows(4).position(|w| w == b"SSND") {
        let data_pos = ssnd_pos.saturating_add(16);
        let raw_i8_bytes = bytes_i8.get(data_pos..data_pos.saturating_add(4));
        if raw_i8_bytes != Some(&[0x80, 0x00, 0x7F, 0xFF]) {
            return Err(String::from("AIFF 8-bit PCM の符号付き i8 表現が不正です"));
        }
    } else {
        return Err(String::from("AIFF LpcmI8 に SSND チャンクがありません"));
    }
    let (_, dec_i8) =
        decode_bytes_to_i32(&bytes_i8, &quota).map_err(|_| String::from("AIFF i8 復号失敗"))?;
    if dec_i8 != src_i8 {
        return Err(String::from("AIFF i8 0-bit 完全往復に失敗しました"));
    }

    // 2. 標準 AIFF 16 / 24 / 32-bit BE LPCM 0-bit 完全往復
    let src_i16 = [i16::MIN, -12_345, -1, 0, 1, 12_345, i16::MAX, -42];
    let bytes_i16 = encode_aiff_bytes_i16(
        &src_i16,
        &AiffEncodeOptions::new(48_000, 2, AiffSampleEncoding::LpcmI16Be),
    )
    .map_err(|_| String::from("AIFF i16 失敗"))?;
    let (_, dec_i16) =
        decode_bytes_to_i16(&bytes_i16, &quota).map_err(|_| String::from("AIFF i16 復号失敗"))?;
    if dec_i16 != src_i16 {
        return Err(String::from("AIFF i16 0-bit 往復失敗"));
    }

    let src_i24 = [
        -8_388_608i32 << 8,
        -1_234_567i32 << 8,
        0i32,
        1_234_567i32 << 8,
        8_388_607i32 << 8,
        -1i32 << 8,
    ];
    let bytes_i24 = encode_aiff_bytes_i32(
        &src_i24,
        &AiffEncodeOptions::new(96_000, 2, AiffSampleEncoding::LpcmI24Be),
    )
    .map_err(|_| String::from("AIFF i24 失敗"))?;
    let (_, dec_i24) =
        decode_bytes_to_i32(&bytes_i24, &quota).map_err(|_| String::from("AIFF i24 復号失敗"))?;
    if dec_i24 != src_i24 {
        return Err(String::from("AIFF i24 0-bit 往復失敗"));
    }

    let src_i32 = [i32::MIN, -123_456_789, 0, 1, 123_456_789, i32::MAX];
    let bytes_i32 = encode_aiff_bytes_i32(
        &src_i32,
        &AiffEncodeOptions::new(48_000, 2, AiffSampleEncoding::LpcmI32Be),
    )
    .map_err(|_| String::from("AIFF i32 失敗"))?;
    let (_, dec_i32) =
        decode_bytes_to_i32(&bytes_i32, &quota).map_err(|_| String::from("AIFF i32 復号失敗"))?;
    if dec_i32 != src_i32 {
        return Err(String::from("AIFF i32 0-bit 往復失敗"));
    }

    // 3. AIFF-C: NONE / twos / sowt (LE) / raw  (u8 無音 0x80) / fl32 / FL32 / fl64 / FL64
    let aifc_none = encode_aiff_bytes_i16(
        &src_i16,
        &AiffEncodeOptions::new(48_000, 2, AiffSampleEncoding::LpcmI16Be)
            .with_container_mode(AiffContainerMode::Aifc)
            .with_compression_type(*b"NONE"),
    )
    .map_err(|_| String::from("AIFC NONE 失敗"))?;
    let aifc_twos = encode_aiff_bytes_i16(
        &src_i16,
        &AiffEncodeOptions::new(48_000, 2, AiffSampleEncoding::LpcmI16Be)
            .with_compression_type(*b"twos"),
    )
    .map_err(|_| String::from("AIFC twos 失敗"))?;
    for bytes in [&aifc_none, &aifc_twos] {
        let (info, dec) =
            decode_bytes_to_i16(bytes, &quota).map_err(|_| String::from("AIFC BE 復号失敗"))?;
        if info.container != ContainerFormat::Aifc || dec != src_i16 {
            return Err(String::from("AIFC NONE/twos 往復が一致しません"));
        }
    }

    // sowt LE (16 / 24 / 32-bit)
    for (enc, src) in [
        (
            AiffSampleEncoding::LpcmI16Le,
            vec![-32_000i32 << 16, 0, 12_345i32 << 16, 32_767i32 << 16],
        ),
        (
            AiffSampleEncoding::LpcmI24Le,
            vec![-123_456i32 << 8, 0, 654_321i32 << 8, -1i32 << 8],
        ),
        (
            AiffSampleEncoding::LpcmI32Le,
            vec![i32::MIN, 0, 987_654_321, i32::MAX],
        ),
    ] {
        let bytes = encode_aiff_bytes_i32(&src, &AiffEncodeOptions::new(48_000, 2, enc))
            .map_err(|_| format!("AIFC sowt {enc:?} 失敗"))?;
        let (_, dec) = decode_bytes_to_i32(&bytes, &quota)
            .map_err(|_| format!("AIFC sowt {enc:?} 復号失敗"))?;
        if dec != src {
            return Err(format!("AIFC sowt {enc:?} 0-bit 往復失敗"));
        }
    }

    // raw  (unsigned 8-bit: 無音 = 0x80)
    let raw_src = [-128i32 << 24, 0i32, 127i32 << 24, 1i32 << 24];
    let raw_bytes = encode_aiff_bytes_i32(
        &raw_src,
        &AiffEncodeOptions::new(22_050, 1, AiffSampleEncoding::LpcmU8),
    )
    .map_err(|_| String::from("AIFC raw 失敗"))?;
    if let Some(ssnd_pos) = raw_bytes.windows(4).position(|w| w == b"SSND") {
        let dpos = ssnd_pos.saturating_add(16);
        if raw_bytes.get(dpos..dpos.saturating_add(4)) != Some(&[0x00, 0x80, 0xFF, 0x81]) {
            return Err(String::from("AIFC raw  符号なし 8-bit 表現が不正です"));
        }
    }
    let (_, raw_dec) =
        decode_bytes_to_i32(&raw_bytes, &quota).map_err(|_| String::from("AIFC raw 復号失敗"))?;
    if raw_dec != raw_src {
        return Err(String::from("AIFC raw  往復失敗"));
    }

    // fl32 / FL32, fl64 / FL64（サニタイズ＋0 ULP ビット一致）
    let f32_src = [f32::NAN, f32::INFINITY, -0.0f32, 2.5f32, -0.5f32, 0.125f32];
    let f32_exp = [0.0f32, 0.0f32, 0.0f32, 1.0f32, -0.5f32, 0.125f32];
    for fcc in [*b"fl32", *b"FL32"] {
        let bytes = encode_aiff_bytes_f32(
            &f32_src,
            &AiffEncodeOptions::new(48_000, 2, AiffSampleEncoding::IeeeFloat32Be)
                .with_compression_type(fcc),
        )
        .map_err(|_| String::from("AIFC fl32 失敗"))?;
        let (_, dec) =
            decode_bytes_to_f32(&bytes, &quota).map_err(|_| String::from("AIFC fl32 復号失敗"))?;
        for (g, e) in dec.iter().zip(f32_exp.iter()) {
            if g.to_bits() != e.to_bits() {
                return Err(String::from("AIFC fl32/FL32 0 ULP 往復失敗"));
            }
        }
    }

    let f64_src = [f64::NAN, -0.0f64, -3.0f64, 0.123_456_789_012_345f64];
    let f64_exp = [0.0f64, 0.0f64, -1.0f64, 0.123_456_789_012_345f64];
    for fcc in [*b"fl64", *b"FL64"] {
        let bytes = encode_aiff_bytes_f64(
            &f64_src,
            &AiffEncodeOptions::new(96_000, 2, AiffSampleEncoding::IeeeFloat64Be)
                .with_compression_type(fcc),
        )
        .map_err(|_| String::from("AIFC fl64 失敗"))?;
        let (_, dec) =
            decode_bytes_to_f64(&bytes, &quota).map_err(|_| String::from("AIFC fl64 復号失敗"))?;
        for (g, e) in dec.iter().zip(f64_exp.iter()) {
            if g.to_bits() != e.to_bits() {
                return Err(String::from("AIFC fl64/FL64 0 ULP 往復失敗"));
            }
        }
    }

    // ulaw/ULAW, alaw/ALAW
    let wave = make_sine_wave(512, 2, 16_000);
    for (enc, fcc) in [
        (AiffSampleEncoding::G711MuLaw, *b"ulaw"),
        (AiffSampleEncoding::G711MuLaw, *b"ULAW"),
        (AiffSampleEncoding::G711ALaw, *b"alaw"),
        (AiffSampleEncoding::G711ALaw, *b"ALAW"),
    ] {
        let bytes = encode_aiff_bytes_f32(
            &wave,
            &AiffEncodeOptions::new(16_000, 2, enc).with_compression_type(fcc),
        )
        .map_err(|_| String::from("AIFC G.711 失敗"))?;
        let (_, dec) =
            decode_bytes_to_f32(&bytes, &quota).map_err(|_| String::from("AIFC G.711 復号失敗"))?;
        if compute_snr_db(&wave, &dec) < 30.0 {
            return Err(String::from("AIFC G.711 SNR が基準未満です"));
        }
    }

    // ima4（1ch / 2ch・端数 1,234 フレーム・パケット数互換解釈・フレーム精度シーク）
    let frames = 1_234usize;
    for ch in [1u16, 2u16] {
        let sig = make_sine_wave(frames, ch, 22_050);
        let bytes = encode_aiff_bytes_f32(
            &sig,
            &AiffEncodeOptions::new(22_050, ch, AiffSampleEncoding::Ima4Adpcm),
        )
        .map_err(|_| String::from("AIFC ima4 失敗"))?;
        let (info, full) =
            decode_bytes_to_f32(&bytes, &quota).map_err(|_| String::from("AIFC ima4 復号失敗"))?;
        if info.total_frames != Some(frames as u64) {
            return Err(String::from("AIFC ima4 実フレーム数が一致しません"));
        }
        let snr = compute_snr_db(&sig, &full);
        if snr < 24.0 {
            return Err(format!("AIFC ima4 ({ch}ch) SNR 基準未満: {snr:.2} dB"));
        }

        // パケット数記録モードの互換復号
        let pkt_bytes = encode_aiff_bytes_f32(
            &sig,
            &AiffEncodeOptions::new(22_050, ch, AiffSampleEncoding::Ima4Adpcm)
                .with_ima4_comm_packet_count(true),
        )
        .map_err(|_| String::from("AIFC ima4 パケット数モード失敗"))?;
        let (pkt_info, _) = decode_bytes_to_f32(&pkt_bytes, &quota)
            .map_err(|_| String::from("AIFC ima4 パケット数モード復号失敗"))?;
        let expected_pkt_frames = (frames.div_ceil(64).saturating_mul(64)) as u64;
        if pkt_info.total_frames != Some(expected_pkt_frames) {
            return Err(String::from(
                "AIFC ima4 パケット数互換解釈の総フレーム数が一致しません",
            ));
        }

        // フレーム精度シーク（先頭・パケット境界跨ぎ・末尾・reset）
        let mut dec = open_decoder_from_bytes(&bytes, &quota)
            .map_err(|_| String::from("AIFC ima4 シーク用オープン失敗"))?;
        let mut frame_buf = vec![0.0f32; ch as usize];
        for target in [777u64, 63u64, 64u64, 15u64, 1_233u64, 0u64] {
            let moved = dec
                .seek_to_frame(target)
                .map_err(|_| String::from("AIFC ima4 seek 失敗"))?;
            if moved != target {
                return Err(String::from("AIFC ima4 seek 位置不一致"));
            }
            let got = dec
                .decode_frames_f32(&mut frame_buf)
                .map_err(|_| String::from("AIFC ima4 seek 後復号失敗"))?;
            if got != 1 {
                return Err(String::from("AIFC ima4 seek 後 1 フレーム復号失敗"));
            }
            let base = (target as usize).saturating_mul(ch as usize);
            for c in 0..(ch as usize) {
                let exp = full.get(base.saturating_add(c)).copied().unwrap_or(0.0);
                let act = frame_buf.get(c).copied().unwrap_or(0.0);
                if exp.to_bits() != act.to_bits() {
                    return Err(format!("AIFC ima4 seek frame={target} ch={c} 不一致"));
                }
            }
        }
        dec.reset().map_err(|_| String::from("AIFC reset 失敗"))?;
        if dec.position_frames() != 0 {
            return Err(String::from("AIFC reset 後の位置が 0 ではありません"));
        }
    }
    Ok(())
}

pub fn test_aiff_chunk_ordering_padding_file_io_and_malicious() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. SSND が COMM より前にあり、奇数長 ANNO と SSND.offset = 4 を持つ AIFC を手動構築
    let mut custom = Vec::new();
    custom.extend_from_slice(b"FORM");
    custom.extend_from_slice(&0u32.to_be_bytes());
    custom.extend_from_slice(b"AIFC");
    push_iff_chunk(&mut custom, b"FVER", &AIFC_VERSION_1.to_be_bytes());
    push_iff_chunk(&mut custom, b"ANNO", b"abc"); // 奇数長 3B + 1B パッド

    let samples: [i16; 4] = [0, 10_000, -10_000, 20_000];
    let mut ssnd = Vec::new();
    ssnd.extend_from_slice(&4u32.to_be_bytes()); // offset = 4
    ssnd.extend_from_slice(&0u32.to_be_bytes()); // blockSize = 0
    ssnd.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]); // スキップされる先頭 4B
    for &s in &samples {
        ssnd.extend_from_slice(&s.to_be_bytes());
    }
    push_iff_chunk(&mut custom, b"SSND", &ssnd);

    let mut comm = Vec::new();
    comm.extend_from_slice(&1i16.to_be_bytes());
    comm.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    comm.extend_from_slice(&16i16.to_be_bytes());
    comm.extend_from_slice(&encode_ieee80_u32(44_100));
    comm.extend_from_slice(b"twos");
    comm.push(4);
    comm.extend_from_slice(b"twos");
    comm.push(0);
    push_iff_chunk(&mut custom, b"COMM", &comm);
    finalize_form_size(&mut custom);

    let reader: Box<dyn CodecReadSeek + '_> = Box::new(SliceReader::new(&custom));
    let mut dec = AiffDecoder::open(reader, &quota)
        .map_err(|_| String::from("SSND 先行配置 AIFC デコード開始失敗"))?;
    if dec.fver_version() != Some(AIFC_VERSION_1) || dec.ssnd_offset() != 4 {
        return Err(String::from("FVER / SSND.offset メタ情報が一致しません"));
    }
    let mut got_i16 = [0i16; 4];
    let n = dec
        .decode_frames_i16(&mut got_i16)
        .map_err(|_| String::from("SSND 先行配置 AIFC 復号失敗"))?;
    if n != 4 || got_i16 != samples {
        return Err(String::from("SSND 先行配置 AIFC 復号波形が一致しません"));
    }

    // 2. numSampleFrames == 0 の空ストリーム（SSND 省略許容）
    let mut empty_aiff = Vec::new();
    empty_aiff.extend_from_slice(b"FORM");
    empty_aiff.extend_from_slice(&0u32.to_be_bytes());
    empty_aiff.extend_from_slice(b"AIFF");
    let mut empty_comm = Vec::new();
    empty_comm.extend_from_slice(&2i16.to_be_bytes());
    empty_comm.extend_from_slice(&0u32.to_be_bytes());
    empty_comm.extend_from_slice(&16i16.to_be_bytes());
    empty_comm.extend_from_slice(&encode_ieee80_u32(48_000));
    push_iff_chunk(&mut empty_aiff, b"COMM", &empty_comm);
    finalize_form_size(&mut empty_aiff);
    let (empty_info, empty_pcm) = decode_bytes_to_f32(&empty_aiff, &quota)
        .map_err(|_| String::from("SSND 省略空 AIFF の復号に失敗しました"))?;
    if empty_info.total_frames != Some(0) || !empty_pcm.is_empty() {
        return Err(String::from("空 AIFF の復号結果が不正です"));
    }

    // 3. 異常系（切り詰め・numChannels=0・不正 FourCC・チャンク洪水・4GiB 超）
    let mut bad_ch = empty_comm.clone();
    if let Some(dst) = bad_ch.get_mut(0..2) {
        dst.copy_from_slice(&0i16.to_be_bytes());
    }
    let mut bad_ch_file = Vec::new();
    bad_ch_file.extend_from_slice(b"FORM");
    bad_ch_file.extend_from_slice(&0u32.to_be_bytes());
    bad_ch_file.extend_from_slice(b"AIFF");
    push_iff_chunk(&mut bad_ch_file, b"COMM", &bad_ch);
    finalize_form_size(&mut bad_ch_file);
    if open_decoder_from_bytes(&bad_ch_file, &quota).is_ok() {
        return Err(String::from("numChannels = 0 の AIFF が拒否されません"));
    }

    let mut bad_fcc = Vec::new();
    bad_fcc.extend_from_slice(b"FORM");
    bad_fcc.extend_from_slice(&0u32.to_be_bytes());
    bad_fcc.extend_from_slice(b"AIFC");
    let mut bad_fcc_comm = empty_comm.clone();
    bad_fcc_comm.extend_from_slice(b"NOPE");
    bad_fcc_comm.push(0);
    push_iff_chunk(&mut bad_fcc, b"COMM", &bad_fcc_comm);
    finalize_form_size(&mut bad_fcc);
    if open_decoder_from_bytes(&bad_fcc, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::UnsupportedEncoding)
    {
        return Err(String::from(
            "未知 FourCC が UnsupportedEncoding で拒否されません",
        ));
    }

    let trunc = custom.get(..10).unwrap_or(&[]);
    if open_decoder_from_bytes(trunc, &quota).is_ok() {
        return Err(String::from("切り詰め AIFF が拒否されません"));
    }

    let small_q = CodecQuota::new().with_max_chunks(4);
    let mut flood = Vec::new();
    flood.extend_from_slice(b"FORM");
    flood.extend_from_slice(&0u32.to_be_bytes());
    flood.extend_from_slice(b"AIFF");
    for _ in 0..8 {
        push_iff_chunk(&mut flood, b"ANNO", b"x");
    }
    push_iff_chunk(&mut flood, b"COMM", &empty_comm);
    finalize_form_size(&mut flood);
    if open_decoder_from_bytes(&flood, &small_q)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from("AIFF チャンク洪水が拒否されません"));
    }

    // 仮想 4 GiB 超の ContainerSizeOverflow 拒否
    let huge_quota = CodecQuota::new().with_max_frames(2_000_000_000);
    let huge_opts =
        AiffEncodeOptions::new(48_000, 2, AiffSampleEncoding::LpcmI16Be).with_quota(huge_quota);
    let mut sink = VirtualAiffSink::new();
    let huge_err = {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut sink);
        let mut enc =
            AiffEncoder::create(boxed, &huge_opts).map_err(|_| String::from("仮想 AIFF 失敗"))?;
        let _ = enc
            .encode_silence_frames(1_250_000_000)
            .map_err(|_| String::from("仮想 AIFF 無音書込失敗"))?;
        enc.finalize().err().map(|e| e.kind())
    };
    if huge_err != Some(CodecErrorKind::ContainerSizeOverflow) {
        return Err(String::from(
            "AIFF 4 GiB 超が ContainerSizeOverflow で拒否されません",
        ));
    }

    // 4. TempDirectory ファイル往復 ＋ AudioOutputStream 供給
    let temp = TempDirectory::create().map_err(|_| String::from("一時ディレクトリ作成失敗"))?;
    let aiff_path = temp.path().join("sample.aifc");
    let wave = make_sine_wave(256, 2, 44_100);
    let fopts = AiffEncodeOptions::new(44_100, 2, AiffSampleEncoding::IeeeFloat32Be);
    write_aiff_file_with_options(&aiff_path, &wave, &fopts)
        .map_err(|_| String::from("AIFF-C ファイル書込失敗"))?;
    let (finfo, fdec) = decode_audio_file_to_f32(&aiff_path, &AudioQuota::new())
        .map_err(|_| String::from("AIFF-C ファイル読込失敗"))?;
    if finfo.container != ContainerFormat::Aifc || fdec.len() != wave.len() {
        return Err(String::from("AIFF-C ファイル往復長が一致しません"));
    }
    let aiff_bytes = encode_aiff_bytes_f32(&wave, &fopts)
        .map_err(|_| String::from("パイプライン AIFF-C 生成失敗"))?;
    let mut sdec = open_decoder_from_bytes(&aiff_bytes, &quota)
        .map_err(|_| String::from("パイプライン AIFF-C オープン失敗"))?;
    let mut stream = AudioOutputStream::create(
        &AudioOutputOptions::new()
            .with_sample_rate(44_100)
            .with_channels(2)
            .with_target(OutputTarget::Memory),
    )
    .map_err(|_| String::from("出力ストリーム作成失敗"))?;
    let pumped = pump_decoder_to_stream(sdec.as_mut(), &mut stream, 256)
        .map_err(|_| String::from("AIFF-C ストリーム供給失敗"))?;
    stream.close();
    if pumped != 256 {
        return Err(String::from("AIFF-C 供給フレーム数が一致しません"));
    }
    Ok(())
}

pub fn test_aiff_three_env_deterministic_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let wave = make_sine_wave(512, 2, 22_050);
    let cases: [(AiffSampleEncoding, u64, u32, u64); 5] = [
        (
            AiffSampleEncoding::LpcmI24Be,
            0x65D8_ED7E_20AC_C35C,
            0x9FAE_C0A0,
            0x4AE7_A515_F379_5041,
        ),
        (
            AiffSampleEncoding::IeeeFloat32Be,
            0x365A_EC3E_4827_87CC,
            0xD898_3C0C,
            0x622A_CCAC_4233_887B,
        ),
        (
            AiffSampleEncoding::G711ALaw,
            0x6A68_3BE6_85A0_B575,
            0xE862_9E96,
            0x2F1B_2D1A_4076_43F7,
        ),
        (
            AiffSampleEncoding::G711MuLaw,
            0x1E89_D3EC_C8AA_71F0,
            0x9AD2_79D0,
            0xAC52_6F06_E8CF_5219,
        ),
        (
            AiffSampleEncoding::Ima4Adpcm,
            0x79FE_C642_FD18_FDC0,
            0x5721_E0F0,
            0xB5BD_57D2_BF8C_984C,
        ),
    ];
    for (enc, exp_xxh_b, exp_crc, exp_xxh_f) in cases {
        let opts = AiffEncodeOptions::new(22_050, 2, enc);
        let bytes = encode_aiff_bytes_f32(&wave, &opts)
            .map_err(|_| format!("AIFF {enc:?} ダイジェスト用符号化失敗"))?;
        let (_, decoded) = decode_bytes_to_f32(&bytes, &quota)
            .map_err(|_| format!("AIFF {enc:?} ダイジェスト用復号失敗"))?;
        let crc = Crc32::hash_to_u32(&bytes);
        let xxh_b = XxHash64::hash_to_u64(&bytes);
        let xxh_f = hash_f32_bits_xxh64(&decoded);
        if xxh_b != exp_xxh_b || crc != exp_crc || xxh_f != exp_xxh_f {
            return Err(format!(
                "AIFF {enc:?} ダイジェスト不一致: got=(0x{xxh_b:016X}, 0x{crc:08X}, 0x{xxh_f:016X})"
            ));
        }
        Console::write_line(&format!(
            "  INFO: AIFF {enc:?} bytes_xxh64=0x{xxh_b:016X} crc32=0x{crc:08X} f32_xxh64=0x{xxh_f:016X}"
        ));
    }
    Ok(())
}
