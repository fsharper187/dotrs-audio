use dotrs::System::MathF;

use crate::envelope::{ChipEnvelope, EnvelopeRunner, GateLength, WaveformQuality};
use crate::error::{
    SynthError, calc_phase_step_u32, clamp_gain_f32, sanitize_unit_f32, validate_synth_sample_rate,
    validate_voice_freq_hz,
};
use crate::pitch::Pitch;

const INV_U32_RANGE: f64 = 1.0 / 4_294_967_296.0;
const DECLICK_FRAMES: usize = 48;

/// ファミコン 4-bit 32 ステップ階段三角波（`15, 14, ..., 0, 0, ..., 14, 15`）の正規化定数配列です。
const TRIANGLE_32_TABLE: [f32; 32] = [
    15.0 / 15.0 * 2.0 - 1.0,
    14.0 / 15.0 * 2.0 - 1.0,
    13.0 / 15.0 * 2.0 - 1.0,
    12.0 / 15.0 * 2.0 - 1.0,
    11.0 / 15.0 * 2.0 - 1.0,
    10.0 / 15.0 * 2.0 - 1.0,
    9.0 / 15.0 * 2.0 - 1.0,
    8.0 / 15.0 * 2.0 - 1.0,
    7.0 / 15.0 * 2.0 - 1.0,
    6.0 / 15.0 * 2.0 - 1.0,
    5.0 / 15.0 * 2.0 - 1.0,
    4.0 / 15.0 * 2.0 - 1.0,
    3.0 / 15.0 * 2.0 - 1.0,
    2.0 / 15.0 * 2.0 - 1.0,
    1.0 / 15.0 * 2.0 - 1.0,
    0.0 / 15.0 * 2.0 - 1.0,
    0.0 / 15.0 * 2.0 - 1.0,
    1.0 / 15.0 * 2.0 - 1.0,
    2.0 / 15.0 * 2.0 - 1.0,
    3.0 / 15.0 * 2.0 - 1.0,
    4.0 / 15.0 * 2.0 - 1.0,
    5.0 / 15.0 * 2.0 - 1.0,
    6.0 / 15.0 * 2.0 - 1.0,
    7.0 / 15.0 * 2.0 - 1.0,
    8.0 / 15.0 * 2.0 - 1.0,
    9.0 / 15.0 * 2.0 - 1.0,
    10.0 / 15.0 * 2.0 - 1.0,
    11.0 / 15.0 * 2.0 - 1.0,
    12.0 / 15.0 * 2.0 - 1.0,
    13.0 / 15.0 * 2.0 - 1.0,
    14.0 / 15.0 * 2.0 - 1.0,
    15.0 / 15.0 * 2.0 - 1.0,
];

/// ファミコン風の 4-bit 32 ステップ三角波ボイス（脱クリック位相保持消音付き）です。
pub struct TriangleVoice {
    sample_rate: u32,
    quality: WaveformQuality,
    env: EnvelopeRunner,
    volume: f32,
    phase: u32,
    phase_step: u32,
    freq_hz: f32,
    gate_remaining: Option<u64>,
    playing: bool,
    declick_active: bool,
    declick_step: usize,
    declick_start_bipolar: f32,
    declick_start_dac: f32,
    last_bipolar: f32,
    last_dac: f32,
}

impl TriangleVoice {
    /// 指定サンプルレートで三角波ボイスを構築します。
    pub fn create(sample_rate: u32) -> Result<Self, SynthError> {
        validate_synth_sample_rate(sample_rate)?;
        let default_freq = 220.0f32;
        Ok(Self {
            sample_rate,
            quality: WaveformQuality::RawSteps,
            env: EnvelopeRunner::new(ChipEnvelope::constant(1.0f32)),
            volume: 1.0f32,
            phase: 0,
            phase_step: calc_phase_step_u32(default_freq, sample_rate),
            freq_hz: default_freq,
            gate_remaining: None,
            playing: false,
            declick_active: false,
            declick_step: 0,
            declick_start_bipolar: f32::from_bits(0),
            declick_start_dac: f32::from_bits(0),
            last_bipolar: f32::from_bits(0),
            last_dac: f32::from_bits(0),
        })
    }

    /// 波形生成品質モードを設定します。
    pub fn set_quality(&mut self, quality: WaveformQuality) {
        self.quality = quality;
    }

    /// 現在の波形生成品質モードを返します。
    pub const fn quality(&self) -> WaveformQuality {
        self.quality
    }

    /// エンベロープ設定を更新します（任意で音量カーブを重ねたい場合に使用）。
    pub fn set_envelope(&mut self, envelope: ChipEnvelope) {
        self.env.set_config(envelope, self.sample_rate);
    }

    /// 現在のエンベロープ設定を返します。
    pub const fn envelope(&self) -> ChipEnvelope {
        self.env.config()
    }

    /// 出力音量（`0.0..=1.0`）を設定します。
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = clamp_gain_f32(volume);
    }

    /// 現在の出力音量（`0.0..=1.0`）を返します。
    pub const fn volume(&self) -> f32 {
        self.volume
    }

    /// 指定音程・ゲート長で発音を開始します（実機準拠で位相を保持して再開）。
    pub fn note_on(&mut self, pitch: Pitch, gate: GateLength) -> Result<(), SynthError> {
        let freq_hz = validate_voice_freq_hz(pitch.to_hz()?)?;
        let gate_frames = gate.to_frames(self.sample_rate)?;
        self.freq_hz = freq_hz;
        self.phase_step = calc_phase_step_u32(freq_hz, self.sample_rate);
        self.env.trigger(self.sample_rate);
        self.gate_remaining = gate_frames;
        if gate_frames == Some(0) {
            self.begin_declick();
        } else {
            self.playing = true;
            self.declick_active = false;
            self.declick_step = 0;
        }
        Ok(())
    }

    /// 位相を保持したまま音程のみ変更します。
    pub fn set_pitch(&mut self, pitch: Pitch) -> Result<(), SynthError> {
        let freq_hz = validate_voice_freq_hz(pitch.to_hz()?)?;
        self.freq_hz = freq_hz;
        self.phase_step = calc_phase_step_u32(freq_hz, self.sample_rate);
        Ok(())
    }

    /// 現在の発音周波数（Hz）を返します。
    pub const fn current_frequency_hz(&self) -> f32 {
        self.freq_hz
    }

    /// 位相を保持したまま脱クリック減衰へ移行して消音します。
    pub fn note_off(&mut self) {
        self.begin_declick();
    }

    /// 内部状態を完全リセットします。
    pub fn reset(&mut self) {
        self.phase = 0;
        self.env.reset();
        self.gate_remaining = None;
        self.playing = false;
        self.declick_active = false;
        self.declick_step = 0;
        self.declick_start_bipolar = f32::from_bits(0);
        self.declick_start_dac = f32::from_bits(0);
        self.last_bipolar = f32::from_bits(0);
        self.last_dac = f32::from_bits(0);
    }

    /// 発音中または脱クリック減衰中かどうかを返します。
    pub const fn is_active(&self) -> bool {
        self.playing || self.declick_active
    }

    fn begin_declick(&mut self) {
        if !self.playing {
            return;
        }
        self.playing = false;
        self.gate_remaining = None;
        if self.last_bipolar == 0.0f32 && self.last_dac == 0.0f32 {
            self.declick_active = false;
            self.declick_step = 0;
            return;
        }
        self.declick_start_bipolar = self.last_bipolar;
        self.declick_start_dac = self.last_dac;
        self.declick_step = 0;
        self.declick_active = true;
    }

    /// 1 サンプル進め、バイポーラ波形値と 2A03 非線形 DAC 向けレベル（`0.0..=15.0`）を返します。
    pub(crate) fn next_frame_pair(&mut self) -> (f32, f32) {
        if self.playing {
            if let Some(rem) = self.gate_remaining {
                if rem == 0 {
                    self.begin_declick();
                } else {
                    self.gate_remaining = Some(rem.saturating_sub(1));
                }
            }
        }

        if self.playing {
            let env_level = self.env.next_level();
            if self.env.is_finished() {
                self.begin_declick();
            } else {
                let raw_wave = match self.quality {
                    WaveformQuality::RawSteps => {
                        let idx = (self.phase >> 27) as usize;
                        TRIANGLE_32_TABLE.get(idx).copied().unwrap_or(0.0f32)
                    }
                    WaveformQuality::PolyBlep => {
                        let t = ((self.phase as f64) * INV_U32_RANGE) as f32;
                        let val = 4.0f32 * MathF::abs(t - 0.5f32) - 1.0f32;
                        sanitize_unit_f32(val)
                    }
                };
                self.phase = self.phase.wrapping_add(self.phase_step);

                let gain = clamp_gain_f32(self.volume * env_level);
                let bipolar = sanitize_unit_f32(raw_wave * gain);
                let unipolar = MathF::clamp(raw_wave * 0.5f32 + 0.5f32, 0.0f32, 1.0f32);
                let dac_level = MathF::clamp(unipolar * gain * 15.0f32, 0.0f32, 15.0f32);
                self.last_bipolar = bipolar;
                self.last_dac = dac_level;
                return (bipolar, dac_level);
            }
        }

        if self.declick_active {
            let next_step = self.declick_step.saturating_add(1);
            if next_step >= DECLICK_FRAMES {
                self.declick_active = false;
                self.declick_step = 0;
                self.last_bipolar = f32::from_bits(0);
                self.last_dac = f32::from_bits(0);
                return (f32::from_bits(0), f32::from_bits(0));
            }
            let remaining = DECLICK_FRAMES.saturating_sub(next_step);
            let gain = (remaining as f32) / (DECLICK_FRAMES as f32);
            self.declick_step = next_step;
            let bipolar = sanitize_unit_f32(self.declick_start_bipolar * gain);
            let dac_level = MathF::clamp(self.declick_start_dac * gain, 0.0f32, 15.0f32);
            self.last_bipolar = bipolar;
            self.last_dac = dac_level;
            return (bipolar, dac_level);
        }

        (f32::from_bits(0), f32::from_bits(0))
    }

    /// 次のバイポーラ 1 サンプル（`[-1.0, 1.0]`）を生成します。
    pub fn next_sample(&mut self) -> f32 {
        self.next_frame_pair().0
    }
}
