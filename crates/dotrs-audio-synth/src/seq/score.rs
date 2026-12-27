use alloc::vec::Vec;

use crate::seq::quota::{MmlErrorKind, MmlParseError, SequencerQuota};

/// 4 分音符あたりの既定分解能（tick）です。
pub const DEFAULT_PPQN: u32 = 96;
/// 最小許容分解能（tick）です。
pub const MIN_PPQN: u32 = 24;
/// 最大許容分解能（tick）です。
pub const MAX_PPQN: u32 = 960;
/// 既定テンポ（BPM）です。
pub const DEFAULT_BPM: u16 = 120;
/// 最小許容テンポ（BPM）です。
pub const MIN_BPM: u16 = 20;
/// 最大許容テンポ（BPM）です。
pub const MAX_BPM: u16 = 600;
/// 汎用 `SynthSequencer` の最大同時スロット数です。
pub const MAX_SYNTH_SEQ_SLOTS: usize = 8;

/// トラックが駆動する音源ターゲットです。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TrackTarget {
    ChiptunePulse1,
    ChiptunePulse2,
    ChiptuneTriangle,
    ChiptuneNoise,
    ChiptuneDpcm,
    SynthSlot(u8),
}

impl TrackTarget {
    /// `ChiptuneSynth` 系のターゲットかどうかを返します。
    pub const fn is_chiptune(self) -> bool {
        !matches!(self, Self::SynthSlot(_))
    }

    /// 汎用 `SynthSequencer` スロットターゲットかどうかを返します。
    pub const fn is_synth_slot(self) -> bool {
        matches!(self, Self::SynthSlot(_))
    }

    /// 汎用シンセスロット番号（`0..8`）を返します。
    pub const fn synth_slot_index(self) -> Option<usize> {
        match self {
            Self::SynthSlot(slot) if (slot as usize) < MAX_SYNTH_SEQ_SLOTS => Some(slot as usize),
            _ => None,
        }
    }
}

/// シーケンスノートイベントの音高・トリガ表現です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NotePitch {
    Midi(u8),
    FreqHz(f32),
    NoisePeriod {
        period_index: u8,
        short_mode: bool,
    },
    DpcmTrigger {
        preset_id: u8,
        rate_index: u8,
        delta_start: u8,
    },
}

/// 単一シーケンスイベントです。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SeqEvent {
    NoteOn {
        pitch: NotePitch,
        gate_ticks: u64,
        velocity: u8,
        legato: bool,
    },
    NoteOff,
    SetTempoBpm(u16),
    SetVolume(u8),
    SetPulseDuty(u8),
    SetSynthWaveform(u8),
    SetChiptuneEnvelope {
        constant_volume: bool,
        period_or_vol: u8,
    },
    SetSynthAdsr {
        attack_ms: u16,
        decay_ms: u16,
        sustain_pct: u8,
        release_ms: u16,
    },
    SetSynthFilter {
        mode: u8,
        cutoff_hz: u16,
        q_x100: u16,
    },
    SetStereoPan(i8),
    SetVibrato {
        delay_ticks: u16,
        period_ticks: u16,
        depth_cents: u16,
    },
    SetArpeggio {
        semitone_1: i8,
        semitone_2: i8,
        step_ticks: u16,
    },
    SetDetuneCents(i16),
    SetPitchSlideCentsPerTick(i16),
    SetNoiseShortMode(bool),
}

/// tick 位置付きシーケンスイベントです。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedEvent {
    pub tick: u64,
    pub event: SeqEvent,
}

impl TimedEvent {
    /// tick 位置とイベントから構築します。
    pub const fn new(tick: u64, event: SeqEvent) -> Self {
        Self { tick, event }
    }
}

/// コンパイル済み単一トラックです。
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledTrack {
    target: TrackTarget,
    events: Vec<TimedEvent>,
    total_ticks: u64,
    loop_start_tick: Option<u64>,
}

impl CompiledTrack {
    /// 要素からコンパイル済みトラックを構築します。
    pub fn from_parts(
        target: TrackTarget,
        events: Vec<TimedEvent>,
        total_ticks: u64,
        loop_start_tick: Option<u64>,
    ) -> Self {
        Self {
            target,
            events,
            total_ticks,
            loop_start_tick,
        }
    }

    /// トラック割り当て先を返します。
    pub const fn target(&self) -> TrackTarget {
        self.target
    }

    /// タイムスタンプ付きイベント一覧を返します。
    pub fn events(&self) -> &[TimedEvent] {
        &self.events
    }

    /// トラック総 tick 数を返します。
    pub const fn total_ticks(&self) -> u64 {
        self.total_ticks
    }

    /// マスターループ開始 tick（未指定時は `None`）を返します。
    pub const fn loop_start_tick(&self) -> Option<u64> {
        self.loop_start_tick
    }

    /// 終端 tick を整列延長します。
    pub(crate) fn extend_total_ticks(&mut self, target_total_ticks: u64) {
        if target_total_ticks > self.total_ticks {
            self.total_ticks = target_total_ticks;
        }
    }

    /// 未指定のループ開始 tick に共通値を補完します。
    pub(crate) fn set_loop_start_if_none(&mut self, tick: u64) {
        if self.loop_start_tick.is_none() {
            self.loop_start_tick = Some(tick);
        }
    }
}

/// マルチトラック共通中間表現（MML コンパイル結果および `SongBuilder` 出力）です。
#[derive(Clone, Debug, PartialEq)]
pub struct SongScore {
    ppqn: u32,
    initial_bpm: u16,
    tracks: Vec<CompiledTrack>,
    total_ticks: u64,
    loop_start_tick: u64,
    has_loop_point: bool,
}

impl SongScore {
    /// 4 分音符あたりの分解能（PPQN）を返します。
    pub const fn ppqn(&self) -> u32 {
        self.ppqn
    }

    /// 初期テンポ（BPM）を返します。
    pub const fn initial_bpm(&self) -> u16 {
        self.initial_bpm
    }

    /// トラック一覧を返します。
    pub fn tracks(&self) -> &[CompiledTrack] {
        &self.tracks
    }

    /// トラック数を返します。
    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }

    /// 全トラック終端整列済みの総 tick 数を返します。
    pub const fn total_ticks(&self) -> u64 {
        self.total_ticks
    }

    /// マスターループ開始 tick を返します。
    pub const fn loop_start_tick(&self) -> u64 {
        self.loop_start_tick
    }

    /// 明示的なマスターループ開始点を持つかどうかを返します。
    pub const fn has_loop_point(&self) -> bool {
        self.has_loop_point
    }

    /// `ChiptuneSynth` 系トラックを含むかどうかを返します。
    pub fn has_chiptune_tracks(&self) -> bool {
        self.tracks.iter().any(|t| t.target().is_chiptune())
    }

    /// 汎用 `SynthSlot` トラックを含むかどうかを返します。
    pub fn has_synth_tracks(&self) -> bool {
        self.tracks.iter().any(|t| t.target().is_synth_slot())
    }
}

/// 全トラックのクォータ検証・終端 tick 整列・マスターループ整列を行います。
pub(crate) fn finalize_song_score(
    ppqn: u32,
    initial_bpm: u16,
    mut tracks: Vec<CompiledTrack>,
    quota: &SequencerQuota,
) -> Result<SongScore, MmlParseError> {
    if ppqn < MIN_PPQN || ppqn > MAX_PPQN {
        return Err(MmlParseError::new(
            MmlErrorKind::InvalidParameter,
            0,
            1,
            1,
            0,
        ));
    }
    if initial_bpm < MIN_BPM || initial_bpm > MAX_BPM {
        return Err(MmlParseError::new(MmlErrorKind::InvalidTempo, 0, 1, 1, 0));
    }
    if tracks.is_empty() {
        return Err(MmlParseError::new(MmlErrorKind::EmptySource, 0, 1, 1, 0));
    }
    if tracks.len() > quota.max_sequencer_tracks() {
        return Err(MmlParseError::new(
            MmlErrorKind::TooManyTracks,
            tracks.len(),
            1,
            1,
            0,
        ));
    }

    let mut song_total_ticks = 0u64;
    let mut any_event = false;
    let mut first_loop_tick: Option<u64> = None;
    for (idx, track) in tracks.iter().enumerate() {
        if track.events().len() > quota.max_events_per_track() {
            return Err(MmlParseError::new(
                MmlErrorKind::TooManyEvents,
                idx,
                1,
                1,
                0,
            ));
        }
        if !track.events().is_empty() {
            any_event = true;
        }
        if track.total_ticks() > song_total_ticks {
            song_total_ticks = track.total_ticks();
        }
        if first_loop_tick.is_none()
            && let Some(lt) = track.loop_start_tick()
        {
            first_loop_tick = Some(lt);
        }
    }

    if !any_event && song_total_ticks == 0 {
        return Err(MmlParseError::new(MmlErrorKind::EmptySource, 0, 1, 1, 0));
    }

    let (has_loop_point, common_loop_tick) = match first_loop_tick {
        Some(lt) if lt < song_total_ticks => (true, lt),
        Some(_) => (true, 0),
        None => (false, 0),
    };

    for track in tracks.iter_mut() {
        track.extend_total_ticks(song_total_ticks);
        if has_loop_point {
            if let Some(lt) = track.loop_start_tick()
                && lt >= song_total_ticks
            {
                track.loop_start_tick = Some(0);
            }
            track.set_loop_start_if_none(common_loop_tick);
        } else {
            track.loop_start_tick = None;
        }
    }

    Ok(SongScore {
        ppqn,
        initial_bpm,
        tracks,
        total_ticks: song_total_ticks,
        loop_start_tick: common_loop_tick,
        has_loop_point,
    })
}

/// 2 つの `NotePitch` が同音タイ延長可能かどうかを判定します。
pub(crate) fn same_note_pitch(a: NotePitch, b: NotePitch) -> bool {
    match (a, b) {
        (NotePitch::Midi(x), NotePitch::Midi(y)) => x == y,
        (NotePitch::FreqHz(x), NotePitch::FreqHz(y)) => x.to_bits() == y.to_bits(),
        (
            NotePitch::NoisePeriod {
                period_index: p1,
                short_mode: s1,
            },
            NotePitch::NoisePeriod {
                period_index: p2,
                short_mode: s2,
            },
        ) => p1 == p2 && s1 == s2,
        (
            NotePitch::DpcmTrigger {
                preset_id: a1,
                rate_index: r1,
                delta_start: d1,
            },
            NotePitch::DpcmTrigger {
                preset_id: a2,
                rate_index: r2,
                delta_start: d2,
            },
        ) => a1 == a2 && r1 == r2 && d1 == d2,
        _ => false,
    }
}

/// Rust コードから直接ステップシーケンスを構築するビルダです。
#[derive(Clone, Debug)]
pub struct TrackBuilder {
    target: TrackTarget,
    events: Vec<TimedEvent>,
    cursor_tick: u64,
    loop_start_tick: Option<u64>,
    pending_tie: Option<(usize, NotePitch, u64)>,
    current_velocity: u8,
}

impl TrackBuilder {
    /// 指定ターゲット向けのトラックビルダを生成します。
    pub fn new(target: TrackTarget) -> Self {
        Self {
            target,
            events: Vec::new(),
            cursor_tick: 0,
            loop_start_tick: None,
            pending_tie: None,
            current_velocity: 12,
        }
    }

    fn push_event(&mut self, event: SeqEvent) {
        self.events.push(TimedEvent::new(self.cursor_tick, event));
    }

    /// 曲中テンポ変更（`20..=600` BPM クランプ）を記録します。
    pub fn tempo_bpm(mut self, bpm: u16) -> Self {
        let clamped = bpm.clamp(MIN_BPM, MAX_BPM);
        self.push_event(SeqEvent::SetTempoBpm(clamped));
        self
    }

    /// パルス波デューティ比（`0..=3` クランプ）を記録します。
    pub fn duty(mut self, duty: u8) -> Self {
        self.push_event(SeqEvent::SetPulseDuty(duty.min(3)));
        self
    }

    /// 音量（`0..=15` クランプ）を記録します。
    pub fn volume(mut self, volume: u8) -> Self {
        let v = volume.min(15);
        self.current_velocity = v;
        self.push_event(SeqEvent::SetVolume(v));
        self
    }

    /// 汎用シンセ波形（`0..=5` クランプ）を記録します。
    pub fn synth_waveform(mut self, waveform: u8) -> Self {
        self.push_event(SeqEvent::SetSynthWaveform(waveform.min(5)));
        self
    }

    /// ファミコン風ハードウェアエンベロープ設定を記録します。
    pub fn chiptune_envelope(mut self, constant_volume: bool, period_or_vol: u8) -> Self {
        self.push_event(SeqEvent::SetChiptuneEnvelope {
            constant_volume,
            period_or_vol: period_or_vol.min(15),
        });
        self
    }

    /// 汎用シンセ ADSR 設定を記録します。
    pub fn synth_adsr(
        mut self,
        attack_ms: u16,
        decay_ms: u16,
        sustain_pct: u8,
        release_ms: u16,
    ) -> Self {
        self.push_event(SeqEvent::SetSynthAdsr {
            attack_ms,
            decay_ms,
            sustain_pct: sustain_pct.min(100),
            release_ms,
        });
        self
    }

    /// 汎用シンセ Biquad フィルタ設定を記録します。
    pub fn synth_filter(mut self, mode: u8, cutoff_hz: u16, q_x100: u16) -> Self {
        self.push_event(SeqEvent::SetSynthFilter {
            mode: mode.min(3),
            cutoff_hz,
            q_x100,
        });
        self
    }

    /// ステレオパン（`-100..=100` クランプ）を記録します。
    pub fn pan(mut self, pan: i8) -> Self {
        self.push_event(SeqEvent::SetStereoPan(pan.clamp(-100, 100)));
        self
    }

    /// 高速アルペジオ設定を記録します。
    pub fn arpeggio(mut self, semitone_1: i8, semitone_2: i8, step_ticks: u16) -> Self {
        self.push_event(SeqEvent::SetArpeggio {
            semitone_1: semitone_1.clamp(-48, 48),
            semitone_2: semitone_2.clamp(-48, 48),
            step_ticks,
        });
        self
    }

    /// ビブラート LFO 設定を記録します。
    pub fn vibrato(mut self, delay_ticks: u16, period_ticks: u16, depth_cents: u16) -> Self {
        self.push_event(SeqEvent::SetVibrato {
            delay_ticks,
            period_ticks,
            depth_cents,
        });
        self
    }

    /// デチューン（`-200..=200` セント）を記録します。
    pub fn detune_cents(mut self, cents: i16) -> Self {
        self.push_event(SeqEvent::SetDetuneCents(cents.clamp(-200, 200)));
        self
    }

    /// 1 tick あたりのピッチスライド量（`-200..=200` セント）を記録します。
    pub fn pitch_slide(mut self, cents_per_tick: i16) -> Self {
        self.push_event(SeqEvent::SetPitchSlideCentsPerTick(
            cents_per_tick.clamp(-200, 200),
        ));
        self
    }

    /// ノイズ短周期モード切替を記録します。
    pub fn noise_short_mode(mut self, short_mode: bool) -> Self {
        self.push_event(SeqEvent::SetNoiseShortMode(short_mode));
        self
    }

    /// 現在位置をマスターループ開始点として記録します。
    pub fn mark_loop_point(mut self) -> Self {
        self.loop_start_tick = Some(self.cursor_tick);
        self
    }

    /// 明示的な `NoteOff` イベントを記録します。
    pub fn note_off(mut self) -> Self {
        self.pending_tie = None;
        self.push_event(SeqEvent::NoteOff);
        self
    }

    /// 既定ベロシティで単一ノートを追加し、`step_ticks` 分カーソルを進めます。
    pub fn step_note(self, pitch: NotePitch, step_ticks: u64, gate_ticks: u64) -> Self {
        let vel = self.current_velocity;
        self.step_note_vel(pitch, step_ticks, gate_ticks, vel)
    }

    /// ベロシティ指定付きで単一ノートを追加し、`step_ticks` 分カーソルを進めます。
    pub fn step_note_vel(
        mut self,
        pitch: NotePitch,
        step_ticks: u64,
        gate_ticks: u64,
        velocity: u8,
    ) -> Self {
        let vel = velocity.min(15);
        self.current_velocity = vel;
        let effective_gate = gate_ticks.min(step_ticks).max(1);
        if let Some((prev_idx, prev_pitch, prev_end)) = self.pending_tie.take() {
            if prev_end == self.cursor_tick && same_note_pitch(prev_pitch, pitch) {
                if let Some(prev_ev) = self.events.get_mut(prev_idx)
                    && let SeqEvent::NoteOn {
                        gate_ticks: ref mut g,
                        ..
                    } = prev_ev.event
                {
                    *g = g.saturating_add(effective_gate);
                }
                self.cursor_tick = self.cursor_tick.saturating_add(step_ticks);
                return self;
            }
            self.push_event(SeqEvent::NoteOn {
                pitch,
                gate_ticks: effective_gate,
                velocity: vel,
                legato: prev_end == self.cursor_tick,
            });
            self.cursor_tick = self.cursor_tick.saturating_add(step_ticks);
            return self;
        }
        self.push_event(SeqEvent::NoteOn {
            pitch,
            gate_ticks: effective_gate,
            velocity: vel,
            legato: false,
        });
        self.cursor_tick = self.cursor_tick.saturating_add(step_ticks);
        self
    }

    /// タイ／スラー付きノート（100% ゲートで次ノートへ連結）を追加します。
    pub fn step_tied_note(mut self, pitch: NotePitch, step_ticks: u64) -> Self {
        let vel = self.current_velocity;
        let next_tick = self.cursor_tick.saturating_add(step_ticks);
        if let Some((prev_idx, prev_pitch, prev_end)) = self.pending_tie.take() {
            if prev_end == self.cursor_tick && same_note_pitch(prev_pitch, pitch) {
                if let Some(prev_ev) = self.events.get_mut(prev_idx)
                    && let SeqEvent::NoteOn {
                        gate_ticks: ref mut g,
                        ..
                    } = prev_ev.event
                {
                    *g = g.saturating_add(step_ticks);
                }
                self.cursor_tick = next_tick;
                self.pending_tie = Some((prev_idx, prev_pitch, next_tick));
                return self;
            }
            let idx = self.events.len();
            self.push_event(SeqEvent::NoteOn {
                pitch,
                gate_ticks: step_ticks,
                velocity: vel,
                legato: prev_end == self.cursor_tick,
            });
            self.cursor_tick = next_tick;
            self.pending_tie = Some((idx, pitch, next_tick));
            return self;
        }
        let idx = self.events.len();
        self.push_event(SeqEvent::NoteOn {
            pitch,
            gate_ticks: step_ticks,
            velocity: vel,
            legato: false,
        });
        self.cursor_tick = next_tick;
        self.pending_tie = Some((idx, pitch, next_tick));
        self
    }

    /// 休符を追加し、`step_ticks` 分カーソルを進めます。
    pub fn step_rest(mut self, step_ticks: u64) -> Self {
        self.pending_tie = None;
        self.cursor_tick = self.cursor_tick.saturating_add(step_ticks);
        self
    }

    /// `CompiledTrack` へ確定します。
    pub fn build(self) -> CompiledTrack {
        CompiledTrack::from_parts(
            self.target,
            self.events,
            self.cursor_tick,
            self.loop_start_tick,
        )
    }
}

/// 複数の `TrackBuilder` から整列済み `SongScore` を生成するビルダです。
#[derive(Clone, Debug)]
pub struct SongBuilder {
    ppqn: u32,
    initial_bpm: u16,
    tracks: Vec<CompiledTrack>,
}

impl Default for SongBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl SongBuilder {
    /// 既定値（`ppqn = 96`, `initial_bpm = 120`）で構築します。
    pub fn new() -> Self {
        Self {
            ppqn: DEFAULT_PPQN,
            initial_bpm: DEFAULT_BPM,
            tracks: Vec::new(),
        }
    }

    /// 分解能（PPQN、`24..=960`）を設定します。
    pub fn with_ppqn(mut self, ppqn: u32) -> Self {
        self.ppqn = ppqn;
        self
    }

    /// 初期テンポ（BPM、`20..=600`）を設定します。
    pub fn with_initial_bpm(mut self, bpm: u16) -> Self {
        self.initial_bpm = bpm;
        self
    }

    /// トラックを追加します。
    pub fn add_track(mut self, track: TrackBuilder) -> Self {
        self.tracks.push(track.build());
        self
    }

    /// コンパイル済みトラックをそのまま追加します。
    pub fn add_compiled_track(mut self, track: CompiledTrack) -> Self {
        self.tracks.push(track);
        self
    }

    /// クォータ検証・終端整列・ループ整列済みの `SongScore` を生成します。
    pub fn compile(self, quota: &SequencerQuota) -> Result<SongScore, MmlParseError> {
        finalize_song_score(self.ppqn, self.initial_bpm, self.tracks, quota)
    }
}
