use core::sync::atomic::{AtomicU64, Ordering};

use crate::error::AudioError;
use crate::quota::AudioQuota;
use crate::ring::PcmRingBuffer;

/// 録音用 Safe Lock-Free SPSC リングバッファです（オーバーラン計測付き）。
pub struct CaptureRingBuffer {
    inner: PcmRingBuffer,
    total_written_frames: AtomicU64,
    total_read_frames: AtomicU64,
    overrun_frames: AtomicU64,
}

impl CaptureRingBuffer {
    /// 既定クォータで録音リングバッファを構築します。
    pub fn create(channels: u16, min_frames: usize) -> Result<Self, AudioError> {
        let quota = AudioQuota::new();
        Self::create_with_quota(channels, min_frames, &quota)
    }

    /// 指定クォータで録音リングバッファを構築します（容量は 2 の冪乗へ切り上げ）。
    pub fn create_with_quota(
        channels: u16,
        min_frames: usize,
        quota: &AudioQuota,
    ) -> Result<Self, AudioError> {
        let inner = PcmRingBuffer::create_with_quota(channels, min_frames, quota)?;
        Ok(Self {
            inner,
            total_written_frames: AtomicU64::new(0),
            total_read_frames: AtomicU64::new(0),
            overrun_frames: AtomicU64::new(0),
        })
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.inner.channels()
    }

    /// 実際の容量フレーム数（2 の冪乗）を返します。
    pub const fn capacity_frames(&self) -> usize {
        self.inner.capacity_frames()
    }

    /// 現在読み出し可能なフレーム数を返します。
    pub fn available_read_frames(&self) -> usize {
        self.inner.available_read_frames()
    }

    /// 現在書き込み可能な空きフレーム数を返します。
    pub fn available_write_frames(&self) -> usize {
        self.inner.available_write_frames()
    }

    /// 現在の充填率（`0.0..=1.0`）を返します。
    pub fn fill_ratio(&self) -> f32 {
        self.inner.fill_ratio()
    }

    /// 累計書き込みフレーム数を返します。
    pub fn total_written_frames(&self) -> u64 {
        self.total_written_frames.load(Ordering::Acquire)
    }

    /// 累計読み出しフレーム数を返します。
    pub fn total_read_frames(&self) -> u64 {
        self.total_read_frames.load(Ordering::Acquire)
    }

    /// 累計オーバーラン破棄フレーム数を返します。
    pub fn overrun_frames(&self) -> u64 {
        self.overrun_frames.load(Ordering::Acquire)
    }

    /// オーバーランにより破棄されたフレーム数を加算記録します。
    pub fn record_overrun_frames(&self, dropped_frames: u64) {
        if dropped_frames > 0 {
            self.overrun_frames
                .fetch_add(dropped_frames, Ordering::Release);
        }
    }

    /// インターリーブ `f32` フレームをサニタイズして書き込み、超過分を `overrun_frames` に計上します。
    pub fn push_frames_f32(&self, interleaved: &[f32]) -> usize {
        let ch = self.inner.channels() as usize;
        if ch == 0 {
            return 0;
        }
        let input_frames = interleaved.len() / ch;
        let written = self.inner.write_frames_f32_sanitized(interleaved);
        if written > 0 {
            self.total_written_frames
                .fetch_add(written as u64, Ordering::Release);
        }
        let dropped = input_frames.saturating_sub(written);
        if dropped > 0 {
            self.overrun_frames
                .fetch_add(dropped as u64, Ordering::Release);
        }
        written
    }

    /// インターリーブ `i16` フレームを `f32` 変換して書き込み、超過分を `overrun_frames` に計上します。
    pub fn push_frames_i16(&self, interleaved: &[i16]) -> usize {
        let ch = self.inner.channels() as usize;
        if ch == 0 {
            return 0;
        }
        let input_frames = interleaved.len() / ch;
        let written = self.inner.write_frames_i16(interleaved);
        if written > 0 {
            self.total_written_frames
                .fetch_add(written as u64, Ordering::Release);
        }
        let dropped = input_frames.saturating_sub(written);
        if dropped > 0 {
            self.overrun_frames
                .fetch_add(dropped as u64, Ordering::Release);
        }
        written
    }

    /// インターリーブ `f32` フレームをロックフリーで読み出し、読めたフレーム数を返します。
    pub fn read_frames_f32(&self, out_interleaved: &mut [f32]) -> usize {
        let read = self.inner.read_frames_f32(out_interleaved);
        if read > 0 {
            self.total_read_frames
                .fetch_add(read as u64, Ordering::Release);
        }
        read
    }

    /// インターリーブ `i16` フレームを決定論変換してロックフリーで読み出します。
    pub fn read_frames_i16(&self, out_interleaved: &mut [i16]) -> usize {
        let read = self.inner.read_frames_i16(out_interleaved);
        if read > 0 {
            self.total_read_frames
                .fetch_add(read as u64, Ordering::Release);
        }
        read
    }

    /// 読み出し位置を進めてバッファ内の未読データを空にします。
    pub fn clear(&self) {
        self.inner.clear();
    }
}
