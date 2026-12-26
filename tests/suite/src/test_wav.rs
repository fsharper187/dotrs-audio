use alloc::string::String;
use dotrs::System::IO::{Directory, File, TempDirectory};
use dotrs_audio::{
    AudioErrorKind, AudioQuota, encode_wav_f32, encode_wav_pcm16, encode_wav_pcm16_from_f32,
    write_wav_f32_file, write_wav_pcm16_file, write_wav_pcm16_from_f32_file,
};

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let sub = bytes.get(offset..offset.saturating_add(2))?;
    let arr = <[u8; 2]>::try_from(sub).ok()?;
    Some(u16::from_le_bytes(arr))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let sub = bytes.get(offset..offset.saturating_add(4))?;
    let arr = <[u8; 4]>::try_from(sub).ok()?;
    Some(u32::from_le_bytes(arr))
}

pub fn test_wav_pcm16_encode_and_quota() -> Result<(), String> {
    let quota = AudioQuota::new();
    let samples = [0i16, 16_384i16, -16_384i16, i16::MAX];
    let wav = encode_wav_pcm16(&samples, 48_000, 2, &quota)
        .map_err(|_| String::from("16-bit PCM WAV エンコードに失敗しました"))?;

    if wav.len() != 44usize.saturating_add(8) {
        return Err(String::from("PCM16 WAV 総バイト長が一致しません"));
    }
    if wav.get(0..4) != Some(b"RIFF")
        || wav.get(8..12) != Some(b"WAVE")
        || wav.get(12..16) != Some(b"fmt ")
        || wav.get(36..40) != Some(b"data")
    {
        return Err(String::from("PCM16 WAV チャンク識別子が不正です"));
    }
    if read_u32_le(&wav, 4) != Some(44)
        || read_u32_le(&wav, 16) != Some(16)
        || read_u16_le(&wav, 20) != Some(0x0001)
        || read_u16_le(&wav, 22) != Some(2)
        || read_u32_le(&wav, 24) != Some(48_000)
        || read_u32_le(&wav, 28) != Some(192_000)
        || read_u16_le(&wav, 32) != Some(4)
        || read_u16_le(&wav, 34) != Some(16)
        || read_u32_le(&wav, 40) != Some(8)
    {
        return Err(String::from("PCM16 WAV ヘッダフィールドが不正です"));
    }
    if read_u16_le(&wav, 44) != Some(0u16)
        || read_u16_le(&wav, 46) != Some(16_384u16)
        || read_u16_le(&wav, 48) != Some((-16_384i16) as u16)
        || read_u16_le(&wav, 50) != Some(i16::MAX as u16)
    {
        return Err(String::from("PCM16 WAV サンプルデータが一致しません"));
    }

    let f32_samples = [0.0f32, 0.5f32, -0.5f32, 2.0f32];
    let wav_from_f32 = encode_wav_pcm16_from_f32(&f32_samples, 48_000, 2, &quota)
        .map_err(|_| String::from("f32 からの PCM16 WAV 生成に失敗しました"))?;
    if wav_from_f32 != wav {
        return Err(String::from(
            "f32 量子化 WAV と i16 WAV のバイト列が一致しません",
        ));
    }

    if encode_wav_pcm16(&[0i16, 1i16, 2i16], 48_000, 2, &quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::InvalidDataLength)
    {
        return Err(String::from("チャンネル倍数違反が拒否されません"));
    }

    let small_quota = AudioQuota::new().with_max_wav_bytes(50);
    if encode_wav_pcm16(&samples, 48_000, 2, &small_quota)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from("WAV クォータ超過が拒否されません"));
    }
    Ok(())
}

pub fn test_wav_f32_encode_and_sanitize() -> Result<(), String> {
    let quota = AudioQuota::new();
    let samples = [f32::NAN, f32::INFINITY, -0.0f32, 2.0f32, -3.0f32, 0.25f32];
    let expected = [0.0f32, 0.0f32, 0.0f32, 1.0f32, -1.0f32, 0.25f32];
    let wav = encode_wav_f32(&samples, 44_100, 2, &quota)
        .map_err(|_| String::from("32-bit IEEE Float WAV エンコードに失敗しました"))?;

    if wav.len() != 58usize.saturating_add(24) {
        return Err(String::from("Float32 WAV 総バイト長が一致しません"));
    }
    if wav.get(0..4) != Some(b"RIFF")
        || wav.get(8..12) != Some(b"WAVE")
        || wav.get(12..16) != Some(b"fmt ")
        || wav.get(38..42) != Some(b"fact")
        || wav.get(50..54) != Some(b"data")
    {
        return Err(String::from("Float32 WAV チャンク識別子が不正です"));
    }
    if read_u32_le(&wav, 4) != Some(74)
        || read_u32_le(&wav, 16) != Some(18)
        || read_u16_le(&wav, 20) != Some(0x0003)
        || read_u16_le(&wav, 22) != Some(2)
        || read_u32_le(&wav, 24) != Some(44_100)
        || read_u32_le(&wav, 28) != Some(352_800)
        || read_u16_le(&wav, 32) != Some(8)
        || read_u16_le(&wav, 34) != Some(32)
        || read_u16_le(&wav, 36) != Some(0)
        || read_u32_le(&wav, 42) != Some(4)
        || read_u32_le(&wav, 46) != Some(3)
        || read_u32_le(&wav, 54) != Some(24)
    {
        return Err(String::from("Float32 WAV ヘッダフィールドが不正です"));
    }

    for (idx, &exp) in expected.iter().enumerate() {
        let off = 58usize.saturating_add(idx.saturating_mul(4));
        if read_u32_le(&wav, off) != Some(exp.to_bits()) {
            return Err(String::from(
                "Float32 WAV サンプルのサニタイズ結果が一致しません",
            ));
        }
    }
    Ok(())
}

pub fn test_wav_file_roundtrip_tempdir() -> Result<(), String> {
    let quota = AudioQuota::new();
    let i16_samples = [0i16, 12_345i16, -12_345i16, 32_767i16];
    let f32_samples = [0.0f32, 0.25f32, -0.5f32, 0.75f32];

    let temp_path_buf = {
        let temp = TempDirectory::create()
            .map_err(|_| String::from("一時ディレクトリの作成に失敗しました"))?;
        let p_pcm = temp.path().join("pcm16.wav");
        let p_pcm_f32 = temp.path().join("pcm16_from_f32.wav");
        let p_f32 = temp.path().join("float32.wav");

        write_wav_pcm16_file(&p_pcm, &i16_samples, 48_000, 2, &quota)
            .map_err(|_| String::from("PCM16 WAV ファイル書き出しに失敗しました"))?;
        write_wav_pcm16_from_f32_file(&p_pcm_f32, &f32_samples, 48_000, 2, &quota)
            .map_err(|_| String::from("f32->PCM16 WAV ファイル書き出しに失敗しました"))?;
        write_wav_f32_file(&p_f32, &f32_samples, 44_100, 2, &quota)
            .map_err(|_| String::from("Float32 WAV ファイル書き出しに失敗しました"))?;

        let read_pcm = File::read_all_bytes(&p_pcm)
            .map_err(|_| String::from("PCM16 WAV ファイル再読み込みに失敗しました"))?;
        let exp_pcm = encode_wav_pcm16(&i16_samples, 48_000, 2, &quota)
            .map_err(|_| String::from("PCM16 期待値生成に失敗しました"))?;
        if read_pcm != exp_pcm {
            return Err(String::from("PCM16 WAV ファイル往復が一致しません"));
        }

        let read_pcm_f32 = File::read_all_bytes(&p_pcm_f32)
            .map_err(|_| String::from("f32->PCM16 WAV ファイル再読み込みに失敗しました"))?;
        let exp_pcm_f32 = encode_wav_pcm16_from_f32(&f32_samples, 48_000, 2, &quota)
            .map_err(|_| String::from("f32->PCM16 期待値生成に失敗しました"))?;
        if read_pcm_f32 != exp_pcm_f32 {
            return Err(String::from("f32->PCM16 WAV ファイル往復が一致しません"));
        }

        let read_f32 = File::read_all_bytes(&p_f32)
            .map_err(|_| String::from("Float32 WAV ファイル再読み込みに失敗しました"))?;
        let exp_f32 = encode_wav_f32(&f32_samples, 44_100, 2, &quota)
            .map_err(|_| String::from("Float32 期待値生成に失敗しました"))?;
        if read_f32 != exp_f32 {
            return Err(String::from("Float32 WAV ファイル往復が一致しません"));
        }

        temp.path().to_path_buf()
    };

    if Directory::exists(&temp_path_buf) {
        return Err(String::from(
            "テスト終了後に一時ディレクトリが残存しています",
        ));
    }
    Ok(())
}
