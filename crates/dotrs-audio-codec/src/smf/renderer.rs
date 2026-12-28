//! ヒープ確保ゼロの 16ch ポリフォニック MIDI シンセサイザレンダラです（`dotrs-audio-synth` 直結）。

use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio_synth::{GateLength, NoiseVoice, Pitch, PulseVoice, SynthVoice, TriangleVoice};

use crate::pcm::sanitize_f32;
use crate::smf::events::{MidiChannelEvent, SmfDecodeOptions, SmfTimbreProfile};
use crate::smf::gm_patches::{
    ChipVoiceSpec, chip_drum_spec, chip_program_spec, gm_drum_spec, gm_program_spec,
};
use crate::smf::timeline::ScheduledMidiEvent;
pub use crate::smf::voice::MidiChannelState;
use crate::smf::voice::{ActiveVoice, VoiceBackend, soft_clip_cubic};

const MASTER_HEADROOM: f32 = 0.38f32;

/// 初期化後に動的ヒープ確保を一切行わない 16ch ポリフォニック MIDI シンセレンダラです。
pub struct SmfRenderer {
    sample_rate: u32,
    timbre: SmfTimbreProfile,
    master_gain: f32,
    channels: [MidiChannelState; 16],
    voices: Vec<ActiveVoice>,
    next_order: u64,
}

impl SmfRenderer {
    /// オプションに基づきボイスプールを事前確保してレンダラを構築します。
    pub fn new(options: &SmfDecodeOptions) -> Self {
        let sr = options.sample_rate().clamp(8_000, 192_000);
        let max_v = options.max_voices().clamp(1, 128);
        let mut voices = Vec::with_capacity(max_v);
        for _ in 0..max_v {
            voices.push(ActiveVoice::new_general(sr));
        }
        Self {
            sample_rate: sr,
            timbre: options.timbre_profile(),
            master_gain: options.master_gain(),
            channels: [MidiChannelState::new(); 16],
            voices,
            next_order: 1,
        }
    }

    /// 全 16ch 状態と全ボイスを初期状態へリセットします。
    pub fn reset(&mut self) {
        self.channels = [MidiChannelState::new(); 16];
        for v in self.voices.iter_mut() {
            v.hard_stop();
        }
        self.next_order = 1;
    }

    fn allocate_slot(&self) -> Option<usize> {
        if let Some((idx, _)) = self.voices.iter().enumerate().find(|(_, v)| !v.is_live()) {
            return Some(idx);
        }
        // リリース中で最小振幅のスロットを優先スチール
        let mut best_rel: Option<(usize, f32)> = None;
        for (idx, v) in self.voices.iter().enumerate() {
            if v.released {
                let lv = v.env_level();
                if best_rel.is_none_or(|(_, blv)| lv < blv) {
                    best_rel = Some((idx, lv));
                }
            }
        }
        if let Some((idx, _)) = best_rel {
            return Some(idx);
        }
        // それ以外は最古のアクティブボイスをスチール
        self.voices
            .iter()
            .enumerate()
            .min_by_key(|(_, v)| v.spawn_order)
            .map(|(idx, _)| idx)
    }

    fn trigger_note_on(&mut self, channel: u8, note: u8, velocity: u8) {
        let ch_idx = (channel & 0x0F) as usize;
        let is_drum = ch_idx == 9;
        let vel_norm = ((velocity as f32) * (1.0f32 / 127.0f32)).clamp(0.0, 1.0);
        let ch_state = self.channels.get(ch_idx).copied().unwrap_or_default();
        let bend = ch_state.pitch_bend_semitones();

        // ドラムチョークグループ判定（Closed/Pedal Hi-Hat による Open Hi-Hat 消音）
        let choke_group = match self.timbre {
            SmfTimbreProfile::GeneralSynth if is_drum => gm_drum_spec(note).choke_group,
            SmfTimbreProfile::ChiptuneNes if is_drum => match chip_drum_spec(note) {
                ChipVoiceSpec::Noise { choke_group, .. } => choke_group,
                _ => None,
            },
            _ => None,
        };
        if let Some(grp) = choke_group {
            for v in self.voices.iter_mut() {
                if v.is_live() && v.channel == (ch_idx as u8) && v.choke_group == Some(grp) {
                    v.start_declick();
                }
            }
        }

        let Some(slot_idx) = self.allocate_slot() else {
            return;
        };
        let order = self.next_order;
        self.next_order = self.next_order.saturating_add(1);
        let sr = self.sample_rate;
        let timbre = self.timbre;

        let Some(slot) = self.voices.get_mut(slot_idx) else {
            return;
        };
        slot.hard_stop();
        slot.active = true;
        slot.channel = ch_idx as u8;
        slot.note = note & 0x7F;
        slot.velocity = vel_norm;
        slot.released = false;
        slot.sustained = false;
        slot.choke_group = choke_group;
        slot.spawn_order = order;

        match timbre {
            SmfTimbreProfile::GeneralSynth => {
                let spec = if is_drum {
                    gm_drum_spec(note)
                } else {
                    gm_program_spec(ch_state.program)
                };
                let mut primary = SynthVoice::new(sr);
                primary.configure_patch(&spec.primary);
                if let Some(hz) = spec.fixed_freq_hz {
                    primary.trigger_hz(hz, vel_norm);
                } else {
                    primary.trigger_midi_note(note, vel_norm);
                }
                primary.set_pitch_bend_semitones(if is_drum { 0.0 } else { bend });

                let mut secondary = SynthVoice::new(sr);
                let (has_sec, mix, off_semi) = match spec.secondary {
                    Some((sec_patch, mix, off_semi)) => {
                        secondary.configure_patch(&sec_patch);
                        if let Some(hz) = spec.fixed_freq_hz {
                            secondary.trigger_hz(hz, vel_norm);
                        } else {
                            secondary.trigger_midi_note(note, vel_norm);
                        }
                        secondary.set_pitch_bend_semitones(if is_drum {
                            off_semi
                        } else {
                            bend + off_semi
                        });
                        (true, mix, off_semi)
                    }
                    None => (false, 0.0, 0.0),
                };

                slot.backend = VoiceBackend::General {
                    primary,
                    secondary,
                    has_secondary: has_sec,
                    secondary_mix: mix,
                    secondary_offset_semi: off_semi,
                };
            }
            SmfTimbreProfile::ChiptuneNes => {
                let spec = if is_drum {
                    chip_drum_spec(note)
                } else {
                    chip_program_spec(ch_state.program)
                };
                match spec {
                    ChipVoiceSpec::Pulse {
                        duty,
                        env,
                        sweep,
                        fixed_hz,
                    } => {
                        if let Ok(mut pv) = PulseVoice::create(sr) {
                            pv.set_duty(duty);
                            pv.set_envelope(env);
                            pv.set_sweep(sweep);
                            let pitch = match fixed_hz {
                                Some(hz) => Pitch::hz(hz),
                                None => Pitch::midi(note & 0x7F),
                            };
                            let _ = pv.note_on(pitch, GateLength::Infinite);
                            slot.backend = VoiceBackend::ChipPulse {
                                voice: pv,
                                base_midi: note & 0x7F,
                                fixed_hz,
                            };
                        }
                    }
                    ChipVoiceSpec::Triangle { env, fixed_hz } => {
                        if let Ok(mut tv) = TriangleVoice::create(sr) {
                            tv.set_envelope(env);
                            let pitch = match fixed_hz {
                                Some(hz) => Pitch::hz(hz),
                                None => Pitch::midi(note & 0x7F),
                            };
                            let _ = tv.note_on(pitch, GateLength::Infinite);
                            slot.backend = VoiceBackend::ChipTriangle {
                                voice: tv,
                                base_midi: note & 0x7F,
                                fixed_hz,
                            };
                        }
                    }
                    ChipVoiceSpec::Noise {
                        mode,
                        preset_index,
                        env,
                        ..
                    } => {
                        if let Ok(mut nv) = NoiseVoice::create(sr) {
                            nv.set_mode(mode);
                            nv.set_envelope(env);
                            let _ = nv.trigger_preset(preset_index, GateLength::Infinite);
                            slot.backend = VoiceBackend::ChipNoise { voice: nv };
                        }
                    }
                }
            }
        }
    }

    /// タイムライン上の単一 MIDI イベントを即時適用します。
    pub fn apply_event(&mut self, event: ScheduledMidiEvent) {
        match event {
            ScheduledMidiEvent::GmReset => self.reset(),
            ScheduledMidiEvent::Channel(ev) => match ev {
                MidiChannelEvent::NoteOn {
                    channel,
                    note,
                    velocity,
                } => {
                    if velocity == 0 {
                        self.handle_note_off(channel, note);
                    } else {
                        self.trigger_note_on(channel, note, velocity);
                    }
                }
                MidiChannelEvent::NoteOff { channel, note, .. } => {
                    self.handle_note_off(channel, note);
                }
                MidiChannelEvent::ProgramChange { channel, program } => {
                    if let Some(ch) = self.channels.get_mut((channel & 0x0F) as usize) {
                        ch.program = program & 0x7F;
                    }
                }
                MidiChannelEvent::PitchBend { channel, value } => {
                    let ch_num = channel & 0x0F;
                    let bend = if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                        ch.pitch_bend_raw = value.min(16_383);
                        ch.pitch_bend_semitones()
                    } else {
                        0.0
                    };
                    for v in self.voices.iter_mut() {
                        if v.is_live() && v.channel == ch_num && ch_num != 9 {
                            v.apply_pitch_bend(bend);
                        }
                    }
                }
                MidiChannelEvent::ControlChange {
                    channel,
                    controller,
                    value,
                } => self.handle_cc(channel & 0x0F, controller, value & 0x7F),
                MidiChannelEvent::PolyPressure { .. }
                | MidiChannelEvent::ChannelPressure { .. } => {}
            },
        }
    }

    fn handle_note_off(&mut self, channel: u8, note: u8) {
        let ch_num = channel & 0x0F;
        if ch_num == 9 {
            return;
        }
        let sustain = self
            .channels
            .get(ch_num as usize)
            .map(|c| c.sustain_pedal)
            .unwrap_or(false);
        for v in self.voices.iter_mut() {
            if v.is_live() && v.channel == ch_num && v.note == (note & 0x7F) && !v.released {
                if sustain {
                    v.sustained = true;
                } else {
                    v.note_off();
                }
            }
        }
    }

    fn handle_cc(&mut self, ch_num: u8, cc: u8, val: u8) {
        match cc {
            0 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.bank_msb = val;
                }
            }
            1 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.modulation = val;
                }
            }
            6 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize)
                    && ch.rpn_msb == 0
                    && ch.rpn_lsb == 0
                {
                    ch.bend_range_semitones = val.clamp(1, 24) as f32;
                }
            }
            7 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.volume = val;
                }
            }
            10 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.pan = val;
                }
            }
            11 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.expression = val;
                }
            }
            32 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.bank_lsb = val;
                }
            }
            38 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize)
                    && ch.rpn_msb == 0
                    && ch.rpn_lsb == 0
                {
                    let whole = MathF::floor(ch.bend_range_semitones);
                    ch.bend_range_semitones = (whole + (val as f32) / 100.0).clamp(0.0, 24.0);
                }
            }
            64 => {
                let on = val >= 64;
                let was_on = if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    let prev = ch.sustain_pedal;
                    ch.sustain_pedal = on;
                    prev
                } else {
                    false
                };
                if was_on && !on {
                    for v in self.voices.iter_mut() {
                        if v.is_live() && v.channel == ch_num && v.sustained {
                            v.sustained = false;
                            v.note_off();
                        }
                    }
                }
            }
            71 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.resonance_cc71 = val;
                }
            }
            74 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.brightness_cc74 = val;
                }
            }
            100 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.rpn_lsb = val;
                }
            }
            101 => {
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.rpn_msb = val;
                }
            }
            120 => {
                // All Sound Off（即時消音）
                for v in self.voices.iter_mut() {
                    if v.channel == ch_num {
                        v.hard_stop();
                    }
                }
            }
            121 => {
                // Reset All Controllers
                if let Some(ch) = self.channels.get_mut(ch_num as usize) {
                    ch.reset_controllers();
                }
            }
            123 => {
                // All Notes Off
                for v in self.voices.iter_mut() {
                    if v.is_live() && v.channel == ch_num {
                        v.sustained = false;
                        v.note_off();
                    }
                }
            }
            _ => {}
        }
    }

    /// ヒープ確保ゼロで 1 ステレオフレーム `(left, right)` をレンダリングします。
    pub fn render_stereo_frame(&mut self) -> (f32, f32) {
        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;
        for v in self.voices.iter_mut() {
            if !v.active {
                continue;
            }
            let s = v.next_sample();
            if s == 0.0 {
                continue;
            }
            if let Some(ch) = self.channels.get(v.channel as usize) {
                let g = ch.channel_gain();
                let (pl, pr) = ch.pan_gains();
                sum_l += s * g * pl;
                sum_r += s * g * pr;
            }
        }
        let scale = MASTER_HEADROOM * self.master_gain;
        let l = sanitize_f32(soft_clip_cubic(sum_l * scale));
        let r = sanitize_f32(soft_clip_cubic(sum_r * scale));
        (l, r)
    }

    /// シーク用の高速状態早送り（DSP 出力は破棄）を実行します。
    pub fn fast_forward_frames(&mut self, frames: u64) {
        let mut rem = frames;
        while rem > 0 {
            let mut any_active = false;
            for v in self.voices.iter_mut() {
                if v.active {
                    any_active = true;
                    v.skip_without_dsp();
                }
            }
            if !any_active {
                break;
            }
            rem = rem.saturating_sub(1);
        }
    }

    /// 現在アクティブなボイス数を返します。
    pub fn active_voice_count(&self) -> usize {
        self.voices.iter().filter(|v| v.is_live()).count()
    }
}
