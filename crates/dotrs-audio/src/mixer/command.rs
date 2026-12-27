use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use dotrs_audio_core::{AudioError, AudioErrorKind, AudioQuota};
use dotrs_audio_synth::{ChiptuneChannelMask, SfxArchetype};

use crate::mixer::bus::MixerBus;
use crate::mixer::clip::{ClipId, LoopMode};
use crate::mixer::dynamics::SoftClipMode;
use crate::mixer::voice_pool::{PatchId, VoiceHandle, VoicePlayParams};

const WORDS_PER_CMD: usize = 4;

const OP_PLAY_PATCH: u64 = 1;
const OP_PLAY_ARCHETYPE_SFX: u64 = 2;
const OP_PLAY_CLIP: u64 = 3;
const OP_STOP_VOICE: u64 = 4;
const OP_SET_VOICE_GAIN: u64 = 5;
const OP_SET_VOICE_PAN: u64 = 6;
const OP_SET_VOICE_PITCH: u64 = 7;
const OP_SET_BUS_GAIN: u64 = 8;
const OP_SET_BUS_PAN: u64 = 9;
const OP_SET_BUS_MUTE: u64 = 10;
const OP_SET_BUS_PITCH: u64 = 11;
const OP_STOP_BUS: u64 = 12;
const OP_STOP_ALL: u64 = 13;
const OP_SET_PAUSED: u64 = 14;
const OP_SET_LIMITER_ENABLED: u64 = 15;
const OP_SET_SOFT_CLIP_MODE: u64 = 16;
const OP_SET_BGM_TEMPO_SCALE: u64 = 17;
const OP_PAUSE_BGM_SEQ: u64 = 18;
const OP_RESUME_BGM_SEQ: u64 = 19;
const OP_RESTART_BGM_SEQ: u64 = 20;
const OP_STOP_BGM_SEQ: u64 = 21;
const OP_SET_BGM_TRACK_MUTED: u64 = 22;

const fn archetype_to_u8(archetype: SfxArchetype) -> u8 {
    match archetype {
        SfxArchetype::Blip => 0,
        SfxArchetype::Chime => 1,
        SfxArchetype::SweepUp => 2,
        SfxArchetype::SweepDown => 3,
        SfxArchetype::Laser => 4,
        SfxArchetype::Impact => 5,
        SfxArchetype::NoiseBurst => 6,
        SfxArchetype::Alert => 7,
    }
}

const fn archetype_from_u8(tag: u8) -> Option<SfxArchetype> {
    match tag {
        0 => Some(SfxArchetype::Blip),
        1 => Some(SfxArchetype::Chime),
        2 => Some(SfxArchetype::SweepUp),
        3 => Some(SfxArchetype::SweepDown),
        4 => Some(SfxArchetype::Laser),
        5 => Some(SfxArchetype::Impact),
        6 => Some(SfxArchetype::NoiseBurst),
        7 => Some(SfxArchetype::Alert),
        _ => None,
    }
}

fn pack_params_lo(params: VoicePlayParams) -> u64 {
    (params.bus().to_u8() as u64)
        | ((params.priority() as u64) << 8)
        | ((params.chiptune_duck_mask().bits() as u64) << 16)
        | ((params.gain().to_bits() as u64) << 32)
}

fn pack_params_hi(params: VoicePlayParams) -> u64 {
    (params.pan().to_bits() as u64) | ((params.pitch_scale().to_bits() as u64) << 32)
}

fn unpack_params(lo: u64, hi: u64, loop_mode: LoopMode, fade_in_frames: u32) -> VoicePlayParams {
    let bus = MixerBus::from_u8((lo & 0xFF) as u8).unwrap_or(MixerBus::Sfx);
    let priority = ((lo >> 8) & 0xFF) as u8;
    let duck = ChiptuneChannelMask::new(((lo >> 16) & 0xFF) as u8);
    let gain = f32::from_bits((lo >> 32) as u32);
    let pan = f32::from_bits((hi & 0xFFFF_FFFF) as u32);
    let pitch = f32::from_bits((hi >> 32) as u32);
    VoicePlayParams::new()
        .with_bus(bus)
        .with_priority(priority)
        .with_chiptune_duck(duck)
        .with_gain(gain)
        .with_pan(pan)
        .with_pitch_scale(pitch)
        .with_loop_mode(loop_mode)
        .with_fade_in_frames(fade_in_frames)
}

/// ロックフリー SPSC コマンドリング経由で送受されるミキサー指令です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MixerCommand {
    PlayPatch {
        patch_id: PatchId,
        params: VoicePlayParams,
    },
    PlayArchetypeSfx {
        archetype: SfxArchetype,
        seed: u64,
        params: VoicePlayParams,
    },
    PlayClip {
        clip_id: ClipId,
        params: VoicePlayParams,
    },
    StopVoice {
        handle: VoiceHandle,
        fade_out_frames: u32,
    },
    SetVoiceGain {
        handle: VoiceHandle,
        gain: f32,
    },
    SetVoicePan {
        handle: VoiceHandle,
        pan: f32,
    },
    SetVoicePitch {
        handle: VoiceHandle,
        pitch_scale: f32,
    },
    SetBusGain {
        bus: MixerBus,
        gain: f32,
    },
    SetBusPan {
        bus: MixerBus,
        pan: f32,
    },
    SetBusMute {
        bus: MixerBus,
        muted: bool,
    },
    SetBusPitch {
        bus: MixerBus,
        pitch_scale: f32,
    },
    StopBus {
        bus: MixerBus,
        fade_out_frames: u32,
    },
    StopAll {
        fade_out_frames: u32,
    },
    SetPaused {
        paused: bool,
    },
    SetLimiterEnabled {
        enabled: bool,
    },
    SetSoftClipMode {
        mode: SoftClipMode,
    },
    SetBgmTempoScale {
        scale: f32,
    },
    PauseBgmSequencer,
    ResumeBgmSequencer,
    RestartBgmSequencer,
    StopBgmSequencer,
    SetBgmTrackMuted {
        track_index: u8,
        muted: bool,
    },
}

impl MixerCommand {
    fn encode(self) -> [u64; WORDS_PER_CMD] {
        match self {
            Self::PlayPatch { patch_id, params } => [
                (OP_PLAY_PATCH << 56) | (patch_id.raw() as u64),
                pack_params_lo(params),
                pack_params_hi(params),
                params.fade_in_frames() as u64,
            ],
            Self::PlayArchetypeSfx {
                archetype,
                seed,
                params,
            } => [
                (OP_PLAY_ARCHETYPE_SFX << 56)
                    | ((params.fade_in_frames() as u64) << 24)
                    | (archetype_to_u8(archetype) as u64),
                pack_params_lo(params),
                pack_params_hi(params),
                seed,
            ],
            Self::PlayClip { clip_id, params } => {
                let (loop_tag, loop_start, loop_end) = params.loop_mode().to_raw_parts();
                let packed_loop = (loop_start as u64) | ((loop_end as u64) << 32);
                [
                    (OP_PLAY_CLIP << 56)
                        | ((params.fade_in_frames() as u64) << 24)
                        | ((loop_tag as u64) << 16)
                        | (clip_id.raw() as u64),
                    pack_params_lo(params),
                    pack_params_hi(params),
                    packed_loop,
                ]
            }
            Self::StopVoice {
                handle,
                fade_out_frames,
            } => [
                (OP_STOP_VOICE << 56) | (fade_out_frames as u64),
                handle.to_raw_u64(),
                0,
                0,
            ],
            Self::SetVoiceGain { handle, gain } => [
                (OP_SET_VOICE_GAIN << 56) | (gain.to_bits() as u64),
                handle.to_raw_u64(),
                0,
                0,
            ],
            Self::SetVoicePan { handle, pan } => [
                (OP_SET_VOICE_PAN << 56) | (pan.to_bits() as u64),
                handle.to_raw_u64(),
                0,
                0,
            ],
            Self::SetVoicePitch {
                handle,
                pitch_scale,
            } => [
                (OP_SET_VOICE_PITCH << 56) | (pitch_scale.to_bits() as u64),
                handle.to_raw_u64(),
                0,
                0,
            ],
            Self::SetBusGain { bus, gain } => [
                (OP_SET_BUS_GAIN << 56) | (bus.to_u8() as u64),
                gain.to_bits() as u64,
                0,
                0,
            ],
            Self::SetBusPan { bus, pan } => [
                (OP_SET_BUS_PAN << 56) | (bus.to_u8() as u64),
                pan.to_bits() as u64,
                0,
                0,
            ],
            Self::SetBusMute { bus, muted } => [
                (OP_SET_BUS_MUTE << 56) | (bus.to_u8() as u64),
                if muted { 1 } else { 0 },
                0,
                0,
            ],
            Self::SetBusPitch { bus, pitch_scale } => [
                (OP_SET_BUS_PITCH << 56) | (bus.to_u8() as u64),
                pitch_scale.to_bits() as u64,
                0,
                0,
            ],
            Self::StopBus {
                bus,
                fade_out_frames,
            } => [
                (OP_STOP_BUS << 56) | (bus.to_u8() as u64),
                fade_out_frames as u64,
                0,
                0,
            ],
            Self::StopAll { fade_out_frames } => [OP_STOP_ALL << 56, fade_out_frames as u64, 0, 0],
            Self::SetPaused { paused } => [OP_SET_PAUSED << 56, if paused { 1 } else { 0 }, 0, 0],
            Self::SetLimiterEnabled { enabled } => [
                OP_SET_LIMITER_ENABLED << 56,
                if enabled { 1 } else { 0 },
                0,
                0,
            ],
            Self::SetSoftClipMode { mode } => {
                [OP_SET_SOFT_CLIP_MODE << 56, mode.to_u8() as u64, 0, 0]
            }
            Self::SetBgmTempoScale { scale } => {
                [OP_SET_BGM_TEMPO_SCALE << 56, scale.to_bits() as u64, 0, 0]
            }
            Self::PauseBgmSequencer => [OP_PAUSE_BGM_SEQ << 56, 0, 0, 0],
            Self::ResumeBgmSequencer => [OP_RESUME_BGM_SEQ << 56, 0, 0, 0],
            Self::RestartBgmSequencer => [OP_RESTART_BGM_SEQ << 56, 0, 0, 0],
            Self::StopBgmSequencer => [OP_STOP_BGM_SEQ << 56, 0, 0, 0],
            Self::SetBgmTrackMuted { track_index, muted } => [
                (OP_SET_BGM_TRACK_MUTED << 56) | (track_index as u64),
                if muted { 1 } else { 0 },
                0,
                0,
            ],
        }
    }

    fn decode(words: [u64; WORDS_PER_CMD]) -> Option<Self> {
        let [w0, w1, w2, w3] = words;
        let op = w0 >> 56;
        match op {
            OP_PLAY_PATCH => Some(Self::PlayPatch {
                patch_id: PatchId::new((w0 & 0xFFFF) as u16),
                params: unpack_params(w1, w2, LoopMode::OneShot, w3 as u32),
            }),
            OP_PLAY_ARCHETYPE_SFX => {
                let archetype = archetype_from_u8((w0 & 0xFF) as u8)?;
                let fade_in = ((w0 >> 24) & 0xFFFF_FFFF) as u32;
                Some(Self::PlayArchetypeSfx {
                    archetype,
                    seed: w3,
                    params: unpack_params(w1, w2, LoopMode::OneShot, fade_in),
                })
            }
            OP_PLAY_CLIP => {
                let clip_id = ClipId::new((w0 & 0xFFFF) as u16);
                let loop_tag = ((w0 >> 16) & 0xFF) as u8;
                let fade_in = ((w0 >> 24) & 0xFFFF_FFFF) as u32;
                let loop_start = (w3 & 0xFFFF_FFFF) as u32;
                let loop_end = (w3 >> 32) as u32;
                let loop_mode = LoopMode::from_raw_parts(loop_tag, loop_start, loop_end);
                Some(Self::PlayClip {
                    clip_id,
                    params: unpack_params(w1, w2, loop_mode, fade_in),
                })
            }
            OP_STOP_VOICE => Some(Self::StopVoice {
                handle: VoiceHandle::from_raw_u64(w1),
                fade_out_frames: (w0 & 0xFFFF_FFFF) as u32,
            }),
            OP_SET_VOICE_GAIN => Some(Self::SetVoiceGain {
                handle: VoiceHandle::from_raw_u64(w1),
                gain: f32::from_bits((w0 & 0xFFFF_FFFF) as u32),
            }),
            OP_SET_VOICE_PAN => Some(Self::SetVoicePan {
                handle: VoiceHandle::from_raw_u64(w1),
                pan: f32::from_bits((w0 & 0xFFFF_FFFF) as u32),
            }),
            OP_SET_VOICE_PITCH => Some(Self::SetVoicePitch {
                handle: VoiceHandle::from_raw_u64(w1),
                pitch_scale: f32::from_bits((w0 & 0xFFFF_FFFF) as u32),
            }),
            OP_SET_BUS_GAIN => Some(Self::SetBusGain {
                bus: MixerBus::from_u8((w0 & 0xFF) as u8)?,
                gain: f32::from_bits(w1 as u32),
            }),
            OP_SET_BUS_PAN => Some(Self::SetBusPan {
                bus: MixerBus::from_u8((w0 & 0xFF) as u8)?,
                pan: f32::from_bits(w1 as u32),
            }),
            OP_SET_BUS_MUTE => Some(Self::SetBusMute {
                bus: MixerBus::from_u8((w0 & 0xFF) as u8)?,
                muted: w1 != 0,
            }),
            OP_SET_BUS_PITCH => Some(Self::SetBusPitch {
                bus: MixerBus::from_u8((w0 & 0xFF) as u8)?,
                pitch_scale: f32::from_bits(w1 as u32),
            }),
            OP_STOP_BUS => Some(Self::StopBus {
                bus: MixerBus::from_u8((w0 & 0xFF) as u8)?,
                fade_out_frames: w1 as u32,
            }),
            OP_STOP_ALL => Some(Self::StopAll {
                fade_out_frames: w1 as u32,
            }),
            OP_SET_PAUSED => Some(Self::SetPaused { paused: w1 != 0 }),
            OP_SET_LIMITER_ENABLED => Some(Self::SetLimiterEnabled { enabled: w1 != 0 }),
            OP_SET_SOFT_CLIP_MODE => Some(Self::SetSoftClipMode {
                mode: SoftClipMode::from_u8(w1 as u8)?,
            }),
            OP_SET_BGM_TEMPO_SCALE => Some(Self::SetBgmTempoScale {
                scale: f32::from_bits(w1 as u32),
            }),
            OP_PAUSE_BGM_SEQ => Some(Self::PauseBgmSequencer),
            OP_RESUME_BGM_SEQ => Some(Self::ResumeBgmSequencer),
            OP_RESTART_BGM_SEQ => Some(Self::RestartBgmSequencer),
            OP_STOP_BGM_SEQ => Some(Self::StopBgmSequencer),
            OP_SET_BGM_TRACK_MUTED => Some(Self::SetBgmTrackMuted {
                track_index: (w0 & 0xFF) as u8,
                muted: w1 != 0,
            }),
            _ => None,
        }
    }
}

struct CommandRingInner {
    capacity: usize,
    mask: usize,
    words: Box<[AtomicU64]>,
    write_pos: AtomicUsize,
    read_pos: AtomicUsize,
    dropped_count: AtomicU64,
}

impl CommandRingInner {
    fn create(min_capacity: usize, quota: &AudioQuota) -> Result<Self, AudioError> {
        quota.validate_mixer_command_capacity(min_capacity)?;
        let capacity = min_capacity
            .checked_next_power_of_two()
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
        quota.validate_mixer_command_capacity(capacity)?;
        let total_words = capacity
            .checked_mul(WORDS_PER_CMD)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
        let mut storage = Vec::with_capacity(total_words);
        for _ in 0..total_words {
            storage.push(AtomicU64::new(0));
        }
        Ok(Self {
            capacity,
            mask: capacity.wrapping_sub(1),
            words: storage.into_boxed_slice(),
            write_pos: AtomicUsize::new(0),
            read_pos: AtomicUsize::new(0),
            dropped_count: AtomicU64::new(0),
        })
    }

    fn pending(&self) -> usize {
        let write = self.write_pos.load(Ordering::Acquire);
        let read = self.read_pos.load(Ordering::Acquire);
        write.wrapping_sub(read).min(self.capacity)
    }

    fn available(&self) -> usize {
        self.capacity.saturating_sub(self.pending())
    }

    fn push_raw(&self, packet: [u64; WORDS_PER_CMD]) -> Result<(), AudioError> {
        let write = self.write_pos.load(Ordering::Relaxed);
        let read = self.read_pos.load(Ordering::Acquire);
        let used = write.wrapping_sub(read).min(self.capacity);
        if used >= self.capacity {
            self.dropped_count.fetch_add(1, Ordering::Relaxed);
            return Err(AudioError::from_kind(AudioErrorKind::BufferFull));
        }
        let slot = write & self.mask;
        let base = slot.saturating_mul(WORDS_PER_CMD);
        for (offset, &word) in packet.iter().enumerate() {
            if let Some(cell) = self.words.get(base.saturating_add(offset)) {
                cell.store(word, Ordering::Relaxed);
            }
        }
        self.write_pos
            .store(write.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    fn pop_raw(&self) -> Option<[u64; WORDS_PER_CMD]> {
        let read = self.read_pos.load(Ordering::Relaxed);
        let write = self.write_pos.load(Ordering::Acquire);
        if write.wrapping_sub(read) == 0 {
            return None;
        }
        let slot = read & self.mask;
        let base = slot.saturating_mul(WORDS_PER_CMD);
        let mut out = [0u64; WORDS_PER_CMD];
        for (offset, dst) in out.iter_mut().enumerate() {
            *dst = self
                .words
                .get(base.saturating_add(offset))
                .map(|c| c.load(Ordering::Relaxed))
                .unwrap_or(0);
        }
        self.read_pos.store(read.wrapping_add(1), Ordering::Release);
        Some(out)
    }
}

/// 消費者側（オーディオレンダースレッド）のロックフリー SPSC コマンドリングです。
pub struct MixerCommandQueue {
    inner: Arc<CommandRingInner>,
}

impl MixerCommandQueue {
    /// 既定クォータでコマンドリングを生成し、`(受信側, 送信側)` を返します。
    pub fn create_pair(
        min_capacity: usize,
        quota: &AudioQuota,
    ) -> Result<(Self, MixerCommandSender), AudioError> {
        let inner = Arc::new(CommandRingInner::create(min_capacity, quota)?);
        let sender = MixerCommandSender {
            inner: Arc::clone(&inner),
        };
        Ok((Self { inner }, sender))
    }

    /// 次コマンドをロック待ちゼロで取り出します。
    pub fn pop(&mut self) -> Option<MixerCommand> {
        let raw = self.inner.pop_raw()?;
        MixerCommand::decode(raw)
    }

    /// コマンド容量を返します。
    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    /// 未消費の滞留コマンド数を返します。
    pub fn pending_commands(&self) -> usize {
        self.inner.pending()
    }

    /// 書き込み可能な空きコマンド数を返します。
    pub fn available_commands(&self) -> usize {
        self.inner.available()
    }

    /// 満杯により破棄された累計コマンド数を返します。
    pub fn dropped_commands(&self) -> u64 {
        self.inner.dropped_count.load(Ordering::Relaxed)
    }
}

/// 単一生産者（型レベル SPSC 保証・複製不可）のロックフリーコマンド送信端です。
pub struct MixerCommandSender {
    inner: Arc<CommandRingInner>,
}

impl MixerCommandSender {
    /// 任意の `MixerCommand` をロック待ちゼロ・ヒープ確保ゼロで送出します。
    pub fn send(&mut self, command: MixerCommand) -> Result<(), AudioError> {
        self.inner.push_raw(command.encode())
    }

    /// 登録済みシンセパッチの発音を要求します。
    pub fn play_patch(
        &mut self,
        patch_id: PatchId,
        params: VoicePlayParams,
    ) -> Result<(), AudioError> {
        self.send(MixerCommand::PlayPatch { patch_id, params })
    }

    /// 音響信号アルケタイプと決定論シードによる効果音発音を要求します。
    pub fn play_archetype_sfx(
        &mut self,
        archetype: SfxArchetype,
        seed: u64,
        params: VoicePlayParams,
    ) -> Result<(), AudioError> {
        self.send(MixerCommand::PlayArchetypeSfx {
            archetype,
            seed,
            params,
        })
    }

    /// 登録済み PCM クリップの再生を要求します。
    pub fn play_clip(
        &mut self,
        clip_id: ClipId,
        params: VoicePlayParams,
    ) -> Result<(), AudioError> {
        self.send(MixerCommand::PlayClip { clip_id, params })
    }

    /// 指定ボイスの停止（脱クリックフェードアウト長指定可）を要求します。
    pub fn stop_voice(
        &mut self,
        handle: VoiceHandle,
        fade_out_frames: u32,
    ) -> Result<(), AudioError> {
        self.send(MixerCommand::StopVoice {
            handle,
            fade_out_frames,
        })
    }

    /// 指定ボイスのゲイン変更を要求します。
    pub fn set_voice_gain(&mut self, handle: VoiceHandle, gain: f32) -> Result<(), AudioError> {
        self.send(MixerCommand::SetVoiceGain { handle, gain })
    }

    /// 指定ボイスのパン変更を要求します。
    pub fn set_voice_pan(&mut self, handle: VoiceHandle, pan: f32) -> Result<(), AudioError> {
        self.send(MixerCommand::SetVoicePan { handle, pan })
    }

    /// 指定ボイスのピッチ倍率変更を要求します。
    pub fn set_voice_pitch(
        &mut self,
        handle: VoiceHandle,
        pitch_scale: f32,
    ) -> Result<(), AudioError> {
        self.send(MixerCommand::SetVoicePitch {
            handle,
            pitch_scale,
        })
    }

    /// 指定バスのゲイン変更を要求します。
    pub fn set_bus_gain(&mut self, bus: MixerBus, gain: f32) -> Result<(), AudioError> {
        self.send(MixerCommand::SetBusGain { bus, gain })
    }

    /// 指定バスのパン変更を要求します。
    pub fn set_bus_pan(&mut self, bus: MixerBus, pan: f32) -> Result<(), AudioError> {
        self.send(MixerCommand::SetBusPan { bus, pan })
    }

    /// 指定バスのミュート切替を要求します。
    pub fn set_bus_mute(&mut self, bus: MixerBus, muted: bool) -> Result<(), AudioError> {
        self.send(MixerCommand::SetBusMute { bus, muted })
    }

    /// 指定バスの共通ピッチ倍率変更を要求します。
    pub fn set_bus_pitch(&mut self, bus: MixerBus, pitch_scale: f32) -> Result<(), AudioError> {
        self.send(MixerCommand::SetBusPitch { bus, pitch_scale })
    }

    /// 指定バス上の全ボイス停止を要求します。
    pub fn stop_bus(&mut self, bus: MixerBus, fade_out_frames: u32) -> Result<(), AudioError> {
        self.send(MixerCommand::StopBus {
            bus,
            fade_out_frames,
        })
    }

    /// 全バス上の全ボイス停止を要求します。
    pub fn stop_all(&mut self, fade_out_frames: u32) -> Result<(), AudioError> {
        self.send(MixerCommand::StopAll { fade_out_frames })
    }

    /// ミキサーの一時停止／再開を要求します。
    pub fn set_paused(&mut self, paused: bool) -> Result<(), AudioError> {
        self.send(MixerCommand::SetPaused { paused })
    }

    /// マスターリミッタの有効／無効切替を要求します。
    pub fn set_limiter_enabled(&mut self, enabled: bool) -> Result<(), AudioError> {
        self.send(MixerCommand::SetLimiterEnabled { enabled })
    }

    /// ソフトクリッパ動作モードの変更を要求します。
    pub fn set_soft_clip_mode(&mut self, mode: SoftClipMode) -> Result<(), AudioError> {
        self.send(MixerCommand::SetSoftClipMode { mode })
    }

    /// BGM シーケンサのリアルタイムテンポ倍率変更を要求します。
    pub fn send_set_bgm_tempo_scale(&mut self, scale: f32) -> Result<(), AudioError> {
        self.send(MixerCommand::SetBgmTempoScale { scale })
    }

    /// BGM シーケンサの一時停止を要求します。
    pub fn send_pause_bgm_sequencer(&mut self) -> Result<(), AudioError> {
        self.send(MixerCommand::PauseBgmSequencer)
    }

    /// BGM シーケンサの再開を要求します。
    pub fn send_resume_bgm_sequencer(&mut self) -> Result<(), AudioError> {
        self.send(MixerCommand::ResumeBgmSequencer)
    }

    /// BGM シーケンサの先頭からの再起動を要求します。
    pub fn send_restart_bgm_sequencer(&mut self) -> Result<(), AudioError> {
        self.send(MixerCommand::RestartBgmSequencer)
    }

    /// BGM シーケンサの停止を要求します。
    pub fn send_stop_bgm_sequencer(&mut self) -> Result<(), AudioError> {
        self.send(MixerCommand::StopBgmSequencer)
    }

    /// BGM シーケンサ内のトラックミュート切替を要求します。
    pub fn send_set_bgm_track_muted(
        &mut self,
        track_index: u8,
        muted: bool,
    ) -> Result<(), AudioError> {
        self.send(MixerCommand::SetBgmTrackMuted { track_index, muted })
    }

    /// コマンド容量を返します。
    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    /// 未消費の滞留コマンド数を返します。
    pub fn pending_commands(&self) -> usize {
        self.inner.pending()
    }

    /// 書き込み可能な空きコマンド数を返します。
    pub fn available_commands(&self) -> usize {
        self.inner.available()
    }

    /// 満杯により破棄された累計コマンド数を返します。
    pub fn dropped_commands(&self) -> u64 {
        self.inner.dropped_count.load(Ordering::Relaxed)
    }
}
