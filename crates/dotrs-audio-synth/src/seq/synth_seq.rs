use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::adsr::AdsrConfig;
use crate::biquad::BiquadMode;
use crate::error::{
    SynthError, SynthErrorKind, SynthSource, clamp_gain_f32, f32_to_i16_deterministic,
    sanitize_unit_f32, validate_synth_sample_rate,
};
use crate::oscillator::SynthWaveform;
use crate::patch::SynthPatch;
use crate::seq::mml_compiler::parse_mml_song;
use crate::seq::quota::SequencerQuota;
use crate::seq::score::{MAX_SYNTH_SEQ_SLOTS, NotePitch, SeqEvent, SongScore, TrackTarget};
use crate::seq::seq_common::{
    ModState, Q16_ONE, SequencerLoopMode, SequencerState, apply_cents_to_hz, calc_tick_step_q32,
    midi_and_cents_to_hz, tempo_scale_to_q16,
};
use crate::voice::SynthVoice;

const SYNTH_HEADROOM: f32 = 0.35f32;

fn waveform_from_u8(wf: u8) -> SynthWaveform {
    match wf {
        0 => SynthWaveform::Sine,
        1 | 2 => SynthWaveform::VariablePulse,
        3 => SynthWaveform::Triangle,
        4 => SynthWaveform::Saw,
        _ => SynthWaveform::WhiteNoise,
    }
}

fn duty_ratio_from_u8(duty: u8) -> f32 {
    match duty {
        0 => 0.125f32,
        1 => 0.25f32,
        2 => 0.50f32,
        _ => 0.75f32,
    }
}

fn filter_mode_from_u8(mode: u8) -> BiquadMode {
    match mode {
        1 => BiquadMode::LowPass,
        2 => BiquadMode::HighPass,
        3 => BiquadMode::BandPass,
        _ => BiquadMode::Bypass,
    }
}

fn constant_power_pan(pan: i8) -> (f32, f32) {
    let p = MathF::clamp((pan.clamp(-100, 100) as f32) / 100.0f32, -1.0f32, 1.0f32);
    if p <= -1.0f32 {
        return (1.0f32, f32::from_bits(0));
    }
    if p >= 1.0f32 {
        return (f32::from_bits(0), 1.0f32);
    }
    if p == 0.0f32 {
        let c = core::f32::consts::FRAC_1_SQRT_2;
        return (c, c);
    }
    let theta = (p + 1.0f32) * core::f32::consts::FRAC_PI_4;
    (
        MathF::clamp(MathF::cos(theta), 0.0f32, 1.0f32),
        MathF::clamp(MathF::sin(theta), 0.0f32, 1.0f32),
    )
}

#[derive(Clone, Copy)]
struct SynthTrackRuntime {
    slot_index: usize,
    event_cursor: usize,
    muted: bool,
    note_active: bool,
    gate_end_tick: u64,
    note_start_tick: u64,
    base_hz: f32,
    volume: u8,
    pan: i8,
    mods: ModState,
    last_mod_cents: f32,
    patch: SynthPatch,
}

impl SynthTrackRuntime {
    fn new(slot_index: usize) -> Self {
        let patch = SynthPatch::new()
            .with_waveform(SynthWaveform::VariablePulse)
            .with_pulse_duty(0.5f32)
            .with_gain(0.8f32)
            .with_adsr(
                AdsrConfig::new()
                    .with_attack_secs(0.004f32)
                    .with_decay_secs(0.08f32)
                    .with_sustain_level(0.75f32)
                    .with_release_secs(0.06f32),
            );
        Self {
            slot_index: slot_index.min(MAX_SYNTH_SEQ_SLOTS.saturating_sub(1)),
            event_cursor: 0,
            muted: false,
            note_active: false,
            gate_end_tick: 0,
            note_start_tick: 0,
            base_hz: 440.0f32,
            volume: 12,
            pan: 0,
            mods: ModState::new(),
            last_mod_cents: 0.0f32,
            patch,
        }
    }

    fn reset_playback(&mut self) {
        self.event_cursor = 0;
        self.note_active = false;
        self.gate_end_tick = 0;
        self.note_start_tick = 0;
        self.mods = ModState::new();
        self.last_mod_cents = 0.0f32;
    }
}

/// 最大 8 トラックの汎用 `SynthVoice` を Q32.32 サンプル精度で駆動するシーケンサです。
pub struct SynthSequencer {
    score: SongScore,
    voices: Vec<SynthVoice>,
    sample_rate: u32,
    loop_mode: SequencerLoopMode,
    state: SequencerState,
    current_bpm: u16,
    tempo_scale_q16: u32,
    tick_step_q32: u64,
    current_tick: u64,
    tick_frac_q32: u32,
    completed_loops: u32,
    master_gain: f32,
    tracks: Vec<SynthTrackRuntime>,
}

impl SynthSequencer {
    /// コンパイル済み `SongScore` から汎用シンセシーケンサを構築します。
    pub fn create(
        score: SongScore,
        sample_rate: u32,
        loop_mode: SequencerLoopMode,
    ) -> Result<Self, SynthError> {
        validate_synth_sample_rate(sample_rate)?;
        let mut voices = Vec::with_capacity(MAX_SYNTH_SEQ_SLOTS);
        for _ in 0..MAX_SYNTH_SEQ_SLOTS {
            voices.push(SynthVoice::new(sample_rate));
        }
        let mut tracks = Vec::with_capacity(score.track_count());
        for (i, trk) in score.tracks().iter().enumerate() {
            let slot = match trk.target() {
                TrackTarget::SynthSlot(s) => (s as usize) % MAX_SYNTH_SEQ_SLOTS,
                TrackTarget::ChiptunePulse1 => 0,
                TrackTarget::ChiptunePulse2 => 1,
                TrackTarget::ChiptuneTriangle => 2,
                TrackTarget::ChiptuneNoise => 3,
                TrackTarget::ChiptuneDpcm => 4,
            };
            tracks.push(SynthTrackRuntime::new(if i < MAX_SYNTH_SEQ_SLOTS {
                slot
            } else {
                i % MAX_SYNTH_SEQ_SLOTS
            }));
        }
        let initial_bpm = score.initial_bpm();
        let tick_step_q32 = calc_tick_step_q32(initial_bpm, score.ppqn(), Q16_ONE, sample_rate);
        let mut seq = Self {
            score,
            voices,
            sample_rate,
            loop_mode,
            state: SequencerState::Playing,
            current_bpm: initial_bpm,
            tempo_scale_q16: Q16_ONE,
            tick_step_q32,
            current_tick: 0,
            tick_frac_q32: 0,
            completed_loops: 0,
            master_gain: 1.0f32,
            tracks,
        };
        seq.dispatch_due_events();
        Ok(seq)
    }

    /// MML 文字列をコンパイルして汎用シンセシーケンサを構築します。
    pub fn create_from_mml(
        mml: &str,
        sample_rate: u32,
        loop_mode: SequencerLoopMode,
        quota: &SequencerQuota,
    ) -> Result<Self, SynthError> {
        let score = parse_mml_song(mml, quota).map_err(|e| e.to_synth_error())?;
        Self::create(score, sample_rate, loop_mode)
    }

    fn recompute_step(&mut self) {
        self.tick_step_q32 = calc_tick_step_q32(
            self.current_bpm,
            self.score.ppqn(),
            self.tempo_scale_q16,
            self.sample_rate,
        );
    }

    fn dispatch_due_events(&mut self) {
        let now = self.current_tick;
        let track_count = self.score.track_count();
        let mut bpm_changed = false;

        for t_idx in 0..track_count {
            let slot_idx = self.tracks.get(t_idx).map(|r| r.slot_index).unwrap_or(0);

            // 1. 到達イベントを順次発火
            loop {
                let next_ev = self.tracks.get(t_idx).and_then(|rt| {
                    self.score
                        .tracks()
                        .get(t_idx)
                        .and_then(|t| t.events().get(rt.event_cursor).copied())
                });
                let Some(timed) = next_ev else {
                    break;
                };
                if timed.tick > now {
                    break;
                }
                if let Some(rt) = self.tracks.get_mut(t_idx) {
                    rt.event_cursor = rt.event_cursor.saturating_add(1);
                }
                match timed.event {
                    SeqEvent::NoteOn {
                        pitch,
                        gate_ticks,
                        velocity,
                        legato,
                    } => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.volume = velocity.min(15);
                            rt.note_active = gate_ticks > 0;
                            rt.note_start_tick = now;
                            rt.gate_end_tick = now.saturating_add(gate_ticks);
                            let base_hz = match pitch {
                                NotePitch::Midi(m) => midi_and_cents_to_hz(m, 0.0f32),
                                NotePitch::FreqHz(hz) => MathF::clamp(hz, 1.0f32, 24_000.0f32),
                                NotePitch::NoisePeriod { period_index, .. } => {
                                    1_789_773.0f32 / (16.0f32 * ((period_index as f32) + 1.0f32))
                                }
                                NotePitch::DpcmTrigger { rate_index, .. } => {
                                    80.0f32 + (rate_index as f32) * 20.0f32
                                }
                            };
                            let mod_cents = rt.mods.cents_at(now, rt.note_start_tick);
                            rt.last_mod_cents = mod_cents;
                            let vel_f = (rt.volume as f32) / 15.0f32;
                            if let Some(voice) = self.voices.get_mut(slot_idx) {
                                if legato && voice.is_active() && rt.base_hz > 0.0f32 {
                                    let ratio = apply_cents_to_hz(base_hz, mod_cents) / rt.base_hz;
                                    voice.set_pitch_scale(ratio);
                                } else {
                                    rt.base_hz = base_hz;
                                    voice.configure_patch(&rt.patch);
                                    voice.set_pitch_scale(1.0f32);
                                    voice.set_pitch_bend_semitones(mod_cents / 100.0f32);
                                    voice.trigger_hz(base_hz, vel_f);
                                }
                            }
                        }
                    }
                    SeqEvent::NoteOff => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.note_active = false;
                        }
                        if let Some(voice) = self.voices.get_mut(slot_idx) {
                            voice.note_off();
                        }
                    }
                    SeqEvent::SetTempoBpm(bpm) => {
                        self.current_bpm = bpm.clamp(20, 600);
                        bpm_changed = true;
                    }
                    SeqEvent::SetVolume(vol) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.volume = vol.min(15);
                            rt.patch = rt.patch.with_gain((rt.volume as f32) / 15.0f32);
                        }
                    }
                    SeqEvent::SetPulseDuty(duty) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.patch = rt.patch.with_pulse_duty(duty_ratio_from_u8(duty));
                        }
                    }
                    SeqEvent::SetSynthWaveform(wf) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            let w = waveform_from_u8(wf);
                            rt.patch = rt.patch.with_waveform(w);
                            if wf == 1 {
                                rt.patch = rt.patch.with_pulse_duty(0.5f32);
                            }
                        }
                    }
                    SeqEvent::SetSynthAdsr {
                        attack_ms,
                        decay_ms,
                        sustain_pct,
                        release_ms,
                    } => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            let adsr = AdsrConfig::new()
                                .with_attack_secs((attack_ms as f32) * 0.001f32)
                                .with_decay_secs((decay_ms as f32) * 0.001f32)
                                .with_sustain_level((sustain_pct.min(100) as f32) * 0.01f32)
                                .with_release_secs((release_ms as f32) * 0.001f32);
                            rt.patch = rt.patch.with_adsr(adsr);
                        }
                    }
                    SeqEvent::SetSynthFilter {
                        mode,
                        cutoff_hz,
                        q_x100,
                    } => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            let m = filter_mode_from_u8(mode);
                            let q = (q_x100.max(5) as f32) * 0.01f32;
                            rt.patch = rt.patch.with_filter(m, cutoff_hz as f32, q);
                        }
                    }
                    SeqEvent::SetStereoPan(pan) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.pan = pan.clamp(-100, 100);
                        }
                    }
                    SeqEvent::SetVibrato {
                        delay_ticks,
                        period_ticks,
                        depth_cents,
                    } => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.mods.vib_delay_ticks = delay_ticks;
                            rt.mods.vib_period_ticks = period_ticks;
                            rt.mods.vib_depth_cents = depth_cents;
                        }
                    }
                    SeqEvent::SetArpeggio {
                        semitone_1,
                        semitone_2,
                        step_ticks,
                    } => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.mods.arp_semi1 = semitone_1;
                            rt.mods.arp_semi2 = semitone_2;
                            rt.mods.arp_step_ticks = step_ticks;
                        }
                    }
                    SeqEvent::SetDetuneCents(cents) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.mods.detune_cents = cents.clamp(-200, 200);
                        }
                    }
                    SeqEvent::SetPitchSlideCentsPerTick(cpt) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.mods.slide_cents_per_tick = cpt.clamp(-200, 200);
                        }
                    }
                    SeqEvent::SetChiptuneEnvelope { .. } | SeqEvent::SetNoiseShortMode(_) => {}
                }
            }

            // 2. ゲート終了判定（同 tick の legato NoteOn による誤消音を防止）
            let mut should_off = false;
            if let Some(rt) = self.tracks.get_mut(t_idx)
                && rt.note_active
                && now >= rt.gate_end_tick
            {
                rt.note_active = false;
                should_off = true;
            }
            if should_off && let Some(v) = self.voices.get_mut(slot_idx) {
                v.note_off();
            }

            // 3. アクティブ変調反映
            if let Some(rt) = self.tracks.get_mut(t_idx)
                && rt.note_active
            {
                let mod_cents = rt.mods.cents_at(now, rt.note_start_tick);
                if mod_cents.to_bits() != rt.last_mod_cents.to_bits() {
                    rt.last_mod_cents = mod_cents;
                    if let Some(voice) = self.voices.get_mut(slot_idx) {
                        voice.set_pitch_bend_semitones(mod_cents / 100.0f32);
                    }
                }
            }
        }

        if bpm_changed {
            self.recompute_step();
        }
    }

    fn handle_end_of_score(&mut self) {
        let should_loop = match self.loop_mode {
            SequencerLoopMode::OneShot => false,
            SequencerLoopMode::LoopCount(target) => self.completed_loops.saturating_add(1) < target,
            SequencerLoopMode::Infinite => true,
        };
        self.completed_loops = self.completed_loops.saturating_add(1);
        if should_loop {
            self.seek_internal(self.score.loop_start_tick(), true);
        } else {
            self.state = SequencerState::Finished;
            for v in self.voices.iter_mut() {
                v.note_off();
            }
        }
    }

    fn seek_internal(&mut self, target_tick: u64, keep_playing: bool) {
        let clamped_tick = target_tick.min(self.score.total_ticks());
        for v in self.voices.iter_mut() {
            v.note_off();
        }
        self.current_tick = clamped_tick;
        self.tick_frac_q32 = 0;
        self.current_bpm = self.score.initial_bpm();
        let track_count = self.score.track_count();
        for t_idx in 0..track_count {
            if let Some(rt) = self.tracks.get_mut(t_idx) {
                let keep_muted = rt.muted;
                rt.reset_playback();
                rt.muted = keep_muted;
                if let Some(events) = self.score.tracks().get(t_idx).map(|t| t.events()) {
                    let mut cur = 0usize;
                    while let Some(ev) = events.get(cur) {
                        if ev.tick >= clamped_tick {
                            break;
                        }
                        match ev.event {
                            SeqEvent::SetTempoBpm(b) => self.current_bpm = b.clamp(20, 600),
                            SeqEvent::SetVolume(v) => {
                                rt.volume = v.min(15);
                                rt.patch = rt.patch.with_gain((rt.volume as f32) / 15.0f32);
                            }
                            SeqEvent::SetPulseDuty(d) => {
                                rt.patch = rt.patch.with_pulse_duty(duty_ratio_from_u8(d));
                            }
                            SeqEvent::SetSynthWaveform(wf) => {
                                rt.patch = rt.patch.with_waveform(waveform_from_u8(wf));
                            }
                            SeqEvent::SetSynthAdsr {
                                attack_ms,
                                decay_ms,
                                sustain_pct,
                                release_ms,
                            } => {
                                rt.patch = rt.patch.with_adsr(
                                    AdsrConfig::new()
                                        .with_attack_secs((attack_ms as f32) * 0.001f32)
                                        .with_decay_secs((decay_ms as f32) * 0.001f32)
                                        .with_sustain_level((sustain_pct.min(100) as f32) * 0.01f32)
                                        .with_release_secs((release_ms as f32) * 0.001f32),
                                );
                            }
                            SeqEvent::SetSynthFilter {
                                mode,
                                cutoff_hz,
                                q_x100,
                            } => {
                                rt.patch = rt.patch.with_filter(
                                    filter_mode_from_u8(mode),
                                    cutoff_hz as f32,
                                    (q_x100.max(5) as f32) * 0.01f32,
                                );
                            }
                            SeqEvent::SetStereoPan(pan) => rt.pan = pan.clamp(-100, 100),
                            SeqEvent::SetVibrato {
                                delay_ticks,
                                period_ticks,
                                depth_cents,
                            } => {
                                rt.mods.vib_delay_ticks = delay_ticks;
                                rt.mods.vib_period_ticks = period_ticks;
                                rt.mods.vib_depth_cents = depth_cents;
                            }
                            SeqEvent::SetArpeggio {
                                semitone_1,
                                semitone_2,
                                step_ticks,
                            } => {
                                rt.mods.arp_semi1 = semitone_1;
                                rt.mods.arp_semi2 = semitone_2;
                                rt.mods.arp_step_ticks = step_ticks;
                            }
                            SeqEvent::SetDetuneCents(c) => {
                                rt.mods.detune_cents = c.clamp(-200, 200)
                            }
                            SeqEvent::SetPitchSlideCentsPerTick(s) => {
                                rt.mods.slide_cents_per_tick = s.clamp(-200, 200)
                            }
                            _ => {}
                        }
                        cur = cur.saturating_add(1);
                    }
                    rt.event_cursor = cur;
                }
            }
        }
        self.recompute_step();
        if keep_playing {
            self.state = SequencerState::Playing;
            self.dispatch_due_events();
        }
    }

    fn advance_one_tick_boundary(&mut self) {
        let total = u64::from(self.tick_frac_q32).saturating_add(self.tick_step_q32);
        let whole_ticks = total >> 32;
        self.tick_frac_q32 = total as u32;
        if whole_ticks == 0 {
            return;
        }
        let next_tick = self.current_tick.saturating_add(whole_ticks);
        let total_ticks = self.score.total_ticks();
        if total_ticks > 0 && next_tick >= total_ticks {
            self.current_tick = total_ticks;
            self.handle_end_of_score();
        } else {
            self.current_tick = next_tick;
            self.dispatch_due_events();
        }
    }

    fn next_stereo_pair(&mut self) -> (f32, f32) {
        if self.state != SequencerState::Playing {
            return (f32::from_bits(0), f32::from_bits(0));
        }
        let mut sum_l = f32::from_bits(0);
        let mut sum_r = f32::from_bits(0);
        for rt in self.tracks.iter() {
            if let Some(voice) = self.voices.get_mut(rt.slot_index) {
                let s = voice.next_sample();
                if !rt.muted && s != 0.0f32 {
                    let (pl, pr) = constant_power_pan(rt.pan);
                    sum_l += s * pl;
                    sum_r += s * pr;
                }
            }
        }
        self.advance_one_tick_boundary();
        let gain = SYNTH_HEADROOM * self.master_gain;
        (
            sanitize_unit_f32(sum_l * gain),
            sanitize_unit_f32(sum_r * gain),
        )
    }

    pub fn render_mono(&mut self, out: &mut [f32]) -> usize {
        for dst in out.iter_mut() {
            let (l, r) = self.next_stereo_pair();
            *dst = sanitize_unit_f32(0.5f32 * (l + r));
        }
        out.len()
    }

    pub fn render_stereo(&mut self, out_interleaved: &mut [f32]) -> usize {
        let mut frames = 0usize;
        for frame in out_interleaved.chunks_exact_mut(2) {
            let (l, r) = self.next_stereo_pair();
            if let Some(dl) = frame.first_mut() {
                *dl = l;
            }
            if let Some(dr) = frame.get_mut(1) {
                *dr = r;
            }
            frames = frames.saturating_add(1);
        }
        frames
    }

    pub fn set_tempo_scale(&mut self, scale: f32) {
        self.tempo_scale_q16 = tempo_scale_to_q16(scale);
        self.recompute_step();
    }

    pub fn tempo_scale(&self) -> f32 {
        (self.tempo_scale_q16 as f32) / (Q16_ONE as f32)
    }

    pub const fn base_bpm(&self) -> u16 {
        self.current_bpm
    }

    pub fn effective_bpm(&self) -> f32 {
        (self.current_bpm as f32) * self.tempo_scale()
    }

    pub fn set_loop_mode(&mut self, mode: SequencerLoopMode) {
        self.loop_mode = mode;
    }

    pub const fn loop_mode(&self) -> SequencerLoopMode {
        self.loop_mode
    }

    pub fn set_track_muted(&mut self, track_index: usize, muted: bool) {
        if let Some(rt) = self.tracks.get_mut(track_index) {
            rt.muted = muted;
        }
    }

    pub fn is_track_muted(&self, track_index: usize) -> bool {
        self.tracks
            .get(track_index)
            .map(|r| r.muted)
            .unwrap_or(false)
    }

    pub fn set_master_gain(&mut self, gain: f32) {
        self.master_gain = clamp_gain_f32(gain);
    }

    pub const fn master_gain(&self) -> f32 {
        self.master_gain
    }

    pub fn pause(&mut self) {
        if self.state == SequencerState::Playing {
            self.state = SequencerState::Paused;
        }
    }

    pub fn resume(&mut self) {
        if self.state == SequencerState::Paused {
            self.state = SequencerState::Playing;
        }
    }

    pub fn stop(&mut self) {
        self.state = SequencerState::Stopped;
        for v in self.voices.iter_mut() {
            v.reset();
        }
    }

    pub fn restart(&mut self) {
        self.completed_loops = 0;
        for v in self.voices.iter_mut() {
            v.reset();
        }
        self.seek_internal(0, true);
    }

    pub fn seek_to_tick(&mut self, tick: u64) {
        let playing = self.state == SequencerState::Playing;
        self.seek_internal(tick, playing);
    }

    pub const fn current_tick(&self) -> u64 {
        self.current_tick
    }

    pub const fn total_ticks(&self) -> u64 {
        self.score.total_ticks()
    }

    pub const fn completed_loops(&self) -> u32 {
        self.completed_loops
    }

    pub const fn state(&self) -> SequencerState {
        self.state
    }

    pub const fn is_finished(&self) -> bool {
        matches!(self.state, SequencerState::Finished)
    }

    pub fn voice(&self, slot: usize) -> Option<&SynthVoice> {
        self.voices.get(slot)
    }

    pub fn voice_mut(&mut self, slot: usize) -> Option<&mut SynthVoice> {
        self.voices.get_mut(slot)
    }

    pub const fn score(&self) -> &SongScore {
        &self.score
    }
}

impl SynthSource for SynthSequencer {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn channels(&self) -> u16 {
        2
    }

    fn render_frames_f32(&mut self, out_interleaved: &mut [f32]) -> Result<usize, SynthError> {
        if out_interleaved.len() % 2 != 0 {
            return Err(SynthError::from_kind(SynthErrorKind::BufferAlignment));
        }
        Ok(self.render_stereo(out_interleaved))
    }

    fn render_frames_i16(&mut self, out_interleaved: &mut [i16]) -> Result<usize, SynthError> {
        if out_interleaved.len() % 2 != 0 {
            return Err(SynthError::from_kind(SynthErrorKind::BufferAlignment));
        }
        let mut frames = 0usize;
        for frame in out_interleaved.chunks_exact_mut(2) {
            let (l, r) = self.next_stereo_pair();
            if let Some(dl) = frame.first_mut() {
                *dl = f32_to_i16_deterministic(l);
            }
            if let Some(dr) = frame.get_mut(1) {
                *dr = f32_to_i16_deterministic(r);
            }
            frames = frames.saturating_add(1);
        }
        Ok(frames)
    }
}
