use dotrs::System::MathF;
use dotrs_audio_core::AudioError;
use dotrs_audio_synth::{
    ChiptuneChannelMask, ChiptuneSequencer, SequencerLoopMode, SequencerState, SongScore,
    SynthSequencer,
};

use crate::mixer::engine::AudioMixer;
use crate::sequencer::parse_mml_song_with_quota;
use crate::synth_bridge::map_synth_error;

enum BgmSeqKind {
    None,
    Chiptune(ChiptuneSequencer),
    Synth(SynthSequencer),
}

/// `AudioMixer` の `MixerBus::Bgm` 上で駆動される BGM シーケンサ統合スロットです。
pub(super) struct BgmSequencerSlot {
    kind: BgmSeqKind,
    tempo_scale: f32,
}

impl BgmSequencerSlot {
    pub(super) const fn new() -> Self {
        Self {
            kind: BgmSeqKind::None,
            tempo_scale: 1.0f32,
        }
    }

    pub(super) fn set_chiptune(&mut self, mut sequencer: ChiptuneSequencer) {
        sequencer.set_tempo_scale(self.tempo_scale);
        self.kind = BgmSeqKind::Chiptune(sequencer);
    }

    pub(super) fn set_synth(&mut self, mut sequencer: SynthSequencer) {
        sequencer.set_tempo_scale(self.tempo_scale);
        self.kind = BgmSeqKind::Synth(sequencer);
    }

    pub(super) fn clear(&mut self) {
        self.kind = BgmSeqKind::None;
    }

    pub(super) fn set_tempo_scale(&mut self, scale: f32) {
        let safe = if scale.is_finite() && scale > 0.0f32 {
            MathF::clamp(scale, 0.25f32, 4.0f32)
        } else {
            1.0f32
        };
        self.tempo_scale = safe;
        match &mut self.kind {
            BgmSeqKind::None => {}
            BgmSeqKind::Chiptune(s) => s.set_tempo_scale(safe),
            BgmSeqKind::Synth(s) => s.set_tempo_scale(safe),
        }
    }

    pub(super) const fn tempo_scale(&self) -> f32 {
        self.tempo_scale
    }

    pub(super) fn pause(&mut self) {
        match &mut self.kind {
            BgmSeqKind::None => {}
            BgmSeqKind::Chiptune(s) => s.pause(),
            BgmSeqKind::Synth(s) => s.pause(),
        }
    }

    pub(super) fn resume(&mut self) {
        match &mut self.kind {
            BgmSeqKind::None => {}
            BgmSeqKind::Chiptune(s) => s.resume(),
            BgmSeqKind::Synth(s) => s.resume(),
        }
    }

    pub(super) fn restart(&mut self) {
        match &mut self.kind {
            BgmSeqKind::None => {}
            BgmSeqKind::Chiptune(s) => s.restart(),
            BgmSeqKind::Synth(s) => s.restart(),
        }
    }

    pub(super) fn stop(&mut self) {
        match &mut self.kind {
            BgmSeqKind::None => {}
            BgmSeqKind::Chiptune(s) => s.stop(),
            BgmSeqKind::Synth(s) => s.stop(),
        }
    }

    pub(super) fn set_track_muted(&mut self, track_index: usize, muted: bool) {
        match &mut self.kind {
            BgmSeqKind::None => {}
            BgmSeqKind::Chiptune(s) => s.set_track_muted(track_index, muted),
            BgmSeqKind::Synth(s) => s.set_track_muted(track_index, muted),
        }
    }

    pub(super) fn state(&self) -> Option<SequencerState> {
        match &self.kind {
            BgmSeqKind::None => None,
            BgmSeqKind::Chiptune(s) => Some(s.state()),
            BgmSeqKind::Synth(s) => Some(s.state()),
        }
    }

    pub(super) fn current_tick(&self) -> u64 {
        match &self.kind {
            BgmSeqKind::None => 0,
            BgmSeqKind::Chiptune(s) => s.current_tick(),
            BgmSeqKind::Synth(s) => s.current_tick(),
        }
    }

    pub(super) fn completed_loops(&self) -> u32 {
        match &self.kind {
            BgmSeqKind::None => 0,
            BgmSeqKind::Chiptune(s) => s.completed_loops(),
            BgmSeqKind::Synth(s) => s.completed_loops(),
        }
    }

    pub(super) fn render_one_stereo_frame(&mut self, duck_mask: ChiptuneChannelMask) -> (f32, f32) {
        let mut frame = [0.0f32; 2];
        match &mut self.kind {
            BgmSeqKind::None => return (f32::from_bits(0), f32::from_bits(0)),
            BgmSeqKind::Chiptune(s) => {
                if s.ducking_mask() != duck_mask {
                    s.set_ducking_mask(duck_mask);
                }
                let _ = s.render_stereo(&mut frame);
            }
            BgmSeqKind::Synth(s) => {
                let _ = s.render_stereo(&mut frame);
            }
        }
        (
            frame.first().copied().unwrap_or(0.0f32),
            frame.get(1).copied().unwrap_or(0.0f32),
        )
    }

    pub(super) const fn is_active(&self) -> bool {
        !matches!(self.kind, BgmSeqKind::None)
    }
}

impl AudioMixer {
    /// MML をコンパイルして `MixerBus::Bgm` 上で BGM 再生を開始します。
    pub fn play_bgm_mml(
        &mut self,
        mml: &str,
        loop_mode: SequencerLoopMode,
    ) -> Result<(), AudioError> {
        let score = parse_mml_song_with_quota(mml, &self.quota)?;
        self.play_bgm_score(score, loop_mode)
    }

    /// 汎用 `SynthSequencer` として MML をコンパイルし、`MixerBus::Bgm` 上で再生を開始します。
    pub fn play_bgm_synth_mml(
        &mut self,
        mml: &str,
        loop_mode: SequencerLoopMode,
    ) -> Result<(), AudioError> {
        let score = parse_mml_song_with_quota(mml, &self.quota)?;
        let seq =
            SynthSequencer::create(score, self.sample_rate, loop_mode).map_err(map_synth_error)?;
        self.bgm_seq.set_synth(seq);
        Ok(())
    }

    /// コンパイル済み `SongScore` を `MixerBus::Bgm` 上で再生開始します（`S1..S8` のみなら `SynthSequencer` を自動選択）。
    pub fn play_bgm_score(
        &mut self,
        score: SongScore,
        loop_mode: SequencerLoopMode,
    ) -> Result<(), AudioError> {
        if !score.has_chiptune_tracks() && score.has_synth_tracks() {
            let seq = SynthSequencer::create(score, self.sample_rate, loop_mode)
                .map_err(map_synth_error)?;
            self.bgm_seq.set_synth(seq);
        } else {
            let seq = ChiptuneSequencer::create(score, self.sample_rate, loop_mode)
                .map_err(map_synth_error)?;
            self.bgm_seq.set_chiptune(seq);
        }
        Ok(())
    }

    /// 既存の `ChiptuneSequencer` を BGM スロットへ直接セットします。
    pub fn set_bgm_chiptune_sequencer(&mut self, sequencer: ChiptuneSequencer) {
        self.bgm_seq.set_chiptune(sequencer);
    }

    /// 既存の `SynthSequencer` を BGM スロットへ直接セットします。
    pub fn set_bgm_synth_sequencer(&mut self, sequencer: SynthSequencer) {
        self.bgm_seq.set_synth(sequencer);
    }

    /// BGM シーケンサスロットを解除します。
    pub fn clear_bgm_sequencer(&mut self) {
        self.bgm_seq.clear();
    }

    /// BGM シーケンサのリアルタイムテンポ倍率（`[0.25, 4.0]`、音高不変）を設定します。
    pub fn set_bgm_tempo_scale(&mut self, scale: f32) {
        self.bgm_seq.set_tempo_scale(scale);
    }

    /// 現在の BGM テンポ倍率を返します。
    pub const fn bgm_tempo_scale(&self) -> f32 {
        self.bgm_seq.tempo_scale()
    }

    /// BGM シーケンサを一時停止します。
    pub fn pause_bgm_sequencer(&mut self) {
        self.bgm_seq.pause();
    }

    /// BGM シーケンサを再開します。
    pub fn resume_bgm_sequencer(&mut self) {
        self.bgm_seq.resume();
    }

    /// BGM シーケンサを先頭から再生し直します。
    pub fn restart_bgm_sequencer(&mut self) {
        self.bgm_seq.restart();
    }

    /// BGM シーケンサを停止します。
    pub fn stop_bgm_sequencer(&mut self) {
        self.bgm_seq.stop();
    }

    /// BGM シーケンサ内の指定トラックのミュート状態を切り替えます。
    pub fn set_bgm_track_muted(&mut self, track_index: usize, muted: bool) {
        self.bgm_seq.set_track_muted(track_index, muted);
    }

    /// 現在の BGM シーケンサ再生状態を返します。
    pub fn bgm_sequencer_state(&self) -> Option<SequencerState> {
        self.bgm_seq.state()
    }

    /// 現在の BGM シーケンサ tick 位置を返します。
    pub fn bgm_sequencer_tick(&self) -> u64 {
        self.bgm_seq.current_tick()
    }

    /// BGM シーケンサの累計ループ完了回数を返します。
    pub fn bgm_sequencer_completed_loops(&self) -> u32 {
        self.bgm_seq.completed_loops()
    }
}
