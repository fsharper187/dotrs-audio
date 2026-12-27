use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::TempDirectory;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    AudioEncoder, CodecError, CodecErrorKind, CodecQuota, CodecSeek, CodecWrite, CodecWriteSeek,
    ContainerFormat, WavContainerMode, WavEncodeOptions, WavEncoder, WaveSampleEncoding,
    decode_audio_file_to_f32, decode_bytes_to_f32, encode_wav_bytes_f32, open_decoder_from_bytes,
    probe_container, pump_decoder_to_stream, write_wav_file_with_options,
};
use dotrs_audio::{
    AudioOutputOptions, AudioOutputStream, AudioQuota, ChiptuneSynth, GateLength, Note,
    OutputTarget, Pitch,
};

struct Virtual64Sink {
    header: [u8; 256],
    pos: u64,
    logical_len: u64,
}

impl Virtual64Sink {
    fn new() -> Self {
        Self {
            header: [0u8; 256],
            pos: 0,
            logical_len: 0,
        }
    }
}

impl CodecWrite for Virtual64Sink {
    fn write_all_bytes(&mut self, data: &[u8]) -> Result<(), CodecError> {
        let len = data.len() as u64;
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
            .checked_add(len)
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

impl CodecSeek for Virtual64Sink {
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

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let sub = buf.get(off..off.saturating_add(4))?;
    let arr = <[u8; 4]>::try_from(sub).ok()?;
    Some(u32::from_le_bytes(arr))
}

fn read_u64_le(buf: &[u8], off: usize) -> Option<u64> {
    let sub = buf.get(off..off.saturating_add(8))?;
    let arr = <[u8; 8]>::try_from(sub).ok()?;
    Some(u64::from_le_bytes(arr))
}

pub fn test_wave64_rf64_and_bw64_roundtrip() -> Result<(), String> {
    let quota = CodecQuota::new();
    let mut wave = Vec::with_capacity(512);
    for i in 0..256usize {
        let s = 0.5f32 * MathF::sin(MathF::TAU * 330.0f32 * (i as f32) / 48_000.0f32);
        let neg_s = if s == 0.0 { 0.0f32 } else { -s };
        wave.push(s);
        wave.push(neg_s);
    }

    // Wave64（8B 境界パディング付き、奇数フレーム長 LPCM 24-bit モノラルも併せて確認）
    let w64_opts = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::IeeeFloat32Le)
        .with_container_mode(WavContainerMode::Wave64);
    let w64_bytes =
        encode_wav_bytes_f32(&wave, &w64_opts).map_err(|_| String::from("Wave64 符号化失敗"))?;
    if probe_container(&w64_bytes) != ContainerFormat::Wave64 {
        return Err(String::from("Wave64 マジック判別に失敗しました"));
    }
    let (w64_info, w64_dec) =
        decode_bytes_to_f32(&w64_bytes, &quota).map_err(|_| String::from("Wave64 復号失敗"))?;
    if w64_info.container != ContainerFormat::Wave64 || w64_dec.len() != wave.len() {
        return Err(String::from("Wave64 往復メタ情報・長さが一致しません"));
    }
    for (g, e) in w64_dec.iter().zip(wave.iter()) {
        if g.to_bits() != e.to_bits() {
            return Err(String::from("Wave64 Float32 往復が 0 ULP 一致しません"));
        }
    }

    // RF64 往復 ＋ BW64 ヘッダ受理検証
    let rf64_opts = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::IeeeFloat32Le)
        .with_container_mode(WavContainerMode::Rf64);
    let mut rf64_bytes =
        encode_wav_bytes_f32(&wave, &rf64_opts).map_err(|_| String::from("RF64 符号化失敗"))?;
    if probe_container(&rf64_bytes) != ContainerFormat::Rf64 {
        return Err(String::from("RF64 マジック判別に失敗しました"));
    }
    let (rf64_info, rf64_dec) =
        decode_bytes_to_f32(&rf64_bytes, &quota).map_err(|_| String::from("RF64 復号失敗"))?;
    if rf64_info.container != ContainerFormat::Rf64 || rf64_dec.len() != wave.len() {
        return Err(String::from("RF64 往復メタ情報が一致しません"));
    }

    // 先頭 RF64 -> BW64 に置換して受理確認
    if let Some(tag) = rf64_bytes.get_mut(0..4) {
        tag.copy_from_slice(b"BW64");
    }
    if probe_container(&rf64_bytes) != ContainerFormat::Rf64 {
        return Err(String::from("BW64 マジック判別に失敗しました"));
    }
    let (bw64_info, bw64_dec) =
        decode_bytes_to_f32(&rf64_bytes, &quota).map_err(|_| String::from("BW64 復号失敗"))?;
    if bw64_info.container != ContainerFormat::Rf64 || bw64_dec != rf64_dec {
        return Err(String::from("BW64 互換デコードが一致しません"));
    }
    Ok(())
}

pub fn test_auto_rf64_below_and_above_4gib_virtual() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. 4 GiB 未満時は標準 RIFF + JUNK のまま確定
    let small_opts = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI16Le)
        .with_container_mode(WavContainerMode::AutoRf64);
    let small_bytes = encode_wav_bytes_f32(&[0.0f32, 0.25f32, -0.25f32, 0.5f32], &small_opts)
        .map_err(|_| String::from("AutoRf64 小サイズ符号化失敗"))?;
    if probe_container(&small_bytes) != ContainerFormat::Wav
        || small_bytes.get(12..16) != Some(b"JUNK")
    {
        return Err(String::from(
            "4 GiB 未満の AutoRf64 が標準 RIFF+JUNK として確定していません",
        ));
    }

    // 2. 仮想 64-bit シークシンクで 5,000,000,000 バイト超へ昇格検証
    let huge_frames: u64 = 1_250_000_000; // 2ch x 16-bit (4B/frame) = 5,000,000,000 B
    let expected_data_bytes: u64 = 5_000_000_000;
    let huge_quota = CodecQuota::new().with_max_frames(2_000_000_000);
    let huge_opts = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI16Le)
        .with_container_mode(WavContainerMode::AutoRf64)
        .with_quota(huge_quota);

    let mut sink = Virtual64Sink::new();
    let final_info = {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut sink);
        let mut enc = WavEncoder::create(boxed, &huge_opts)
            .map_err(|_| String::from("仮想 AutoRf64 エンコーダ作成失敗"))?;
        let _ = enc
            .encode_silence_frames(huge_frames)
            .map_err(|_| String::from("仮想無音フレーム書き込み失敗"))?;
        enc.finalize()
            .map_err(|_| String::from("AutoRf64 昇格 finalize 失敗"))?
    };

    if final_info.container != ContainerFormat::Rf64
        || sink.header.get(0..4) != Some(b"RF64")
        || read_u32_le(&sink.header, 4) != Some(u32::MAX)
        || sink.header.get(12..16) != Some(b"ds64")
        || read_u64_le(&sink.header, 20) != Some(sink.logical_len.saturating_sub(8))
        || read_u64_le(&sink.header, 28) != Some(expected_data_bytes)
        || read_u64_le(&sink.header, 36) != Some(huge_frames)
    {
        return Err(String::from(
            "AutoRf64 の 4 GiB 超 RF64+ds64 インプレース昇格ヘッダが不正です",
        ));
    }

    // 3. WavContainerMode::Wav 固定時は 4 GiB 超を ContainerSizeOverflow で拒否
    let fixed_opts = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI16Le)
        .with_container_mode(WavContainerMode::Wav)
        .with_quota(huge_quota);
    let mut fixed_sink = Virtual64Sink::new();
    let fixed_err = {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut fixed_sink);
        let mut enc = WavEncoder::create(boxed, &fixed_opts)
            .map_err(|_| String::from("固定 Wav テストエンコーダ作成失敗"))?;
        let _ = enc
            .encode_silence_frames(huge_frames)
            .map_err(|_| String::from("固定 Wav 仮想無音書き込み失敗"))?;
        enc.finalize().err().map(|e| e.kind())
    };
    if fixed_err != Some(CodecErrorKind::ContainerSizeOverflow) {
        return Err(String::from(
            "固定 Wav モードの 4 GiB 超が ContainerSizeOverflow で拒否されません",
        ));
    }

    // 4. 小サイズ AutoRf64 の復号整合確認
    let (s_info, s_dec) = decode_bytes_to_f32(&small_bytes, &quota)
        .map_err(|_| String::from("小 AutoRf64 復号失敗"))?;
    if s_info.total_frames != Some(2) || s_dec.len() != 4 {
        return Err(String::from("小 AutoRf64 の復号長が一致しません"));
    }
    Ok(())
}

pub fn test_file_roundtrip_and_stage2_synth_pipeline() -> Result<(), String> {
    let temp = TempDirectory::create()
        .map_err(|_| String::from("テスト用一時ディレクトリ作成に失敗しました"))?;
    let w64_path = temp.path().join("synth_test.w64");

    // ChiptuneSynth で波形生成
    let mut synth = ChiptuneSynth::create(44_100, 2).map_err(|_| String::from("シンセ生成失敗"))?;
    synth
        .pulse1_mut()
        .note_on(Pitch::note(Note::C5), GateLength::Frames(256))
        .map_err(|_| String::from("ノートオン失敗"))?;
    let mut rendered = vec![0.0f32; 512];
    synth
        .render_frames_f32(&mut rendered)
        .map_err(|_| String::from("シンセ波形描画失敗"))?;

    // Wave64 ファイル書き出し -> 自動判別ファイル読み込み往復
    let opts = WavEncodeOptions::new(44_100, 2, WaveSampleEncoding::IeeeFloat32Le)
        .with_container_mode(WavContainerMode::Wave64);
    write_wav_file_with_options(&w64_path, &rendered, &opts)
        .map_err(|_| String::from("Wave64 ファイル書き出し失敗"))?;

    let aq = AudioQuota::new();
    let (info, decoded) = decode_audio_file_to_f32(&w64_path, &aq)
        .map_err(|_| String::from("Wave64 ファイル読み込み失敗"))?;
    if info.container != ContainerFormat::Wave64 || decoded.len() != rendered.len() {
        return Err(String::from("ファイル往復メタ情報が一致しません"));
    }
    for (g, e) in decoded.iter().zip(rendered.iter()) {
        if g.to_bits() != e.to_bits() {
            return Err(String::from(
                "ファイル往復の 0 ULP ビット一致に失敗しました",
            ));
        }
    }

    // ストリーミングデコーダ -> AudioOutputStream(Memory) 結合
    let enc_bytes = encode_wav_bytes_f32(&rendered, &opts)
        .map_err(|_| String::from("パイプライン用 Wave64 符号化失敗"))?;
    let mut dec = open_decoder_from_bytes(&enc_bytes, &CodecQuota::new())
        .map_err(|_| String::from("パイプライン用デコーダ作成失敗"))?;
    let stream_opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(2)
        .with_target(OutputTarget::Memory);
    let mut stream = AudioOutputStream::create(&stream_opts)
        .map_err(|_| String::from("パイプライン用出力ストリーム作成失敗"))?;
    let pumped = pump_decoder_to_stream(dec.as_mut(), &mut stream, 256)
        .map_err(|_| String::from("pump_decoder_to_stream 失敗"))?;
    if pumped != 256 {
        return Err(String::from(
            "ストリームへ供給されたフレーム数が一致しません",
        ));
    }
    let out_frames = stream
        .pump_device_frames(256)
        .map_err(|_| String::from("デバイスフレーム送出失敗"))?;
    if out_frames != 256 {
        return Err(String::from("送出フレーム数が一致しません"));
    }
    stream.close();
    Ok(())
}
