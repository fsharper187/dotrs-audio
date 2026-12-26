use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{
    NTSC_CPU_HZ, SynthError, SynthErrorKind, calc_rate_step_q32, clamp_gain_f32, sanitize_unit_f32,
    validate_synth_sample_rate, validate_voice_freq_hz,
};

const Q32_ONE: u64 = 1u64 << 32;
const MAX_DPCM_STEPS_PER_SAMPLE: usize = 16;

/// 1-bit DPCM サンプルデータの最大許容バイト数（64 KiB）です。
pub const MAX_DPCM_BYTES: usize = 65_536;

/// ファミコン NTSC 実機 16 段階 DPCM レートテーブル（CPU クロック分周値）です。
pub const NTSC_DPCM_PERIOD_TABLE: [u16; 16] = [
    428, 380, 340, 320, 286, 254, 226, 214, 190, 160, 142, 128, 106, 84, 72, 54,
];

/// `[-1.0, 1.0]` の `f32` 波形をファミコン互換の 1-bit DPCM バイト列へ変換します。
pub fn encode_dpcm_1bit(
    samples: &[f32],
    initial_level: u8,
    max_bytes: usize,
) -> Result<Vec<u8>, SynthError> {
    if initial_level > 127 {
        return Err(SynthError::new(
            SynthErrorKind::InvalidParameter,
            "DPCM 初期レベルは 0〜127 の範囲で指定してください",
        ));
    }
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    let byte_len = samples
        .len()
        .checked_add(7)
        .ok_or_else(|| SynthError::from_kind(SynthErrorKind::DataTooLarge))?
        / 8;
    let limit = max_bytes.min(MAX_DPCM_BYTES);
    if byte_len > limit {
        return Err(SynthError::from_kind(SynthErrorKind::DataTooLarge));
    }

    let mut out = Vec::with_capacity(byte_len);
    let mut level = initial_level;
    for chunk in samples.chunks(8) {
        let mut packed = 0u8;
        for (bit_idx, &raw) in chunk.iter().enumerate() {
            let clean = sanitize_unit_f32(raw);
            let target_f = MathF::round((clean * 0.5f32 + 0.5f32) * 127.0f32);
            let target = MathF::clamp(target_f, 0.0f32, 127.0f32) as u8;
            if target >= level {
                packed |= 1u8 << (bit_idx as u8);
                if level <= 125 {
                    level = level.saturating_add(2);
                }
            } else if level >= 2 {
                level = level.saturating_sub(2);
            }
        }
        out.push(packed);
    }
    Ok(out)
}

/// ファミコン DMC 準拠の 1-bit DPCM デルタ変調ボイスです。
pub struct DpcmVoice {
    sample_rate: u32,
    data: Vec<u8>,
    initial_level: u8,
    level: u8,
    byte_index: usize,
    bit_index: u8,
    phase_q32: u64,
    step_q32: u64,
    bit_rate_hz: f32,
    volume: f32,
    loop_enabled: bool,
    active: bool,
}

impl DpcmVoice {
    /// 指定サンプルレートで DPCM ボイスを構築します（既定初期レベル `64`）。
    pub fn create(sample_rate: u32) -> Result<Self, SynthError> {
        validate_synth_sample_rate(sample_rate)?;
        let default_hz = Self::preset_frequency_hz(15)?;
        Ok(Self {
            sample_rate,
            data: Vec::new(),
            initial_level: 64,
            level: 64,
            byte_index: 0,
            bit_index: 0,
            phase_q32: 0,
            step_q32: calc_rate_step_q32(default_hz, sample_rate),
            bit_rate_hz: default_hz,
            volume: 1.0f32,
            loop_enabled: false,
            active: false,
        })
    }

    /// NTSC 16 段階レート番号（`0..=15`）に対応するビットレート（Hz）を返します。
    pub fn preset_frequency_hz(rate_index: u8) -> Result<f32, SynthError> {
        let Some(&period) = NTSC_DPCM_PERIOD_TABLE.get(rate_index as usize) else {
            return Err(SynthError::new(
                SynthErrorKind::InvalidParameter,
                "DPCM レートプリセット番号は 0〜15 の範囲で指定してください",
            ));
        };
        Ok(NTSC_CPU_HZ / (period as f32))
    }

    /// 1-bit DPCM バイト列を内部バッファへロードします（レンダー中アロケーション回避用）。
    pub fn load_sample(&mut self, dpcm_bytes: &[u8]) -> Result<(), SynthError> {
        if dpcm_bytes.len() > MAX_DPCM_BYTES {
            return Err(SynthError::from_kind(SynthErrorKind::DataTooLarge));
        }
        self.data.clear();
        self.data.reserve_exact(dpcm_bytes.len());
        self.data.extend_from_slice(dpcm_bytes);
        self.byte_index = 0;
        self.bit_index = 0;
        self.phase_q32 = 0;
        self.active = false;
        Ok(())
    }

    /// 発音開始時の 7-bit 初期カウンタレベル（`0..=127`）を設定します。
    pub fn set_initial_level(&mut self, level: u8) -> Result<(), SynthError> {
        if level > 127 {
            return Err(SynthError::new(
                SynthErrorKind::InvalidParameter,
                "DPCM 初期レベルは 0〜127 の範囲で指定してください",
            ));
        }
        self.initial_level = level;
        Ok(())
    }

    /// 現在の 7-bit カウンタレベルを直接設定します（`0..=127`）。
    pub fn set_direct_level(&mut self, level: u8) -> Result<(), SynthError> {
        if level > 127 {
            return Err(SynthError::new(
                SynthErrorKind::InvalidParameter,
                "DPCM 直接レベルは 0〜127 の範囲で指定してください",
            ));
        }
        self.level = level;
        Ok(())
    }

    /// 現在の 7-bit カウンタレベル（`0..=127`）を返します。
    pub const fn current_level(&self) -> u8 {
        self.level
    }

    /// ループ再生の有効／無効を設定します。
    pub fn set_loop(&mut self, loop_enabled: bool) {
        self.loop_enabled = loop_enabled;
    }

    /// ループ再生が有効かどうかを返します。
    pub const fn is_loop_enabled(&self) -> bool {
        self.loop_enabled
    }

    /// 出力音量（`0.0..=1.0`）を設定します。
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = clamp_gain_f32(volume);
    }

    /// 現在の出力音量（`0.0..=1.0`）を返します。
    pub const fn volume(&self) -> f32 {
        self.volume
    }

    /// ロード済みサンプルを NTSC 16 段階レート番号（`0..=15`）で再生開始します。
    pub fn trigger_preset(&mut self, rate_index: u8, loop_enabled: bool) -> Result<(), SynthError> {
        let hz = Self::preset_frequency_hz(rate_index)?;
        self.trigger_hz(hz, loop_enabled)
    }

    /// ロード済みサンプルを任意ビットレート（Hz）で再生開始します。
    pub fn trigger_hz(&mut self, bit_rate_hz: f32, loop_enabled: bool) -> Result<(), SynthError> {
        if self.data.is_empty() {
            return Err(SynthError::new(
                SynthErrorKind::InvalidParameter,
                "DPCM サンプルデータがロードされていません",
            ));
        }
        let hz = validate_voice_freq_hz(bit_rate_hz)?;
        self.bit_rate_hz = hz;
        self.step_q32 = calc_rate_step_q32(hz, self.sample_rate);
        self.byte_index = 0;
        self.bit_index = 0;
        self.phase_q32 = 0;
        self.level = self.initial_level;
        self.loop_enabled = loop_enabled;
        self.active = true;
        Ok(())
    }

    /// サンプルロードと NTSC プリセット再生を 1 回で実行します。
    pub fn play_preset(
        &mut self,
        dpcm_bytes: &[u8],
        rate_index: u8,
        initial_level: u8,
        loop_enabled: bool,
    ) -> Result<(), SynthError> {
        if dpcm_bytes.is_empty() {
            return Err(SynthError::new(
                SynthErrorKind::InvalidParameter,
                "DPCM サンプルデータが空です",
            ));
        }
        let hz = Self::preset_frequency_hz(rate_index)?;
        self.set_initial_level(initial_level)?;
        self.load_sample(dpcm_bytes)?;
        self.trigger_hz(hz, loop_enabled)
    }

    /// サンプルロードと任意ビットレート再生を 1 回で実行します。
    pub fn play_hz(
        &mut self,
        dpcm_bytes: &[u8],
        bit_rate_hz: f32,
        initial_level: u8,
        loop_enabled: bool,
    ) -> Result<(), SynthError> {
        if dpcm_bytes.is_empty() {
            return Err(SynthError::new(
                SynthErrorKind::InvalidParameter,
                "DPCM サンプルデータが空です",
            ));
        }
        let hz = validate_voice_freq_hz(bit_rate_hz)?;
        self.set_initial_level(initial_level)?;
        self.load_sample(dpcm_bytes)?;
        self.trigger_hz(hz, loop_enabled)
    }

    /// 現在の再生ビットレート（Hz）を返します。
    pub const fn current_bit_rate_hz(&self) -> f32 {
        self.bit_rate_hz
    }

    /// 再生を停止します。
    pub fn note_off(&mut self) {
        self.active = false;
    }

    /// 再生位置とカウンタレベルを初期状態へ戻します。
    pub fn reset(&mut self) {
        self.byte_index = 0;
        self.bit_index = 0;
        self.phase_q32 = 0;
        self.level = self.initial_level;
        self.active = false;
    }

    /// 現在再生中かどうかを返します。
    pub const fn is_active(&self) -> bool {
        self.active
    }

    fn step_one_bit(&mut self) {
        let Some(&byte) = self.data.get(self.byte_index) else {
            if self.loop_enabled && !self.data.is_empty() {
                self.byte_index = 0;
                self.bit_index = 0;
            } else {
                self.active = false;
            }
            return;
        };

        let bit = (byte >> self.bit_index) & 1;
        if bit != 0 {
            if self.level <= 125 {
                self.level = self.level.saturating_add(2);
            }
        } else if self.level >= 2 {
            self.level = self.level.saturating_sub(2);
        }

        if self.bit_index >= 7 {
            self.bit_index = 0;
            self.byte_index = self.byte_index.saturating_add(1);
            if self.byte_index >= self.data.len() {
                if self.loop_enabled {
                    self.byte_index = 0;
                } else {
                    self.active = false;
                }
            }
        } else {
            self.bit_index = self.bit_index.saturating_add(1);
        }
    }

    /// 1 サンプル進め、バイポーラ波形値と 2A03 非線形 DAC 向けレベル（`0.0..=127.0`）を返します。
    pub(crate) fn next_frame_pair(&mut self) -> (f32, f32) {
        if !self.active {
            return (f32::from_bits(0), f32::from_bits(0));
        }
        self.phase_q32 = self.phase_q32.saturating_add(self.step_q32);
        let mut steps = 0usize;
        while self.phase_q32 >= Q32_ONE && self.active && steps < MAX_DPCM_STEPS_PER_SAMPLE {
            self.step_one_bit();
            self.phase_q32 = self.phase_q32.wrapping_sub(Q32_ONE);
            steps = steps.saturating_add(1);
        }
        if self.phase_q32 >= Q32_ONE {
            self.phase_q32 &= Q32_ONE - 1;
        }

        let norm = ((self.level as f32) / 127.0f32) * 2.0f32 - 1.0f32;
        let bipolar = sanitize_unit_f32(norm * self.volume);
        let dac_level = MathF::clamp((self.level as f32) * self.volume, 0.0f32, 127.0f32);
        (bipolar, dac_level)
    }

    /// 次のバイポーラ 1 サンプル（`[-1.0, 1.0]`）を生成します。
    pub fn next_sample(&mut self) -> f32 {
        self.next_frame_pair().0
    }
}
