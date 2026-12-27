use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::MathF;
use dotrs::System::Threading::{sleep_ms, spawn_thread};
use dotrs_audio::{
    AudioCaptureOptions, AudioCaptureStream, AudioErrorKind, AudioQuota, CaptureMode,
    CaptureOverflowPolicy, CaptureRingBuffer, CaptureTarget, DeviceFallbackPolicy, DriveMode,
    LinuxBackendPolicy, LinuxCaptureOptions, ShareMode, WindowsBackend, WindowsCaptureOptions,
    sample_f32_to_i16, sample_i16_to_f32,
};

// Windows MSVC / WSL Debian glibc / WSL Alpine musl 全 3 環境 0 ULP 固定期待値
const EXPECTED_CAP_16K_F32_CRC32: u32 = 0xff90432b;
const EXPECTED_CAP_16K_F32_XXH64: u64 = 0x3ae688a5a4836696;
const EXPECTED_CAP_16K_I16_CRC32: u32 = 0xc827965d;
const EXPECTED_CAP_16K_I16_XXH64: u64 = 0xaed4c7e1eeefe632;
const EXPECTED_CAP_44K1_F32_CRC32: u32 = 0x0c33b815;
const EXPECTED_CAP_44K1_F32_XXH64: u64 = 0xf23a2df1ca54a0e9;

fn samples_f32_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        out.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    out
}

fn samples_i16_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(2));
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

pub fn test_capture_options_and_validation() -> Result<(), String> {
    let opts = AudioCaptureOptions::new()
        .with_sample_rate(16_000)
        .with_channels(1);
    if opts.sample_rate() != 16_000
        || opts.channels() != 1
        || opts.buffer_frames() != 4_096
        || opts.target() != CaptureTarget::Hardware
        || opts.capture_mode() != CaptureMode::Microphone
        || opts.drive_mode() != DriveMode::EventAsync
        || opts.fallback_policy() != DeviceFallbackPolicy::ReturnError
        || opts.overflow_policy() != CaptureOverflowPolicy::DropNewest
        || opts.declick_frames() != 64
        || opts.input_gain().to_bits() != 1.0f32.to_bits()
        || opts.simulated_device_format().is_some()
    {
        return Err(String::from("AudioCaptureOptions 既定値が一致しません"));
    }

    let custom = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_capture_mode(CaptureMode::Loopback)
        .with_drive_mode(DriveMode::EventAsync)
        .with_overflow_policy(CaptureOverflowPolicy::DropNewest)
        .with_declick_frames(32)
        .with_input_gain(2.0)
        .with_simulated_device_format(48_000, 2)
        .with_windows(
            WindowsCaptureOptions::new()
                .with_backend(WindowsBackend::Wasapi)
                .with_share_mode(ShareMode::Shared)
                .with_drive_mode_override(DriveMode::Polling)
                .with_capture_mode_override(CaptureMode::Microphone),
        )
        .with_linux(
            LinuxCaptureOptions::new()
                .with_backend(LinuxBackendPolicy::PulseThenAlsa)
                .with_drive_mode_override(DriveMode::Polling)
                .with_capture_mode_override(CaptureMode::Microphone),
        );

    if custom.capture_mode() != CaptureMode::Loopback
        || custom.windows().backend() != WindowsBackend::Wasapi
        || custom.windows().share_mode() != ShareMode::Shared
        || custom.windows().drive_mode_override() != Some(DriveMode::Polling)
        || custom.windows().capture_mode_override() != Some(CaptureMode::Microphone)
        || custom.effective_windows_drive_mode() != DriveMode::Polling
        || custom.effective_windows_capture_mode() != CaptureMode::Microphone
        || custom.linux().backend() != LinuxBackendPolicy::PulseThenAlsa
        || custom.linux().drive_mode_override() != Some(DriveMode::Polling)
        || custom.linux().capture_mode_override() != Some(CaptureMode::Microphone)
        || custom.effective_linux_drive_mode() != DriveMode::Polling
        || custom.effective_linux_capture_mode() != CaptureMode::Microphone
        || custom.simulated_device_format() != Some((48_000, 2))
    {
        return Err(String::from("2 層録音オプションの上書き取得値が不正です"));
    }

    let cleared_win = custom
        .windows()
        .clear_drive_mode_override()
        .clear_capture_mode_override();
    let cleared_lin = custom
        .linux()
        .clear_drive_mode_override()
        .clear_capture_mode_override();
    if cleared_win.effective_drive_mode(DriveMode::EventAsync) != DriveMode::EventAsync
        || cleared_win.effective_capture_mode(CaptureMode::Loopback) != CaptureMode::Loopback
        || cleared_lin.effective_drive_mode(DriveMode::EventAsync) != DriveMode::EventAsync
        || cleared_lin.effective_capture_mode(CaptureMode::Loopback) != CaptureMode::Loopback
        || custom
            .clear_simulated_device_format()
            .simulated_device_format()
            .is_some()
    {
        return Err(String::from("上書き設定の解除が機能していません"));
    }

    let tight = AudioQuota::new()
        .with_max_sample_rate(48_000)
        .with_max_channels(2)
        .with_max_ring_buffer_frames(64)
        .with_max_capture_memory_frames(4);
    let base_mem = AudioCaptureOptions::new()
        .with_target(CaptureTarget::Memory)
        .with_quota(tight)
        .with_buffer_frames(32);

    let bad_cases = [
        ("sample_rate=0", base_mem.clone().with_sample_rate(0)),
        (
            "sample_rate>quota",
            base_mem.clone().with_sample_rate(96_000),
        ),
        ("channels=0", base_mem.clone().with_channels(0)),
        ("channels>quota", base_mem.clone().with_channels(4)),
        ("buffer_frames=0", base_mem.clone().with_buffer_frames(0)),
        (
            "buffer_frames>quota",
            base_mem.clone().with_buffer_frames(128),
        ),
        ("gain=NaN", base_mem.clone().with_input_gain(f32::NAN)),
        ("gain=-1.0", base_mem.clone().with_input_gain(-1.0)),
        ("gain=+Inf", base_mem.clone().with_input_gain(f32::INFINITY)),
        ("gain=32.0", base_mem.clone().with_input_gain(32.0)),
    ];
    for (label, bad_opts) in bad_cases {
        if AudioCaptureStream::create(&bad_opts).is_ok() {
            return Err(format!("不正設定が受理されました: {label}"));
        }
    }

    let mut mem_stream = AudioCaptureStream::create(&base_mem)
        .map_err(|_| String::from("検証用 Memory 録音ストリーム作成に失敗しました"))?;
    let too_many = [0.0f32; 10];
    if mem_stream
        .inject_memory_device_frames_f32(&too_many)
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "Memory 注入上限超過が QuotaExceeded になりません",
        ));
    }
    if mem_stream
        .inject_memory_device_frames_f32(&[0.0f32; 3])
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::InvalidDataLength)
    {
        return Err(String::from(
            "Memory 注入の端数スライスが InvalidDataLength になりません",
        ));
    }

    let null_opts = AudioCaptureOptions::new().with_target(CaptureTarget::Null);
    let mut null_stream = AudioCaptureStream::create(&null_opts)
        .map_err(|_| String::from("Null 録音ストリーム作成に失敗しました"))?;
    if null_stream
        .inject_memory_device_frames_f32(&[0.0f32; 2])
        .err()
        .map(|e| e.kind())
        != Some(AudioErrorKind::InvalidParameter)
    {
        return Err(String::from("Null ターゲットへの波形注入が拒否されません"));
    }

    Ok(())
}

fn check_capture_ring_mode(channels: u16) -> Result<(), String> {
    let ch = channels as usize;
    let ring = CaptureRingBuffer::create(channels, 5)
        .map_err(|_| String::from("CaptureRingBuffer 生成に失敗しました"))?;
    if ring.channels() != channels || ring.capacity_frames() != 8 {
        return Err(String::from("CaptureRingBuffer 容量切り上げが不正です"));
    }

    // 端数付きスライスは整数フレーム単位で切り捨ててチャンネルずれを起こさない
    let mut unaligned = vec![0.25f32; 3usize.saturating_mul(ch).saturating_add(1)];
    if ch == 1 {
        unaligned.push(0.5f32);
    }
    let expected_frames = unaligned.len() / ch;
    let pushed = ring.push_frames_f32(&unaligned);
    if pushed != expected_frames || ring.available_read_frames() != expected_frames {
        return Err(String::from("端数スライス書き込みのフレーム境界が不正です"));
    }
    ring.clear();

    let mut fill_data = vec![0.0f32; 10usize.saturating_mul(ch)];
    for (idx, dst) in fill_data.iter_mut().enumerate() {
        *dst = ((idx as f32) * 0.02f32).min(0.95f32);
    }
    let wrote = ring.push_frames_f32(&fill_data);
    let expected_total_written = (expected_frames as u64).saturating_add(8);
    if wrote != 8
        || ring.overrun_frames() != 2
        || ring.total_written_frames() != expected_total_written
    {
        return Err(format!(
            "満杯時オーバーラン計上が不正: wrote={wrote}, overrun={}, total_written={}",
            ring.overrun_frames(),
            ring.total_written_frames()
        ));
    }

    let mut read_partial = vec![0.0f32; 5usize.saturating_mul(ch)];
    if ring.read_frames_f32(&mut read_partial) != 5 || ring.total_read_frames() != 5 {
        return Err(String::from("部分読み出し数が不正です"));
    }

    let wrap_i16 = vec![16_384i16; 5usize.saturating_mul(ch)];
    if ring.push_frames_i16(&wrap_i16) != 5 {
        return Err(String::from("ラップアラウンド i16 書き込み数が不正です"));
    }
    let mut out_all_i16 = vec![0i16; 8usize.saturating_mul(ch)];
    if ring.read_frames_i16(&mut out_all_i16) != 8 {
        return Err(String::from("ラップアラウンド i16 読み出し数が不正です"));
    }
    let tail_start = 3usize.saturating_mul(ch);
    if let Some(tail) = out_all_i16.get(tail_start..) {
        let expected_i16 = sample_f32_to_i16(sample_i16_to_f32(16_384i16));
        for &val in tail {
            if val != expected_i16 {
                return Err(String::from("i16 往復変換値が一致しません"));
            }
        }
    } else {
        return Err(String::from("i16 後半スライス取得に失敗しました"));
    }

    // サニタイズ確認
    let dirty = vec![f32::NAN; ch];
    let _ = ring.push_frames_f32(&dirty);
    let mut clean_out = vec![1.0f32; ch];
    let _ = ring.read_frames_f32(&mut clean_out);
    for &v in clean_out.iter() {
        if v.to_bits() != 0 {
            return Err(String::from(
                "CaptureRingBuffer の NaN 無音化に失敗しました",
            ));
        }
    }
    Ok(())
}

pub fn test_capture_ring_single_and_multithread() -> Result<(), String> {
    check_capture_ring_mode(1)?;
    check_capture_ring_mode(2)?;
    check_capture_ring_mode(4)?;

    const TOTAL_FRAMES: usize = 50_000;
    const CHUNK_FRAMES: usize = 64;
    let ring = Arc::new(
        CaptureRingBuffer::create(2, 256)
            .map_err(|_| String::from("並行テスト用 CaptureRingBuffer 作成失敗"))?,
    );
    let producer_ring = Arc::clone(&ring);

    let producer = spawn_thread(move || {
        let mut buf: Vec<f32> = vec![0.0f32; CHUNK_FRAMES.saturating_mul(2)];
        let mut sent = 0usize;
        while sent < TOTAL_FRAMES {
            let batch = TOTAL_FRAMES.saturating_sub(sent).min(CHUNK_FRAMES);
            let sample_len = batch.saturating_mul(2);
            let Some(slice) = buf.get_mut(..sample_len) else {
                break;
            };
            for (i, pair) in slice.chunks_exact_mut(2).enumerate() {
                let seq = sent.saturating_add(i) as u32;
                let left = (seq as f32) / (TOTAL_FRAMES as f32);
                let right =
                    -(((seq ^ 0x1555u32) % TOTAL_FRAMES as u32) as f32) / (TOTAL_FRAMES as f32);
                if let Some(l) = pair.first_mut() {
                    *l = left;
                }
                if let Some(r) = pair.get_mut(1) {
                    *r = right;
                }
            }
            let mut offset = 0usize;
            while offset < batch {
                let start = offset.saturating_mul(2);
                let Some(rem) = slice.get(start..) else {
                    break;
                };
                let n = producer_ring.push_frames_f32(rem);
                if n == 0 {
                    sleep_ms(0);
                } else {
                    offset = offset.saturating_add(n);
                }
            }
            sent = sent.saturating_add(batch);
        }
    })
    .ok_or_else(|| String::from("録音プロデューサスレッドの起動に失敗しました"))?;

    let mut recv_buf: Vec<f32> = vec![0.0f32; CHUNK_FRAMES.saturating_mul(2)];
    let mut received = 0usize;
    let mut mismatch: Option<String> = None;

    while received < TOTAL_FRAMES {
        let n = ring.read_frames_f32(&mut recv_buf);
        if n == 0 {
            sleep_ms(0);
            continue;
        }
        let sample_len = n.saturating_mul(2);
        if let Some(slice) = recv_buf.get(..sample_len) {
            for pair in slice.chunks_exact(2) {
                let seq = received as u32;
                let expected_l = ((seq as f32) / (TOTAL_FRAMES as f32)).to_bits();
                let expected_r = (-(((seq ^ 0x1555u32) % TOTAL_FRAMES as u32) as f32)
                    / (TOTAL_FRAMES as f32))
                    .to_bits();
                let exp_l_norm = if expected_l == 0x8000_0000 {
                    0
                } else {
                    expected_l
                };
                let exp_r_norm = if expected_r == 0x8000_0000 {
                    0
                } else {
                    expected_r
                };
                let got_l = pair.first().map(|v| v.to_bits()).unwrap_or(0);
                let got_r = pair.get(1).map(|v| v.to_bits()).unwrap_or(0);
                if (got_l != exp_l_norm || got_r != exp_r_norm) && mismatch.is_none() {
                    mismatch = Some(format!(
                        "CaptureRingBuffer 並行不一致: frame={received}, exp=({exp_l_norm:#x},{exp_r_norm:#x}), got=({got_l:#x},{got_r:#x})"
                    ));
                }
                received = received.saturating_add(1);
            }
        }
    }

    producer.join();
    if let Some(err) = mismatch {
        return Err(err);
    }
    if received != TOTAL_FRAMES || ring.available_read_frames() != 0 {
        return Err(String::from(
            "CaptureRingBuffer 並行送受信件数が一致しません",
        ));
    }
    Ok(())
}

fn run_capture_scenario(
    dev_input: &[f32],
    app_rate: u32,
    app_ch: u16,
    chunk_size: usize,
) -> Result<(Vec<f32>, Vec<i16>), String> {
    let opts = AudioCaptureOptions::new()
        .with_sample_rate(app_rate)
        .with_channels(app_ch)
        .with_buffer_frames(8_192)
        .with_target(CaptureTarget::Memory)
        .with_simulated_device_format(48_000, 2);

    let mut stream = AudioCaptureStream::create(&opts)
        .map_err(|_| String::from("録音シナリオストリーム生成に失敗しました"))?;
    let total_dev_frames = dev_input.len() / 2;
    let _ = stream
        .inject_memory_device_frames_f32(dev_input)
        .map_err(|_| String::from("デバイス波形注入に失敗しました"))?;

    let mut pumped = 0usize;
    while pumped < total_dev_frames {
        let req = total_dev_frames.saturating_sub(pumped).min(chunk_size);
        let n = stream
            .pump_device_frames(req)
            .map_err(|_| String::from("録音ポンプ処理に失敗しました"))?;
        if n == 0 {
            break;
        }
        pumped = pumped.saturating_add(n);
    }
    if pumped != total_dev_frames || stream.pending_memory_device_frames() != 0 {
        return Err(String::from("全デバイスフレームが消費されませんでした"));
    }

    let app_frames = stream.available_read_frames();
    let app_samples = app_frames.saturating_mul(app_ch as usize);
    let mut out_f32 = vec![0.0f32; app_samples];
    let read_f32 = stream
        .read_frames_f32(&mut out_f32)
        .map_err(|_| String::from("録音 f32 読み出しに失敗しました"))?;
    if read_f32 != app_frames {
        return Err(String::from("録音 f32 読み出しフレーム数が不足しています"));
    }

    // 同一波形で i16 読み出しも取得
    let mut stream_i16 = AudioCaptureStream::create(&opts)
        .map_err(|_| String::from("録音 i16 シナリオストリーム生成に失敗しました"))?;
    let _ = stream_i16
        .inject_memory_device_frames_f32(dev_input)
        .map_err(|_| String::from("i16 検証用波形注入に失敗しました"))?;
    let _ = stream_i16
        .pump_device_frames(total_dev_frames)
        .map_err(|_| String::from("i16 検証用ポンプに失敗しました"))?;
    let mut out_i16 = vec![0i16; app_samples];
    let read_i16 = stream_i16
        .read_frames_i16(&mut out_i16)
        .map_err(|_| String::from("録音 i16 読み出しに失敗しました"))?;
    if read_i16 != app_frames {
        return Err(String::from("録音 i16 読み出しフレーム数が不足しています"));
    }
    Ok((out_f32, out_i16))
}

pub fn test_capture_resampler_chunk_invariance_and_zero_ulp() -> Result<(), String> {
    const DEV_RATE: u32 = 48_000;
    const DEV_FRAMES: usize = 4_800;

    let mut dev_wave = Vec::with_capacity(DEV_FRAMES.saturating_mul(2));
    let step_l = MathF::TAU * 440.0f32 / (DEV_RATE as f32);
    let step_r = MathF::TAU * 880.0f32 / (DEV_RATE as f32);
    for i in 0..DEV_FRAMES {
        dev_wave.push(0.45f32 * MathF::sin(step_l * (i as f32)));
        dev_wave.push(0.35f32 * MathF::sin(step_r * (i as f32)));
    }

    let (bulk_16k, bulk_16k_i16) = run_capture_scenario(&dev_wave, 16_000, 1, DEV_FRAMES)?;
    let (chunk_16k, _) = run_capture_scenario(&dev_wave, 16_000, 1, 73)?;
    if bulk_16k.len() != chunk_16k.len() {
        return Err(format!(
            "16kHz 分割ポンプ出力長不一致: bulk={}, chunk={}",
            bulk_16k.len(),
            chunk_16k.len()
        ));
    }
    for (a, b) in bulk_16k.iter().zip(chunk_16k.iter()) {
        if a.to_bits() != b.to_bits() {
            return Err(String::from(
                "16kHz 一括ポンプと 73 フレーム分割ポンプのビット列が一致しません",
            ));
        }
    }

    let (bulk_44k1, _) = run_capture_scenario(&dev_wave, 44_100, 2, DEV_FRAMES)?;
    let (chunk_44k1, _) = run_capture_scenario(&dev_wave, 44_100, 2, 73)?;
    if bulk_44k1.len() != chunk_44k1.len() {
        return Err(String::from("44.1kHz 分割ポンプ出力長が一致しません"));
    }
    for (a, b) in bulk_44k1.iter().zip(chunk_44k1.iter()) {
        if a.to_bits() != b.to_bits() {
            return Err(String::from(
                "44.1kHz 一括ポンプと 73 フレーム分割ポンプのビット列が一致しません",
            ));
        }
    }

    let bytes_16k_f32 = samples_f32_to_le_bytes(&bulk_16k);
    let crc_16k_f32 = Crc32::hash_to_u32(&bytes_16k_f32);
    let xxh_16k_f32 = XxHash64::hash_to_u64(&bytes_16k_f32);

    let bytes_16k_i16 = samples_i16_to_le_bytes(&bulk_16k_i16);
    let crc_16k_i16 = Crc32::hash_to_u32(&bytes_16k_i16);
    let xxh_16k_i16 = XxHash64::hash_to_u64(&bytes_16k_i16);

    let bytes_44k1_f32 = samples_f32_to_le_bytes(&bulk_44k1);
    let crc_44k1_f32 = Crc32::hash_to_u32(&bytes_44k1_f32);
    let xxh_44k1_f32 = XxHash64::hash_to_u64(&bytes_44k1_f32);

    if EXPECTED_CAP_16K_F32_CRC32 == 0
        || EXPECTED_CAP_16K_F32_XXH64 == 0
        || EXPECTED_CAP_16K_I16_CRC32 == 0
        || EXPECTED_CAP_16K_I16_XXH64 == 0
        || EXPECTED_CAP_44K1_F32_CRC32 == 0
        || EXPECTED_CAP_44K1_F32_XXH64 == 0
    {
        return Err(format!(
            "CAPTURE_DIGEST_INIT 16k_f32=({crc_16k_f32:#010x},{xxh_16k_f32:#018x}) 16k_i16=({crc_16k_i16:#010x},{xxh_16k_i16:#018x}) 44k1_f32=({crc_44k1_f32:#010x},{xxh_44k1_f32:#018x})"
        ));
    }

    if crc_16k_f32 != EXPECTED_CAP_16K_F32_CRC32
        || xxh_16k_f32 != EXPECTED_CAP_16K_F32_XXH64
        || crc_16k_i16 != EXPECTED_CAP_16K_I16_CRC32
        || xxh_16k_i16 != EXPECTED_CAP_16K_I16_XXH64
        || crc_44k1_f32 != EXPECTED_CAP_44K1_F32_CRC32
        || xxh_44k1_f32 != EXPECTED_CAP_44K1_F32_XXH64
    {
        return Err(format!(
            "録音 0 ULP ダイジェスト不一致: 16k_f32=({crc_16k_f32:#010x},{xxh_16k_f32:#018x}) 16k_i16=({crc_16k_i16:#010x},{xxh_16k_i16:#018x}) 44k1_f32=({crc_44k1_f32:#010x},{xxh_44k1_f32:#018x})"
        ));
    }

    Ok(())
}
