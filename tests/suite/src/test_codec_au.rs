use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::{Console, Math, MathF};
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AU_HEADER_MIN_BYTES, AU_MAGIC, AU_UNKNOWN_SIZE, AuDecoder, AuEncodeOptions, AuEncoder,
    AuSampleEncoding, AudioDecoder, AudioEncoder, CodecError, CodecErrorKind, CodecQuota,
    CodecRead, CodecReadSeek, CodecSeek, CodecWrite, CodecWriteSeek, ContainerFormat, SliceReader,
    decode_audio_file_to_f32, decode_bytes_to_f32, decode_bytes_to_f64, decode_bytes_to_i16,
    decode_bytes_to_i32, encode_au_bytes_f32, encode_au_bytes_f64, encode_au_bytes_i16,
    encode_au_bytes_i32, open_decoder_from_bytes, probe_container, write_au_file_with_options,
};

struct UnknownLenReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> UnknownLenReader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
}

impl CodecRead for UnknownLenReader<'_> {
    fn read_up_to(&mut self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.is_empty() || self.pos >= self.data.len() {
            return Ok(0);
        }
        let avail = self.data.len().saturating_sub(self.pos);
        let n = avail.min(out.len());
        let end = self.pos.saturating_add(n);
        if let (Some(src), Some(dst)) = (self.data.get(self.pos..end), out.get_mut(..n)) {
            dst.copy_from_slice(src);
            self.pos = end;
            Ok(n)
        } else {
            Ok(0)
        }
    }
}

impl CodecSeek for UnknownLenReader<'_> {
    fn position(&mut self) -> Result<u64, CodecError> {
        Ok(self.pos as u64)
    }

    fn seek_abs(&mut self, pos: u64) -> Result<u64, CodecError> {
        let next = usize::try_from(pos)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::SeekOutOfRange))?;
        if next > self.data.len() {
            return Err(CodecError::from_kind(CodecErrorKind::SeekOutOfRange));
        }
        self.pos = next;
        Ok(pos)
    }

    fn stream_len(&mut self) -> Result<Option<u64>, CodecError> {
        Ok(None)
    }
}

struct VirtualAuSink {
    header: [u8; 32],
    pos: u64,
    logical_len: u64,
}

impl VirtualAuSink {
    const fn new() -> Self {
        Self {
            header: [0u8; 32],
            pos: 0,
            logical_len: 0,
        }
    }
}

impl CodecWrite for VirtualAuSink {
    fn write_all_bytes(&mut self, data: &[u8]) -> Result<(), CodecError> {
        if self.pos < (self.header.len() as u64) {
            let start = self.pos as usize;
            let room = self.header.len().saturating_sub(start);
            let copy_len = room.min(data.len());
            if let (Some(dst), Some(src)) = (
                self.header.get_mut(start..start.saturating_add(copy_len)),
                data.get(..copy_len),
            ) {
                dst.copy_from_slice(src);
            }
        }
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

impl CodecSeek for VirtualAuSink {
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

fn build_au_raw(
    magic: u32,
    data_offset: u32,
    data_size: u32,
    encoding: u32,
    sample_rate: u32,
    channels: u32,
    tail: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(24usize.saturating_add(tail.len()));
    out.extend_from_slice(&magic.to_be_bytes());
    out.extend_from_slice(&data_offset.to_be_bytes());
    out.extend_from_slice(&data_size.to_be_bytes());
    out.extend_from_slice(&encoding.to_be_bytes());
    out.extend_from_slice(&sample_rate.to_be_bytes());
    out.extend_from_slice(&channels.to_be_bytes());
    out.extend_from_slice(tail);
    out
}

pub fn test_au_all_eight_encodings_annotation_file_and_seek() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. 整数完全可逆形式 (2: i8, 3: i16 BE, 4: i24 BE, 5: i32 BE)
    let src_i8 = [-128i32 << 24, 0, 127i32 << 24, -1i32 << 24];
    let bytes_i8 = encode_au_bytes_i32(
        &src_i8,
        &AuEncodeOptions::new(8_000, 1, AuSampleEncoding::LpcmI8),
    )
    .map_err(|_| String::from("AU i8 失敗"))?;
    let (_, dec_i8) =
        decode_bytes_to_i32(&bytes_i8, &quota).map_err(|_| String::from("AU i8 復号失敗"))?;
    if dec_i8 != src_i8 {
        return Err(String::from("AU encoding=2 (i8) 0-bit 往復失敗"));
    }

    let src_i16 = [i16::MIN, -12_345, 0, 12_345, i16::MAX, -1];
    let bytes_i16 = encode_au_bytes_i16(
        &src_i16,
        &AuEncodeOptions::new(44_100, 2, AuSampleEncoding::LpcmI16Be)
            .with_annotation("dotrs-audio AU test"),
    )
    .map_err(|_| String::from("AU i16 失敗"))?;
    let reader: Box<dyn CodecReadSeek + '_> = Box::new(SliceReader::new(&bytes_i16));
    let mut dec_annot =
        AuDecoder::open(reader, &quota).map_err(|_| String::from("AU アノテーション読込失敗"))?;
    if dec_annot.annotation_str() != Some("dotrs-audio AU test") {
        return Err(String::from("AU アノテーション文字列が一致しません"));
    }
    let mut got_i16 = vec![0i16; src_i16.len()];
    let n16 = dec_annot
        .decode_frames_i16(&mut got_i16)
        .map_err(|_| String::from("AU i16 復号失敗"))?;
    if n16 != 3 || got_i16 != src_i16 {
        return Err(String::from("AU encoding=3 (i16 BE) 往復失敗"));
    }

    let src_i24 = [-8_388_608i32 << 8, 0, 8_388_607i32 << 8, -123_456i32 << 8];
    let bytes_i24 = encode_au_bytes_i32(
        &src_i24,
        &AuEncodeOptions::new(48_000, 2, AuSampleEncoding::LpcmI24Be),
    )
    .map_err(|_| String::from("AU i24 失敗"))?;
    let (_, dec_i24) =
        decode_bytes_to_i32(&bytes_i24, &quota).map_err(|_| String::from("AU i24 復号失敗"))?;
    if dec_i24 != src_i24 {
        return Err(String::from("AU encoding=4 (i24 BE) 0-bit 往復失敗"));
    }

    let src_i32 = [i32::MIN, -1_000_001, 0, i32::MAX];
    let bytes_i32 = encode_au_bytes_i32(
        &src_i32,
        &AuEncodeOptions::new(48_000, 2, AuSampleEncoding::LpcmI32Be),
    )
    .map_err(|_| String::from("AU i32 失敗"))?;
    let (_, dec_i32) =
        decode_bytes_to_i32(&bytes_i32, &quota).map_err(|_| String::from("AU i32 復号失敗"))?;
    if dec_i32 != src_i32 {
        return Err(String::from("AU encoding=5 (i32 BE) 0-bit 往復失敗"));
    }

    // 2. Float 32/64 BE (6, 7)
    let f32_src = [f32::NAN, -0.0f32, 2.0f32, -0.375f32];
    let f32_exp = [0.0f32, 0.0f32, 1.0f32, -0.375f32];
    let bytes_f32 = encode_au_bytes_f32(
        &f32_src,
        &AuEncodeOptions::new(48_000, 2, AuSampleEncoding::IeeeFloat32Be),
    )
    .map_err(|_| String::from("AU f32 失敗"))?;
    let (_, dec_f32) =
        decode_bytes_to_f32(&bytes_f32, &quota).map_err(|_| String::from("AU f32 復号失敗"))?;
    for (g, e) in dec_f32.iter().zip(f32_exp.iter()) {
        if g.to_bits() != e.to_bits() {
            return Err(String::from("AU encoding=6 (f32 BE) 0 ULP 往復失敗"));
        }
    }

    let f64_src = [f64::INFINITY, -0.0f64, -3.0f64, 0.123_456_789_012_345f64];
    let f64_exp = [0.0f64, 0.0f64, -1.0f64, 0.123_456_789_012_345f64];
    let bytes_f64 = encode_au_bytes_f64(
        &f64_src,
        &AuEncodeOptions::new(96_000, 2, AuSampleEncoding::IeeeFloat64Be),
    )
    .map_err(|_| String::from("AU f64 失敗"))?;
    let (_, dec_f64) =
        decode_bytes_to_f64(&bytes_f64, &quota).map_err(|_| String::from("AU f64 復号失敗"))?;
    for (g, e) in dec_f64.iter().zip(f64_exp.iter()) {
        if g.to_bits() != e.to_bits() {
            return Err(String::from("AU encoding=7 (f64 BE) 0 ULP 往復失敗"));
        }
    }

    // 3. G.711 mu-law (1) / A-law (27) 往復 ＆ シーク一致
    let wave = make_sine_wave(512, 2, 16_000);
    for enc in [AuSampleEncoding::G711MuLaw, AuSampleEncoding::G711ALaw] {
        let bytes = encode_au_bytes_f32(&wave, &AuEncodeOptions::new(16_000, 2, enc))
            .map_err(|_| format!("AU {enc:?} 失敗"))?;
        let (_, full) =
            decode_bytes_to_f32(&bytes, &quota).map_err(|_| format!("AU {enc:?} 復号失敗"))?;
        if compute_snr_db(&wave, &full) < 30.0 {
            return Err(format!("AU {enc:?} SNR が基準未満です"));
        }

        let mut dec = open_decoder_from_bytes(&bytes, &quota)
            .map_err(|_| format!("AU {enc:?} シークオープン失敗"))?;
        let mut frame = [0.0f32; 2];
        for target in [333u64, 17u64, 511u64, 0u64] {
            let moved = dec
                .seek_to_frame(target)
                .map_err(|_| format!("AU {enc:?} seek 失敗"))?;
            if moved != target {
                return Err(String::from("AU seek 位置不一致"));
            }
            let n = dec
                .decode_frames_f32(&mut frame)
                .map_err(|_| String::from("AU seek 後復号失敗"))?;
            if n != 1 {
                return Err(String::from("AU seek 後 1 フレーム復号失敗"));
            }
            let base = (target as usize).saturating_mul(2);
            for c in 0..2usize {
                let exp = full.get(base.saturating_add(c)).copied().unwrap_or(0.0);
                let act = frame.get(c).copied().unwrap_or(0.0);
                if exp.to_bits() != act.to_bits() {
                    return Err(format!("AU {enc:?} seek frame={target} ch={c} 不一致"));
                }
            }
        }
    }

    // 4. TempDirectory ファイル往復
    let temp = TempDirectory::create().map_err(|_| String::from("一時ディレクトリ作成失敗"))?;
    let path = temp.path().join("sample.au");
    let opts = AuEncodeOptions::new(16_000, 2, AuSampleEncoding::LpcmI16Be).with_annotation("file");
    write_au_file_with_options(&path, &wave, &opts)
        .map_err(|_| String::from("AU ファイル書込失敗"))?;
    let (finfo, fdec) = decode_audio_file_to_f32(&path, &AudioQuota::new())
        .map_err(|_| String::from("AU ファイル読込失敗"))?;
    if finfo.container != ContainerFormat::Au || fdec.len() != wave.len() {
        return Err(String::from("AU ファイル往復長が一致しません"));
    }
    Ok(())
}

pub fn test_au_unknown_size_probe_and_malicious_headers() -> Result<(), String> {
    let quota = CodecQuota::new();
    let samples: [i16; 8] = [0, 5_000, -5_000, 10_000, -10_000, 20_000, -20_000, 0];
    let mut payload = Vec::new();
    for &s in &samples {
        payload.extend_from_slice(&s.to_be_bytes());
    }
    let unknown_au = build_au_raw(
        AU_MAGIC,
        AU_HEADER_MIN_BYTES,
        AU_UNKNOWN_SIZE,
        3,
        44_100,
        2,
        &payload,
    );

    if probe_container(&unknown_au) != ContainerFormat::Au {
        return Err(String::from("AU マジック判別失敗"));
    }

    // 1. シーク可能・サイズ判明ストリームでの AU_UNKNOWN_SIZE 復号 ＆ シーク
    let (info, full_i16) = decode_bytes_to_i16(&unknown_au, &quota)
        .map_err(|_| String::from("AU_UNKNOWN_SIZE 復号失敗"))?;
    if info.total_frames != Some(4) || full_i16 != samples {
        return Err(String::from("AU_UNKNOWN_SIZE の総フレーム数・波形不一致"));
    }
    let mut dec = open_decoder_from_bytes(&unknown_au, &quota)
        .map_err(|_| String::from("AU_UNKNOWN_SIZE オープン失敗"))?;
    let _ = dec
        .seek_to_frame(2)
        .map_err(|_| String::from("AU_UNKNOWN_SIZE シーク失敗"))?;
    let mut tail_frame = [0i16; 2];
    let got = dec
        .decode_frames_i16(&mut tail_frame)
        .map_err(|_| String::from("AU_UNKNOWN_SIZE シーク後復号失敗"))?;
    if got != 1 || tail_frame != [-10_000, 20_000] {
        return Err(String::from("AU_UNKNOWN_SIZE シーク位置波形不一致"));
    }

    // 2. stream_len() == None ストリームでの EOF まで安全復号
    let ul_reader: Box<dyn CodecReadSeek + '_> = Box::new(UnknownLenReader::new(&unknown_au));
    let mut ul_dec = AuDecoder::open(ul_reader, &quota)
        .map_err(|_| String::from("stream_len=None AU オープン失敗"))?;
    if ul_dec.remaining_frames().is_some() || ul_dec.raw_data_size() != AU_UNKNOWN_SIZE {
        return Err(String::from("stream_len=None 時のメタ情報が不正です"));
    }
    let mut buf = [0i16; 16];
    let ul_frames = ul_dec
        .decode_frames_i16(&mut buf)
        .map_err(|_| String::from("stream_len=None AU 復号失敗"))?;
    if ul_frames != 4 || !ul_dec.is_finished() {
        return Err(String::from("stream_len=None AU の EOF 到達判定が不正です"));
    }

    // 3. 仮想 4 GiB 超で finalize() が AU_UNKNOWN_SIZE を記録すること
    let huge_quota = CodecQuota::new().with_max_frames(2_000_000_000);
    let huge_opts =
        AuEncodeOptions::new(48_000, 2, AuSampleEncoding::LpcmI16Be).with_quota(huge_quota);
    let mut sink = VirtualAuSink::new();
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut sink);
        let mut enc =
            AuEncoder::create(boxed, &huge_opts).map_err(|_| String::from("仮想 AU 作成失敗"))?;
        let _ = enc
            .encode_silence_frames(1_250_000_000)
            .map_err(|_| String::from("仮想 AU 無音書込失敗"))?;
        let _ = enc
            .finalize()
            .map_err(|_| String::from("仮想 AU finalize 失敗"))?;
    }
    if sink.header.get(8..12) != Some(&AU_UNKNOWN_SIZE.to_be_bytes()) {
        return Err(String::from(
            "AU 4 GiB 超の finalize() が AU_UNKNOWN_SIZE を記録していません",
        ));
    }

    // 4. 異常系（data_offset < 24, 巨大 data_offset, 未対応 encoding, channels=0, sr=0, 不正 magic, 切り詰め）
    let bad_offset = build_au_raw(AU_MAGIC, 16, 0, 3, 44_100, 1, &[]);
    if open_decoder_from_bytes(&bad_offset, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::CorruptHeader)
    {
        return Err(String::from("AU data_offset < 24 が拒否されません"));
    }
    let huge_offset = build_au_raw(AU_MAGIC, 0x1000_0000, 0, 3, 44_100, 1, &[]);
    if open_decoder_from_bytes(&huge_offset, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from("AU 巨大 data_offset が拒否されません"));
    }
    for enc_code in [23u32, 999u32] {
        let bad_enc = build_au_raw(AU_MAGIC, 24, 0, enc_code, 44_100, 1, &[]);
        if open_decoder_from_bytes(&bad_enc, &quota)
            .err()
            .map(|e| e.kind())
            != Some(CodecErrorKind::UnsupportedEncoding)
        {
            return Err(format!(
                "AU 未対応 encoding={enc_code} が UnsupportedEncoding で拒否されません"
            ));
        }
    }
    let bad_ch = build_au_raw(AU_MAGIC, 24, 0, 3, 44_100, 0, &[]);
    if open_decoder_from_bytes(&bad_ch, &quota).is_ok() {
        return Err(String::from("AU channels=0 が拒否されません"));
    }
    let bad_sr = build_au_raw(AU_MAGIC, 24, 0, 3, 0, 1, &[]);
    if open_decoder_from_bytes(&bad_sr, &quota).is_ok() {
        return Err(String::from("AU sample_rate=0 が拒否されません"));
    }
    let bad_magic = build_au_raw(0x1122_3344, 24, 0, 3, 44_100, 1, &[]);
    if open_decoder_from_bytes(&bad_magic, &quota).is_ok() {
        return Err(String::from("AU 不正 magic が拒否されません"));
    }
    let trunc_data = build_au_raw(AU_MAGIC, 24, 64, 3, 44_100, 1, &[0u8; 4]);
    if open_decoder_from_bytes(&trunc_data, &quota).is_ok() {
        return Err(String::from("AU 切り詰めデータが拒否されません"));
    }
    Ok(())
}

pub fn test_au_three_env_deterministic_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let wave = make_sine_wave(512, 2, 16_000);
    let cases: [(AuSampleEncoding, u64, u32, u64); 4] = [
        (
            AuSampleEncoding::G711MuLaw,
            0x0C47_F157_856B_48AE,
            0x13B0_BC68,
            0x94DD_A137_61EA_8E57,
        ),
        (
            AuSampleEncoding::G711ALaw,
            0xB528_6E38_E15B_8953,
            0x282D_9F32,
            0xD752_FB93_4587_8B8C,
        ),
        (
            AuSampleEncoding::LpcmI24Be,
            0x1196_F4DC_3972_9EF7,
            0xAF04_D000,
            0x6488_39FD_8E7F_0D9B,
        ),
        (
            AuSampleEncoding::IeeeFloat32Be,
            0x1C4C_E2C8_F829_3D27,
            0xE3E4_13F9,
            0x4AF4_DA18_29E8_BC64,
        ),
    ];
    for (enc, exp_xxh_b, exp_crc, exp_xxh_f) in cases {
        let opts = AuEncodeOptions::new(16_000, 2, enc).with_annotation("digest");
        let bytes = encode_au_bytes_f32(&wave, &opts)
            .map_err(|_| format!("AU {enc:?} ダイジェスト用符号化失敗"))?;
        let (_, decoded) = decode_bytes_to_f32(&bytes, &quota)
            .map_err(|_| format!("AU {enc:?} ダイジェスト用復号失敗"))?;
        let crc = Crc32::hash_to_u32(&bytes);
        let xxh_b = XxHash64::hash_to_u64(&bytes);
        let xxh_f = hash_f32_bits_xxh64(&decoded);
        if xxh_b != exp_xxh_b || crc != exp_crc || xxh_f != exp_xxh_f {
            return Err(format!(
                "AU {enc:?} ダイジェスト不一致: got=(0x{xxh_b:016X}, 0x{crc:08X}, 0x{xxh_f:016X})"
            ));
        }
        Console::write_line(&format!(
            "  INFO: AU {enc:?} bytes_xxh64=0x{xxh_b:016X} crc32=0x{crc:08X} f32_xxh64=0x{xxh_f:016X}"
        ));
    }
    Ok(())
}
