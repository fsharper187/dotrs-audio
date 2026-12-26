use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Threading::{sleep_ms, spawn_thread};
use dotrs_audio::{PcmRingBuffer, sample_i16_to_f32};

fn check_wraparound_for_channels(channels: u16) -> Result<(), String> {
    let ch = channels as usize;
    let ring = PcmRingBuffer::create(channels, 5)
        .map_err(|_| String::from("リングバッファ生成に失敗しました"))?;
    if ring.capacity_frames() != 8 || ring.channels() != channels {
        return Err(format!(
            "容量切り上げ不正: ch={channels}, cap={}",
            ring.capacity_frames()
        ));
    }
    if ring.available_read_frames() != 0 || ring.available_write_frames() != 8 {
        return Err(String::from("初期水位が不正です"));
    }

    let mut frame_in = vec![0.0f32; 10usize.saturating_mul(ch)];
    for (idx, dst) in frame_in.iter_mut().enumerate() {
        *dst = (idx as f32) * 0.01f32;
    }

    let wrote_first = ring.write_frames_f32(&frame_in);
    if wrote_first != 8 {
        return Err(format!("満杯時の書き込みフレーム数が不正: {wrote_first}"));
    }
    if ring.available_read_frames() != 8
        || ring.available_write_frames() != 0
        || ring.fill_ratio().to_bits() != 1.0f32.to_bits()
    {
        return Err(String::from("満杯時の水位照会が不正です"));
    }
    if ring.write_frames_f32(&frame_in) != 0 {
        return Err(String::from("満杯時に追加書き込みできています"));
    }

    let mut half_out = vec![0.0f32; 5usize.saturating_mul(ch)];
    let read_first = ring.read_frames_f32(&mut half_out);
    if read_first != 5 || ring.available_read_frames() != 3 || ring.available_write_frames() != 5 {
        return Err(String::from("部分読み出し後の水位が不正です"));
    }

    let mut wrap_in = vec![0.0f32; 5usize.saturating_mul(ch)];
    for (idx, dst) in wrap_in.iter_mut().enumerate() {
        *dst = 1.0f32 - (idx as f32) * 0.01f32;
    }
    let wrote_wrap = ring.write_frames_f32(&wrap_in);
    if wrote_wrap != 5 || ring.available_read_frames() != 8 {
        return Err(String::from("ラップアラウンド書き込み数が不正です"));
    }

    let mut full_out = vec![0.0f32; 8usize.saturating_mul(ch)];
    let read_wrap = ring.read_frames_f32(&mut full_out);
    if read_wrap != 8 || ring.available_read_frames() != 0 {
        return Err(String::from("ラップアラウンド読み出し数が不正です"));
    }

    let tail_start = 5usize.saturating_mul(ch);
    let tail_end = 8usize.saturating_mul(ch);
    let expected_head = frame_in
        .get(tail_start..tail_end)
        .ok_or_else(|| String::from("期待値スライス取得に失敗しました"))?;
    let actual_head = full_out
        .get(..3usize.saturating_mul(ch))
        .ok_or_else(|| String::from("実測値スライス取得に失敗しました"))?;
    for (a, b) in actual_head.iter().zip(expected_head.iter()) {
        if a.to_bits() != b.to_bits() {
            return Err(String::from("ラップ前半のビット列が一致しません"));
        }
    }
    let actual_tail = full_out
        .get(3usize.saturating_mul(ch)..)
        .ok_or_else(|| String::from("実測値後半スライス取得に失敗しました"))?;
    for (a, b) in actual_tail.iter().zip(wrap_in.iter()) {
        if a.to_bits() != b.to_bits() {
            return Err(String::from("ラップ後半のビット列が一致しません"));
        }
    }

    let i16_in = vec![16_384i16; 2usize.saturating_mul(ch)];
    if ring.write_frames_i16(&i16_in) != 2 {
        return Err(String::from("i16 書き込みフレーム数が不正です"));
    }
    let mut i16_out = vec![0.0f32; 2usize.saturating_mul(ch)];
    if ring.read_frames_f32(&mut i16_out) != 2 {
        return Err(String::from("i16 読み出しフレーム数が不正です"));
    }
    let expected_sample = sample_i16_to_f32(16_384i16).to_bits();
    for &v in i16_out.iter() {
        if v.to_bits() != expected_sample {
            return Err(String::from("i16 変換サンプルのビット列が一致しません"));
        }
    }

    let _ = ring.write_frames_f32(&wrap_in);
    ring.clear();
    if ring.available_read_frames() != 0 || ring.available_write_frames() != 8 {
        return Err(String::from("clear 後にバッファが空になっていません"));
    }
    Ok(())
}

pub fn test_ring_single_thread_modes() -> Result<(), String> {
    check_wraparound_for_channels(1)?;
    check_wraparound_for_channels(2)?;
    check_wraparound_for_channels(4)?;
    Ok(())
}

pub fn test_ring_multithread_spsc() -> Result<(), String> {
    const TOTAL_FRAMES: usize = 50_000;
    const CHUNK_FRAMES: usize = 64;

    let ring = Arc::new(
        PcmRingBuffer::create(2, 256)
            .map_err(|_| String::from("並行テスト用リングバッファ生成に失敗しました"))?,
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
                let left = f32::from_bits(seq);
                let right = f32::from_bits(seq ^ 0x5A5A_5A5Au32);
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
                let n = producer_ring.write_frames_f32(rem);
                if n == 0 {
                    sleep_ms(0);
                } else {
                    offset = offset.saturating_add(n);
                }
            }
            sent = sent.saturating_add(batch);
        }
    })
    .ok_or_else(|| String::from("プロデューサスレッドの起動に失敗しました"))?;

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
                let expected_l = seq;
                let expected_r = seq ^ 0x5A5A_5A5Au32;
                let got_l = pair.first().map(|v| v.to_bits()).unwrap_or(0);
                let got_r = pair.get(1).map(|v| v.to_bits()).unwrap_or(0);
                if (got_l != expected_l || got_r != expected_r) && mismatch.is_none() {
                    mismatch = Some(format!(
                        "SPSC ビット不一致: frame={received}, expected=({expected_l:#x},{expected_r:#x}), got=({got_l:#x},{got_r:#x})"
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
    if received != TOTAL_FRAMES {
        return Err(format!("受信フレーム数が不足しています: {received}"));
    }
    if ring.available_read_frames() != 0 {
        return Err(String::from("SPSC 完了後に未読フレームが残存しています"));
    }
    Ok(())
}
