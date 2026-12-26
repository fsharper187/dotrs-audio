use core::ops::{BitOr, BitOrAssign};
use dotrs::System::MathF;

use crate::error::{
    SynthError, SynthErrorKind, SynthSource, clamp_gain_f32, f32_to_i16_deterministic,
    sanitize_unit_f32, validate_synth_sample_rate,
};
use crate::osc_dpcm::DpcmVoice;
use crate::osc_noise::NoiseVoice;
use crate::osc_pulse::PulseVoice;
use crate::osc_triangle::TriangleVoice;

const DC_BLOCK_CUTOFF_HZ: f32 = 90.0;
const SUBNORMAL_FLUSH: f32 = 1.0e-12;
const LINEAR_HEADROOM: f32 = 0.25;

/// 5ch チップチューンミキサの合成モードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MixMode {
    /// 2A03 実機非線形 DAC 近似曲線 + 1 次ハイパス DC ブロッカです。
    AuthenticNonlinear,
    /// 5ch のバイポーラ出力をゲイン・パンで線形加算するクリーンモードです。
    LinearClean,
}

impl Default for MixMode {
    fn default() -> Self {
        Self::AuthenticNonlinear
    }
}

/// 5ch チップチューン音源のチャンネル識別子です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SynthChannel {
    Pulse1,
    Pulse2,
    Triangle,
    Noise,
    Dpcm,
}

impl SynthChannel {
    /// 全 5 チャンネル一覧です。
    pub const ALL: [Self; 5] = [
        Self::Pulse1,
        Self::Pulse2,
        Self::Triangle,
        Self::Noise,
        Self::Dpcm,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Pulse1 => 0,
            Self::Pulse2 => 1,
            Self::Triangle => 2,
            Self::Noise => 3,
            Self::Dpcm => 4,
        }
    }
}

/// 5ch チップチューン音源の非破壊ダッキング用チャンネルビットマスクです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ChiptuneChannelMask(u8);

impl ChiptuneChannelMask {
    pub const NONE: Self = Self(0);
    pub const PULSE1: Self = Self(1 << 0);
    pub const PULSE2: Self = Self(1 << 1);
    pub const TRIANGLE: Self = Self(1 << 2);
    pub const NOISE: Self = Self(1 << 3);
    pub const DPCM: Self = Self(1 << 4);
    pub const ALL: Self = Self(0x1F);

    /// 生ビット値からチャンネルマスクを構築します（上位 3 ビットはマスク）。
    pub const fn new(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    /// 内部ビット値を返します。
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// 1 チャンネルも指定されていない場合に `true` を返します。
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// `other` の全ビットを含む場合に `true` を返します。
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// 2 つのマスクの和集合を返します。
    pub const fn union(self, other: Self) -> Self {
        Self((self.0 | other.0) & Self::ALL.0)
    }

    /// `other` に含まれるビットを除いたマスクを返します。
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// 単一チャンネルに対応するマスクを返します。
    pub const fn from_channel(channel: SynthChannel) -> Self {
        match channel {
            SynthChannel::Pulse1 => Self::PULSE1,
            SynthChannel::Pulse2 => Self::PULSE2,
            SynthChannel::Triangle => Self::TRIANGLE,
            SynthChannel::Noise => Self::NOISE,
            SynthChannel::Dpcm => Self::DPCM,
        }
    }
}

impl BitOr for ChiptuneChannelMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl BitOrAssign for ChiptuneChannelMask {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}

#[derive(Clone, Copy, Debug)]
struct DcBlocker {
    alpha: f32,
    prev_in: f32,
    prev_out: f32,
}

impl DcBlocker {
    fn new(sample_rate: u32) -> Self {
        let alpha = MathF::exp(-MathF::TAU * DC_BLOCK_CUTOFF_HZ / (sample_rate as f32));
        Self {
            alpha,
            prev_in: f32::from_bits(0),
            prev_out: f32::from_bits(0),
        }
    }

    fn reset(&mut self) {
        self.prev_in = f32::from_bits(0);
        self.prev_out = f32::from_bits(0);
    }

    fn process(&mut self, input: f32) -> f32 {
        let mut out = input - self.prev_in + self.alpha * self.prev_out;
        if !out.is_finite() || MathF::abs(out) < SUBNORMAL_FLUSH {
            out = f32::from_bits(0);
        }
        self.prev_in = input;
        self.prev_out = out;
        out
    }
}

fn pan_weights(pan: f32) -> (f32, f32) {
    let p = MathF::clamp(pan, -1.0f32, 1.0f32);
    let left = MathF::clamp(1.0f32 - MathF::max(p, 0.0f32), 0.0f32, 1.0f32);
    let right = MathF::clamp(1.0f32 + MathF::min(p, 0.0f32), 0.0f32, 1.0f32);
    (left, right)
}

fn mix_2a03_nonlinear(pulse_sum: f32, tri: f32, noise: f32, dpcm: f32) -> f32 {
    let pulse_out = if pulse_sum > 0.0f32 {
        95.88f32 / ((8128.0f32 / pulse_sum) + 100.0f32)
    } else {
        f32::from_bits(0)
    };
    let tnd_denom = tri / 8227.0f32 + noise / 12241.0f32 + dpcm / 22638.0f32;
    let tnd_out = if tnd_denom > 0.0f32 {
        159.79f32 / ((1.0f32 / tnd_denom) + 100.0f32)
    } else {
        f32::from_bits(0)
    };
    pulse_out + tnd_out
}

/// ファミコン風 5ch 統合チップチューン音源・ミキサです。
pub struct ChiptuneSynth {
    sample_rate: u32,
    channels: u16,
    mix_mode: MixMode,
    master_volume: f32,
    gains: [f32; 5],
    pans: [f32; 5],
    muted: [bool; 5],
    duck_mask: ChiptuneChannelMask,
    pulse1: PulseVoice,
    pulse2: PulseVoice,
    triangle: TriangleVoice,
    noise: NoiseVoice,
    dpcm: DpcmVoice,
    dc_left: DcBlocker,
    dc_right: DcBlocker,
}

impl ChiptuneSynth {
    /// 指定サンプルレート（`8,000..=384,000`）とチャンネル数（`1` または `2`）で構築します。
    pub fn create(sample_rate: u32, channels: u16) -> Result<Self, SynthError> {
        validate_synth_sample_rate(sample_rate)?;
        if channels != 1 && channels != 2 {
            return Err(SynthError::from_kind(SynthErrorKind::InvalidChannelCount));
        }
        Ok(Self {
            sample_rate,
            channels,
            mix_mode: MixMode::AuthenticNonlinear,
            master_volume: 0.8f32,
            gains: [1.0f32; 5],
            pans: [0.0f32; 5],
            muted: [false; 5],
            duck_mask: ChiptuneChannelMask::NONE,
            pulse1: PulseVoice::create(sample_rate)?,
            pulse2: PulseVoice::create(sample_rate)?,
            triangle: TriangleVoice::create(sample_rate)?,
            noise: NoiseVoice::create(sample_rate)?,
            dpcm: DpcmVoice::create(sample_rate)?,
            dc_left: DcBlocker::new(sample_rate),
            dc_right: DcBlocker::new(sample_rate),
        })
    }

    /// 出力サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 出力チャンネル数（`1` または `2`）を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// Pulse 1 ボイスへの参照を返します。
    pub const fn pulse1(&self) -> &PulseVoice {
        &self.pulse1
    }

    /// Pulse 1 ボイスへの可変参照を返します。
    pub fn pulse1_mut(&mut self) -> &mut PulseVoice {
        &mut self.pulse1
    }

    /// Pulse 2 ボイスへの参照を返します。
    pub const fn pulse2(&self) -> &PulseVoice {
        &self.pulse2
    }

    /// Pulse 2 ボイスへの可変参照を返します。
    pub fn pulse2_mut(&mut self) -> &mut PulseVoice {
        &mut self.pulse2
    }

    /// インデックス指定（`0` = Pulse1、`1` = Pulse2）で矩形波ボイスへの可変参照を返します。
    pub fn pulse_mut(&mut self, index: usize) -> Result<&mut PulseVoice, SynthError> {
        match index {
            0 => Ok(&mut self.pulse1),
            1 => Ok(&mut self.pulse2),
            _ => Err(SynthError::new(
                SynthErrorKind::InvalidParameter,
                "矩形波ボイス番号は 0 または 1 のみ指定できます",
            )),
        }
    }

    /// Triangle ボイスへの参照を返します。
    pub const fn triangle(&self) -> &TriangleVoice {
        &self.triangle
    }

    /// Triangle ボイスへの可変参照を返します。
    pub fn triangle_mut(&mut self) -> &mut TriangleVoice {
        &mut self.triangle
    }

    /// Noise ボイスへの参照を返します。
    pub const fn noise(&self) -> &NoiseVoice {
        &self.noise
    }

    /// Noise ボイスへの可変参照を返します。
    pub fn noise_mut(&mut self) -> &mut NoiseVoice {
        &mut self.noise
    }

    /// DPCM ボイスへの参照を返します。
    pub const fn dpcm(&self) -> &DpcmVoice {
        &self.dpcm
    }

    /// DPCM ボイスへの可変参照を返します。
    pub fn dpcm_mut(&mut self) -> &mut DpcmVoice {
        &mut self.dpcm
    }

    /// ミキサ合成モードを設定します。
    pub fn set_mix_mode(&mut self, mode: MixMode) {
        self.mix_mode = mode;
    }

    /// 現在のミキサ合成モードを返します。
    pub const fn mix_mode(&self) -> MixMode {
        self.mix_mode
    }

    /// マスター音量（`0.0..=1.0`）を設定します。
    pub fn set_master_volume(&mut self, volume: f32) {
        self.master_volume = clamp_gain_f32(volume);
    }

    /// 現在のマスター音量を返します。
    pub const fn master_volume(&self) -> f32 {
        self.master_volume
    }

    /// チャンネルのミュート状態を設定します。
    pub fn set_channel_muted(&mut self, channel: SynthChannel, muted: bool) {
        if let Some(slot) = self.muted.get_mut(channel.index()) {
            *slot = muted;
        }
    }

    /// チャンネルがミュート中かどうかを返します。
    pub fn is_channel_muted(&self, channel: SynthChannel) -> bool {
        self.muted.get(channel.index()).copied().unwrap_or(false)
    }

    /// 位相やエンベロープ進行を止めずに出力のみ一時ミュートするダッキングマスクを設定します。
    pub fn set_duck_mask(&mut self, mask: ChiptuneChannelMask) {
        self.duck_mask = ChiptuneChannelMask::new(mask.bits());
    }

    /// 現在のダッキングマスクを返します。
    pub const fn duck_mask(&self) -> ChiptuneChannelMask {
        self.duck_mask
    }

    /// 指定チャンネルがダッキング中かどうかを返します。
    pub const fn is_channel_ducked(&self, channel: SynthChannel) -> bool {
        self.duck_mask
            .contains(ChiptuneChannelMask::from_channel(channel))
    }

    /// チャンネルの個別ゲイン（`0.0..=1.0`）を設定します。
    pub fn set_channel_gain(&mut self, channel: SynthChannel, gain: f32) {
        if let Some(slot) = self.gains.get_mut(channel.index()) {
            *slot = clamp_gain_f32(gain);
        }
    }

    /// チャンネルの個別ゲインを返します。
    pub fn channel_gain(&self, channel: SynthChannel) -> f32 {
        self.gains.get(channel.index()).copied().unwrap_or(1.0f32)
    }

    /// チャンネルのステレオパン（`-1.0` 左 〜 `0.0` 中央 〜 `1.0` 右）を設定します。
    pub fn set_channel_pan(&mut self, channel: SynthChannel, pan: f32) {
        let clamped = if pan.is_finite() {
            MathF::clamp(pan, -1.0f32, 1.0f32)
        } else {
            f32::from_bits(0)
        };
        if let Some(slot) = self.pans.get_mut(channel.index()) {
            *slot = clamped;
        }
    }

    /// チャンネルのステレオパンを返します。
    pub fn channel_pan(&self, channel: SynthChannel) -> f32 {
        self.pans.get(channel.index()).copied().unwrap_or(0.0f32)
    }

    /// 全ボイスの発音を停止します。
    pub fn silence_all(&mut self) {
        self.pulse1.note_off();
        self.pulse2.note_off();
        self.triangle.note_off();
        self.noise.note_off();
        self.dpcm.note_off();
    }

    /// 全ボイスおよび DC ブロッカ状態をリセットします。
    pub fn reset(&mut self) {
        self.pulse1.reset();
        self.pulse2.reset();
        self.triangle.reset();
        self.noise.reset();
        self.dpcm.reset();
        self.dc_left.reset();
        self.dc_right.reset();
    }

    /// 現在アクティブなボイス数を返します。
    pub const fn active_voice_count(&self) -> usize {
        let mut count = 0usize;
        if self.pulse1.is_active() {
            count += 1;
        }
        if self.pulse2.is_active() {
            count += 1;
        }
        if self.triangle.is_active() {
            count += 1;
        }
        if self.noise.is_active() {
            count += 1;
        }
        if self.dpcm.is_active() {
            count += 1;
        }
        count
    }

    /// いずれかのボイスがアクティブかどうかを返します。
    pub const fn is_any_voice_active(&self) -> bool {
        self.active_voice_count() > 0
    }

    fn effective_gain(&self, ch: SynthChannel) -> f32 {
        if self.is_channel_muted(ch) || self.is_channel_ducked(ch) {
            f32::from_bits(0)
        } else {
            self.channel_gain(ch)
        }
    }

    fn next_frame(&mut self) -> (f32, f32) {
        let (p1_b, p1_d) = self.pulse1.next_frame_pair();
        let (p2_b, p2_d) = self.pulse2.next_frame_pair();
        let (tr_b, tr_d) = self.triangle.next_frame_pair();
        let (ns_b, ns_d) = self.noise.next_frame_pair();
        let (dm_b, dm_d) = self.dpcm.next_frame_pair();

        let g0 = self.effective_gain(SynthChannel::Pulse1);
        let g1 = self.effective_gain(SynthChannel::Pulse2);
        let g2 = self.effective_gain(SynthChannel::Triangle);
        let g3 = self.effective_gain(SynthChannel::Noise);
        let g4 = self.effective_gain(SynthChannel::Dpcm);

        if self.channels == 1 {
            let sample = match self.mix_mode {
                MixMode::AuthenticNonlinear => {
                    let mixed =
                        mix_2a03_nonlinear(p1_d * g0 + p2_d * g1, tr_d * g2, ns_d * g3, dm_d * g4);
                    let hp = self.dc_left.process(mixed);
                    sanitize_unit_f32(hp * 2.0f32 * self.master_volume)
                }
                MixMode::LinearClean => {
                    let sum = p1_b * g0 + p2_b * g1 + tr_b * g2 + ns_b * g3 + dm_b * g4;
                    sanitize_unit_f32(sum * LINEAR_HEADROOM * self.master_volume)
                }
            };
            return (sample, sample);
        }

        let (l0, r0) = pan_weights(self.channel_pan(SynthChannel::Pulse1));
        let (l1, r1) = pan_weights(self.channel_pan(SynthChannel::Pulse2));
        let (l2, r2) = pan_weights(self.channel_pan(SynthChannel::Triangle));
        let (l3, r3) = pan_weights(self.channel_pan(SynthChannel::Noise));
        let (l4, r4) = pan_weights(self.channel_pan(SynthChannel::Dpcm));

        match self.mix_mode {
            MixMode::AuthenticNonlinear => {
                let mix_l = mix_2a03_nonlinear(
                    p1_d * g0 * l0 + p2_d * g1 * l1,
                    tr_d * g2 * l2,
                    ns_d * g3 * l3,
                    dm_d * g4 * l4,
                );
                let mix_r = mix_2a03_nonlinear(
                    p1_d * g0 * r0 + p2_d * g1 * r1,
                    tr_d * g2 * r2,
                    ns_d * g3 * r3,
                    dm_d * g4 * r4,
                );
                let out_l =
                    sanitize_unit_f32(self.dc_left.process(mix_l) * 2.0f32 * self.master_volume);
                let out_r =
                    sanitize_unit_f32(self.dc_right.process(mix_r) * 2.0f32 * self.master_volume);
                (out_l, out_r)
            }
            MixMode::LinearClean => {
                let sum_l = p1_b * g0 * l0
                    + p2_b * g1 * l1
                    + tr_b * g2 * l2
                    + ns_b * g3 * l3
                    + dm_b * g4 * l4;
                let sum_r = p1_b * g0 * r0
                    + p2_b * g1 * r1
                    + tr_b * g2 * r2
                    + ns_b * g3 * r3
                    + dm_b * g4 * r4;
                let out_l = sanitize_unit_f32(sum_l * LINEAR_HEADROOM * self.master_volume);
                let out_r = sanitize_unit_f32(sum_r * LINEAR_HEADROOM * self.master_volume);
                (out_l, out_r)
            }
        }
    }

    /// ヒープ確保ゼロでインターリーブ `f32` フレームをレンダリングします。
    pub fn render_frames_f32(&mut self, out_interleaved: &mut [f32]) -> Result<usize, SynthError> {
        let ch = self.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(SynthError::from_kind(SynthErrorKind::BufferAlignment));
        }
        let frames = out_interleaved.len() / ch;
        if ch == 1 {
            for dst in out_interleaved.iter_mut() {
                *dst = self.next_frame().0;
            }
        } else {
            for frame in out_interleaved.chunks_exact_mut(2) {
                let (l, r) = self.next_frame();
                if let Some(dst_l) = frame.first_mut() {
                    *dst_l = l;
                }
                if let Some(dst_r) = frame.get_mut(1) {
                    *dst_r = r;
                }
            }
        }
        Ok(frames)
    }

    /// ヒープ確保ゼロでインターリーブ `i16` フレームをレンダリングします。
    pub fn render_frames_i16(&mut self, out_interleaved: &mut [i16]) -> Result<usize, SynthError> {
        let ch = self.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(SynthError::from_kind(SynthErrorKind::BufferAlignment));
        }
        let frames = out_interleaved.len() / ch;
        if ch == 1 {
            for dst in out_interleaved.iter_mut() {
                *dst = f32_to_i16_deterministic(self.next_frame().0);
            }
        } else {
            for frame in out_interleaved.chunks_exact_mut(2) {
                let (l, r) = self.next_frame();
                if let Some(dst_l) = frame.first_mut() {
                    *dst_l = f32_to_i16_deterministic(l);
                }
                if let Some(dst_r) = frame.get_mut(1) {
                    *dst_r = f32_to_i16_deterministic(r);
                }
            }
        }
        Ok(frames)
    }
}

impl SynthSource for ChiptuneSynth {
    fn sample_rate(&self) -> u32 {
        self.sample_rate()
    }

    fn channels(&self) -> u16 {
        self.channels()
    }

    fn render_frames_f32(&mut self, out_interleaved: &mut [f32]) -> Result<usize, SynthError> {
        ChiptuneSynth::render_frames_f32(self, out_interleaved)
    }

    fn render_frames_i16(&mut self, out_interleaved: &mut [i16]) -> Result<usize, SynthError> {
        ChiptuneSynth::render_frames_i16(self, out_interleaved)
    }
}
