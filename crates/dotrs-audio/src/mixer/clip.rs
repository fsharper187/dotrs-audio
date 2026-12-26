use alloc::sync::Arc;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio_core::{
    AudioError, AudioErrorKind, AudioQuota, map_frame_channels, sample_i16_to_f32,
    sanitize_sample_f32,
};
use dotrs_audio_synth::{SynthPatch, render_sfx_mono};

use crate::synth_bridge::map_synth_error;

const Q32_SCALE_F64: f64 = 4_294_967_296.0;
const INV_Q32_SCALE_F64: f64 = 1.0 / 4_294_967_296.0;
const MAX_STEP_WHOLE_FRAMES: f64 = 64.0;

/// 登録済み PCM クリップ識別子です。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ClipId(pub u16);

impl ClipId {
    /// 数値識別子から `ClipId` を構築します。
    pub const fn new(id: u16) -> Self {
        Self(id)
    }

    /// 内部配列インデックスを返します。
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// 生の `u16` 値を返します。
    pub const fn raw(self) -> u16 {
        self.0
    }
}

/// PCM クリップの部分ループ範囲（`[start_frame, end_frame)`）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoopRange {
    start_frame: usize,
    end_frame: usize,
}

impl LoopRange {
    /// `start_frame < end_frame` を検証してループ範囲を構築します。
    pub const fn create(start_frame: usize, end_frame: usize) -> Result<Self, AudioError> {
        if start_frame >= end_frame {
            return Err(AudioError::new(
                AudioErrorKind::InvalidParameter,
                "ループ範囲は start_frame < end_frame である必要があります",
            ));
        }
        Ok(Self {
            start_frame,
            end_frame,
        })
    }

    /// ループ開始フレーム（含む）を返します。
    pub const fn start_frame(self) -> usize {
        self.start_frame
    }

    /// ループ終了フレーム（含まない）を返します。
    pub const fn end_frame(self) -> usize {
        self.end_frame
    }

    /// ループ長（フレーム数）を返します。
    pub const fn len_frames(self) -> usize {
        self.end_frame.saturating_sub(self.start_frame)
    }
}

/// PCM クリップの再生ループモードです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LoopMode {
    /// 終端まで 1 回再生して停止します（既定）。
    #[default]
    OneShot,
    /// 先頭から終端までをシームレスに繰り返し再生します。
    LoopAll,
    /// 指定された `[start_frame, end_frame)` 区間をシームレスに繰り返し再生します。
    LoopRange(LoopRange),
}

impl LoopMode {
    /// SPSC パック用の種別タグと範囲を返します。
    pub(crate) const fn to_raw_parts(self) -> (u8, u32, u32) {
        match self {
            Self::OneShot => (0, 0, 0),
            Self::LoopAll => (1, 0, 0),
            Self::LoopRange(r) => {
                let s = if r.start_frame > (u32::MAX as usize) {
                    u32::MAX
                } else {
                    r.start_frame as u32
                };
                let e = if r.end_frame > (u32::MAX as usize) {
                    u32::MAX
                } else {
                    r.end_frame as u32
                };
                (2, s, e)
            }
        }
    }

    /// SPSC パック値から復元します。
    pub(crate) const fn from_raw_parts(tag: u8, start: u32, end: u32) -> Self {
        match tag {
            1 => Self::LoopAll,
            2 => match LoopRange::create(start as usize, end as usize) {
                Ok(range) => Self::LoopRange(range),
                Err(_) => Self::OneShot,
            },
            _ => Self::OneShot,
        }
    }
}

/// 共有不変（`Arc<[f32]>`）のサニタイズ済み PCM オーディオクリップです。
#[derive(Clone, Debug)]
pub struct PcmClip {
    samples: Arc<[f32]>,
    sample_rate: u32,
    channels: u16,
    frames: usize,
}

impl PcmClip {
    /// `f32` インターリーブ配列からクォータ検証・サニタイズ済みの `PcmClip` を構築します。
    pub fn create_from_f32(
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        quota: &AudioQuota,
    ) -> Result<Self, AudioError> {
        quota.validate_sample_rate(sample_rate)?;
        quota.validate_channels(channels)?;
        quota.validate_clip_samples(samples.len())?;

        let src_ch = channels as usize;
        if src_ch == 0 || samples.len() % src_ch != 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }
        let frames = samples.len() / src_ch;

        if src_ch == 1 || src_ch == 2 {
            let mut clean = Vec::with_capacity(samples.len());
            for &s in samples {
                clean.push(sanitize_sample_f32(s));
            }
            return Ok(Self {
                samples: Arc::from(clean.into_boxed_slice()),
                sample_rate,
                channels,
                frames,
            });
        }

        // 3ch 以上は決定論的にステレオ 2ch へダウンミックスする
        let dst_len = frames
            .checked_mul(2)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
        quota.validate_clip_samples(dst_len)?;
        let mut stereo = Vec::with_capacity(dst_len);
        let mut dst_frame = [0.0f32; 2];
        for src_frame in samples.chunks_exact(src_ch) {
            map_frame_channels(src_frame, &mut dst_frame);
            stereo.push(sanitize_sample_f32(
                dst_frame.first().copied().unwrap_or(0.0f32),
            ));
            stereo.push(sanitize_sample_f32(
                dst_frame.get(1).copied().unwrap_or(0.0f32),
            ));
        }
        Ok(Self {
            samples: Arc::from(stereo.into_boxed_slice()),
            sample_rate,
            channels: 2,
            frames,
        })
    }

    /// `i16` インターリーブ配列からクォータ検証・サニタイズ済みの `PcmClip` を構築します。
    pub fn create_from_i16(
        samples: &[i16],
        sample_rate: u32,
        channels: u16,
        quota: &AudioQuota,
    ) -> Result<Self, AudioError> {
        quota.validate_sample_rate(sample_rate)?;
        quota.validate_channels(channels)?;
        quota.validate_clip_samples(samples.len())?;

        let src_ch = channels as usize;
        if src_ch == 0 || samples.len() % src_ch != 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }

        let mut converted = Vec::with_capacity(samples.len());
        for &s in samples {
            converted.push(sample_i16_to_f32(s));
        }
        Self::create_from_f32(&converted, sample_rate, channels, quota)
    }

    /// `SynthPatch` を事前レンダリングした軽量ワンショット `PcmClip` を構築します。
    pub fn create_from_sfx_patch(
        patch: &SynthPatch,
        sample_rate: u32,
        max_frames: usize,
        quota: &AudioQuota,
    ) -> Result<Self, AudioError> {
        quota.validate_sample_rate(sample_rate)?;
        quota.validate_clip_samples(max_frames)?;
        let mono = render_sfx_mono(patch, sample_rate, max_frames).map_err(map_synth_error)?;
        Self::create_from_f32(&mono, sample_rate, 1, quota)
    }

    /// サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数（`1` または `2`）を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// フレーム数を返します。
    pub const fn frames(&self) -> usize {
        self.frames
    }

    /// 正規化インターリーブ `f32` サンプルスライスを返します。
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// 指定フレームのステレオ値 `(left, right)` を安全取得します。
    pub(crate) fn read_frame_stereo(&self, frame_idx: usize) -> (f32, f32) {
        if frame_idx >= self.frames {
            return (f32::from_bits(0), f32::from_bits(0));
        }
        if self.channels == 1 {
            let s = self.samples.get(frame_idx).copied().unwrap_or(0.0f32);
            (s, s)
        } else {
            let base = frame_idx.saturating_mul(2);
            let l = self.samples.get(base).copied().unwrap_or(0.0f32);
            let r = self
                .samples
                .get(base.saturating_add(1))
                .copied()
                .unwrap_or(0.0f32);
            (l, r)
        }
    }
}

/// 再生ピッチとサンプルレート比から 64-bit Q32.32 ステップ値を算出します。
pub(crate) fn calc_clip_step_q32(
    clip_sample_rate: u32,
    mixer_sample_rate: u32,
    pitch_scale: f32,
) -> u64 {
    if clip_sample_rate == 0 || mixer_sample_rate == 0 {
        return 0;
    }
    let safe_pitch = if pitch_scale.is_finite() && pitch_scale > 0.0f32 {
        pitch_scale as f64
    } else {
        1.0
    };
    let ratio = ((clip_sample_rate as f64) / (mixer_sample_rate as f64)) * safe_pitch;
    if !ratio.is_finite() || ratio <= 0.0 {
        return 0;
    }
    let clamped = if ratio > MAX_STEP_WHOLE_FRAMES {
        MAX_STEP_WHOLE_FRAMES
    } else {
        ratio
    };
    let scaled = clamped * Q32_SCALE_F64;
    if scaled >= (u64::MAX as f64) {
        u64::MAX
    } else {
        scaled as u64
    }
}

/// サブサンプル端数保持の Q32.32 シームレスループ PCM 再生カーソルです。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClipPlayer {
    frame_idx: usize,
    frac_q32: u32,
    loop_mode: LoopMode,
    finished: bool,
    elapsed_samples: u64,
    last_env_level: f32,
}

impl ClipPlayer {
    pub(crate) const fn new(loop_mode: LoopMode) -> Self {
        Self {
            frame_idx: 0,
            frac_q32: 0,
            loop_mode,
            finished: false,
            elapsed_samples: 0,
            last_env_level: f32::from_bits(0),
        }
    }

    pub(crate) const fn is_finished(&self) -> bool {
        self.finished
    }

    pub(crate) const fn elapsed_samples(&self) -> u64 {
        self.elapsed_samples
    }

    pub(crate) const fn last_env_level(&self) -> f32 {
        self.last_env_level
    }

    fn effective_loop_bounds(&self, clip_frames: usize) -> Option<(usize, usize)> {
        if clip_frames == 0 {
            return None;
        }
        match self.loop_mode {
            LoopMode::OneShot => None,
            LoopMode::LoopAll => Some((0, clip_frames)),
            LoopMode::LoopRange(range) => {
                let start = range.start_frame.min(clip_frames.saturating_sub(1));
                let end = range.end_frame.min(clip_frames);
                if start < end {
                    Some((start, end))
                } else {
                    Some((0, clip_frames))
                }
            }
        }
    }

    /// 1 フレーム進めて補間済み `(left, right)` サンプルを返します。
    pub(crate) fn next_frame(&mut self, clip: &PcmClip, step_q32: u64) -> (f32, f32) {
        let clip_frames = clip.frames();
        if self.finished || clip_frames == 0 {
            self.finished = true;
            self.last_env_level = f32::from_bits(0);
            return (f32::from_bits(0), f32::from_bits(0));
        }

        let bounds = self.effective_loop_bounds(clip_frames);
        let cur_idx = self.frame_idx;
        let next_idx = match bounds {
            Some((start, end)) => {
                let candidate = cur_idx.saturating_add(1);
                if candidate >= end { start } else { candidate }
            }
            None => {
                let candidate = cur_idx.saturating_add(1);
                if candidate >= clip_frames {
                    cur_idx
                } else {
                    candidate
                }
            }
        };

        let (l0, r0) = clip.read_frame_stereo(cur_idx);
        let (l1, r1) = clip.read_frame_stereo(next_idx);
        let frac = ((self.frac_q32 as f64) * INV_Q32_SCALE_F64) as f32;
        let out_l = MathF::fma(frac, l1 - l0, l0);
        let out_r = MathF::fma(frac, r1 - r0, r0);

        self.last_env_level = MathF::max(MathF::abs(out_l), MathF::abs(out_r));
        self.elapsed_samples = self.elapsed_samples.saturating_add(1);

        // Q32.32 加算とループ境界でのサブサンプル位相保持折り返し
        let total_frac = (self.frac_q32 as u64).wrapping_add(step_q32 & 0xFFFF_FFFF);
        let frac_carry = (total_frac >> 32) as usize;
        let new_frac = total_frac as u32;
        let whole_step = (step_q32 >> 32) as usize;
        let advanced = cur_idx
            .saturating_add(whole_step)
            .saturating_add(frac_carry);

        match bounds {
            Some((start, end)) => {
                let loop_len = end.saturating_sub(start).max(1);
                if advanced >= end {
                    let over = advanced.saturating_sub(start);
                    self.frame_idx = start.saturating_add(over % loop_len);
                } else {
                    self.frame_idx = advanced;
                }
                self.frac_q32 = new_frac;
            }
            None => {
                if advanced >= clip_frames {
                    self.finished = true;
                } else {
                    self.frame_idx = advanced;
                    self.frac_q32 = new_frac;
                }
            }
        }

        (out_l, out_r)
    }
}
