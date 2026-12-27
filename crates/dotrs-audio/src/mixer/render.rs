use dotrs_audio_core::{AudioError, AudioErrorKind, map_frame_channels, sample_f32_to_i16};
use dotrs_audio_synth::{ChiptuneChannelMask, SynthError, SynthErrorKind, SynthSource};

use crate::mixer::bus::{BusState, stereo_balance_gains, stereo_pan_gains};
use crate::mixer::clip::calc_clip_step_q32;
use crate::mixer::command::MixerCommand;
use crate::mixer::engine::AudioMixer;
use crate::stream::AudioOutputStream;

const STREAM_STACK_SAMPLES: usize = 512;

impl AudioMixer {
    /// コマンドリングに蓄積された全コマンドをロック待ちゼロで消費・適用します。
    pub fn drain_commands(&mut self) -> usize {
        let mut count = 0usize;
        while let Some(cmd) = self.command_queue.pop() {
            self.apply_command(cmd);
            count = count.saturating_add(1);
        }
        count
    }

    fn apply_command(&mut self, command: MixerCommand) {
        match command {
            MixerCommand::PlayPatch { patch_id, params } => {
                let _ = self.play_patch(patch_id, params);
            }
            MixerCommand::PlayArchetypeSfx {
                archetype,
                seed,
                params,
            } => {
                let _ = self.play_archetype_sfx(archetype, seed, params);
            }
            MixerCommand::PlayClip { clip_id, params } => {
                let _ = self.play_clip(clip_id, params);
            }
            MixerCommand::StopVoice {
                handle,
                fade_out_frames,
            } => {
                let _ = self.stop_voice(handle, fade_out_frames);
            }
            MixerCommand::SetVoiceGain { handle, gain } => {
                let _ = self.set_voice_gain(handle, gain);
            }
            MixerCommand::SetVoicePan { handle, pan } => {
                let _ = self.set_voice_pan(handle, pan);
            }
            MixerCommand::SetVoicePitch {
                handle,
                pitch_scale,
            } => {
                let _ = self.set_voice_pitch(handle, pitch_scale);
            }
            MixerCommand::SetBusGain { bus, gain } => self.set_bus_gain(bus, gain),
            MixerCommand::SetBusPan { bus, pan } => self.set_bus_pan(bus, pan),
            MixerCommand::SetBusMute { bus, muted } => self.set_bus_mute(bus, muted),
            MixerCommand::SetBusPitch { bus, pitch_scale } => self.set_bus_pitch(bus, pitch_scale),
            MixerCommand::StopBus {
                bus,
                fade_out_frames,
            } => self.stop_bus(bus, fade_out_frames),
            MixerCommand::StopAll { fade_out_frames } => self.stop_all(fade_out_frames),
            MixerCommand::SetPaused { paused } => self.set_paused(paused),
            MixerCommand::SetLimiterEnabled { enabled } => self.set_limiter_enabled(enabled),
            MixerCommand::SetSoftClipMode { mode } => self.set_soft_clip_mode(mode),
            MixerCommand::SetBgmTempoScale { scale } => self.set_bgm_tempo_scale(scale),
            MixerCommand::PauseBgmSequencer => self.pause_bgm_sequencer(),
            MixerCommand::ResumeBgmSequencer => self.resume_bgm_sequencer(),
            MixerCommand::RestartBgmSequencer => self.restart_bgm_sequencer(),
            MixerCommand::StopBgmSequencer => self.stop_bgm_sequencer(),
            MixerCommand::SetBgmTrackMuted { track_index, muted } => {
                self.set_bgm_track_muted(track_index as usize, muted);
            }
        }
    }

    fn compute_active_duck_mask(&self) -> ChiptuneChannelMask {
        let mut mask = self.chiptune_base_duck;
        for slot in &self.synth_slots {
            if slot.meta.active {
                mask |= slot.meta.params.chiptune_duck_mask();
            }
        }
        for slot in &self.clip_slots {
            if slot.meta.active {
                mask |= slot.meta.params.chiptune_duck_mask();
            }
        }
        mask
    }

    fn sync_chiptune_duck_mask(&mut self) {
        let external = self.chiptune.duck_mask();
        if external != self.chiptune_applied_duck {
            self.chiptune_base_duck = external;
        }
        let target = self.compute_active_duck_mask();
        if target != self.chiptune_applied_duck || external != target {
            self.chiptune.set_duck_mask(target);
            self.chiptune_applied_duck = target;
        }
    }

    fn render_one_stereo_frame(&mut self) -> (f32, f32) {
        if self.paused {
            return (f32::from_bits(0), f32::from_bits(0));
        }

        let mut bus_l = [0.0f32; 4];
        let mut bus_r = [0.0f32; 4];
        let bus_pitches = [
            self.buses
                .first()
                .map(|b| b.config().pitch_scale())
                .unwrap_or(1.0f32),
            self.buses
                .get(1)
                .map(|b| b.config().pitch_scale())
                .unwrap_or(1.0f32),
            self.buses
                .get(2)
                .map(|b| b.config().pitch_scale())
                .unwrap_or(1.0f32),
            self.buses
                .get(3)
                .map(|b| b.config().pitch_scale())
                .unwrap_or(1.0f32),
        ];

        self.sync_chiptune_duck_mask();

        if self.bgm_seq.is_active() {
            let (sl, sr) = self
                .bgm_seq
                .render_one_stereo_frame(self.chiptune_applied_duck);
            let b_idx = crate::mixer::bus::MixerBus::Bgm.index();
            if let Some(dl) = bus_l.get_mut(b_idx) {
                *dl += sl;
            }
            if let Some(dr) = bus_r.get_mut(b_idx) {
                *dr += sr;
            }
        }

        if self.chiptune_cfg.enabled {
            let mut chip_frame = [0.0f32; 2];
            if self.chiptune.render_frames_f32(&mut chip_frame).is_ok() {
                let (bl, br) = stereo_balance_gains(self.chiptune_cfg.pan, self.pan_law);
                let l = chip_frame.first().copied().unwrap_or(0.0f32) * self.chiptune_cfg.gain * bl;
                let r = chip_frame.get(1).copied().unwrap_or(0.0f32) * self.chiptune_cfg.gain * br;
                let b_idx = self.chiptune_cfg.bus.index();
                if let Some(dl) = bus_l.get_mut(b_idx) {
                    *dl += l;
                }
                if let Some(dr) = bus_r.get_mut(b_idx) {
                    *dr += r;
                }
            }
        }
        if self.general_cfg.enabled {
            let mut gen_frame = [0.0f32; 2];
            if self
                .general_synth
                .render_interleaved(&mut gen_frame)
                .is_ok()
            {
                let (bl, br) = stereo_balance_gains(self.general_cfg.pan, self.pan_law);
                let l = gen_frame.first().copied().unwrap_or(0.0f32) * self.general_cfg.gain * bl;
                let r = gen_frame.get(1).copied().unwrap_or(0.0f32) * self.general_cfg.gain * br;
                let b_idx = self.general_cfg.bus.index();
                if let Some(dl) = bus_l.get_mut(b_idx) {
                    *dl += l;
                }
                if let Some(dr) = bus_r.get_mut(b_idx) {
                    *dr += r;
                }
            }
        }

        for slot in self.synth_slots.iter_mut() {
            if !slot.meta.active {
                continue;
            }
            let Some(fade_gain) = slot.meta.next_fade_gain() else {
                slot.voice.reset();
                continue;
            };
            let b_idx = slot.meta.params.bus().index();
            let bus_pitch = bus_pitches.get(b_idx).copied().unwrap_or(1.0f32);
            let eff_pitch = slot.meta.params.pitch_scale() * bus_pitch;
            slot.voice.set_pitch_scale(eff_pitch);
            let sample = slot.voice.next_sample();
            if !slot.voice.is_active() {
                slot.meta.deactivate();
            }
            let (pl, pr) = stereo_pan_gains(slot.meta.params.pan(), self.pan_law);
            let amp = sample * slot.meta.params.gain() * fade_gain;
            if let Some(dl) = bus_l.get_mut(b_idx) {
                *dl += amp * pl;
            }
            if let Some(dr) = bus_r.get_mut(b_idx) {
                *dr += amp * pr;
            }
        }

        for slot in self.clip_slots.iter_mut() {
            if !slot.meta.active {
                continue;
            }
            let Some(fade_gain) = slot.meta.next_fade_gain() else {
                slot.clip = None;
                continue;
            };
            let Some(clip_ref) = slot.clip.as_ref() else {
                slot.meta.deactivate();
                continue;
            };
            let b_idx = slot.meta.params.bus().index();
            let bus_pitch = bus_pitches.get(b_idx).copied().unwrap_or(1.0f32);
            let eff_pitch = slot.meta.params.pitch_scale() * bus_pitch;
            let step_q32 = calc_clip_step_q32(clip_ref.sample_rate(), self.sample_rate, eff_pitch);
            let (cl, cr) = slot.player.next_frame(clip_ref, step_q32);
            let (wl, wr) = if clip_ref.channels() == 1 {
                stereo_pan_gains(slot.meta.params.pan(), self.pan_law)
            } else {
                stereo_balance_gains(slot.meta.params.pan(), self.pan_law)
            };
            let amp = slot.meta.params.gain() * fade_gain;
            if let Some(dl) = bus_l.get_mut(b_idx) {
                *dl += cl * amp * wl;
            }
            if let Some(dr) = bus_r.get_mut(b_idx) {
                *dr += cr * amp * wr;
            }
            if slot.player.is_finished() {
                slot.clip = None;
                slot.meta.deactivate();
            }
        }

        let mut master_l = bus_l.first().copied().unwrap_or(0.0f32);
        let mut master_r = bus_r.first().copied().unwrap_or(0.0f32);
        for b_idx in 1..4 {
            let (gl, gr) = self
                .buses
                .get_mut(b_idx)
                .map(BusState::next_gains)
                .unwrap_or((1.0f32, 1.0f32));
            let sl = bus_l.get(b_idx).copied().unwrap_or(0.0f32) * gl;
            let sr = bus_r.get(b_idx).copied().unwrap_or(0.0f32) * gr;
            master_l += sl;
            master_r += sr;
        }
        let (mgl, mgr) = self
            .buses
            .first_mut()
            .map(BusState::next_gains)
            .unwrap_or((1.0f32, 1.0f32));
        master_l *= mgl;
        master_r *= mgr;

        let out = self
            .limiter
            .process_frame(master_l, master_r, self.soft_clip_mode);
        self.rendered_frames = self.rendered_frames.saturating_add(1);
        out
    }

    /// ヒープ確保ゼロでインターリーブ `f32` フレームをレンダリングします（分割サイズ完全不変）。
    pub fn render_interleaved(&mut self, out: &mut [f32]) -> Result<usize, AudioError> {
        let ch = self.channels as usize;
        if ch == 0 || out.len() % ch != 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }
        let _ = self.drain_commands();
        let frames = out.len() / ch;
        if ch == 1 {
            for dst in out.iter_mut() {
                let (l, r) = self.render_one_stereo_frame();
                *dst = 0.5f32 * (l + r);
            }
        } else {
            for frame in out.chunks_exact_mut(2) {
                let (l, r) = self.render_one_stereo_frame();
                if let Some(dl) = frame.first_mut() {
                    *dl = l;
                }
                if let Some(dr) = frame.get_mut(1) {
                    *dr = r;
                }
            }
        }
        Ok(frames)
    }

    /// ヒープ確保ゼロでモノラル `f32` フレームをレンダリングします。
    pub fn render_mono(&mut self, out: &mut [f32]) -> Result<usize, AudioError> {
        let _ = self.drain_commands();
        for dst in out.iter_mut() {
            let (l, r) = self.render_one_stereo_frame();
            *dst = 0.5f32 * (l + r);
        }
        Ok(out.len())
    }

    /// 指定フレーム数をヒープ確保ゼロで `AudioOutputStream` へ直接描画・供給します。
    pub fn render_frames_to_stream(
        &mut self,
        stream: &mut AudioOutputStream,
        frames: usize,
    ) -> Result<usize, AudioError> {
        if frames == 0 {
            return Ok(0);
        }
        let stream_ch = stream.app_format().channels() as usize;
        if stream_ch == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
        }
        let max_batch_frames = STREAM_STACK_SAMPLES / stream_ch;
        if max_batch_frames == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
        }

        let _ = self.drain_commands();
        let mut stack_buf = [0.0f32; STREAM_STACK_SAMPLES];
        let mut remaining = frames;
        let mut total_written = 0usize;

        while remaining > 0 {
            let batch_frames = remaining.min(max_batch_frames);
            let batch_samples = batch_frames.saturating_mul(stream_ch);
            let Some(slice) = stack_buf.chunks_mut(batch_samples).next() else {
                return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
            };
            for dst_frame in slice.chunks_exact_mut(stream_ch) {
                let (l, r) = self.render_one_stereo_frame();
                let src = [l, r];
                map_frame_channels(&src, dst_frame);
            }
            let written = stream.write_frames_f32(slice)?;
            total_written = total_written.saturating_add(written);
            if written < batch_frames {
                break;
            }
            remaining = remaining.saturating_sub(batch_frames);
        }
        Ok(total_written)
    }

    /// `AudioOutputStream` の空き容量が埋まるまでゼロアロケーションで波形を供給します。
    pub fn fill_stream(&mut self, stream: &mut AudioOutputStream) -> Result<usize, AudioError> {
        let free = stream.available_write_frames();
        self.render_frames_to_stream(stream, free)
    }

    /// 滞留フレーム数が目標値に達するまで不足分のみゼロアロケーションで供給します。
    pub fn fill_stream_up_to(
        &mut self,
        stream: &mut AudioOutputStream,
        target_buffered_frames: usize,
    ) -> Result<usize, AudioError> {
        let buffered = stream.buffered_frames();
        if buffered >= target_buffered_frames {
            return Ok(0);
        }
        let deficit = target_buffered_frames.saturating_sub(buffered);
        self.render_frames_to_stream(stream, deficit)
    }
}

impl SynthSource for AudioMixer {
    fn sample_rate(&self) -> u32 {
        AudioMixer::sample_rate(self)
    }

    fn channels(&self) -> u16 {
        AudioMixer::channels(self)
    }

    fn render_frames_f32(&mut self, out_interleaved: &mut [f32]) -> Result<usize, SynthError> {
        self.render_interleaved(out_interleaved)
            .map_err(|err| SynthError::new(SynthErrorKind::BufferAlignment, err.message()))
    }

    fn render_frames_i16(&mut self, out_interleaved: &mut [i16]) -> Result<usize, SynthError> {
        let ch = self.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(SynthError::from_kind(SynthErrorKind::BufferAlignment));
        }
        let _ = self.drain_commands();
        let frames = out_interleaved.len() / ch;
        if ch == 1 {
            for dst in out_interleaved.iter_mut() {
                let (l, r) = self.render_one_stereo_frame();
                *dst = sample_f32_to_i16(0.5f32 * (l + r));
            }
        } else {
            for frame in out_interleaved.chunks_exact_mut(2) {
                let (l, r) = self.render_one_stereo_frame();
                if let Some(dl) = frame.first_mut() {
                    *dl = sample_f32_to_i16(l);
                }
                if let Some(dr) = frame.get_mut(1) {
                    *dr = sample_f32_to_i16(r);
                }
            }
        }
        Ok(frames)
    }
}
