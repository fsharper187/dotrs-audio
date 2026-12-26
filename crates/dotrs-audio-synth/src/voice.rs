use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::adsr::AdsrEnvelope;
use crate::biquad::{BiquadFilter, BiquadMode};
use crate::error::{
    SynthError, SynthErrorKind, SynthSource, clamp_gain_f32, f32_to_i16_deterministic,
    sanitize_unit_f32, validate_synth_sample_rate,
};
use crate::lfo::{Lfo, PitchEnvelope, semitones_to_freq_ratio};
use crate::oscillator::SynthOscillator;
use crate::patch::SynthPatch;
use crate::pitch::midi_to_hz;

const CONTROL_RATE_INTERVAL: u32 = 16;
const MAX_PITCH_BEND_SEMITONES: f32 = 48.0f32;
const MIN_VOICE_PITCH_SCALE: f32 = 0.03125f32;
const MAX_VOICE_PITCH_SCALE: f32 = 16.0f32;
const DEFAULT_VOICE_HEADROOM: f32 = 0.5f32;

/// `GeneralSynth` の既定同時発音ボイス数です。
pub const DEFAULT_GENERAL_SYNTH_VOICES: usize = 8;

/// `GeneralSynth` の最大許容同時発音ボイス数です。
pub const MAX_GENERAL_SYNTH_VOICES: usize = 32;

fn secs_to_samples(secs: f32, sample_rate: u32) -> u64 {
    if !secs.is_finite() || secs <= 0.0f32 {
        return 0;
    }
    let scaled = MathF::round(secs * (sample_rate as f32));
    if !scaled.is_finite() || scaled <= 0.0f32 {
        0
    } else if scaled >= (u64::MAX as f32) {
        u64::MAX
    } else {
        scaled as u64
    }
}

fn pan_weights(pan: f32) -> (f32, f32) {
    let p = if pan.is_finite() {
        MathF::clamp(pan, -1.0f32, 1.0f32)
    } else {
        f32::from_bits(0)
    };
    let left = MathF::clamp(1.0f32 - MathF::max(p, 0.0f32), 0.0f32, 1.0f32);
    let right = MathF::clamp(1.0f32 + MathF::min(p, 0.0f32), 0.0f32, 1.0f32);
    (left, right)
}

/// 6 種波形・ADSR・LFO・ピッチエンベロープ・Biquad フィルタ統合の単一汎用ボイスです。
pub struct SynthVoice {
    sample_rate: u32,
    patch: SynthPatch,
    osc: SynthOscillator,
    adsr: AdsrEnvelope,
    pitch_env: PitchEnvelope,
    vibrato_lfo: Lfo,
    tremolo_lfo: Lfo,
    pwm_lfo: Lfo,
    filter_lfo: Lfo,
    filter: BiquadFilter,
    base_freq_hz: f32,
    current_freq_hz: f32,
    velocity: f32,
    pitch_bend_semitones: f32,
    pitch_scale: f32,
    elapsed_samples: u64,
    filter_sweep_samples: u64,
    control_countdown: u32,
    note_order: u64,
}

impl SynthVoice {
    /// 指定サンプルレートで汎用シンセボイスを構築します。
    pub fn new(sample_rate: u32) -> Self {
        let safe_sr = sample_rate.max(1);
        let patch = SynthPatch::new();
        let mut voice = Self {
            sample_rate: safe_sr,
            patch,
            osc: SynthOscillator::new(safe_sr),
            adsr: AdsrEnvelope::new(patch.adsr(), safe_sr),
            pitch_env: PitchEnvelope::new(patch.pitch_envelope(), safe_sr),
            vibrato_lfo: Lfo::new(patch.modulation().vibrato_lfo(), safe_sr),
            tremolo_lfo: Lfo::new(patch.modulation().tremolo_lfo(), safe_sr),
            pwm_lfo: Lfo::new(patch.modulation().pwm_lfo(), safe_sr),
            filter_lfo: Lfo::new(patch.filter_sweep().filter_lfo(), safe_sr),
            filter: BiquadFilter::new(patch.filter(), safe_sr),
            base_freq_hz: patch.base_freq_hz(),
            current_freq_hz: patch.base_freq_hz(),
            velocity: 1.0f32,
            pitch_bend_semitones: f32::from_bits(0),
            pitch_scale: 1.0f32,
            elapsed_samples: 0,
            filter_sweep_samples: 0,
            control_countdown: 0,
            note_order: 0,
        };
        voice.configure_patch(&patch);
        voice
    }

    /// 現在のサンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// サンプルレートを全内部コンポーネントへ反映します。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let safe_sr = sample_rate.max(1);
        self.sample_rate = safe_sr;
        self.osc.set_sample_rate(safe_sr);
        self.adsr.set_sample_rate(safe_sr);
        self.pitch_env.set_sample_rate(safe_sr);
        self.vibrato_lfo.set_sample_rate(safe_sr);
        self.tremolo_lfo.set_sample_rate(safe_sr);
        self.pwm_lfo.set_sample_rate(safe_sr);
        self.filter_lfo.set_sample_rate(safe_sr);
        self.filter.set_sample_rate(safe_sr);
        self.filter_sweep_samples =
            secs_to_samples(self.patch.filter_sweep().sweep_secs(), safe_sr);
    }

    /// 適用中のパッチ参照を返します。
    pub const fn patch(&self) -> &SynthPatch {
        &self.patch
    }

    /// パッチ設定を各 DSP コンポーネントへ反映します。
    pub fn configure_patch(&mut self, patch: &SynthPatch) {
        let copied = *patch;
        self.patch = copied;
        self.osc.set_waveform(copied.waveform());
        self.osc.set_duty(copied.pulse_duty());
        self.osc.set_quality(copied.quality());
        self.osc.reseed_noise(copied.noise_seed());
        self.adsr.set_config(copied.adsr());
        self.pitch_env.set_config(copied.pitch_envelope());
        let modulation = copied.modulation();
        self.vibrato_lfo.set_config(modulation.vibrato_lfo());
        self.tremolo_lfo.set_config(modulation.tremolo_lfo());
        self.pwm_lfo.set_config(modulation.pwm_lfo());
        let filter_sweep = copied.filter_sweep();
        self.filter_lfo.set_config(filter_sweep.filter_lfo());
        self.filter.set_config(copied.filter());
        self.filter_sweep_samples = secs_to_samples(filter_sweep.sweep_secs(), self.sample_rate);
    }

    /// 指定周波数（Hz）とベロシティ（`[0.0, 1.0]`）で発音を開始します。
    pub fn trigger_hz(&mut self, freq_hz: f32, velocity: f32) {
        let safe_freq = if freq_hz.is_finite() && freq_hz > 0.0f32 {
            freq_hz
        } else {
            self.patch.base_freq_hz()
        };
        let max_hz = (self.sample_rate as f32) * 0.495f32;
        self.base_freq_hz = MathF::clamp(safe_freq, 0.0f32, max_hz);
        self.current_freq_hz = self.base_freq_hz;
        self.velocity = clamp_gain_f32(velocity);
        self.elapsed_samples = 0;
        self.control_countdown = 0;
        self.osc.reset_phase();
        self.osc.reseed_noise(self.patch.noise_seed());
        self.osc.set_frequency_hz(self.base_freq_hz);
        self.pitch_env.trigger();
        self.vibrato_lfo.trigger();
        self.tremolo_lfo.trigger();
        self.pwm_lfo.trigger();
        self.filter_lfo.trigger();
        self.filter.set_config(self.patch.filter());
        self.filter.reset_state();
        self.adsr.note_on();
    }

    /// MIDI ノート番号（`0..=127`）とベロシティで発音を開始します（範囲外はクランプ）。
    pub fn trigger_midi_note(&mut self, midi_note: u8, velocity: f32) {
        let clamped_midi = midi_note.min(127);
        let freq_hz = midi_to_hz(clamped_midi).unwrap_or(self.patch.base_freq_hz());
        self.trigger_hz(freq_hz, velocity);
    }

    /// パッチを反映し、`patch.base_freq_hz()` でワンショット発音します。
    pub fn trigger_oneshot(&mut self, patch: &SynthPatch) {
        self.configure_patch(patch);
        self.pitch_bend_semitones = f32::from_bits(0);
        self.pitch_scale = 1.0f32;
        self.trigger_hz(patch.base_freq_hz(), 1.0f32);
    }

    /// 再生ピッチ倍率（`[0.03125, 16.0]` クランプ、非有限値は `1.0`）を設定します。
    pub fn set_pitch_scale(&mut self, scale: f32) {
        self.pitch_scale = if scale.is_finite() && scale > 0.0f32 {
            MathF::clamp(scale, MIN_VOICE_PITCH_SCALE, MAX_VOICE_PITCH_SCALE)
        } else {
            1.0f32
        };
    }

    /// 現在の再生ピッチ倍率を返します。
    pub const fn pitch_scale(&self) -> f32 {
        self.pitch_scale
    }

    /// リアルタイムピッチベンド（半音、`[-48.0, 48.0]` クランプ）を設定します。
    pub fn set_pitch_bend_semitones(&mut self, semitones: f32) {
        self.pitch_bend_semitones = if semitones.is_finite() {
            MathF::clamp(
                semitones,
                -MAX_PITCH_BEND_SEMITONES,
                MAX_PITCH_BEND_SEMITONES,
            )
        } else {
            f32::from_bits(0)
        };
    }

    /// 現在のピッチベンド（半音）を返します。
    pub const fn pitch_bend_semitones(&self) -> f32 {
        self.pitch_bend_semitones
    }

    /// ピッチホイール値（`[-1.0, 1.0]`）とベンド幅（半音）からピッチベンドを設定します。
    pub fn set_pitch_wheel(&mut self, bipolar: f32, range_semitones: f32) {
        let wheel = if bipolar.is_finite() {
            MathF::clamp(bipolar, -1.0f32, 1.0f32)
        } else {
            f32::from_bits(0)
        };
        let range = if range_semitones.is_finite() && range_semitones > 0.0f32 {
            MathF::clamp(range_semitones, 0.0f32, MAX_PITCH_BEND_SEMITONES)
        } else {
            f32::from_bits(0)
        };
        self.set_pitch_bend_semitones(wheel * range);
    }

    /// ノートオフを発火し、Release ステージへ移行させます。
    pub fn note_off(&mut self) {
        self.adsr.note_off();
    }

    /// 発音・エンベロープ・フィルタ状態を即時初期化します。
    pub fn reset(&mut self) {
        self.adsr.reset();
        self.osc.reset_phase();
        self.osc.reseed_noise(self.patch.noise_seed());
        self.pitch_env.reset();
        self.vibrato_lfo.reset();
        self.tremolo_lfo.reset();
        self.pwm_lfo.reset();
        self.filter_lfo.reset();
        self.filter.reset_state();
        self.pitch_scale = 1.0f32;
        self.elapsed_samples = 0;
        self.control_countdown = 0;
        self.current_freq_hz = self.base_freq_hz;
    }

    /// 現在発音中（ADSR が `Idle` 以外）かどうかを返します。
    pub const fn is_active(&self) -> bool {
        self.adsr.is_active()
    }

    /// 現在の ADSR エンベロープレベル（`[0.0, 1.0]`）を返します。
    pub const fn current_envelope_level(&self) -> f32 {
        self.adsr.current_level()
    }

    /// 発音開始からの経過サンプル数を返します。
    pub const fn elapsed_samples(&self) -> u64 {
        self.elapsed_samples
    }

    /// 変調反映後の現在の実効発振周波数（Hz）を返します。
    pub const fn current_frequency_hz(&self) -> f32 {
        self.current_freq_hz
    }

    fn update_filter_cutoff(&mut self, filter_lfo_bipolar: f32) {
        let filter_cfg = self.patch.filter();
        if filter_cfg.mode() == BiquadMode::Bypass {
            return;
        }
        let sweep = self.patch.filter_sweep();
        if !sweep.is_dynamic() {
            return;
        }
        let sweep_offset = if self.filter_sweep_samples == 0 {
            sweep.end_offset_semitones()
        } else {
            let t = MathF::clamp(
                (self.elapsed_samples as f32) / (self.filter_sweep_samples as f32),
                0.0f32,
                1.0f32,
            );
            sweep.start_offset_semitones()
                + (sweep.end_offset_semitones() - sweep.start_offset_semitones()) * t
        };
        let total_offset = sweep_offset + filter_lfo_bipolar * sweep.lfo_depth_semitones();
        let target_hz = filter_cfg.cutoff_hz() * semitones_to_freq_ratio(total_offset);
        self.filter.set_cutoff_hz(target_hz);
    }

    /// ヒープ確保ゼロで次の 1 サンプル（`[-1.0, 1.0]`）を生成します。
    pub fn next_sample(&mut self) -> f32 {
        if !self.adsr.is_active() {
            return f32::from_bits(0);
        }

        let env_level = self.adsr.next_level();
        if !self.adsr.is_active() && env_level == 0.0f32 {
            return f32::from_bits(0);
        }

        let modulation = self.patch.modulation();
        let pitch_env_semi = self.pitch_env.next_semitones();
        let vib_raw = self.vibrato_lfo.next_bipolar();
        let trem_raw = self.tremolo_lfo.next_unipolar();
        let pwm_raw = self.pwm_lfo.next_bipolar();
        let flt_lfo_raw = self.filter_lfo.next_bipolar();

        let total_semi = pitch_env_semi
            + self.pitch_bend_semitones
            + vib_raw * modulation.vibrato_depth_semitones();
        let base_eff = self.base_freq_hz * semitones_to_freq_ratio(total_semi);
        let eff_freq = if self.pitch_scale == 1.0f32 {
            base_eff
        } else {
            base_eff * self.pitch_scale
        };
        self.osc.set_frequency_hz(eff_freq);
        self.current_freq_hz = self.osc.frequency_hz();

        let pwm_offset = pwm_raw * modulation.pwm_depth();
        let raw_osc = self.osc.next_sample_with_pwm(pwm_offset);

        if self.control_countdown == 0 {
            self.update_filter_cutoff(flt_lfo_raw);
            self.control_countdown = CONTROL_RATE_INTERVAL.saturating_sub(1);
        } else {
            self.control_countdown = self.control_countdown.saturating_sub(1);
        }

        let filtered = self.filter.process_sample(raw_osc);
        let tremolo_gain = clamp_gain_f32(1.0f32 - modulation.tremolo_depth() * trem_raw);
        let sample = filtered * env_level * self.velocity * self.patch.gain() * tremolo_gain;
        self.elapsed_samples = self.elapsed_samples.saturating_add(1);
        sanitize_unit_f32(sample)
    }

    /// ヒープ確保ゼロでモノラルサンプル列をレンダリングします。
    pub fn render_mono(&mut self, out: &mut [f32]) {
        for dst in out.iter_mut() {
            *dst = self.next_sample();
        }
    }
}

/// レンダリング中ヒープ確保ゼロの事前確保マルチボイス汎用シンセサイザです。
pub struct GeneralSynth {
    sample_rate: u32,
    channels: u16,
    master_gain: f32,
    default_patch: SynthPatch,
    voices: Vec<SynthVoice>,
    pans: Vec<f32>,
    next_order: u64,
}

impl GeneralSynth {
    /// 失敗しない既定構築（8 ボイス・モノラル、`sample_rate == 0` 時は `1` 以上に保護）です。
    pub fn new(sample_rate: u32) -> Self {
        let safe_sr = sample_rate.max(1);
        let mut voices = Vec::with_capacity(DEFAULT_GENERAL_SYNTH_VOICES);
        let mut pans = Vec::with_capacity(DEFAULT_GENERAL_SYNTH_VOICES);
        for _ in 0..DEFAULT_GENERAL_SYNTH_VOICES {
            voices.push(SynthVoice::new(safe_sr));
            pans.push(f32::from_bits(0));
        }
        Self {
            sample_rate: safe_sr,
            channels: 1,
            master_gain: 0.8f32,
            default_patch: SynthPatch::new(),
            voices,
            pans,
            next_order: 1,
        }
    }

    /// サンプルレートとチャンネル数（`1` または `2`）を検証して 8 ボイス構成で構築します。
    pub fn create(sample_rate: u32, channels: u16) -> Result<Self, SynthError> {
        Self::create_with_voices(sample_rate, channels, DEFAULT_GENERAL_SYNTH_VOICES)
    }

    /// サンプルレート・チャンネル数・ボイス数を検証して構築します。
    pub fn create_with_voices(
        sample_rate: u32,
        channels: u16,
        voice_count: usize,
    ) -> Result<Self, SynthError> {
        validate_synth_sample_rate(sample_rate)?;
        if channels != 1 && channels != 2 {
            return Err(SynthError::from_kind(SynthErrorKind::InvalidChannelCount));
        }
        if voice_count == 0 || voice_count > MAX_GENERAL_SYNTH_VOICES {
            return Err(SynthError::new(
                SynthErrorKind::InvalidParameter,
                "汎用シンセのボイス数は 1〜32 の範囲で指定してください",
            ));
        }
        let mut voices = Vec::with_capacity(voice_count);
        let mut pans = Vec::with_capacity(voice_count);
        for _ in 0..voice_count {
            voices.push(SynthVoice::new(sample_rate));
            pans.push(f32::from_bits(0));
        }
        Ok(Self {
            sample_rate,
            channels,
            master_gain: 0.8f32,
            default_patch: SynthPatch::new(),
            voices,
            pans,
            next_order: 1,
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

    /// 確保済みボイス数を返します。
    pub fn voice_count(&self) -> usize {
        self.voices.len()
    }

    /// 現在アクティブなボイス数を返します。
    pub fn active_voice_count(&self) -> usize {
        self.voices.iter().filter(|v| v.is_active()).count()
    }

    /// いずれかのボイスがアクティブかどうかを返します。
    pub fn is_any_voice_active(&self) -> bool {
        self.voices.iter().any(|v| v.is_active())
    }

    /// 指定インデックスのボイス参照を返します。
    pub fn voice(&self, index: usize) -> Option<&SynthVoice> {
        self.voices.get(index)
    }

    /// 指定インデックスのボイス可変参照を返します。
    pub fn voice_mut(&mut self, index: usize) -> Option<&mut SynthVoice> {
        self.voices.get_mut(index)
    }

    /// マスターゲイン（`[0.0, 1.0]` クランプ）を設定します。
    pub fn set_master_gain(&mut self, gain: f32) {
        self.master_gain = clamp_gain_f32(gain);
    }

    /// 現在のマスターゲインを返します。
    pub const fn master_gain(&self) -> f32 {
        self.master_gain
    }

    /// 指定ボイスのステレオパン（`-1.0..=1.0`）を設定します。
    pub fn set_voice_pan(&mut self, index: usize, pan: f32) {
        let safe_pan = if pan.is_finite() {
            MathF::clamp(pan, -1.0f32, 1.0f32)
        } else {
            f32::from_bits(0)
        };
        if let Some(slot) = self.pans.get_mut(index) {
            *slot = safe_pan;
        }
    }

    /// 指定ボイスのステレオパンを返します。
    pub fn voice_pan(&self, index: usize) -> f32 {
        self.pans.get(index).copied().unwrap_or(0.0f32)
    }

    /// ポリフォニック発音で用いる既定パッチを設定します。
    pub fn set_default_patch(&mut self, patch: &SynthPatch) {
        self.default_patch = *patch;
    }

    /// 既定パッチ参照を返します。
    pub const fn default_patch(&self) -> &SynthPatch {
        &self.default_patch
    }

    fn allocate_voice_index(&self) -> Option<usize> {
        if let Some((idx, _)) = self.voices.iter().enumerate().find(|(_, v)| !v.is_active()) {
            return Some(idx);
        }
        let mut oldest_idx = None;
        let mut oldest_order = u64::MAX;
        for (idx, voice) in self.voices.iter().enumerate() {
            if voice.note_order < oldest_order {
                oldest_order = voice.note_order;
                oldest_idx = Some(idx);
            }
        }
        oldest_idx
    }

    /// 空きボイスまたは最古ボイスへ既定パッチ＋周波数で発音を割り当てます。
    pub fn note_on_hz(&mut self, freq_hz: f32, velocity: f32) -> Option<usize> {
        let patch = self.default_patch;
        self.note_on_patch_hz(&patch, freq_hz, velocity)
    }

    /// 空きボイスまたは最古ボイスへ既定パッチ＋MIDI ノートで発音を割り当てます。
    pub fn note_on_midi(&mut self, midi_note: u8, velocity: f32) -> Option<usize> {
        let patch = self.default_patch;
        self.note_on_patch_midi(&patch, midi_note, velocity)
    }

    /// 指定パッチ・周波数・ベロシティでポリフォニック発音し、割当ボイス番号を返します。
    pub fn note_on_patch_hz(
        &mut self,
        patch: &SynthPatch,
        freq_hz: f32,
        velocity: f32,
    ) -> Option<usize> {
        let idx = self.allocate_voice_index()?;
        let order = self.next_order;
        self.next_order = self.next_order.saturating_add(1);
        let voice = self.voices.get_mut(idx)?;
        voice.configure_patch(patch);
        voice.trigger_hz(freq_hz, velocity);
        voice.note_order = order;
        Some(idx)
    }

    /// 指定パッチ・MIDI ノート・ベロシティでポリフォニック発音し、割当ボイス番号を返します。
    pub fn note_on_patch_midi(
        &mut self,
        patch: &SynthPatch,
        midi_note: u8,
        velocity: f32,
    ) -> Option<usize> {
        let freq_hz = midi_to_hz(midi_note.min(127)).unwrap_or(patch.base_freq_hz());
        self.note_on_patch_hz(patch, freq_hz, velocity)
    }

    /// ワンショット SE パッチを空きボイスまたは最古ボイスで発音します。
    pub fn trigger_patch_oneshot(&mut self, patch: &SynthPatch) -> Option<usize> {
        self.note_on_patch_hz(patch, patch.base_freq_hz(), 1.0f32)
    }

    /// 全ボイスにノートオフを発火します。
    pub fn all_notes_off(&mut self) {
        for voice in self.voices.iter_mut() {
            voice.note_off();
        }
    }

    /// 全ボイスを即時初期化します。
    pub fn reset(&mut self) {
        for voice in self.voices.iter_mut() {
            voice.reset();
        }
    }

    fn next_stereo_pair(&mut self) -> (f32, f32) {
        let mut sum_l = f32::from_bits(0);
        let mut sum_r = f32::from_bits(0);
        for (voice, &pan) in self.voices.iter_mut().zip(self.pans.iter()) {
            if !voice.is_active() {
                continue;
            }
            let s = voice.next_sample();
            if self.channels == 1 {
                sum_l += s;
            } else {
                let (wl, wr) = pan_weights(pan);
                sum_l += s * wl;
                sum_r += s * wr;
            }
        }
        let scale = DEFAULT_VOICE_HEADROOM * self.master_gain;
        if self.channels == 1 {
            let mono = sanitize_unit_f32(sum_l * scale);
            (mono, mono)
        } else {
            (
                sanitize_unit_f32(sum_l * scale),
                sanitize_unit_f32(sum_r * scale),
            )
        }
    }

    /// ヒープ確保ゼロでモノラルミックス波形をレンダリングします。
    pub fn render_mono(&mut self, out: &mut [f32]) {
        for dst in out.iter_mut() {
            let mut sum = f32::from_bits(0);
            for voice in self.voices.iter_mut() {
                if voice.is_active() {
                    sum += voice.next_sample();
                }
            }
            *dst = sanitize_unit_f32(sum * DEFAULT_VOICE_HEADROOM * self.master_gain);
        }
    }

    /// ヒープ確保ゼロでインターリーブ `f32` フレームをレンダリングします。
    pub fn render_interleaved(&mut self, out_interleaved: &mut [f32]) -> Result<usize, SynthError> {
        let ch = self.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(SynthError::from_kind(SynthErrorKind::BufferAlignment));
        }
        let frames = out_interleaved.len() / ch;
        if ch == 1 {
            for dst in out_interleaved.iter_mut() {
                *dst = self.next_stereo_pair().0;
            }
        } else {
            for frame in out_interleaved.chunks_exact_mut(2) {
                let (l, r) = self.next_stereo_pair();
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

    /// ヒープ確保ゼロでインターリーブ `f32` フレームをレンダリングします（`SynthSource` 互換）。
    pub fn render_frames_f32(&mut self, out_interleaved: &mut [f32]) -> Result<usize, SynthError> {
        self.render_interleaved(out_interleaved)
    }

    /// ヒープ確保ゼロでインターリーブ `i16` フレームをレンダリングします（`SynthSource` 互換）。
    pub fn render_frames_i16(&mut self, out_interleaved: &mut [i16]) -> Result<usize, SynthError> {
        let ch = self.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(SynthError::from_kind(SynthErrorKind::BufferAlignment));
        }
        let frames = out_interleaved.len() / ch;
        if ch == 1 {
            for dst in out_interleaved.iter_mut() {
                *dst = f32_to_i16_deterministic(self.next_stereo_pair().0);
            }
        } else {
            for frame in out_interleaved.chunks_exact_mut(2) {
                let (l, r) = self.next_stereo_pair();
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

impl SynthSource for GeneralSynth {
    fn sample_rate(&self) -> u32 {
        GeneralSynth::sample_rate(self)
    }

    fn channels(&self) -> u16 {
        GeneralSynth::channels(self)
    }

    fn render_frames_f32(&mut self, out_interleaved: &mut [f32]) -> Result<usize, SynthError> {
        GeneralSynth::render_frames_f32(self, out_interleaved)
    }

    fn render_frames_i16(&mut self, out_interleaved: &mut [i16]) -> Result<usize, SynthError> {
        GeneralSynth::render_frames_i16(self, out_interleaved)
    }
}
