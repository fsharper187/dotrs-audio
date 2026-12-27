use dotrs_audio_core::{AudioDeviceId, AudioQuota, DeviceSelector, ReconnectPolicy};

use crate::mixer::bus::PanLaw;
use crate::mixer::dynamics::{MasterLimiterConfig, SoftClipMode};
use crate::mixer::voice_pool::VoiceStealPolicy;

/// `AudioMixer` の構築オプションです。
#[derive(Clone, Debug, PartialEq)]
pub struct AudioMixerOptions {
    sample_rate: u32,
    channels: u16,
    max_synth_voices: usize,
    max_clip_voices: usize,
    command_queue_capacity: usize,
    steal_policy: VoiceStealPolicy,
    pan_law: PanLaw,
    parameter_smoothing_frames: u32,
    limiter: MasterLimiterConfig,
    soft_clip_mode: SoftClipMode,
    chiptune_enabled: bool,
    general_synth_enabled: bool,
    quota: AudioQuota,
    device: DeviceSelector,
    reconnect_policy: ReconnectPolicy,
}

impl Default for AudioMixerOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioMixerOptions {
    /// 既定オプション（48 kHz / 2ch / 16+16 ボイス / 256 コマンド / 定電力パン / 平滑化 32f）を構築します。
    pub const fn new() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            max_synth_voices: 16,
            max_clip_voices: 16,
            command_queue_capacity: 256,
            steal_policy: VoiceStealPolicy::StealOldest,
            pan_law: PanLaw::ConstantPower,
            parameter_smoothing_frames: 32,
            limiter: MasterLimiterConfig::new(),
            soft_clip_mode: SoftClipMode::PolynomialCubic,
            chiptune_enabled: true,
            general_synth_enabled: true,
            quota: AudioQuota::new(),
            device: DeviceSelector::new(),
            reconnect_policy: ReconnectPolicy::new(),
        }
    }

    pub const fn with_sample_rate(mut self, sample_rate: u32) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    pub const fn with_channels(mut self, channels: u16) -> Self {
        self.channels = channels;
        self
    }

    pub const fn with_max_synth_voices(mut self, max_synth_voices: usize) -> Self {
        self.max_synth_voices = max_synth_voices;
        self
    }

    pub const fn with_max_clip_voices(mut self, max_clip_voices: usize) -> Self {
        self.max_clip_voices = max_clip_voices;
        self
    }

    pub const fn with_command_queue_capacity(mut self, capacity: usize) -> Self {
        self.command_queue_capacity = capacity;
        self
    }

    pub const fn with_steal_policy(mut self, policy: VoiceStealPolicy) -> Self {
        self.steal_policy = policy;
        self
    }

    pub const fn with_pan_law(mut self, pan_law: PanLaw) -> Self {
        self.pan_law = pan_law;
        self
    }

    pub const fn with_parameter_smoothing_frames(mut self, frames: u32) -> Self {
        self.parameter_smoothing_frames = frames;
        self
    }

    pub const fn with_limiter(mut self, limiter: MasterLimiterConfig) -> Self {
        self.limiter = limiter;
        self
    }

    pub const fn with_soft_clip_mode(mut self, mode: SoftClipMode) -> Self {
        self.soft_clip_mode = mode;
        self
    }

    pub const fn with_chiptune_enabled(mut self, enabled: bool) -> Self {
        self.chiptune_enabled = enabled;
        self
    }

    pub const fn with_general_synth_enabled(mut self, enabled: bool) -> Self {
        self.general_synth_enabled = enabled;
        self
    }

    pub const fn with_quota(mut self, quota: AudioQuota) -> Self {
        self.quota = quota;
        self
    }

    pub fn with_device(mut self, selector: DeviceSelector) -> Self {
        self.device = selector;
        self
    }

    pub fn with_device_id(mut self, id: AudioDeviceId) -> Self {
        self.device = DeviceSelector::from_id(id);
        self
    }

    pub fn clear_device(mut self) -> Self {
        self.device = DeviceSelector::SystemDefault;
        self
    }

    pub const fn with_reconnect_policy(mut self, policy: ReconnectPolicy) -> Self {
        self.reconnect_policy = policy;
        self
    }

    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub const fn channels(&self) -> u16 {
        self.channels
    }

    pub const fn max_synth_voices(&self) -> usize {
        self.max_synth_voices
    }

    pub const fn max_clip_voices(&self) -> usize {
        self.max_clip_voices
    }

    pub const fn command_queue_capacity(&self) -> usize {
        self.command_queue_capacity
    }

    pub const fn steal_policy(&self) -> VoiceStealPolicy {
        self.steal_policy
    }

    pub const fn pan_law(&self) -> PanLaw {
        self.pan_law
    }

    pub const fn parameter_smoothing_frames(&self) -> u32 {
        self.parameter_smoothing_frames
    }

    pub const fn limiter(&self) -> MasterLimiterConfig {
        self.limiter
    }

    pub const fn soft_clip_mode(&self) -> SoftClipMode {
        self.soft_clip_mode
    }

    pub const fn chiptune_enabled(&self) -> bool {
        self.chiptune_enabled
    }

    pub const fn general_synth_enabled(&self) -> bool {
        self.general_synth_enabled
    }

    pub const fn quota(&self) -> AudioQuota {
        self.quota
    }

    pub const fn device(&self) -> &DeviceSelector {
        &self.device
    }

    pub const fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.reconnect_policy
    }
}
