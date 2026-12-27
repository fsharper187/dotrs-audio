use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::envelope::{ChipEnvelope, GateLength};
use crate::error::{
    SynthError, SynthErrorKind, SynthSource, clamp_gain_f32, f32_to_i16_deterministic,
    sanitize_unit_f32,
};
use crate::mixer::{ChiptuneChannelMask, ChiptuneSynth, SynthChannel};
use crate::osc_noise::NoiseMode;
use crate::osc_pulse::PulseDuty;
use crate::pitch::Pitch;
use crate::seq::mml_compiler::parse_mml_song;
use crate::seq::quota::SequencerQuota;
use crate::seq::score::{NotePitch, SeqEvent, SongScore, TrackTarget};
use crate::seq::seq_common::{
    ChipTrackRuntime, Q16_ONE, SequencerLoopMode, SequencerState, apply_cents_to_hz,
    build_dpcm_presets, calc_tick_step_q32, midi_and_cents_to_hz, tempo_scale_to_q16,
};

/// ファミコン風 5ch `ChiptuneSynth` を Q32.32 サンプル精度で駆動するシーケンサです。
pub struct ChiptuneSequencer {
    score: SongScore,
    synth: ChiptuneSynth,
    dpcm_presets: Vec<Vec<u8>>,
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
    ducking_mask: ChiptuneChannelMask,
    tracks: Vec<ChipTrackRuntime>,
}

impl ChiptuneSequencer {
    /// コンパイル済み `SongScore` からシーケンサを構築します。
    pub fn create(
        score: SongScore,
        sample_rate: u32,
        loop_mode: SequencerLoopMode,
    ) -> Result<Self, SynthError> {
        let mut synth = ChiptuneSynth::create(sample_rate, 2)?;
        let dpcm_presets = build_dpcm_presets();
        if let Some(first_preset) = dpcm_presets.first() {
            let _ = synth.dpcm_mut().load_sample(first_preset);
        }
        let initial_bpm = score.initial_bpm();
        let tick_step_q32 = calc_tick_step_q32(initial_bpm, score.ppqn(), Q16_ONE, sample_rate);
        let track_count = score.track_count();
        let mut seq = Self {
            score,
            synth,
            dpcm_presets,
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
            ducking_mask: ChiptuneChannelMask::NONE,
            tracks: vec![ChipTrackRuntime::new(); track_count],
        };
        seq.dispatch_due_events();
        Ok(seq)
    }

    /// MML 文字列をコンパイルしてシーケンサを構築します。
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

    fn target_to_channel(target: TrackTarget) -> SynthChannel {
        match target {
            TrackTarget::ChiptunePulse1 => SynthChannel::Pulse1,
            TrackTarget::ChiptunePulse2 => SynthChannel::Pulse2,
            TrackTarget::ChiptuneTriangle => SynthChannel::Triangle,
            TrackTarget::ChiptuneNoise => SynthChannel::Noise,
            TrackTarget::ChiptuneDpcm => SynthChannel::Dpcm,
            TrackTarget::SynthSlot(slot) => match slot % 3 {
                0 => SynthChannel::Pulse1,
                1 => SynthChannel::Pulse2,
                _ => SynthChannel::Triangle,
            },
        }
    }

    fn duty_from_u8(duty: u8) -> PulseDuty {
        match duty {
            0 => PulseDuty::Duty12_5,
            1 => PulseDuty::Duty25,
            2 => PulseDuty::Duty50,
            _ => PulseDuty::Duty75,
        }
    }

    fn apply_envelope(&mut self, target: TrackTarget, rt: &ChipTrackRuntime) {
        let vol = (rt.volume.min(15) as f32) / 15.0f32;
        let env = if rt.env_constant {
            ChipEnvelope::constant(vol)
        } else {
            ChipEnvelope::decay(
                vol,
                0.02f32 + (rt.env_period.min(15) as f32) * 0.03f32,
                false,
            )
        };
        match target {
            TrackTarget::ChiptunePulse1 | TrackTarget::SynthSlot(_) => {
                self.synth.pulse1_mut().set_envelope(env);
            }
            TrackTarget::ChiptunePulse2 => self.synth.pulse2_mut().set_envelope(env),
            TrackTarget::ChiptuneTriangle => self.synth.triangle_mut().set_volume(vol),
            TrackTarget::ChiptuneNoise => self.synth.noise_mut().set_envelope(env),
            TrackTarget::ChiptuneDpcm => self.synth.dpcm_mut().set_volume(vol),
        }
    }

    fn trigger_pulse_or_tri(&mut self, target: TrackTarget, duty: u8, hz: f32, legato: bool) {
        let p = Pitch::hz(hz);
        match target {
            TrackTarget::ChiptunePulse1 => {
                let v = self.synth.pulse1_mut();
                v.set_duty(Self::duty_from_u8(duty));
                let _ = if legato && v.is_active() {
                    v.set_pitch(p)
                } else {
                    v.note_on(p, GateLength::Infinite)
                };
            }
            TrackTarget::ChiptunePulse2 => {
                let v = self.synth.pulse2_mut();
                v.set_duty(Self::duty_from_u8(duty));
                let _ = if legato && v.is_active() {
                    v.set_pitch(p)
                } else {
                    v.note_on(p, GateLength::Infinite)
                };
            }
            TrackTarget::ChiptuneTriangle => {
                let v = self.synth.triangle_mut();
                let _ = if legato && v.is_active() {
                    v.set_pitch(p)
                } else {
                    v.note_on(p, GateLength::Infinite)
                };
            }
            TrackTarget::SynthSlot(slot) => {
                let v = if slot % 2 == 0 {
                    self.synth.pulse1_mut()
                } else {
                    self.synth.pulse2_mut()
                };
                let _ = v.note_on(p, GateLength::Infinite);
            }
            _ => {}
        }
    }

    fn trigger_note(
        &mut self,
        target: TrackTarget,
        rt: &mut ChipTrackRuntime,
        pitch: NotePitch,
        legato: bool,
    ) {
        let base_hz = match pitch {
            NotePitch::Midi(m) => midi_and_cents_to_hz(m, 0.0f32),
            NotePitch::FreqHz(hz) => MathF::clamp(hz, 0.5f32, 192_000.0f32),
            NotePitch::NoisePeriod { .. } | NotePitch::DpcmTrigger { .. } => 440.0f32,
        };
        rt.base_hz = base_hz;
        let hz = apply_cents_to_hz(
            base_hz,
            rt.mods.cents_at(self.current_tick, rt.note_start_tick),
        );
        rt.last_mod_hz = hz;
        self.apply_envelope(target, rt);
        match target {
            TrackTarget::ChiptuneNoise => match pitch {
                NotePitch::NoisePeriod {
                    period_index,
                    short_mode,
                } => {
                    self.synth
                        .noise_mut()
                        .set_mode(if short_mode || rt.noise_short {
                            NoiseMode::Short
                        } else {
                            NoiseMode::Long
                        });
                    let _ = self
                        .synth
                        .noise_mut()
                        .trigger_preset(period_index.min(15), GateLength::Infinite);
                }
                NotePitch::Midi(m) => {
                    self.synth.noise_mut().set_mode(if rt.noise_short {
                        NoiseMode::Short
                    } else {
                        NoiseMode::Long
                    });
                    let _ = self
                        .synth
                        .noise_mut()
                        .trigger_preset(m % 16, GateLength::Infinite);
                }
                NotePitch::FreqHz(f) => {
                    let _ = self
                        .synth
                        .noise_mut()
                        .note_on(Pitch::hz(f), GateLength::Infinite);
                }
                NotePitch::DpcmTrigger { .. } => {}
            },
            TrackTarget::ChiptuneDpcm => match pitch {
                NotePitch::DpcmTrigger {
                    preset_id,
                    rate_index,
                    delta_start,
                } => {
                    let p_idx = (preset_id as usize) % self.dpcm_presets.len().max(1);
                    if let Some(bytes) = self.dpcm_presets.get(p_idx) {
                        let _ = self.synth.dpcm_mut().play_preset(
                            bytes,
                            rate_index.min(15),
                            delta_start.min(127),
                            false,
                        );
                    }
                }
                NotePitch::Midi(m) => {
                    if let Some(bytes) = self.dpcm_presets.first() {
                        let _ = self.synth.dpcm_mut().play_preset(bytes, m % 16, 64, false);
                    }
                }
                _ => {}
            },
            _ => self.trigger_pulse_or_tri(target, rt.duty, hz, legato),
        }
    }

    fn note_off_channel(&mut self, target: TrackTarget) {
        match target {
            TrackTarget::ChiptunePulse1 => self.synth.pulse1_mut().note_off(),
            TrackTarget::ChiptunePulse2 => self.synth.pulse2_mut().note_off(),
            TrackTarget::ChiptuneTriangle => self.synth.triangle_mut().note_off(),
            TrackTarget::ChiptuneNoise => self.synth.noise_mut().note_off(),
            TrackTarget::ChiptuneDpcm => self.synth.dpcm_mut().note_off(),
            TrackTarget::SynthSlot(slot) => {
                if slot % 2 == 0 {
                    self.synth.pulse1_mut().note_off();
                } else {
                    self.synth.pulse2_mut().note_off();
                }
            }
        }
    }

    fn update_pitch(&mut self, target: TrackTarget, hz: f32) {
        match target {
            TrackTarget::ChiptunePulse1 => {
                let _ = self.synth.pulse1_mut().set_pitch(Pitch::hz(hz));
            }
            TrackTarget::ChiptunePulse2 => {
                let _ = self.synth.pulse2_mut().set_pitch(Pitch::hz(hz));
            }
            TrackTarget::ChiptuneTriangle => {
                let _ = self.synth.triangle_mut().set_pitch(Pitch::hz(hz));
            }
            TrackTarget::SynthSlot(slot) => {
                if slot % 2 == 0 {
                    let _ = self.synth.pulse1_mut().set_pitch(Pitch::hz(hz));
                } else {
                    let _ = self.synth.pulse2_mut().set_pitch(Pitch::hz(hz));
                }
            }
            TrackTarget::ChiptuneNoise | TrackTarget::ChiptuneDpcm => {}
        }
    }

    fn dispatch_due_events(&mut self) {
        let now = self.current_tick;
        let track_count = self.score.track_count();
        let mut bpm_changed = false;

        for t_idx in 0..track_count {
            let Some(target) = self.score.tracks().get(t_idx).map(|t| t.target()) else {
                continue;
            };

            loop {
                let next_ev = self.tracks.get(t_idx).and_then(|rt| {
                    self.score
                        .tracks()
                        .get(t_idx)
                        .and_then(|t| t.events().get(rt.event_cursor).copied())
                });
                let Some(timed) = next_ev else { break };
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
                        let mut cpy = self
                            .tracks
                            .get(t_idx)
                            .copied()
                            .unwrap_or(ChipTrackRuntime::new());
                        cpy.volume = velocity.min(15);
                        cpy.note_active = gate_ticks > 0;
                        cpy.note_start_tick = now;
                        cpy.gate_end_tick = now.saturating_add(gate_ticks);
                        self.trigger_note(target, &mut cpy, pitch, legato);
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            *rt = cpy;
                        }
                    }
                    SeqEvent::NoteOff => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.note_active = false;
                        }
                        self.note_off_channel(target);
                    }
                    SeqEvent::SetTempoBpm(bpm) => {
                        self.current_bpm = bpm.clamp(20, 600);
                        bpm_changed = true;
                    }
                    SeqEvent::SetVolume(vol) => {
                        let mut cpy = self
                            .tracks
                            .get(t_idx)
                            .copied()
                            .unwrap_or(ChipTrackRuntime::new());
                        cpy.volume = vol.min(15);
                        self.apply_envelope(target, &cpy);
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.volume = cpy.volume;
                        }
                    }
                    SeqEvent::SetPulseDuty(duty) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.duty = duty.min(3);
                        }
                        let d = Self::duty_from_u8(duty);
                        match target {
                            TrackTarget::ChiptunePulse1 => self.synth.pulse1_mut().set_duty(d),
                            TrackTarget::ChiptunePulse2 => self.synth.pulse2_mut().set_duty(d),
                            _ => {}
                        }
                    }
                    SeqEvent::SetChiptuneEnvelope {
                        constant_volume,
                        period_or_vol,
                    } => {
                        let mut cpy = self
                            .tracks
                            .get(t_idx)
                            .copied()
                            .unwrap_or(ChipTrackRuntime::new());
                        cpy.env_constant = constant_volume;
                        cpy.env_period = period_or_vol.min(15);
                        if constant_volume {
                            cpy.volume = period_or_vol.min(15);
                        }
                        self.apply_envelope(target, &cpy);
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            *rt = cpy;
                        }
                    }
                    SeqEvent::SetVibrato {
                        delay_ticks,
                        period_ticks,
                        depth_cents,
                    } => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.mods
                                .apply_vibrato(delay_ticks, period_ticks, depth_cents);
                        }
                    }
                    SeqEvent::SetArpeggio {
                        semitone_1,
                        semitone_2,
                        step_ticks,
                    } => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.mods.apply_arpeggio(semitone_1, semitone_2, step_ticks);
                        }
                    }
                    SeqEvent::SetDetuneCents(c) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.mods.apply_detune(c);
                        }
                    }
                    SeqEvent::SetPitchSlideCentsPerTick(s) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.mods.apply_slide(s);
                        }
                    }
                    SeqEvent::SetNoiseShortMode(sm) => {
                        if let Some(rt) = self.tracks.get_mut(t_idx) {
                            rt.noise_short = sm;
                        }
                        if target == TrackTarget::ChiptuneNoise {
                            self.synth.noise_mut().set_mode(if sm {
                                NoiseMode::Short
                            } else {
                                NoiseMode::Long
                            });
                        }
                    }
                    SeqEvent::SetStereoPan(pan) => {
                        self.synth.set_channel_pan(
                            Self::target_to_channel(target),
                            (pan as f32) / 100.0f32,
                        );
                    }
                    SeqEvent::SetSynthWaveform(_)
                    | SeqEvent::SetSynthAdsr { .. }
                    | SeqEvent::SetSynthFilter { .. } => {}
                }
            }

            // 同 tick に legato NoteOn があれば gate_end_tick が更新されるため、イベント発火後にゲート終了判定を行う
            let mut should_off = false;
            if let Some(rt) = self.tracks.get_mut(t_idx)
                && rt.note_active
                && now >= rt.gate_end_tick
            {
                rt.note_active = false;
                should_off = true;
            }
            if should_off {
                self.note_off_channel(target);
            }

            let mod_hz = self.tracks.get_mut(t_idx).and_then(|rt| {
                if !rt.note_active || !rt.mods.is_dynamic() {
                    return None;
                }
                let hz = apply_cents_to_hz(rt.base_hz, rt.mods.cents_at(now, rt.note_start_tick));
                if hz.to_bits() != rt.last_mod_hz.to_bits() {
                    rt.last_mod_hz = hz;
                    Some(hz)
                } else {
                    None
                }
            });
            if let Some(hz) = mod_hz {
                self.update_pitch(target, hz);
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
            self.synth.silence_all();
        }
    }

    fn seek_internal(&mut self, target_tick: u64, keep_playing: bool) {
        let clamped_tick = target_tick.min(self.score.total_ticks());
        self.synth.silence_all();
        self.current_tick = clamped_tick;
        self.tick_frac_q32 = 0;
        self.current_bpm = self.score.initial_bpm();
        for t_idx in 0..self.score.track_count() {
            let target = self.score.tracks().get(t_idx).map(|t| t.target());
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
                        if let Some(pan) =
                            rt.apply_seek_state_event(ev.event, &mut self.current_bpm)
                            && let Some(tg) = target
                        {
                            self.synth.set_channel_pan(
                                Self::target_to_channel(tg),
                                (pan as f32) / 100.0f32,
                            );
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

    fn sync_mutes(&mut self) {
        self.synth.set_duck_mask(self.ducking_mask);
        for (t_idx, rt) in self.tracks.iter().enumerate() {
            if let Some(target) = self.score.tracks().get(t_idx).map(|t| t.target()) {
                self.synth
                    .set_channel_muted(Self::target_to_channel(target), rt.muted);
            }
        }
    }

    fn next_stereo_pair(&mut self) -> (f32, f32) {
        if self.state != SequencerState::Playing {
            return (f32::from_bits(0), f32::from_bits(0));
        }
        self.sync_mutes();
        let mut frame = [0.0f32; 2];
        let _ = self.synth.render_frames_f32(&mut frame);
        let total = u64::from(self.tick_frac_q32).saturating_add(self.tick_step_q32);
        let whole_ticks = total >> 32;
        self.tick_frac_q32 = total as u32;
        if whole_ticks > 0 {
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
        (
            sanitize_unit_f32(frame.first().copied().unwrap_or(0.0f32) * self.master_gain),
            sanitize_unit_f32(frame.get(1).copied().unwrap_or(0.0f32) * self.master_gain),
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
    pub fn set_ducking_mask(&mut self, mask: ChiptuneChannelMask) {
        self.ducking_mask = ChiptuneChannelMask::new(mask.bits());
        self.synth.set_duck_mask(self.ducking_mask);
    }
    pub const fn ducking_mask(&self) -> ChiptuneChannelMask {
        self.ducking_mask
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
        self.synth.silence_all();
    }
    pub fn restart(&mut self) {
        self.completed_loops = 0;
        self.synth.reset();
        self.seek_internal(0, true);
    }
    pub fn seek_to_tick(&mut self, tick: u64) {
        self.seek_internal(tick, self.state == SequencerState::Playing);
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
    pub const fn synth(&self) -> &ChiptuneSynth {
        &self.synth
    }
    pub fn synth_mut(&mut self) -> &mut ChiptuneSynth {
        &mut self.synth
    }
    pub const fn score(&self) -> &SongScore {
        &self.score
    }
}

impl SynthSource for ChiptuneSequencer {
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
