use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::error::{AudioError, AudioErrorKind};
use crate::format::{sample_f32_to_i16, sample_i16_to_f32};
use crate::quota::AudioQuota;
use crate::safety::sanitize_sample_f32;

enum RingStorage {
    StereoPacked(Box<[AtomicU64]>),
    Flat(Box<[AtomicU32]>),
}

fn build_atomic_u64_slice(len: usize) -> Box<[AtomicU64]> {
    let mut vec = Vec::with_capacity(len);
    for _ in 0..len {
        vec.push(AtomicU64::new(0));
    }
    vec.into_boxed_slice()
}

fn build_atomic_u32_slice(len: usize) -> Box<[AtomicU32]> {
    let mut vec = Vec::with_capacity(len);
    for _ in 0..len {
        vec.push(AtomicU32::new(0));
    }
    vec.into_boxed_slice()
}

/// Safe Lock-Free SPSC PCM リングバッファです。
pub struct PcmRingBuffer {
    channels: u16,
    capacity_frames: usize,
    mask: usize,
    storage: RingStorage,
    write_pos: AtomicUsize,
    read_pos: AtomicUsize,
}

impl PcmRingBuffer {
    /// 既定クォータでリングバッファを構築します。
    pub fn create(channels: u16, min_frames: usize) -> Result<Self, AudioError> {
        let quota = AudioQuota::new();
        Self::create_with_quota(channels, min_frames, &quota)
    }

    /// 指定クォータでリングバッファを構築します（容量は 2 の冪乗へ切り上げ）。
    pub fn create_with_quota(
        channels: u16,
        min_frames: usize,
        quota: &AudioQuota,
    ) -> Result<Self, AudioError> {
        quota.validate_channels(channels)?;
        quota.validate_ring_frames(min_frames)?;

        let capacity_frames = min_frames
            .checked_next_power_of_two()
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
        quota.validate_ring_frames(capacity_frames)?;

        let storage = if channels == 2 {
            RingStorage::StereoPacked(build_atomic_u64_slice(capacity_frames))
        } else {
            let total_slots = capacity_frames
                .checked_mul(channels as usize)
                .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
            RingStorage::Flat(build_atomic_u32_slice(total_slots))
        };

        Ok(Self {
            channels,
            capacity_frames,
            mask: capacity_frames.wrapping_sub(1),
            storage,
            write_pos: AtomicUsize::new(0),
            read_pos: AtomicUsize::new(0),
        })
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 実際の容量フレーム数（2 の冪乗）を返します。
    pub const fn capacity_frames(&self) -> usize {
        self.capacity_frames
    }

    /// 現在読み出し可能なフレーム数を返します。
    pub fn available_read_frames(&self) -> usize {
        let write = self.write_pos.load(Ordering::Acquire);
        let read = self.read_pos.load(Ordering::Acquire);
        write.wrapping_sub(read).min(self.capacity_frames)
    }

    /// 現在書き込み可能な空きフレーム数を返します。
    pub fn available_write_frames(&self) -> usize {
        self.capacity_frames
            .saturating_sub(self.available_read_frames())
    }

    /// 現在の充填率（`0.0..=1.0`）を返します。
    pub fn fill_ratio(&self) -> f32 {
        if self.capacity_frames == 0 {
            return 0.0;
        }
        (self.available_read_frames() as f32) / (self.capacity_frames as f32)
    }

    /// インターリーブ `f32` フレームをロックフリーで書き込み、書けたフレーム数を返します。
    pub fn write_frames_f32(&self, interleaved: &[f32]) -> usize {
        let ch = self.channels as usize;
        if ch == 0 {
            return 0;
        }
        let input_frames = interleaved.len() / ch;
        let write = self.write_pos.load(Ordering::Relaxed);
        let read = self.read_pos.load(Ordering::Acquire);
        let used = write.wrapping_sub(read).min(self.capacity_frames);
        let free = self.capacity_frames.saturating_sub(used);
        let to_write = input_frames.min(free);
        if to_write == 0 {
            return 0;
        }

        let mut offset = 0usize;
        match &self.storage {
            RingStorage::StereoPacked(slots) => {
                for frame in interleaved.chunks_exact(2).take(to_write) {
                    let (Some(&left), Some(&right)) = (frame.first(), frame.get(1)) else {
                        break;
                    };
                    let packed = (left.to_bits() as u64) | ((right.to_bits() as u64) << 32);
                    let slot_idx = write.wrapping_add(offset) & self.mask;
                    if let Some(slot) = slots.get(slot_idx) {
                        slot.store(packed, Ordering::Relaxed);
                        offset = offset.wrapping_add(1);
                    } else {
                        break;
                    }
                }
            }
            RingStorage::Flat(slots) => {
                for frame in interleaved.chunks_exact(ch).take(to_write) {
                    let frame_idx = write.wrapping_add(offset) & self.mask;
                    let base = frame_idx.saturating_mul(ch);
                    for (c, &sample) in frame.iter().enumerate() {
                        if let Some(slot) = slots.get(base.saturating_add(c)) {
                            slot.store(sample.to_bits(), Ordering::Relaxed);
                        }
                    }
                    offset = offset.wrapping_add(1);
                }
            }
        }

        self.write_pos
            .store(write.wrapping_add(offset), Ordering::Release);
        offset
    }

    /// インターリーブ `f32` フレームをサニタイズしてロックフリーで書き込みます。
    pub(crate) fn write_frames_f32_sanitized(&self, interleaved: &[f32]) -> usize {
        let ch = self.channels as usize;
        if ch == 0 {
            return 0;
        }
        let input_frames = interleaved.len() / ch;
        let write = self.write_pos.load(Ordering::Relaxed);
        let read = self.read_pos.load(Ordering::Acquire);
        let used = write.wrapping_sub(read).min(self.capacity_frames);
        let free = self.capacity_frames.saturating_sub(used);
        let to_write = input_frames.min(free);
        if to_write == 0 {
            return 0;
        }

        let mut offset = 0usize;
        match &self.storage {
            RingStorage::StereoPacked(slots) => {
                for frame in interleaved.chunks_exact(2).take(to_write) {
                    let (Some(&left), Some(&right)) = (frame.first(), frame.get(1)) else {
                        break;
                    };
                    let clean_l = sanitize_sample_f32(left);
                    let clean_r = sanitize_sample_f32(right);
                    let packed = (clean_l.to_bits() as u64) | ((clean_r.to_bits() as u64) << 32);
                    let slot_idx = write.wrapping_add(offset) & self.mask;
                    if let Some(slot) = slots.get(slot_idx) {
                        slot.store(packed, Ordering::Relaxed);
                        offset = offset.wrapping_add(1);
                    } else {
                        break;
                    }
                }
            }
            RingStorage::Flat(slots) => {
                for frame in interleaved.chunks_exact(ch).take(to_write) {
                    let frame_idx = write.wrapping_add(offset) & self.mask;
                    let base = frame_idx.saturating_mul(ch);
                    for (c, &sample) in frame.iter().enumerate() {
                        let clean = sanitize_sample_f32(sample);
                        if let Some(slot) = slots.get(base.saturating_add(c)) {
                            slot.store(clean.to_bits(), Ordering::Relaxed);
                        }
                    }
                    offset = offset.wrapping_add(1);
                }
            }
        }

        self.write_pos
            .store(write.wrapping_add(offset), Ordering::Release);
        offset
    }

    /// インターリーブ `i16` フレームを `f32` へ変換してロックフリーで書き込みます。
    pub fn write_frames_i16(&self, interleaved: &[i16]) -> usize {
        let ch = self.channels as usize;
        if ch == 0 {
            return 0;
        }
        let input_frames = interleaved.len() / ch;
        let write = self.write_pos.load(Ordering::Relaxed);
        let read = self.read_pos.load(Ordering::Acquire);
        let used = write.wrapping_sub(read).min(self.capacity_frames);
        let free = self.capacity_frames.saturating_sub(used);
        let to_write = input_frames.min(free);
        if to_write == 0 {
            return 0;
        }

        let mut offset = 0usize;
        match &self.storage {
            RingStorage::StereoPacked(slots) => {
                for frame in interleaved.chunks_exact(2).take(to_write) {
                    let (Some(&left_i16), Some(&right_i16)) = (frame.first(), frame.get(1)) else {
                        break;
                    };
                    let left = sample_i16_to_f32(left_i16);
                    let right = sample_i16_to_f32(right_i16);
                    let packed = (left.to_bits() as u64) | ((right.to_bits() as u64) << 32);
                    let slot_idx = write.wrapping_add(offset) & self.mask;
                    if let Some(slot) = slots.get(slot_idx) {
                        slot.store(packed, Ordering::Relaxed);
                        offset = offset.wrapping_add(1);
                    } else {
                        break;
                    }
                }
            }
            RingStorage::Flat(slots) => {
                for frame in interleaved.chunks_exact(ch).take(to_write) {
                    let frame_idx = write.wrapping_add(offset) & self.mask;
                    let base = frame_idx.saturating_mul(ch);
                    for (c, &sample_i16) in frame.iter().enumerate() {
                        let sample = sample_i16_to_f32(sample_i16);
                        if let Some(slot) = slots.get(base.saturating_add(c)) {
                            slot.store(sample.to_bits(), Ordering::Relaxed);
                        }
                    }
                    offset = offset.wrapping_add(1);
                }
            }
        }

        self.write_pos
            .store(write.wrapping_add(offset), Ordering::Release);
        offset
    }

    /// インターリーブ `f32` フレームをロックフリーで読み出し、読めたフレーム数を返します。
    pub fn read_frames_f32(&self, out_interleaved: &mut [f32]) -> usize {
        let ch = self.channels as usize;
        if ch == 0 {
            return 0;
        }
        let requested_frames = out_interleaved.len() / ch;
        let read = self.read_pos.load(Ordering::Relaxed);
        let write = self.write_pos.load(Ordering::Acquire);
        let available = write.wrapping_sub(read).min(self.capacity_frames);
        let to_read = requested_frames.min(available);
        if to_read == 0 {
            return 0;
        }

        let mut offset = 0usize;
        match &self.storage {
            RingStorage::StereoPacked(slots) => {
                for frame in out_interleaved.chunks_exact_mut(2).take(to_read) {
                    let slot_idx = read.wrapping_add(offset) & self.mask;
                    let Some(slot) = slots.get(slot_idx) else {
                        break;
                    };
                    let packed = slot.load(Ordering::Relaxed);
                    let left = f32::from_bits(packed as u32);
                    let right = f32::from_bits((packed >> 32) as u32);
                    if let Some(dst) = frame.first_mut() {
                        *dst = left;
                    }
                    if let Some(dst) = frame.get_mut(1) {
                        *dst = right;
                    }
                    offset = offset.wrapping_add(1);
                }
            }
            RingStorage::Flat(slots) => {
                for frame in out_interleaved.chunks_exact_mut(ch).take(to_read) {
                    let frame_idx = read.wrapping_add(offset) & self.mask;
                    let base = frame_idx.saturating_mul(ch);
                    for (c, dst) in frame.iter_mut().enumerate() {
                        let bits = slots
                            .get(base.saturating_add(c))
                            .map(|s| s.load(Ordering::Relaxed))
                            .unwrap_or(0);
                        *dst = f32::from_bits(bits);
                    }
                    offset = offset.wrapping_add(1);
                }
            }
        }

        self.read_pos
            .store(read.wrapping_add(offset), Ordering::Release);
        offset
    }

    /// インターリーブ `i16` フレームを決定論変換しつつロックフリーで読み出します。
    pub fn read_frames_i16(&self, out_interleaved: &mut [i16]) -> usize {
        let ch = self.channels as usize;
        if ch == 0 {
            return 0;
        }
        let requested_frames = out_interleaved.len() / ch;
        let read = self.read_pos.load(Ordering::Relaxed);
        let write = self.write_pos.load(Ordering::Acquire);
        let available = write.wrapping_sub(read).min(self.capacity_frames);
        let to_read = requested_frames.min(available);
        if to_read == 0 {
            return 0;
        }

        let mut offset = 0usize;
        match &self.storage {
            RingStorage::StereoPacked(slots) => {
                for frame in out_interleaved.chunks_exact_mut(2).take(to_read) {
                    let slot_idx = read.wrapping_add(offset) & self.mask;
                    let Some(slot) = slots.get(slot_idx) else {
                        break;
                    };
                    let packed = slot.load(Ordering::Relaxed);
                    let left = f32::from_bits(packed as u32);
                    let right = f32::from_bits((packed >> 32) as u32);
                    if let Some(dst) = frame.first_mut() {
                        *dst = sample_f32_to_i16(left);
                    }
                    if let Some(dst) = frame.get_mut(1) {
                        *dst = sample_f32_to_i16(right);
                    }
                    offset = offset.wrapping_add(1);
                }
            }
            RingStorage::Flat(slots) => {
                for frame in out_interleaved.chunks_exact_mut(ch).take(to_read) {
                    let frame_idx = read.wrapping_add(offset) & self.mask;
                    let base = frame_idx.saturating_mul(ch);
                    for (c, dst) in frame.iter_mut().enumerate() {
                        let bits = slots
                            .get(base.saturating_add(c))
                            .map(|s| s.load(Ordering::Relaxed))
                            .unwrap_or(0);
                        *dst = sample_f32_to_i16(f32::from_bits(bits));
                    }
                    offset = offset.wrapping_add(1);
                }
            }
        }

        self.read_pos
            .store(read.wrapping_add(offset), Ordering::Release);
        offset
    }

    /// 読み出し位置を現在の書き込み位置へ合わせ、バッファを空にします。
    pub fn clear(&self) {
        let write = self.write_pos.load(Ordering::Acquire);
        self.read_pos.store(write, Ordering::Release);
    }
}
