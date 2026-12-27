use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::{Console, Math, MathF};
use dotrs_audio::codec::{
    AudioDecoder, AudioEncoder, CodecError, CodecErrorKind, CodecQuota, CodecRead, CodecSeek,
    ContainerFormat, QOA_DEQUANT_TAB, QOA_FRAME_HEADER_BYTES, QOA_FRAME_LEN, QOA_INITIAL_WEIGHTS,
    QOA_LMS_BYTES_PER_CHANNEL, QOA_MAGIC, QOA_MAX_CHANNELS, QOA_MAX_SAMPLE_RATE,
    QOA_RECIPROCAL_TAB, QOA_SCALEFACTOR_TAB, QOA_SLICE_BYTES, QOA_SLICE_LEN, QoaDecoder,
    QoaEncodeOptions, QoaEncoder, QoaFrameHeader, QoaLms, SliceReader, VecWriter,
    decode_audio_file_to_f32, decode_bytes_to_f32, decode_bytes_to_i16, decode_qoa_bytes_i16,
    encode_qoa_bytes_f32, encode_qoa_bytes_i16, expected_qoa_frame_bytes, open_decoder_from_bytes,
    pack_qoa_slice, probe_bytes, probe_container, pump_decoder_to_stream, qoa_dequant, qoa_div,
    qoa_quant, qoa_scalefactor, unpack_qoa_slice, write_qoa_file_with_options,
};
use dotrs_audio::{AudioOutputOptions, AudioOutputStream, AudioQuota, OutputTarget};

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

fn make_chord_wave(frames: usize, channels: u16, sample_rate: u32) -> Vec<i16> {
    let ch = channels as usize;
    let sr = sample_rate as f32;
    let mut out = Vec::with_capacity(frames.saturating_mul(ch));
    for i in 0..frames {
        let t = (i as f32) / sr;
        for c in 0..ch {
            let base_hz = 220.0f32 + (c as f32) * 110.0f32;
            let s1 = 0.45f32 * MathF::sin(MathF::TAU * base_hz * t);
            let s2 = 0.25f32 * MathF::sin(MathF::TAU * (base_hz * 1.498f32) * t);
            let s3 = 0.15f32 * MathF::sin(MathF::TAU * (base_hz * 2.0f32) * t);
            let v = ((s1 + s2 + s3) * 32_767.0f32).clamp(-32_768.0f32, 32_767.0f32);
            out.push(v as i16);
        }
    }
    out
}

fn make_chiptune_wave_i16(frames: usize, channels: u16, sample_rate: u32) -> Vec<i16> {
    let ch = channels as usize;
    let sr = sample_rate as f32;
    let mut out = Vec::with_capacity(frames.saturating_mul(ch));
    for i in 0..frames {
        let t = (i as f32) / sr;
        for c in 0..ch {
            let f_hz = if (i / 1_024) % 2 == 0 {
                440.0f32 + (c as f32) * 130.0f32
            } else {
                554.37f32 + (c as f32) * 90.0f32
            };
            let phase = (t * f_hz) - MathF::floor(t * f_hz);
            let sq = if phase < 0.25f32 { 0.4f32 } else { -0.4f32 };
            let tri = 0.25f32 * (4.0f32 * MathF::abs(phase - 0.5f32) - 1.0f32);
            let v = ((sq + tri) * 28_000.0f32).clamp(-32_768.0f32, 32_767.0f32);
            out.push(v as i16);
        }
    }
    out
}

fn compute_snr_db_i16(orig: &[i16], recon: &[i16]) -> f64 {
    let mut sig = 0.0f64;
    let mut noise = 0.0f64;
    for (&o, &r) in orig.iter().zip(recon.iter()) {
        let od = o as f64;
        let diff = od - (r as f64);
        sig += od * od;
        noise += diff * diff;
    }
    if noise <= 1e-12 {
        return 120.0;
    }
    10.0 * Math::log10(sig / noise)
}

fn hash_i16_bits_xxh64(samples: &[i16]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_le_bytes());
    }
    h.finalize()
}

fn hash_f32_bits_xxh64(samples: &[f32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_bits().to_le_bytes());
    }
    h.finalize()
}

fn push_dummy_frame(out: &mut Vec<u8>, channels: u8, sample_rate: u32, fsamples: u16, fsize: u16) {
    let fh = QoaFrameHeader {
        channels,
        sample_rate,
        fsamples,
        fsize,
    };
    out.extend_from_slice(&fh.encode_bytes());
    let payload_len = (fsize as usize).saturating_sub(QOA_FRAME_HEADER_BYTES);
    out.resize(out.len().saturating_add(payload_len), 0);
}

pub fn test_qoa_tables_div_lms_and_slice_bitpack() -> Result<(), String> {
    if QOA_SCALEFACTOR_TAB.first() != Some(&1) || QOA_SCALEFACTOR_TAB.last() != Some(&2048) {
        return Err(String::from("QOA_SCALEFACTOR_TAB の境界値が不正です"));
    }
    if QOA_RECIPROCAL_TAB.first() != Some(&65536) || QOA_RECIPROCAL_TAB.last() != Some(&32) {
        return Err(String::from("QOA_RECIPROCAL_TAB の境界値が不正です"));
    }
    for sf in 0..16usize {
        if qoa_scalefactor(sf) <= 0 {
            return Err(format!("sf={sf} のスケールファクタが非正です"));
        }
        let Some(row) = QOA_DEQUANT_TAB.get(sf) else {
            return Err(String::from("QOA_DEQUANT_TAB 行取得失敗"));
        };
        for pair in row.chunks_exact(2) {
            let (Some(&pos), Some(&neg)) = (pair.first(), pair.get(1)) else {
                return Err(String::from("QOA_DEQUANT_TAB 対取得失敗"));
            };
            if pos != -neg || pos <= 0 {
                return Err(format!("QOA_DEQUANT_TAB sf={sf} の対称性が崩れています"));
            }
        }
        if qoa_dequant(sf, 0) <= 0 || qoa_dequant(sf, 7) >= 0 {
            return Err(format!("qoa_dequant sf={sf} の符号が不正です"));
        }
    }

    // sf_quant == 0 かつ大振幅値で i32 オーバーフローせず処理できること
    let large_vals = [
        -65_536i32,
        -40_000,
        -32_768,
        -1,
        0,
        1,
        32_767,
        40_000,
        65_536,
        i32::MIN,
        i32::MAX,
    ];
    for &v in &large_vals {
        let d = qoa_div(v, 0);
        if (v > 0 && d <= 0) || (v < 0 && d >= 0) || (v == 0 && d != 0) {
            return Err(format!("qoa_div(v={v}, sf=0) の符号が不正です: {d}"));
        }
    }
    if qoa_div(1, 15) != 1 || qoa_div(-1, 15) != -1 {
        return Err(String::from(
            "qoa_div の 0 から遠ざかる丸めが機能していません",
        ));
    }
    if qoa_quant(0) != 0 || qoa_quant(-8) != 7 || qoa_quant(8) != 6 {
        return Err(String::from("qoa_quant の境界値が不正です"));
    }

    // 64-bit スライスパック／アンパック往復（フル 20 サンプル & 端数 7 サンプル 0 埋め）
    let full_qr: [u8; 20] = [0, 1, 2, 3, 4, 5, 6, 7, 6, 5, 4, 3, 2, 1, 0, 7, 5, 3, 1, 6];
    let packed_full = pack_qoa_slice(11, &full_qr);
    let mut out_full = [0u8; 20];
    let sf_full = unpack_qoa_slice(packed_full, 20, &mut out_full);
    if sf_full != 11 || out_full != full_qr {
        return Err(String::from("64-bit フルスライス往復が一致しません"));
    }
    let part_qr: [u8; 7] = [7, 2, 5, 1, 4, 6, 3];
    let packed_part = pack_qoa_slice(5, &part_qr);
    let mut out_part = [9u8; 20];
    let sf_part = unpack_qoa_slice(packed_part, 20, &mut out_part);
    if sf_part != 5 || out_part.get(..7) != Some(part_qr.as_slice()) {
        return Err(String::from("64-bit 端数スライス上位コード不一致"));
    }
    if out_part.get(7..).unwrap_or(&[]) != [0u8; 13].as_slice() {
        return Err(String::from(
            "64-bit 端数スライス未使用域が 0 埋めではありません",
        ));
    }

    // LMS 予測・更新・フレーム境界リセット同期
    let mut lms = QoaLms::new();
    if lms.weights != QOA_INITIAL_WEIGHTS || lms.predict() != 0 {
        return Err(String::from("QoaLms 初期状態が不正です"));
    }
    lms.history = [100, 200, 300, 400];
    let pred = lms.predict();
    let recon = QoaLms::reconstruct(pred, 16);
    lms.update(recon, 16);
    if lms.history.last().copied() != Some(recon as i32) {
        return Err(String::from("QoaLms 履歴更新が不正です"));
    }
    let raw_bytes = {
        let (h, w) = lms.prepare_for_frame_header();
        QoaLms::to_be_bytes_from_arrays(h, w)
    };
    let restored = QoaLms::from_be_bytes(&raw_bytes)
        .ok_or_else(|| String::from("QoaLms BE バイト復元失敗"))?;
    if restored != lms {
        return Err(String::from("QoaLms シリアライズ往復が一致しません"));
    }
    lms.weights = [30_000, 30_000, 30_000, 30_000];
    let (_, w_reset) = lms.prepare_for_frame_header();
    if w_reset != [0, 0, -8_192, 16_384] || lms.weights != QOA_INITIAL_WEIGHTS {
        return Err(String::from("QoaLms 重み発散リセットが機能していません"));
    }
    Ok(())
}

pub fn test_qoa_multichannel_boundary_frames_and_snr() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. マルチチャンネル × 多様サンプルレート往復 & SNR
    let configs: [(u16, u32, usize); 6] = [
        (1, 8_000, 1_200),
        (2, 22_050, 2_048),
        (2, 44_100, 5_500),
        (4, 48_000, 1_600),
        (6, 48_000, 1_280),
        (1, 96_000, 2_400),
    ];
    for (ch, sr, frames) in configs {
        let orig = make_chord_wave(frames, ch, sr);
        let opts = QoaEncodeOptions::new(sr, ch);
        let bytes = encode_qoa_bytes_i16(&orig, &opts)
            .map_err(|e| format!("QOA {ch}ch/{sr}Hz 符号化失敗: {}", e.message()))?;
        let (info, decoded) = decode_qoa_bytes_i16(&bytes, &quota)
            .map_err(|e| format!("QOA {ch}ch/{sr}Hz 復号失敗: {}", e.message()))?;
        if info.container != ContainerFormat::Qoa
            || info.channels != ch
            || info.sample_rate != sr
            || info.total_frames != Some(frames as u64)
            || decoded.len() != orig.len()
        {
            return Err(format!("QOA {ch}ch/{sr}Hz メタ情報または長さが不一致です"));
        }
        let snr = compute_snr_db_i16(&orig, &decoded);
        if snr < 30.0 {
            return Err(format!("QOA {ch}ch/{sr}Hz SNR が低すぎます: {snr:.2} dB"));
        }
    }

    // 2. チップチューン波形での高品質確認（不連続矩形波エッジを含むため 18 dB 以上＋正弦波・和音は 30 dB 以上）
    let chip = make_chiptune_wave_i16(6_000, 2, 44_100);
    let chip_bytes = encode_qoa_bytes_i16(&chip, &QoaEncodeOptions::new(44_100, 2))
        .map_err(|_| String::from("QOA チップチューン符号化失敗"))?;
    let (_, chip_dec) = decode_qoa_bytes_i16(&chip_bytes, &quota)
        .map_err(|_| String::from("QOA チップチューン復号失敗"))?;
    let chip_snr = compute_snr_db_i16(&chip, &chip_dec);
    if chip_snr < 18.0 {
        return Err(format!(
            "QOA チップチューン SNR が基準未満です: {chip_snr:.2} dB"
        ));
    }
    Console::write_line(&format!("  INFO: QOA chiptune SNR={chip_snr:.2} dB"));

    // 3. 境界フレーム数（スライス・QOA フレーム境界＋端数）
    let boundary_frames: [usize; 8] = [1, 19, 20, 21, 5_119, 5_120, 5_121, 10_245];
    for frames in boundary_frames {
        let orig = make_chord_wave(frames, 2, 44_100);
        let bytes = encode_qoa_bytes_i16(&orig, &QoaEncodeOptions::new(44_100, 2))
            .map_err(|_| format!("QOA 境界 {frames} フレーム符号化失敗"))?;
        let (info, decoded) = decode_bytes_to_i16(&bytes, &quota)
            .map_err(|_| format!("QOA 境界 {frames} フレーム復号失敗"))?;
        if info.total_frames != Some(frames as u64) || decoded.len() != orig.len() {
            return Err(format!("QOA 境界 {frames} フレーム数が一致しません"));
        }
        // ファイルサイズ厳密整合
        let qoa_frames = frames.div_ceil(QOA_FRAME_LEN);
        let last_f = {
            let r = frames % QOA_FRAME_LEN;
            if r == 0 { QOA_FRAME_LEN } else { r }
        };
        let full_sz =
            QOA_FRAME_HEADER_BYTES + 2 * QOA_LMS_BYTES_PER_CHANNEL + 2 * 256 * QOA_SLICE_BYTES;
        let last_slices = last_f.div_ceil(QOA_SLICE_LEN);
        let last_sz = QOA_FRAME_HEADER_BYTES
            + 2 * QOA_LMS_BYTES_PER_CHANNEL
            + 2 * last_slices * QOA_SLICE_BYTES;
        let exp_bytes = 8 + qoa_frames.saturating_sub(1) * full_sz + last_sz;
        if bytes.len() != exp_bytes {
            return Err(format!(
                "QOA 境界 {frames} フレームのバイト長不一致: got={} exp={exp_bytes}",
                bytes.len()
            ));
        }
    }

    // 4. 無音・フルスケール・NaN/±Inf サニタイズ
    let silence = vec![0i16; 256];
    let sil_bytes = encode_qoa_bytes_i16(&silence, &QoaEncodeOptions::new(48_000, 2))
        .map_err(|_| String::from("QOA 無音符号化失敗"))?;
    let (_, sil_dec) =
        decode_qoa_bytes_i16(&sil_bytes, &quota).map_err(|_| String::from("QOA 無音復号失敗"))?;
    if sil_dec.len() != silence.len() {
        return Err(String::from("QOA 無音復号長不一致"));
    }

    let edge_f32 = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.0f32,
        2.5f32,
        -2.5f32,
    ];
    let edge_bytes = encode_qoa_bytes_f32(&edge_f32, &QoaEncodeOptions::new(48_000, 2))
        .map_err(|_| String::from("QOA サニタイズ符号化失敗"))?;
    let (_, edge_dec) = decode_bytes_to_f32(&edge_bytes, &quota)
        .map_err(|_| String::from("QOA サニタイズ復号失敗"))?;
    for &s in &edge_dec {
        if !s.is_finite() || !(-1.0f32..=1.0f32).contains(&s) {
            return Err(String::from(
                "QOA 復号サンプルが有限範囲 [-1.0, 1.0] 外です",
            ));
        }
    }
    Ok(())
}

pub fn test_qoa_sample_accurate_seek() -> Result<(), String> {
    let quota = CodecQuota::new();
    let total_frames = 12_500usize;
    let orig = make_chord_wave(total_frames, 2, 48_000);
    let qoa_bytes = encode_qoa_bytes_i16(&orig, &QoaEncodeOptions::new(48_000, 2))
        .map_err(|_| String::from("シーク試験用 QOA 符号化失敗"))?;
    let (_, full_i16) =
        decode_qoa_bytes_i16(&qoa_bytes, &quota).map_err(|_| String::from("通し復号失敗"))?;

    let mut dec = open_decoder_from_bytes(&qoa_bytes, &quota)
        .map_err(|_| String::from("シーク試験用デコーダオープン失敗"))?;

    let targets: [u64; 10] = [10_240, 5_119, 0, 5_121, 37, 5_120, 400, 20, 12_495, 12_499];
    let mut chunk = [0i16; 16]; // 最大 8 フレーム (2ch)
    for target in targets {
        let moved = dec
            .seek_to_frame(target)
            .map_err(|_| format!("seek_to_frame({target}) 失敗"))?;
        if moved != target {
            return Err(format!("seek 位置不一致: got={moved} exp={target}"));
        }
        let got_frames = dec
            .decode_frames_i16(&mut chunk)
            .map_err(|_| format!("seek({target}) 後復号失敗"))?;
        let exp_frames = (total_frames as u64).saturating_sub(target).min(8) as usize;
        if got_frames != exp_frames {
            return Err(format!(
                "seek({target}) 後フレーム数不一致: got={got_frames} exp={exp_frames}"
            ));
        }
        let start = (target as usize).saturating_mul(2);
        let end = start.saturating_add(got_frames.saturating_mul(2));
        if chunk.get(..got_frames.saturating_mul(2)) != full_i16.get(start..end) {
            return Err(format!("seek({target}) 後の波形が通し復号と一致しません"));
        }
    }

    // EOF シーク検証
    let eof_pos = dec
        .seek_to_frame((total_frames as u64).saturating_add(1_000))
        .map_err(|_| String::from("EOF シーク失敗"))?;
    if eof_pos != (total_frames as u64) || !dec.is_finished() {
        return Err(String::from("EOF シーク後の終端判定が不正です"));
    }
    let after_eof = dec
        .decode_frames_i16(&mut chunk)
        .map_err(|_| String::from("EOF 後復号失敗"))?;
    if after_eof != 0 {
        return Err(String::from("EOF 後復号が 0 フレームではありません"));
    }
    Ok(())
}

pub fn test_qoa_streaming_mode_probe_and_file_bridge() -> Result<(), String> {
    let quota = CodecQuota::new();
    let total_frames = 10_500usize;
    let orig = make_chord_wave(total_frames, 2, 44_100);

    let static_bytes = encode_qoa_bytes_i16(&orig, &QoaEncodeOptions::new(44_100, 2))
        .map_err(|_| String::from("静的 QOA 符号化失敗"))?;
    let stream_bytes = encode_qoa_bytes_i16(
        &orig,
        &QoaEncodeOptions::new(44_100, 2).with_streaming(true),
    )
    .map_err(|_| String::from("ストリーミング QOA 符号化失敗"))?;

    if stream_bytes.get(4..8) != Some(&0u32.to_be_bytes()) {
        return Err(String::from(
            "ストリーミング QOA のヘッダ samples が 0 ではありません",
        ));
    }
    if static_bytes.get(8..) != stream_bytes.get(8..) {
        return Err(String::from(
            "静的/ストリーミングでフレームデータ列が一致しません",
        ));
    }
    if probe_container(&stream_bytes) != ContainerFormat::Qoa {
        return Err(String::from("b\"qoaf\" マジック自動判別失敗"));
    }
    let pinfo =
        probe_bytes(&stream_bytes, &quota).map_err(|_| String::from("probe_bytes QOA 失敗"))?;
    if pinfo.container != ContainerFormat::Qoa || pinfo.total_frames != Some(total_frames as u64) {
        return Err(String::from(
            "probe_bytes のストリーミング QOA メタ情報不正",
        ));
    }

    let (_, static_dec) = decode_qoa_bytes_i16(&static_bytes, &quota)
        .map_err(|_| String::from("静的 QOA 復号失敗"))?;
    let (_, stream_dec) = decode_bytes_to_i16(&stream_bytes, &quota)
        .map_err(|_| String::from("ストリーミング QOA 復号失敗"))?;
    if static_dec != stream_dec {
        return Err(String::from(
            "静的/ストリーミング QOA の復号 PCM が一致しません",
        ));
    }

    // ストリーミングモード＋UnknownLenReader 復号とフレーム精度シーク
    let mut sdec = QoaDecoder::open(UnknownLenReader::new(&stream_bytes), &quota)
        .map_err(|_| String::from("UnknownLenReader ストリーミング QOA オープン失敗"))?;
    if !sdec.is_streaming_header() || sdec.raw_header_samples() != 0 {
        return Err(String::from("ストリーミングヘッダフラグが不正です"));
    }
    let _ = sdec
        .seek_to_frame(5_123)
        .map_err(|_| String::from("ストリーミング QOA シーク失敗"))?;
    let mut one_frame = [0i16; 2];
    let n = sdec
        .decode_frames_i16(&mut one_frame)
        .map_err(|_| String::from("ストリーミング QOA シーク後復号失敗"))?;
    let base = 5_123usize.saturating_mul(2);
    if n != 1 || static_dec.get(base..base.saturating_add(2)) != Some(one_frame.as_slice()) {
        return Err(String::from("ストリーミング QOA シーク波形が一致しません"));
    }

    // TempDirectory 実ファイル往復 + Stage 2 pump_decoder_to_stream 連携
    let wave_f32: Vec<f32> = orig.iter().map(|&s| (s as f32) / 32_768.0f32).collect();
    let temp = TempDirectory::create().map_err(|_| String::from("一時ディレクトリ作成失敗"))?;
    let path = temp.path().join("sample.qoa");
    write_qoa_file_with_options(&path, &wave_f32, &QoaEncodeOptions::new(44_100, 2))
        .map_err(|_| String::from("QOA ファイル書込失敗"))?;
    let (finfo, fdec) = decode_audio_file_to_f32(&path, &AudioQuota::new())
        .map_err(|_| String::from("QOA ファイル読込失敗"))?;
    if finfo.container != ContainerFormat::Qoa || fdec.len() != wave_f32.len() {
        return Err(String::from("QOA ファイル往復結果が不正です"));
    }

    let out_opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(2)
        .with_target(OutputTarget::Memory);
    let mut stream =
        AudioOutputStream::create(&out_opts).map_err(|_| String::from("出力ストリーム作成失敗"))?;
    let mut dec = open_decoder_from_bytes(&static_bytes, &quota)
        .map_err(|_| String::from("パイプライン用 QOA デコーダオープン失敗"))?;
    let pumped = pump_decoder_to_stream(dec.as_mut(), &mut stream, 512)
        .map_err(|_| String::from("pump_decoder_to_stream 失敗"))?;
    if pumped != 512 {
        return Err(format!("pump_decoder_to_stream 件数不一致: {pumped}"));
    }
    stream.close();
    Ok(())
}

pub fn test_qoa_corrupt_data_and_quota_defense() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. 不正マジック
    if QoaDecoder::open(SliceReader::new(b"NOPE\x00\x00\x00\x01"), &quota).is_ok() {
        return Err(String::from("QOA 不正マジックが拒否されません"));
    }

    // 2. 0 フレームファイル（8B ヘッダのみ）静的 & ストリーミング
    let mut zero_static = Vec::new();
    zero_static.extend_from_slice(&QOA_MAGIC);
    zero_static.extend_from_slice(&100u32.to_be_bytes());
    if open_decoder_from_bytes(&zero_static, &quota).is_ok() {
        return Err(String::from("QOA 静的 0 フレームが拒否されません"));
    }
    let mut zero_stream = Vec::new();
    zero_stream.extend_from_slice(&QOA_MAGIC);
    zero_stream.extend_from_slice(&0u32.to_be_bytes());
    if open_decoder_from_bytes(&zero_stream, &quota).is_ok() {
        return Err(String::from(
            "QOA ストリーミング 0 フレームが拒否されません",
        ));
    }

    // 3. 0 サンプルエンコード finalize() エラー
    let mut vw = VecWriter::new(4_096);
    {
        let mut enc = QoaEncoder::create(&mut vw, &QoaEncodeOptions::new(44_100, 1))
            .map_err(|_| String::from("空テスト用 QOA エンコーダ作成失敗"))?;
        if enc.finalize().is_ok() {
            return Err(String::from("QOA 0 サンプル finalize() が拒否されません"));
        }
    }

    // 4. フレームヘッダ境界違反（ch=0, ch=32, sr=0, sr=16_777_216, fsamples=0, fsamples=5121, fsize 不一致）
    let mut hdr_bytes = [0u8; 8];
    let bad_hdrs: [(u8, u32, u16, u16, &str); 7] = [
        (0, 44_100, 20, 32, "ch=0"),
        (QOA_MAX_CHANNELS + 1, 44_100, 20, 776, "ch=32"),
        (1, 0, 20, 32, "sr=0"),
        (1, QOA_MAX_SAMPLE_RATE, 20, 32, "sr>quota"),
        (1, 44_100, 0, 24, "fsamples=0"),
        (1, 44_100, 5_121, 2_072, "fsamples=5121"),
        (1, 44_100, 20, 40, "fsize不一致"),
    ];
    for (ch, sr, fs, fsz, label) in bad_hdrs {
        let fh = QoaFrameHeader {
            channels: ch,
            sample_rate: sr,
            fsamples: fs,
            fsize: fsz,
        };
        hdr_bytes.copy_from_slice(&fh.encode_bytes());
        if QoaFrameHeader::parse_bytes(&hdr_bytes, &quota).is_ok() {
            return Err(format!("不正フレームヘッダ ({label}) が拒否されません"));
        }
    }

    // 5. 切り詰めフレーム & 静的モード中間端数フレーム
    let valid_fsize = expected_qoa_frame_bytes(1, 20).unwrap_or(0);
    let mut truncated = Vec::new();
    truncated.extend_from_slice(&QOA_MAGIC);
    truncated.extend_from_slice(&20u32.to_be_bytes());
    push_dummy_frame(&mut truncated, 1, 44_100, 20, valid_fsize);
    let _ = truncated.pop();
    if open_decoder_from_bytes(&truncated, &quota).is_ok() {
        return Err(String::from("QOA 切り詰めフレームが拒否されません"));
    }

    let mut mid_short = Vec::new();
    mid_short.extend_from_slice(&QOA_MAGIC);
    mid_short.extend_from_slice(&1_000u32.to_be_bytes());
    push_dummy_frame(&mut mid_short, 1, 44_100, 20, valid_fsize);
    if open_decoder_from_bytes(&mid_short, &quota).is_ok() {
        return Err(String::from(
            "QOA 静的モード先頭端数フレームが拒否されません",
        ));
    }

    // 6. ストリーミング途中のチャンネル数 / サンプルレート変化
    let fsize_1ch = expected_qoa_frame_bytes(1, 20).unwrap_or(0);
    let fsize_2ch = expected_qoa_frame_bytes(2, 20).unwrap_or(0);
    let mut ch_change = Vec::new();
    ch_change.extend_from_slice(&QOA_MAGIC);
    ch_change.extend_from_slice(&0u32.to_be_bytes());
    push_dummy_frame(&mut ch_change, 1, 44_100, 20, fsize_1ch);
    push_dummy_frame(&mut ch_change, 2, 44_100, 20, fsize_2ch);
    if open_decoder_from_bytes(&ch_change, &quota).is_ok() {
        return Err(String::from("QOA ストリーム途中 ch 変化が拒否されません"));
    }

    let mut sr_change = Vec::new();
    sr_change.extend_from_slice(&QOA_MAGIC);
    sr_change.extend_from_slice(&0u32.to_be_bytes());
    push_dummy_frame(&mut sr_change, 1, 44_100, 20, fsize_1ch);
    push_dummy_frame(&mut sr_change, 1, 48_000, 20, fsize_1ch);
    if open_decoder_from_bytes(&sr_change, &quota).is_ok() {
        return Err(String::from("QOA ストリーム途中 sr 変化が拒否されません"));
    }

    // 7. CodecQuota 超過（max_channels, max_sample_rate, max_frames）
    let mut one_valid = Vec::new();
    one_valid.extend_from_slice(&QOA_MAGIC);
    one_valid.extend_from_slice(&20u32.to_be_bytes());
    push_dummy_frame(&mut one_valid, 2, 48_000, 20, fsize_2ch);
    if open_decoder_from_bytes(&one_valid, &CodecQuota::new().with_max_channels(1)).is_ok() {
        return Err(String::from("QOA max_channels 超過が拒否されません"));
    }
    if open_decoder_from_bytes(&one_valid, &CodecQuota::new().with_max_sample_rate(44_100)).is_ok()
    {
        return Err(String::from("QOA max_sample_rate 超過が拒否されません"));
    }
    if open_decoder_from_bytes(&one_valid, &CodecQuota::new().with_max_frames(10)).is_ok() {
        return Err(String::from("QOA max_frames 超過が拒否されません"));
    }
    if QoaEncoder::create(&mut vw, &QoaEncodeOptions::new(44_100, 32)).is_ok() {
        return Err(String::from("QOA エンコーダ ch=32 が拒否されません"));
    }
    Ok(())
}

pub fn test_qoa_three_env_deterministic_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let wave = make_chord_wave(6_000, 2, 44_100);
    let qoa_bytes = encode_qoa_bytes_i16(&wave, &QoaEncodeOptions::new(44_100, 2))
        .map_err(|_| String::from("QOA ダイジェスト用符号化失敗"))?;
    let (_, dec_i16) = decode_qoa_bytes_i16(&qoa_bytes, &quota)
        .map_err(|_| String::from("QOA ダイジェスト用 i16 復号失敗"))?;
    let (_, dec_f32) = decode_bytes_to_f32(&qoa_bytes, &quota)
        .map_err(|_| String::from("QOA ダイジェスト用 f32 復号失敗"))?;

    let crc = Crc32::hash_to_u32(&qoa_bytes);
    let xxh_b = XxHash64::hash_to_u64(&qoa_bytes);
    let xxh_i16 = hash_i16_bits_xxh64(&dec_i16);
    let xxh_f32 = hash_f32_bits_xxh64(&dec_f32);

    const EXP_LEN: usize = 4_888;
    const EXP_CRC32: u32 = 0x1F0C_0C79;
    const EXP_BYTES_XXH64: u64 = 0xFF14_5DA1_4E93_C250;
    const EXP_I16_XXH64: u64 = 0x24CE_1673_0A37_DB42;
    const EXP_F32_XXH64: u64 = 0x64E7_CFC2_D135_A377;

    if qoa_bytes.len() != EXP_LEN
        || crc != EXP_CRC32
        || xxh_b != EXP_BYTES_XXH64
        || xxh_i16 != EXP_I16_XXH64
        || xxh_f32 != EXP_F32_XXH64
    {
        return Err(format!(
            "QOA ダイジェスト不一致: got=(len={}, crc=0x{crc:08X}, b=0x{xxh_b:016X}, i16=0x{xxh_i16:016X}, f32=0x{xxh_f32:016X})",
            qoa_bytes.len()
        ));
    }
    Console::write_line(&format!(
        "  INFO: QOA bytes_xxh64=0x{xxh_b:016X} crc32=0x{crc:08X} i16_xxh64=0x{xxh_i16:016X} f32_xxh64=0x{xxh_f32:016X} len={}",
        qoa_bytes.len()
    ));
    Ok(())
}
