use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{AudioError, AudioErrorKind};
use crate::quota::AudioQuota;

const Q32_ONE: u64 = 1u64 << 32;
const Q32_FRAC_MASK: u64 = Q32_ONE - 1;
const INV_Q32_ONE_F64: f64 = 1.0 / 4_294_967_296.0;

/// 1 フレーム分のチャンネル変換を決定論的に実行します。
pub fn map_frame_channels(src_frame: &[f32], dst_frame: &mut [f32]) {
    let src_ch = src_frame.len();
    let dst_ch = dst_frame.len();
    if dst_ch == 0 {
        return;
    }
    if src_ch == 0 {
        for dst in dst_frame.iter_mut() {
            *dst = f32::from_bits(0);
        }
        return;
    }
    if src_ch == dst_ch {
        dst_frame.copy_from_slice(src_frame);
        return;
    }
    if src_ch == 1 {
        let mono = src_frame.first().copied().unwrap_or(0.0);
        for dst in dst_frame.iter_mut() {
            *dst = mono;
        }
        return;
    }
    if src_ch == 2 && dst_ch == 1 {
        let left = src_frame.first().copied().unwrap_or(0.0);
        let right = src_frame.get(1).copied().unwrap_or(0.0);
        if let Some(dst) = dst_frame.first_mut() {
            *dst = 0.5f32 * (left + right);
        }
        return;
    }
    if src_ch == 2 {
        let left = src_frame.first().copied().unwrap_or(0.0);
        let right = src_frame.get(1).copied().unwrap_or(0.0);
        if let Some(dst) = dst_frame.first_mut() {
            *dst = left;
        }
        if let Some(dst) = dst_frame.get_mut(1) {
            *dst = right;
        }
        for dst in dst_frame.iter_mut().skip(2) {
            *dst = f32::from_bits(0);
        }
        return;
    }
    if dst_ch == 1 {
        let mut sum = 0.0f32;
        for &s in src_frame.iter() {
            sum += s;
        }
        if let Some(dst) = dst_frame.first_mut() {
            *dst = sum / (src_ch as f32);
        }
        return;
    }
    if dst_ch == 2 {
        let left = src_frame.first().copied().unwrap_or(0.0);
        let right = src_frame.get(1).copied().unwrap_or(left);
        if let Some(dst) = dst_frame.first_mut() {
            *dst = left;
        }
        if let Some(dst) = dst_frame.get_mut(1) {
            *dst = right;
        }
        return;
    }
    for (idx, dst) in dst_frame.iter_mut().enumerate() {
        *dst = src_frame.get(idx).copied().unwrap_or(0.0);
    }
}

/// 64-bit Q32.32 固定小数点位相＋事前確保履歴フレームによるストリーミング補間リサンプラです。
pub struct StreamingResampler {
    src_rate: u32,
    dst_rate: u32,
    channels: usize,
    step_q32: u64,
    phase_q32: u64,
    prev_frame: Vec<f32>,
    curr_frame: Vec<f32>,
    initialized: bool,
}

impl StreamingResampler {
    /// 既定クォータでリサンプラを構築します。
    pub fn create(src_rate: u32, dst_rate: u32, channels: u16) -> Result<Self, AudioError> {
        let quota = AudioQuota::new();
        Self::create_with_quota(src_rate, dst_rate, channels, &quota)
    }

    /// 指定クォータでリサンプラを構築します。
    pub fn create_with_quota(
        src_rate: u32,
        dst_rate: u32,
        channels: u16,
        quota: &AudioQuota,
    ) -> Result<Self, AudioError> {
        quota.validate_sample_rate(src_rate)?;
        quota.validate_sample_rate(dst_rate)?;
        quota.validate_channels(channels)?;

        let step_num = (src_rate as u128)
            .checked_shl(32)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
        let step_raw = step_num / (dst_rate as u128);
        let step_q32 = u64::try_from(step_raw)
            .map_err(|_| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;

        let ch = channels as usize;
        Ok(Self {
            src_rate,
            dst_rate,
            channels: ch,
            step_q32,
            phase_q32: 0,
            prev_frame: vec![f32::from_bits(0); ch],
            curr_frame: vec![f32::from_bits(0); ch],
            initialized: false,
        })
    }

    /// 等倍パススルーモードかどうかを返します。
    pub const fn is_passthrough(&self) -> bool {
        self.src_rate == self.dst_rate
    }

    /// 内部状態・位相をリセットします。
    pub fn reset(&mut self) {
        self.phase_q32 = 0;
        self.initialized = false;
        for dst in self.prev_frame.iter_mut() {
            *dst = f32::from_bits(0);
        }
        for dst in self.curr_frame.iter_mut() {
            *dst = f32::from_bits(0);
        }
    }

    /// 出力 1 フレームを生成します（入力不足時は `false` を返します）。
    pub fn next_frame<F>(&mut self, out_frame: &mut [f32], mut pull_src_frame: F) -> bool
    where
        F: FnMut(&mut [f32]) -> bool,
    {
        if self.is_passthrough() {
            return pull_src_frame(out_frame);
        }
        if self.channels == 0 {
            return false;
        }

        if !self.initialized {
            if !pull_src_frame(&mut self.prev_frame) {
                return false;
            }
            if !pull_src_frame(&mut self.curr_frame) {
                self.curr_frame.copy_from_slice(&self.prev_frame);
            }
            self.phase_q32 = 0;
            self.initialized = true;
        }

        while self.phase_q32 >= Q32_ONE {
            self.prev_frame.copy_from_slice(&self.curr_frame);
            if !pull_src_frame(&mut self.curr_frame) {
                return false;
            }
            self.phase_q32 = self.phase_q32.wrapping_sub(Q32_ONE);
        }

        let frac_bits = self.phase_q32 & Q32_FRAC_MASK;
        let frac = ((frac_bits as f64) * INV_Q32_ONE_F64) as f32;
        for ((dst, &s0), &s1) in out_frame
            .iter_mut()
            .zip(self.prev_frame.iter())
            .zip(self.curr_frame.iter())
        {
            *dst = MathF::fma(frac, s1 - s0, s0);
        }

        self.phase_q32 = self.phase_q32.saturating_add(self.step_q32);
        true
    }
}
