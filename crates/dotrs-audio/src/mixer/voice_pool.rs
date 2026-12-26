use dotrs::System::MathF;
use dotrs_audio_synth::ChiptuneChannelMask;

use crate::mixer::bus::{MixerBus, clamp_bus_gain_f32, clamp_pan_f32, clamp_pitch_scale_f32};
use crate::mixer::clip::LoopMode;

/// 登録済みシンセパッチ識別子です。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PatchId(pub u16);

impl PatchId {
    /// 数値識別子から `PatchId` を構築します。
    pub const fn new(id: u16) -> Self {
        Self(id)
    }

    /// 内部配列インデックスを返します。
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// 生の `u16` 値を返します。
    pub const fn raw(self) -> u16 {
        self.0
    }
}

/// ボイス種別フラグです。
const HANDLE_KIND_CLIP_BIT: u64 = 1u64 << 63;

/// スロット再利用時の誤操作を防ぐ世代番号付きボイスハンドルです。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct VoiceHandle {
    is_clip: bool,
    slot: u16,
    generation: u32,
}

impl VoiceHandle {
    /// シンセボイス用ハンドルを構築します。
    pub(crate) const fn synth(slot: u16, generation: u32) -> Self {
        Self {
            is_clip: false,
            slot,
            generation,
        }
    }

    /// PCM クリップボイス用ハンドルを構築します。
    pub(crate) const fn clip(slot: u16, generation: u32) -> Self {
        Self {
            is_clip: true,
            slot,
            generation,
        }
    }

    /// ボイスプールのスロット番号を返します。
    pub const fn slot(self) -> u16 {
        self.slot
    }

    /// スロット世代番号（非ゼロ）を返します。
    pub const fn generation(self) -> u32 {
        self.generation
    }

    /// シンセボイスハンドルかどうかを返します。
    pub const fn is_synth(self) -> bool {
        !self.is_clip
    }

    /// PCM クリップボイスハンドルかどうかを返します。
    pub const fn is_clip(self) -> bool {
        self.is_clip
    }

    /// SPSC パケット転送用の 64-bit 表現へパックします。
    pub(crate) const fn to_raw_u64(self) -> u64 {
        let kind = if self.is_clip {
            HANDLE_KIND_CLIP_BIT
        } else {
            0
        };
        kind | ((self.slot as u64) << 32) | (self.generation as u64)
    }

    /// SPSC パケットの 64-bit 表現から復元します。
    pub(crate) const fn from_raw_u64(raw: u64) -> Self {
        let is_clip = (raw & HANDLE_KIND_CLIP_BIT) != 0;
        let slot = ((raw >> 32) & 0xFFFF) as u16;
        let generation = (raw & 0xFFFF_FFFF) as u32;
        Self {
            is_clip,
            slot,
            generation,
        }
    }
}

/// ボイスプール満杯時のボイススチール方針です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VoiceStealPolicy {
    /// 発音経過サンプル数が最長の低/同優先度ボイスを奪います（既定）。
    #[default]
    StealOldest,
    /// 現在振幅／エンベロープが最小の低/同優先度ボイスを奪います。
    StealQuietest,
    /// 空きスロットが無ければ新規発音を見送ります。
    RejectNew,
}

/// ボイス発音時の共通パラメータ値型です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoicePlayParams {
    bus: MixerBus,
    gain: f32,
    pan: f32,
    pitch_scale: f32,
    priority: u8,
    loop_mode: LoopMode,
    chiptune_duck_mask: ChiptuneChannelMask,
    fade_in_frames: u32,
}

impl Default for VoicePlayParams {
    fn default() -> Self {
        Self::new()
    }
}

impl VoicePlayParams {
    /// 既定パラメータ（`Sfx`, `gain=1.0`, `pan=0.0`, `pitch=1.0`, `priority=128`, `OneShot`, ダックなし）を構築します。
    pub const fn new() -> Self {
        Self {
            bus: MixerBus::Sfx,
            gain: 1.0f32,
            pan: f32::from_bits(0),
            pitch_scale: 1.0f32,
            priority: 128,
            loop_mode: LoopMode::OneShot,
            chiptune_duck_mask: ChiptuneChannelMask::NONE,
            fade_in_frames: 0,
        }
    }

    /// 出力先サブバスを設定します。
    pub const fn with_bus(mut self, bus: MixerBus) -> Self {
        self.bus = bus;
        self
    }

    /// ボイスゲイン（`[0.0, 2.0]` クランプ）を設定します。
    pub const fn with_gain(mut self, gain: f32) -> Self {
        self.gain = clamp_bus_gain_f32(gain);
        self
    }

    /// ステレオパン（`[-1.0, 1.0]` クランプ）を設定します。
    pub fn with_pan(mut self, pan: f32) -> Self {
        self.pan = clamp_pan_f32(pan);
        self
    }

    /// 再生ピッチ倍率（`[0.125, 4.0]` クランプ）を設定します。
    pub const fn with_pitch_scale(mut self, pitch_scale: f32) -> Self {
        self.pitch_scale = clamp_pitch_scale_f32(pitch_scale);
        self
    }

    /// ボイス優先度（大きいほど高優先度）を設定します。
    pub const fn with_priority(mut self, priority: u8) -> Self {
        self.priority = priority;
        self
    }

    /// PCM クリップのループモードを設定します。
    pub const fn with_loop_mode(mut self, loop_mode: LoopMode) -> Self {
        self.loop_mode = loop_mode;
        self
    }

    /// 発音中に一時ダッキングする `ChiptuneSynth` チャンネルマスクを設定します。
    pub const fn with_chiptune_duck(mut self, mask: ChiptuneChannelMask) -> Self {
        self.chiptune_duck_mask = ChiptuneChannelMask::new(mask.bits());
        self
    }

    /// 発音開始時の線形フェードイン長（フレーム数）を設定します。
    pub const fn with_fade_in_frames(mut self, frames: u32) -> Self {
        self.fade_in_frames = frames;
        self
    }

    /// 出力先バスを返します。
    pub const fn bus(self) -> MixerBus {
        self.bus
    }

    /// ボイスゲインを返します。
    pub const fn gain(self) -> f32 {
        self.gain
    }

    /// ステレオパンを返します。
    pub const fn pan(self) -> f32 {
        self.pan
    }

    /// 再生ピッチ倍率を返します。
    pub const fn pitch_scale(self) -> f32 {
        self.pitch_scale
    }

    /// ボイス優先度を返します。
    pub const fn priority(self) -> u8 {
        self.priority
    }

    /// ループモードを返します。
    pub const fn loop_mode(self) -> LoopMode {
        self.loop_mode
    }

    /// ダッキングマスクを返します。
    pub const fn chiptune_duck_mask(self) -> ChiptuneChannelMask {
        self.chiptune_duck_mask
    }

    /// フェードインフレーム数を返します。
    pub const fn fade_in_frames(self) -> u32 {
        self.fade_in_frames
    }
}

/// ボイス発音時の世代管理・フェードイン／アウト制御を行う共通メタデータです。
#[derive(Clone, Copy, Debug)]
pub(crate) struct VoiceMeta {
    pub(crate) active: bool,
    pub(crate) generation: u32,
    pub(crate) order: u64,
    pub(crate) params: VoicePlayParams,
    fade_in_elapsed: u32,
    fade_in_total: u32,
    fading_out: bool,
    fade_out_elapsed: u32,
    fade_out_total: u32,
    fade_out_start: f32,
    last_env: f32,
}

impl VoiceMeta {
    pub(crate) const fn new() -> Self {
        Self {
            active: false,
            generation: 0,
            order: 0,
            params: VoicePlayParams::new(),
            fade_in_elapsed: 0,
            fade_in_total: 0,
            fading_out: false,
            fade_out_elapsed: 0,
            fade_out_total: 0,
            fade_out_start: 1.0f32,
            last_env: 1.0f32,
        }
    }

    /// 次世代番号を採番（ラップ時も `0` をスキップ）して発音開始します。
    pub(crate) fn activate(&mut self, order: u64, params: VoicePlayParams) -> u32 {
        let next_gen = self.generation.wrapping_add(1);
        self.generation = if next_gen == 0 { 1 } else { next_gen };
        self.active = true;
        self.order = order;
        self.params = params;
        self.fade_in_elapsed = 0;
        self.fade_in_total = params.fade_in_frames;
        self.fading_out = false;
        self.fade_out_elapsed = 0;
        self.fade_out_total = 0;
        self.fade_out_start = 1.0f32;
        self.last_env = if params.fade_in_frames == 0 {
            1.0f32
        } else {
            f32::from_bits(0)
        };
        self.generation
    }

    pub(crate) fn deactivate(&mut self) {
        self.active = false;
        self.fading_out = false;
        self.fade_out_elapsed = 0;
        self.fade_out_total = 0;
        self.last_env = f32::from_bits(0);
    }

    pub(crate) fn begin_stop(&mut self, fade_out_frames: u32) {
        if !self.active {
            return;
        }
        if fade_out_frames == 0 {
            self.deactivate();
            return;
        }
        self.fading_out = true;
        self.fade_out_elapsed = 0;
        self.fade_out_total = fade_out_frames;
        self.fade_out_start = self.last_env;
    }

    /// フェードイン・フェードアウトの合成係数を 1 フレーム進めて返します（停止時は `None`）。
    pub(crate) fn next_fade_gain(&mut self) -> Option<f32> {
        if !self.active {
            return None;
        }
        if self.fading_out {
            if self.fade_out_total == 0 {
                self.deactivate();
                return None;
            }
            let next_step = self.fade_out_elapsed.saturating_add(1);
            if next_step >= self.fade_out_total {
                self.deactivate();
                return None;
            }
            let remain = self.fade_out_total.saturating_sub(next_step) as f32;
            let gain = self.fade_out_start * (remain / (self.fade_out_total as f32));
            self.fade_out_elapsed = next_step;
            self.last_env = MathF::clamp(gain, 0.0f32, 1.0f32);
            return Some(self.last_env);
        }
        if self.fade_in_total == 0 {
            self.last_env = 1.0f32;
            return Some(1.0f32);
        }
        let next_step = self.fade_in_elapsed.saturating_add(1);
        if next_step >= self.fade_in_total {
            self.fade_in_total = 0;
            self.fade_in_elapsed = 0;
            self.last_env = 1.0f32;
            return Some(1.0f32);
        }
        let gain = (next_step as f32) / (self.fade_in_total as f32);
        self.fade_in_elapsed = next_step;
        self.last_env = MathF::clamp(gain, 0.0f32, 1.0f32);
        Some(self.last_env)
    }

    pub(crate) const fn matches_generation(&self, generation: u32) -> bool {
        self.active && self.generation != 0 && self.generation == generation
    }

    pub(crate) const fn fade_gain_snapshot(&self) -> f32 {
        self.last_env
    }
}

/// ボイススチール対象の候補情報です。
#[derive(Clone, Copy)]
pub(crate) struct StealCandidate {
    pub(crate) slot: usize,
    pub(crate) active: bool,
    pub(crate) priority: u8,
    pub(crate) order: u64,
    pub(crate) elapsed_samples: u64,
    pub(crate) amplitude: f32,
}

/// 空きスロットまたはボイススチール方針に従って割り当て先スロットを決定します。
pub(crate) fn select_voice_slot(
    candidates: &[StealCandidate],
    incoming_priority: u8,
    policy: VoiceStealPolicy,
) -> Option<usize> {
    if let Some(empty) = candidates.iter().find(|c| !c.active) {
        return Some(empty.slot);
    }
    if policy == VoiceStealPolicy::RejectNew {
        return None;
    }

    let mut chosen: Option<StealCandidate> = None;
    for &cand in candidates {
        if cand.priority > incoming_priority {
            continue;
        }
        match chosen {
            None => chosen = Some(cand),
            Some(best) => {
                let replace = match policy {
                    VoiceStealPolicy::StealOldest => {
                        cand.elapsed_samples > best.elapsed_samples
                            || (cand.elapsed_samples == best.elapsed_samples
                                && cand.order < best.order)
                    }
                    VoiceStealPolicy::StealQuietest => {
                        cand.amplitude < best.amplitude
                            || (cand.amplitude == best.amplitude && cand.order < best.order)
                    }
                    VoiceStealPolicy::RejectNew => false,
                };
                if replace {
                    chosen = Some(cand);
                }
            }
        }
    }
    chosen.map(|c| c.slot)
}
