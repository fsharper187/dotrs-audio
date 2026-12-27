use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

/// 安全弁 3：`NaN` / `±Inf` 無音化、`[-1.0, 1.0]` クランプ、`-0.0 -> +0.0` 正規化を適用します。
pub const fn sanitize_sample_f32(sample: f32) -> f32 {
    if !sample.is_finite() || sample == 0.0 {
        return f32::from_bits(0);
    }
    if sample > 1.0 {
        1.0
    } else if sample < -1.0 {
        -1.0
    } else {
        sample
    }
}

/// スライス内の全 `f32` サンプルへ安全弁 3 のサニタイズを適用します。
pub fn sanitize_samples_f32(samples: &mut [f32]) {
    for sample in samples.iter_mut() {
        *sample = sanitize_sample_f32(*sample);
    }
}

/// 安全弁 2：バッファ枯渇時の脱クリック減衰器です。
pub struct DeclickAttenuator {
    channels: usize,
    decay_frames: usize,
    last_frame: Vec<f32>,
    decay_start_frame: Vec<f32>,
    decay_step: usize,
    decaying: bool,
    underrun_frames: u64,
}

impl DeclickAttenuator {
    /// 事前確保したフレーム保持領域で脱クリック減衰器を構築します。
    pub fn new(channels: usize, decay_frames: usize) -> Self {
        Self {
            channels,
            decay_frames,
            last_frame: vec![f32::from_bits(0); channels],
            decay_start_frame: vec![f32::from_bits(0); channels],
            decay_step: 0,
            decaying: false,
            underrun_frames: 0,
        }
    }

    /// 累計アンダーラン（枯渇）フレーム数を返します。
    pub const fn underrun_frames(&self) -> u64 {
        self.underrun_frames
    }

    /// 通常出力されたフレームを記録し、減衰状態を解除します。
    pub fn observe_active_frame(&mut self, frame: &[f32]) {
        for (dst, &src) in self.last_frame.iter_mut().zip(frame.iter()) {
            *dst = sanitize_sample_f32(src);
        }
        self.decaying = false;
        self.decay_step = 0;
    }

    /// 枯渇時 1 フレームを生成し、累計アンダーラン数を加算します。
    pub fn fill_underrun_frame(&mut self, out_frame: &mut [f32]) {
        self.underrun_frames = self.underrun_frames.saturating_add(1);
        if self.channels == 0 || self.decay_frames == 0 {
            for dst in out_frame.iter_mut() {
                *dst = f32::from_bits(0);
            }
            for dst in self.last_frame.iter_mut() {
                *dst = f32::from_bits(0);
            }
            return;
        }

        if !self.decaying {
            for (dst, &src) in self
                .decay_start_frame
                .iter_mut()
                .zip(self.last_frame.iter())
            {
                *dst = src;
            }
            self.decay_step = 0;
            self.decaying = true;
        }

        if self.decay_step >= self.decay_frames {
            for dst in out_frame.iter_mut() {
                *dst = f32::from_bits(0);
            }
            for dst in self.last_frame.iter_mut() {
                *dst = f32::from_bits(0);
            }
            return;
        }

        let remaining = self
            .decay_frames
            .saturating_sub(1)
            .saturating_sub(self.decay_step);
        let gain = if remaining == 0 {
            f32::from_bits(0)
        } else {
            (remaining as f32) / (self.decay_frames as f32)
        };

        for ((dst, last), &start) in out_frame
            .iter_mut()
            .zip(self.last_frame.iter_mut())
            .zip(self.decay_start_frame.iter())
        {
            let value = if gain == 0.0 || start == 0.0 {
                f32::from_bits(0)
            } else {
                sanitize_sample_f32(start * gain)
            };
            *dst = value;
            *last = value;
        }

        self.decay_step = self.decay_step.saturating_add(1);
    }

    /// 内部状態をリセットします。
    pub fn reset(&mut self) {
        for dst in self.last_frame.iter_mut() {
            *dst = f32::from_bits(0);
        }
        for dst in self.decay_start_frame.iter_mut() {
            *dst = f32::from_bits(0);
        }
        self.decay_step = 0;
        self.decaying = false;
    }

    /// 累計アンダーラン数を維持したまま、新しいチャンネル数・減衰長で再構成します。
    pub fn reconfigure(&mut self, channels: usize, decay_frames: usize) {
        self.channels = channels;
        self.decay_frames = decay_frames;
        self.last_frame.clear();
        self.last_frame.resize(channels, f32::from_bits(0));
        self.decay_start_frame.clear();
        self.decay_start_frame.resize(channels, f32::from_bits(0));
        self.decay_step = 0;
        self.decaying = false;
    }
}

/// 録音安全弁 2：オーバーラン破棄後の復帰境界へ脱クリック補間を適用します。
pub struct CaptureOverrunDeclicker {
    channels: usize,
    declick_frames: usize,
    last_written_frame: Vec<f32>,
    anchor_frame: Vec<f32>,
    has_written: bool,
    overrun_pending: bool,
    fade_step: usize,
    fading: bool,
}

impl CaptureOverrunDeclicker {
    /// 事前確保したフレーム保持領域でオーバーラン復帰脱クリック器を構築します。
    pub fn new(channels: usize, declick_frames: usize) -> Self {
        Self {
            channels,
            declick_frames,
            last_written_frame: vec![f32::from_bits(0); channels],
            anchor_frame: vec![f32::from_bits(0); channels],
            has_written: false,
            overrun_pending: false,
            fade_step: 0,
            fading: false,
        }
    }

    /// オーバーランによるフレーム破棄発生を記録します。
    pub fn notify_overrun(&mut self) {
        if self.has_written {
            self.overrun_pending = true;
            self.fading = false;
            self.fade_step = 0;
        }
    }

    /// 書き込み可能な 1 フレームを処理し、必要なら復帰境界の線形クロスフェードを適用します。
    pub fn process_writable_frame(&mut self, frame: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        if self.overrun_pending {
            self.overrun_pending = false;
            if self.declick_frames > 0 && self.has_written {
                for (dst, &src) in self
                    .anchor_frame
                    .iter_mut()
                    .zip(self.last_written_frame.iter())
                {
                    *dst = src;
                }
                self.fade_step = 0;
                self.fading = true;
            }
        }

        if self.fading {
            let denom = self.declick_frames.saturating_add(1) as f32;
            let numer = self.fade_step.saturating_add(1) as f32;
            let alpha = numer / denom;
            for (dst, &anchor) in frame.iter_mut().zip(self.anchor_frame.iter()) {
                let target = sanitize_sample_f32(*dst);
                *dst = sanitize_sample_f32(MathF::fma(alpha, target - anchor, anchor));
            }
            self.fade_step = self.fade_step.saturating_add(1);
            if self.fade_step >= self.declick_frames {
                self.fading = false;
            }
        } else {
            sanitize_samples_f32(frame);
        }

        for (dst, &src) in self.last_written_frame.iter_mut().zip(frame.iter()) {
            *dst = src;
        }
        self.has_written = true;
    }

    /// 内部状態をリセットします。
    pub fn reset(&mut self) {
        for dst in self.last_written_frame.iter_mut() {
            *dst = f32::from_bits(0);
        }
        for dst in self.anchor_frame.iter_mut() {
            *dst = f32::from_bits(0);
        }
        self.has_written = false;
        self.overrun_pending = false;
        self.fade_step = 0;
        self.fading = false;
    }
}
