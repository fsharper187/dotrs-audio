use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::sanitize_unit_f32;
use crate::osc_dpcm::encode_dpcm_1bit;
use crate::seq::score::SeqEvent;

pub(crate) const Q16_ONE: u32 = 65_536;
const Q16_MIN: u32 = 16_384;
const Q16_MAX: u32 = 262_144;
const DPCM_PRESET_SAMPLES: usize = 128;

/// シーケンサのループ動作モードです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SequencerLoopMode {
    /// 終端まで 1 回再生して `Finished` へ遷移します。
    OneShot,
    /// 指定回数再生して `Finished` へ遷移します。
    LoopCount(u32),
    /// `$` マスターループ開始点（未指定時は tick `0`）へ無限に折り返します。
    #[default]
    Infinite,
}

/// シーケンサの現在の再生状態です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SequencerState {
    Playing,
    Paused,
    Stopped,
    Finished,
}

/// 共通 Q32.32 tick 増分算出（`u128` 厳密整数演算）です。
pub(crate) fn calc_tick_step_q32(
    bpm: u16,
    ppqn: u32,
    tempo_scale_q16: u32,
    sample_rate: u32,
) -> u64 {
    let denom = u128::from(sample_rate.max(1)).saturating_mul(60u128);
    let numer = u128::from(bpm.max(1))
        .saturating_mul(u128::from(ppqn.max(1)))
        .saturating_mul(u128::from(tempo_scale_q16.clamp(Q16_MIN, Q16_MAX)))
        .saturating_mul(65_536u128);
    let step = numer / denom;
    if step == 0 {
        1
    } else if step > u128::from(u64::MAX) {
        u64::MAX
    } else {
        step as u64
    }
}

/// `tempo_scale: f32` を `[0.25, 4.0]` クランプ済み Q16.16 整数へ決定論変換します。
pub(crate) fn tempo_scale_to_q16(scale: f32) -> u32 {
    if !scale.is_finite() || scale <= 0.0f32 {
        return Q16_ONE;
    }
    let clamped = MathF::clamp(scale, 0.25f32, 4.0f32);
    let scaled = MathF::round(clamped * (Q16_ONE as f32));
    if !scaled.is_finite() {
        Q16_ONE
    } else {
        (scaled as u32).clamp(Q16_MIN, Q16_MAX)
    }
}

/// 周波数（Hz）とセント偏差から変調後周波数（Hz）を `MathF::exp2` で決定論算出します。
pub(crate) fn apply_cents_to_hz(base_hz: f32, cents: f32) -> f32 {
    if !base_hz.is_finite() || base_hz <= 0.0f32 {
        return 440.0f32;
    }
    if cents == 0.0f32 || !cents.is_finite() {
        return base_hz;
    }
    let clamped_cents = MathF::clamp(cents, -4_800.0f32, 4_800.0f32);
    let hz = base_hz * MathF::exp2(clamped_cents / 1_200.0f32);
    MathF::clamp(hz, 0.5f32, 192_000.0f32)
}

/// ノート番号とセント偏差から周波数を決定論算出します。
pub(crate) fn midi_and_cents_to_hz(midi: u8, cents: f32) -> f32 {
    let base_cents = ((i32::from(midi.min(127))).saturating_sub(69)).saturating_mul(100) as f32;
    let total = MathF::clamp(base_cents + cents, -8_400.0f32, 8_400.0f32);
    MathF::clamp(
        440.0f32 * MathF::exp2(total / 1_200.0f32),
        0.5f32,
        192_000.0f32,
    )
}

/// 共通モジュレーション状態（`@dt` / `@slide` / `@vib` / `@arp`）です。
#[derive(Clone, Copy)]
pub(crate) struct ModState {
    pub(crate) detune_cents: i16,
    pub(crate) slide_cents_per_tick: i16,
    pub(crate) vib_delay_ticks: u16,
    pub(crate) vib_period_ticks: u16,
    pub(crate) vib_depth_cents: u16,
    pub(crate) arp_semi1: i8,
    pub(crate) arp_semi2: i8,
    pub(crate) arp_step_ticks: u16,
}

impl ModState {
    pub(crate) const fn new() -> Self {
        Self {
            detune_cents: 0,
            slide_cents_per_tick: 0,
            vib_delay_ticks: 0,
            vib_period_ticks: 0,
            vib_depth_cents: 0,
            arp_semi1: 0,
            arp_semi2: 0,
            arp_step_ticks: 0,
        }
    }

    pub(crate) const fn is_dynamic(&self) -> bool {
        self.slide_cents_per_tick != 0
            || (self.vib_depth_cents > 0 && self.vib_period_ticks > 0)
            || ((self.arp_semi1 != 0 || self.arp_semi2 != 0) && self.arp_step_ticks > 0)
    }

    pub(crate) fn apply_vibrato(&mut self, delay: u16, period: u16, depth: u16) {
        self.vib_delay_ticks = delay;
        self.vib_period_ticks = period;
        self.vib_depth_cents = depth;
    }

    pub(crate) fn apply_arpeggio(&mut self, s1: i8, s2: i8, step: u16) {
        self.arp_semi1 = s1;
        self.arp_semi2 = s2;
        self.arp_step_ticks = step;
    }

    pub(crate) fn apply_detune(&mut self, cents: i16) {
        self.detune_cents = cents.clamp(-200, 200);
    }

    pub(crate) fn apply_slide(&mut self, cpt: i16) {
        self.slide_cents_per_tick = cpt.clamp(-200, 200);
    }

    pub(crate) fn cents_at(&self, tick: u64, note_start_tick: u64) -> f32 {
        let elapsed = tick.saturating_sub(note_start_tick);
        let mut cents = self.detune_cents as f32;
        if self.slide_cents_per_tick != 0 {
            let slide = (elapsed.min(2_000) as f32) * (self.slide_cents_per_tick as f32);
            cents += MathF::clamp(slide, -3_600.0f32, 3_600.0f32);
        }
        if self.vib_depth_cents > 0
            && self.vib_period_ticks > 0
            && elapsed >= u64::from(self.vib_delay_ticks)
        {
            let v_elapsed = elapsed.saturating_sub(u64::from(self.vib_delay_ticks));
            let period = u64::from(self.vib_period_ticks);
            let phase = ((v_elapsed % period) as f32) / (period as f32);
            cents += MathF::sin(phase * MathF::TAU) * (self.vib_depth_cents as f32);
        }
        if (self.arp_semi1 != 0 || self.arp_semi2 != 0) && self.arp_step_ticks > 0 {
            let step = (elapsed / u64::from(self.arp_step_ticks)) % 3;
            let semi = match step {
                1 => self.arp_semi1,
                2 => self.arp_semi2,
                _ => 0,
            };
            cents += (semi as f32) * 100.0f32;
        }
        cents
    }
}

/// アセットレス DPCM プリセット 4 種（キック・スネア・タム・ハイハット）を生成します。
pub(crate) fn build_dpcm_presets() -> Vec<Vec<u8>> {
    let mut presets = Vec::with_capacity(4);
    for id in 0..4u8 {
        let mut wave = Vec::with_capacity(DPCM_PRESET_SAMPLES);
        let mut phase = 0.0f32;
        for i in 0..DPCM_PRESET_SAMPLES {
            let t = (i as f32) / (DPCM_PRESET_SAMPLES as f32);
            let env = 1.0f32 - t;
            let sample = match id {
                0 => {
                    let freq = 180.0f32 * env + 48.0f32;
                    phase += MathF::TAU * freq / 16_000.0f32;
                    MathF::sin(phase) * env
                }
                1 => {
                    let freq = 260.0f32 * env + 140.0f32;
                    phase += MathF::TAU * freq / 16_000.0f32;
                    let noise =
                        if ((i.wrapping_mul(1_103_515_245).wrapping_add(12_345)) & 0x40) == 0 {
                            0.6f32
                        } else {
                            -0.6f32
                        };
                    (MathF::sin(phase) * 0.5f32 + noise * 0.5f32) * env
                }
                2 => {
                    let freq = 120.0f32 * env + 85.0f32;
                    phase += MathF::TAU * freq / 16_000.0f32;
                    MathF::sin(phase) * env
                }
                _ => {
                    let sign = if ((i.wrapping_mul(2_246_822_519).wrapping_add(17)) & 0x10) == 0 {
                        0.75f32
                    } else {
                        -0.75f32
                    };
                    sign * env * env
                }
            };
            wave.push(sanitize_unit_f32(sample));
        }
        let encoded = encode_dpcm_1bit(&wave, 64, DPCM_PRESET_SAMPLES / 8).unwrap_or_default();
        presets.push(encoded);
    }
    presets
}

/// `ChiptuneSequencer` 各トラックのランタイム状態です。
#[derive(Clone, Copy)]
pub(crate) struct ChipTrackRuntime {
    pub(crate) event_cursor: usize,
    pub(crate) muted: bool,
    pub(crate) note_active: bool,
    pub(crate) gate_end_tick: u64,
    pub(crate) note_start_tick: u64,
    pub(crate) base_hz: f32,
    pub(crate) volume: u8,
    pub(crate) duty: u8,
    pub(crate) env_constant: bool,
    pub(crate) env_period: u8,
    pub(crate) noise_short: bool,
    pub(crate) mods: ModState,
    pub(crate) last_mod_hz: f32,
}

impl ChipTrackRuntime {
    pub(crate) const fn new() -> Self {
        Self {
            event_cursor: 0,
            muted: false,
            note_active: false,
            gate_end_tick: 0,
            note_start_tick: 0,
            base_hz: 440.0f32,
            volume: 12,
            duty: 2,
            env_constant: true,
            env_period: 12,
            noise_short: false,
            mods: ModState::new(),
            last_mod_hz: 0.0f32,
        }
    }

    pub(crate) fn reset_playback(&mut self) {
        self.event_cursor = 0;
        self.note_active = false;
        self.gate_end_tick = 0;
        self.note_start_tick = 0;
        self.mods = ModState::new();
        self.last_mod_hz = 0.0f32;
    }

    /// シーク時に非ノート状態イベントをトラックランタイムへ反映します（パンは戻り値 `Some`）。
    pub(crate) fn apply_seek_state_event(&mut self, event: SeqEvent, bpm: &mut u16) -> Option<i8> {
        match event {
            SeqEvent::SetTempoBpm(b) => *bpm = b.clamp(20, 600),
            SeqEvent::SetVolume(v) => self.volume = v.min(15),
            SeqEvent::SetPulseDuty(d) => self.duty = d.min(3),
            SeqEvent::SetChiptuneEnvelope {
                constant_volume,
                period_or_vol,
            } => {
                self.env_constant = constant_volume;
                self.env_period = period_or_vol.min(15);
                if constant_volume {
                    self.volume = period_or_vol.min(15);
                }
            }
            SeqEvent::SetVibrato {
                delay_ticks,
                period_ticks,
                depth_cents,
            } => self
                .mods
                .apply_vibrato(delay_ticks, period_ticks, depth_cents),
            SeqEvent::SetArpeggio {
                semitone_1,
                semitone_2,
                step_ticks,
            } => self.mods.apply_arpeggio(semitone_1, semitone_2, step_ticks),
            SeqEvent::SetDetuneCents(c) => self.mods.apply_detune(c),
            SeqEvent::SetPitchSlideCentsPerTick(s) => self.mods.apply_slide(s),
            SeqEvent::SetNoiseShortMode(sm) => self.noise_short = sm,
            SeqEvent::SetStereoPan(pan) => return Some(pan),
            _ => {}
        }
        None
    }
}
