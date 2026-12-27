use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{AudioError, AudioErrorKind};
use crate::quota::AudioQuota;

const Q32_ONE: u64 = 1u64 << 32;
const Q32_FRAC_MASK: u64 = Q32_ONE - 1;
const INV_Q32_ONE_F64: f64 = 1.0 / 4_294_967_296.0;

/// 録音向け Push 型ストリーミング Q32.32 固定小数点リサンプラです。
pub struct CaptureResampler {
    src_rate: u32,
    dst_rate: u32,
    channels: usize,
    step_q32: u64,
    phase_q32: u64,
    prev_frame: Vec<f32>,
    out_frame: Vec<f32>,
    has_prev: bool,
}

impl CaptureResampler {
    /// 既定クォータで Push 型リサンプラを構築します。
    pub fn create(src_rate: u32, dst_rate: u32, channels: u16) -> Result<Self, AudioError> {
        let quota = AudioQuota::new();
        Self::create_with_quota(src_rate, dst_rate, channels, &quota)
    }

    /// 指定クォータで Push 型リサンプラを構築します。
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
            out_frame: vec![f32::from_bits(0); ch],
            has_prev: false,
        })
    }

    /// 等倍パススルーモードかどうかを返します。
    pub const fn is_passthrough(&self) -> bool {
        self.src_rate == self.dst_rate
    }

    /// 内部状態・位相をリセットします。
    pub fn reset(&mut self) {
        self.phase_q32 = 0;
        self.has_prev = false;
        for dst in self.prev_frame.iter_mut() {
            *dst = f32::from_bits(0);
        }
        for dst in self.out_frame.iter_mut() {
            *dst = f32::from_bits(0);
        }
    }

    /// 入力 1 フレームを取り込み、生成された出力フレームごとに `on_dst_frame` を呼びます。
    pub fn push_frame<F>(&mut self, src_frame: &[f32], mut on_dst_frame: F)
    where
        F: FnMut(&mut [f32]),
    {
        if self.channels == 0 || src_frame.len() < self.channels {
            return;
        }
        let Some(curr_src) = src_frame.get(..self.channels) else {
            return;
        };

        if self.is_passthrough() {
            self.out_frame.copy_from_slice(curr_src);
            on_dst_frame(&mut self.out_frame);
            return;
        }

        if !self.has_prev {
            self.prev_frame.copy_from_slice(curr_src);
            self.has_prev = true;
            self.out_frame.copy_from_slice(curr_src);
            on_dst_frame(&mut self.out_frame);
            self.phase_q32 = self.step_q32;
            return;
        }

        while self.phase_q32 < Q32_ONE {
            let frac_bits = self.phase_q32 & Q32_FRAC_MASK;
            let frac = ((frac_bits as f64) * INV_Q32_ONE_F64) as f32;
            for ((dst, &s0), &s1) in self
                .out_frame
                .iter_mut()
                .zip(self.prev_frame.iter())
                .zip(curr_src.iter())
            {
                *dst = MathF::fma(frac, s1 - s0, s0);
            }
            on_dst_frame(&mut self.out_frame);
            self.phase_q32 = self.phase_q32.saturating_add(self.step_q32);
        }

        self.phase_q32 = self.phase_q32.wrapping_sub(Q32_ONE);
        self.prev_frame.copy_from_slice(curr_src);

        if self.phase_q32 == 0 {
            self.out_frame.copy_from_slice(&self.prev_frame);
            on_dst_frame(&mut self.out_frame);
            self.phase_q32 = self.step_q32;
        }
    }
}
