use alloc::vec::Vec;
use dotrs_audio_core::{AudioError, AudioErrorKind, AudioQuota};
use dotrs_audio_synth::{
    ChiptuneChannelMask, ChiptuneSynth, GeneralSynth, SfxArchetype, SfxGenerator, SynthPatch,
    SynthVoice,
};

use crate::mixer::bgm_seq::BgmSequencerSlot;
use crate::mixer::bus::{
    BusConfig, BusState, MixerBus, PanLaw, clamp_bus_gain_f32, clamp_pan_f32, clamp_pitch_scale_f32,
};
use crate::mixer::clip::{ClipId, ClipPlayer, LoopMode, PcmClip};
use crate::mixer::command::{MixerCommandQueue, MixerCommandSender};
use crate::mixer::dynamics::{MasterLimiter, SoftClipMode};
use crate::mixer::options::AudioMixerOptions;
use crate::mixer::voice_pool::{
    PatchId, StealCandidate, VoiceHandle, VoiceMeta, VoicePlayParams, VoiceStealPolicy,
    select_voice_slot,
};
use crate::stream::AudioOutputStream;
use crate::synth_bridge::map_synth_error;

pub(super) struct SynthSlot {
    pub(super) voice: SynthVoice,
    pub(super) meta: VoiceMeta,
}

pub(super) struct ClipSlot {
    pub(super) clip: Option<PcmClip>,
    pub(super) player: ClipPlayer,
    pub(super) meta: VoiceMeta,
}

pub(super) struct IntegratedBgmSlot {
    pub(super) bus: MixerBus,
    pub(super) gain: f32,
    pub(super) pan: f32,
    pub(super) enabled: bool,
}

impl IntegratedBgmSlot {
    const fn new(enabled: bool) -> Self {
        Self {
            bus: MixerBus::Bgm,
            gain: 1.0f32,
            pan: f32::from_bits(0),
            enabled,
        }
    }
}

/// マルチバス・ボイススチール・Lock-Free SPSC コマンド連携・マスター保護を備えた高水準ミキサーです。
pub struct AudioMixer {
    pub(super) sample_rate: u32,
    pub(super) channels: u16,
    pub(super) quota: AudioQuota,
    steal_policy: VoiceStealPolicy,
    pub(super) pan_law: PanLaw,
    pub(super) buses: [BusState; 4],
    patches: Vec<SynthPatch>,
    clips: Vec<PcmClip>,
    pub(super) synth_slots: Vec<SynthSlot>,
    pub(super) clip_slots: Vec<ClipSlot>,
    steal_scratch: Vec<StealCandidate>,
    pub(super) chiptune: ChiptuneSynth,
    pub(super) chiptune_cfg: IntegratedBgmSlot,
    pub(super) chiptune_base_duck: ChiptuneChannelMask,
    pub(super) chiptune_applied_duck: ChiptuneChannelMask,
    pub(super) bgm_seq: BgmSequencerSlot,
    pub(super) general_synth: GeneralSynth,
    pub(super) general_cfg: IntegratedBgmSlot,
    pub(super) limiter: MasterLimiter,
    pub(super) soft_clip_mode: SoftClipMode,
    pub(super) command_queue: MixerCommandQueue,
    command_sender: Option<MixerCommandSender>,
    pub(super) output_stream: Option<AudioOutputStream>,
    next_order: u64,
    pub(super) paused: bool,
    pub(super) rendered_frames: u64,
}

impl AudioMixer {
    /// 指定オプションを検証してリアルタイムミキサーを構築します。
    pub fn create(options: &AudioMixerOptions) -> Result<Self, AudioError> {
        let quota = options.quota();
        quota.validate_sample_rate(options.sample_rate())?;
        if options.channels() != 1 && options.channels() != 2 {
            return Err(AudioError::new(
                AudioErrorKind::InvalidChannelCount,
                "ミキサーの出力チャンネル数は 1 または 2 のみ指定できます",
            ));
        }
        let total_voices = options
            .max_synth_voices()
            .checked_add(options.max_clip_voices())
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
        quota.validate_mixer_voices(total_voices)?;

        let (command_queue, sender) =
            MixerCommandQueue::create_pair(options.command_queue_capacity(), &quota)?;
        let chiptune = ChiptuneSynth::create(options.sample_rate(), 2).map_err(map_synth_error)?;
        let general_synth =
            GeneralSynth::create(options.sample_rate(), 2).map_err(map_synth_error)?;

        let mut synth_slots = Vec::with_capacity(options.max_synth_voices());
        for _ in 0..options.max_synth_voices() {
            synth_slots.push(SynthSlot {
                voice: SynthVoice::new(options.sample_rate()),
                meta: VoiceMeta::new(),
            });
        }
        let mut clip_slots = Vec::with_capacity(options.max_clip_voices());
        for _ in 0..options.max_clip_voices() {
            clip_slots.push(ClipSlot {
                clip: None,
                player: ClipPlayer::new(LoopMode::OneShot),
                meta: VoiceMeta::new(),
            });
        }
        let scratch_cap = options.max_synth_voices().max(options.max_clip_voices());
        let steal_scratch = Vec::with_capacity(scratch_cap);

        let pan_law = options.pan_law();
        let smoothing = options.parameter_smoothing_frames();
        let buses = [
            BusState::new(pan_law, smoothing),
            BusState::new(pan_law, smoothing),
            BusState::new(pan_law, smoothing),
            BusState::new(pan_law, smoothing),
        ];

        Ok(Self {
            sample_rate: options.sample_rate(),
            channels: options.channels(),
            quota,
            steal_policy: options.steal_policy(),
            pan_law,
            buses,
            patches: Vec::new(),
            clips: Vec::new(),
            synth_slots,
            clip_slots,
            steal_scratch,
            chiptune,
            chiptune_cfg: IntegratedBgmSlot::new(options.chiptune_enabled()),
            chiptune_base_duck: ChiptuneChannelMask::NONE,
            chiptune_applied_duck: ChiptuneChannelMask::NONE,
            bgm_seq: BgmSequencerSlot::new(),
            general_synth,
            general_cfg: IntegratedBgmSlot::new(options.general_synth_enabled()),
            limiter: MasterLimiter::new(options.limiter(), options.sample_rate()),
            soft_clip_mode: options.soft_clip_mode(),
            command_queue,
            command_sender: Some(sender),
            output_stream: None,
            next_order: 1,
            paused: false,
            rendered_frames: 0,
        })
    }

    /// ミキサー本体と唯一の SPSC コマンド送信端を同時に生成します。
    pub fn create_with_sender(
        options: &AudioMixerOptions,
    ) -> Result<(Self, MixerCommandSender), AudioError> {
        let mut mixer = Self::create(options)?;
        let sender = mixer
            .take_command_sender()
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::InvalidParameter))?;
        Ok((mixer, sender))
    }

    /// 唯一の SPSC コマンド送信端を取り出します（2 回目以降は `None`）。
    pub fn take_command_sender(&mut self) -> Option<MixerCommandSender> {
        self.command_sender.take()
    }

    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub const fn channels(&self) -> u16 {
        self.channels
    }

    pub const fn rendered_frames(&self) -> u64 {
        self.rendered_frames
    }

    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn resume(&mut self) {
        self.paused = false;
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub const fn limiter(&self) -> &MasterLimiter {
        &self.limiter
    }

    pub fn limiter_mut(&mut self) -> &mut MasterLimiter {
        &mut self.limiter
    }

    pub fn set_limiter_enabled(&mut self, enabled: bool) {
        self.limiter.set_enabled(enabled);
    }

    pub const fn soft_clip_mode(&self) -> SoftClipMode {
        self.soft_clip_mode
    }

    pub fn set_soft_clip_mode(&mut self, mode: SoftClipMode) {
        self.soft_clip_mode = mode;
    }

    /// シンセパッチを登録し、`PatchId` を返します。
    pub fn register_patch(&mut self, patch: SynthPatch) -> Result<PatchId, AudioError> {
        let next_len = self
            .patches
            .len()
            .checked_add(1)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
        self.quota.validate_mixer_patches(next_len)?;
        let id = u16::try_from(self.patches.len())
            .map_err(|_| AudioError::from_kind(AudioErrorKind::QuotaExceeded))?;
        self.patches.push(patch);
        Ok(PatchId::new(id))
    }

    /// 既存 `PatchId` のシンセパッチを差し替えます。
    pub fn replace_patch(&mut self, id: PatchId, patch: SynthPatch) -> Result<(), AudioError> {
        let slot = self
            .patches
            .get_mut(id.index())
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::InvalidParameter))?;
        *slot = patch;
        Ok(())
    }

    pub fn patch(&self, id: PatchId) -> Option<&SynthPatch> {
        self.patches.get(id.index())
    }

    pub fn patch_count(&self) -> usize {
        self.patches.len()
    }

    /// PCM クリップを登録し、`ClipId` を返します。
    pub fn register_clip(&mut self, clip: PcmClip) -> Result<ClipId, AudioError> {
        let next_len = self
            .clips
            .len()
            .checked_add(1)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
        self.quota.validate_mixer_clips(next_len)?;
        let id = u16::try_from(self.clips.len())
            .map_err(|_| AudioError::from_kind(AudioErrorKind::QuotaExceeded))?;
        self.clips.push(clip);
        Ok(ClipId::new(id))
    }

    /// 既存 `ClipId` の PCM クリップを差し替えます。
    pub fn replace_clip(&mut self, id: ClipId, clip: PcmClip) -> Result<(), AudioError> {
        let slot = self
            .clips
            .get_mut(id.index())
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::InvalidParameter))?;
        *slot = clip;
        Ok(())
    }

    pub fn clip(&self, id: ClipId) -> Option<&PcmClip> {
        self.clips.get(id.index())
    }

    pub fn clip_count(&self) -> usize {
        self.clips.len()
    }

    pub const fn chiptune_synth(&self) -> &ChiptuneSynth {
        &self.chiptune
    }

    pub fn chiptune_synth_mut(&mut self) -> &mut ChiptuneSynth {
        &mut self.chiptune
    }

    pub fn set_chiptune_bus(&mut self, bus: MixerBus) {
        self.chiptune_cfg.bus = bus;
    }

    pub fn set_chiptune_gain(&mut self, gain: f32) {
        self.chiptune_cfg.gain = clamp_bus_gain_f32(gain);
    }

    pub fn set_chiptune_pan(&mut self, pan: f32) {
        self.chiptune_cfg.pan = clamp_pan_f32(pan);
    }

    pub fn set_chiptune_enabled(&mut self, enabled: bool) {
        self.chiptune_cfg.enabled = enabled;
    }

    pub fn set_chiptune_base_duck_mask(&mut self, mask: ChiptuneChannelMask) {
        self.chiptune_base_duck = ChiptuneChannelMask::new(mask.bits());
        self.chiptune.set_duck_mask(self.chiptune_base_duck);
        self.chiptune_applied_duck = self.chiptune_base_duck;
    }

    pub const fn general_synth(&self) -> &GeneralSynth {
        &self.general_synth
    }

    pub fn general_synth_mut(&mut self) -> &mut GeneralSynth {
        &mut self.general_synth
    }

    pub fn set_general_synth_bus(&mut self, bus: MixerBus) {
        self.general_cfg.bus = bus;
    }

    pub fn set_general_synth_gain(&mut self, gain: f32) {
        self.general_cfg.gain = clamp_bus_gain_f32(gain);
    }

    pub fn set_general_synth_pan(&mut self, pan: f32) {
        self.general_cfg.pan = clamp_pan_f32(pan);
    }

    pub fn set_general_synth_enabled(&mut self, enabled: bool) {
        self.general_cfg.enabled = enabled;
    }

    pub fn set_bus_gain(&mut self, bus: MixerBus, gain: f32) {
        if let Some(state) = self.buses.get_mut(bus.index()) {
            state.set_gain(gain);
        }
    }

    pub fn set_bus_pan(&mut self, bus: MixerBus, pan: f32) {
        if let Some(state) = self.buses.get_mut(bus.index()) {
            state.set_pan(pan);
        }
    }

    pub fn set_bus_mute(&mut self, bus: MixerBus, muted: bool) {
        if let Some(state) = self.buses.get_mut(bus.index()) {
            state.set_muted(muted);
        }
    }

    pub fn set_bus_pitch(&mut self, bus: MixerBus, pitch_scale: f32) {
        if let Some(state) = self.buses.get_mut(bus.index()) {
            state.set_pitch_scale(pitch_scale);
        }
    }

    pub fn bus_config(&self, bus: MixerBus) -> BusConfig {
        self.buses
            .get(bus.index())
            .map(BusState::config)
            .unwrap_or_default()
    }

    fn allocate_synth_slot(&mut self, incoming_priority: u8) -> Option<usize> {
        self.steal_scratch.clear();
        for (slot, entry) in self.synth_slots.iter().enumerate() {
            let eff_amp = entry.voice.current_envelope_level() * entry.meta.fade_gain_snapshot();
            self.steal_scratch.push(StealCandidate {
                slot,
                active: entry.meta.active,
                priority: entry.meta.params.priority(),
                order: entry.meta.order,
                elapsed_samples: entry.voice.elapsed_samples(),
                amplitude: eff_amp,
            });
        }
        select_voice_slot(&self.steal_scratch, incoming_priority, self.steal_policy)
    }

    fn allocate_clip_slot(&mut self, incoming_priority: u8) -> Option<usize> {
        self.steal_scratch.clear();
        for (slot, entry) in self.clip_slots.iter().enumerate() {
            let eff_amp = entry.player.last_env_level() * entry.meta.fade_gain_snapshot();
            self.steal_scratch.push(StealCandidate {
                slot,
                active: entry.meta.active,
                priority: entry.meta.params.priority(),
                order: entry.meta.order,
                elapsed_samples: entry.player.elapsed_samples(),
                amplitude: eff_amp,
            });
        }
        select_voice_slot(&self.steal_scratch, incoming_priority, self.steal_policy)
    }

    /// 登録済み `PatchId` をシンセボイスプールで発音します。
    pub fn play_patch(
        &mut self,
        patch_id: PatchId,
        params: VoicePlayParams,
    ) -> Option<VoiceHandle> {
        let patch = *self.patches.get(patch_id.index())?;
        self.play_patch_direct(&patch, params)
    }

    /// 任意の `&SynthPatch` をシンセボイスプールで直接発音します。
    pub fn play_patch_direct(
        &mut self,
        patch: &SynthPatch,
        params: VoicePlayParams,
    ) -> Option<VoiceHandle> {
        let slot_idx = self.allocate_synth_slot(params.priority())?;
        let slot_u16 = u16::try_from(slot_idx).ok()?;
        let order = self.next_order;
        self.next_order = self.next_order.saturating_add(1);
        let entry = self.synth_slots.get_mut(slot_idx)?;
        let generation = entry.meta.activate(order, params);
        entry.voice.trigger_oneshot(patch);
        Some(VoiceHandle::synth(slot_u16, generation))
    }

    /// 音響信号アルケタイプとシードから決定論 SE を発音します。
    pub fn play_archetype_sfx(
        &mut self,
        archetype: SfxArchetype,
        seed: u64,
        params: VoicePlayParams,
    ) -> Option<VoiceHandle> {
        let patch = SfxGenerator::generate(archetype, seed);
        self.play_patch_direct(&patch, params)
    }

    /// 登録済み `ClipId` を PCM クリップボイスプールで再生します。
    pub fn play_clip(&mut self, clip_id: ClipId, params: VoicePlayParams) -> Option<VoiceHandle> {
        let clip = self.clips.get(clip_id.index())?.clone();
        let slot_idx = self.allocate_clip_slot(params.priority())?;
        let slot_u16 = u16::try_from(slot_idx).ok()?;
        let order = self.next_order;
        self.next_order = self.next_order.saturating_add(1);
        let entry = self.clip_slots.get_mut(slot_idx)?;
        let generation = entry.meta.activate(order, params);
        entry.clip = Some(clip);
        entry.player = ClipPlayer::new(params.loop_mode());
        Some(VoiceHandle::clip(slot_u16, generation))
    }

    pub fn is_voice_active(&self, handle: VoiceHandle) -> bool {
        if handle.is_synth() {
            self.synth_slots
                .get(handle.slot() as usize)
                .map(|s| s.meta.matches_generation(handle.generation()) && s.voice.is_active())
                .unwrap_or(false)
        } else {
            self.clip_slots
                .get(handle.slot() as usize)
                .map(|c| c.meta.matches_generation(handle.generation()) && !c.player.is_finished())
                .unwrap_or(false)
        }
    }

    pub fn active_synth_voices(&self) -> usize {
        self.synth_slots.iter().filter(|s| s.meta.active).count()
    }

    pub fn active_clip_voices(&self) -> usize {
        self.clip_slots.iter().filter(|c| c.meta.active).count()
    }

    pub fn active_total_voices(&self) -> usize {
        self.active_synth_voices()
            .saturating_add(self.active_clip_voices())
    }

    pub fn stop_voice(&mut self, handle: VoiceHandle, fade_out_frames: u32) -> bool {
        if handle.is_synth() {
            if let Some(slot) = self.synth_slots.get_mut(handle.slot() as usize)
                && slot.meta.matches_generation(handle.generation())
            {
                slot.meta.begin_stop(fade_out_frames);
                if fade_out_frames == 0 {
                    slot.voice.reset();
                }
                return true;
            }
        } else if let Some(slot) = self.clip_slots.get_mut(handle.slot() as usize)
            && slot.meta.matches_generation(handle.generation())
        {
            slot.meta.begin_stop(fade_out_frames);
            if fade_out_frames == 0 {
                slot.clip = None;
            }
            return true;
        }
        false
    }

    fn update_voice_params<F>(&mut self, handle: VoiceHandle, update: F) -> bool
    where
        F: FnOnce(VoicePlayParams) -> VoicePlayParams,
    {
        if handle.is_synth() {
            if let Some(slot) = self.synth_slots.get_mut(handle.slot() as usize)
                && slot.meta.matches_generation(handle.generation())
            {
                slot.meta.params = update(slot.meta.params);
                return true;
            }
        } else if let Some(slot) = self.clip_slots.get_mut(handle.slot() as usize)
            && slot.meta.matches_generation(handle.generation())
        {
            slot.meta.params = update(slot.meta.params);
            return true;
        }
        false
    }

    pub fn set_voice_gain(&mut self, handle: VoiceHandle, gain: f32) -> bool {
        let clamped = clamp_bus_gain_f32(gain);
        self.update_voice_params(handle, |p| p.with_gain(clamped))
    }

    pub fn set_voice_pan(&mut self, handle: VoiceHandle, pan: f32) -> bool {
        let clamped = clamp_pan_f32(pan);
        self.update_voice_params(handle, |p| p.with_pan(clamped))
    }

    pub fn set_voice_pitch(&mut self, handle: VoiceHandle, pitch_scale: f32) -> bool {
        let clamped = clamp_pitch_scale_f32(pitch_scale);
        self.update_voice_params(handle, |p| p.with_pitch_scale(clamped))
    }

    pub fn stop_bus(&mut self, bus: MixerBus, fade_out_frames: u32) {
        for slot in self.synth_slots.iter_mut() {
            if slot.meta.active && slot.meta.params.bus() == bus {
                slot.meta.begin_stop(fade_out_frames);
                if fade_out_frames == 0 {
                    slot.voice.reset();
                }
            }
        }
        for slot in self.clip_slots.iter_mut() {
            if slot.meta.active && slot.meta.params.bus() == bus {
                slot.meta.begin_stop(fade_out_frames);
                if fade_out_frames == 0 {
                    slot.clip = None;
                }
            }
        }
    }

    pub fn stop_all(&mut self, fade_out_frames: u32) {
        for slot in self.synth_slots.iter_mut() {
            if slot.meta.active {
                slot.meta.begin_stop(fade_out_frames);
                if fade_out_frames == 0 {
                    slot.voice.reset();
                }
            }
        }
        for slot in self.clip_slots.iter_mut() {
            if slot.meta.active {
                slot.meta.begin_stop(fade_out_frames);
                if fade_out_frames == 0 {
                    slot.clip = None;
                }
            }
        }
    }
}
