use alloc::vec::Vec;

use crate::seq::mml_lexer::{ByteCursor, CursorPos, RepeatSpan, prematch_repeat_spans};
use crate::seq::quota::{MmlErrorKind, MmlParseError, SequencerQuota};
use crate::seq::score::{
    CompiledTrack, DEFAULT_BPM, DEFAULT_PPQN, MAX_BPM, MIN_BPM, NotePitch, SeqEvent, SongScore,
    TimedEvent, TrackTarget, finalize_song_score, same_note_pitch,
};

pub(crate) struct TrackCompileState {
    pub(crate) target: TrackTarget,
    pub(crate) events: Vec<TimedEvent>,
    pub(crate) cursor_tick: u64,
    pub(crate) octave: i32,
    pub(crate) transpose: i32,
    pub(crate) default_len_ticks: u64,
    pub(crate) gate_num: u32,
    pub(crate) gate_den: u32,
    pub(crate) volume: u8,
    pub(crate) noise_short_mode: bool,
    pub(crate) dpcm_preset_id: u8,
    pub(crate) dpcm_delta_start: u8,
    pub(crate) loop_start_tick: Option<u64>,
    pending_tie: Option<(usize, NotePitch, u64)>,
}

impl TrackCompileState {
    fn new(target: TrackTarget, ppqn: u32) -> Self {
        Self {
            target,
            events: Vec::new(),
            cursor_tick: 0,
            octave: 4,
            transpose: 0,
            default_len_ticks: u64::from(ppqn),
            gate_num: 8,
            gate_den: 8,
            volume: 12,
            noise_short_mode: false,
            dpcm_preset_id: 0,
            dpcm_delta_start: 64,
            loop_start_tick: None,
            pending_tie: None,
        }
    }

    pub(crate) fn push_event(
        &mut self,
        event: SeqEvent,
        quota: &SequencerQuota,
        track_index: usize,
        snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        if self.events.len() >= quota.max_events_per_track() {
            return Err(ByteCursor::err_at(
                MmlErrorKind::TooManyEvents,
                track_index,
                snap,
            ));
        }
        self.events.push(TimedEvent::new(self.cursor_tick, event));
        Ok(())
    }

    fn calc_gate_ticks(&self, step_ticks: u64, tied: bool) -> u64 {
        if tied {
            return step_ticks.max(1);
        }
        let den = u64::from(self.gate_den.max(1));
        let num = u64::from(self.gate_num.min(self.gate_den));
        (step_ticks.saturating_mul(num) / den)
            .max(1)
            .min(step_ticks.max(1))
    }

    fn emit_note(
        &mut self,
        pitch: NotePitch,
        step_ticks: u64,
        tied: bool,
        quota: &SequencerQuota,
        track_index: usize,
        snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let gate_ticks = self.calc_gate_ticks(step_ticks, tied);
        let next_tick = self.cursor_tick.checked_add(step_ticks).ok_or_else(|| {
            ByteCursor::err_at(MmlErrorKind::ArithmeticOverflow, track_index, snap)
        })?;
        let mut legato = false;
        if let Some((prev_idx, prev_pitch, prev_end)) = self.pending_tie.take()
            && prev_end == self.cursor_tick
        {
            if same_note_pitch(prev_pitch, pitch) {
                if let Some(prev_ev) = self.events.get_mut(prev_idx)
                    && let SeqEvent::NoteOn { gate_ticks: g, .. } = &mut prev_ev.event
                {
                    *g = g.saturating_add(gate_ticks);
                }
                self.cursor_tick = next_tick;
                if tied {
                    self.pending_tie = Some((prev_idx, prev_pitch, next_tick));
                }
                return Ok(());
            }
            legato = true;
        }
        let idx = self.events.len();
        let ev = SeqEvent::NoteOn {
            pitch,
            gate_ticks,
            velocity: self.volume,
            legato,
        };
        self.push_event(ev, quota, track_index, snap)?;
        self.cursor_tick = next_tick;
        if tied {
            self.pending_tie = Some((idx, pitch, next_tick));
        }
        Ok(())
    }

    fn emit_rest(
        &mut self,
        step_ticks: u64,
        track_index: usize,
        snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        self.pending_tie = None;
        self.cursor_tick = self.cursor_tick.checked_add(step_ticks).ok_or_else(|| {
            ByteCursor::err_at(MmlErrorKind::ArithmeticOverflow, track_index, snap)
        })?;
        Ok(())
    }

    fn into_compiled(self) -> CompiledTrack {
        CompiledTrack::from_parts(
            self.target,
            self.events,
            self.cursor_tick,
            self.loop_start_tick,
        )
    }
}

pub(crate) struct ActiveRepeat {
    pub(crate) span: RepeatSpan,
    pub(crate) remaining_iterations: u32,
}

enum TupletItem {
    Note { pitch: NotePitch, tied: bool },
    Rest,
}

pub(crate) struct CompileContext<'a> {
    pub(crate) ppqn: u32,
    pub(crate) initial_bpm: u16,
    pub(crate) has_events_emitted: bool,
    pub(crate) single_track_mode: bool,
    pub(crate) tracks: Vec<TrackCompileState>,
    pub(crate) current_track: usize,
    pub(crate) quota: &'a SequencerQuota,
    pub(crate) spans: &'a [RepeatSpan],
    pub(crate) repeat_stack: Vec<ActiveRepeat>,
}

impl<'a> CompileContext<'a> {
    pub(crate) fn select_or_create_track(
        &mut self,
        target: TrackTarget,
        snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        if let Some(existing) = self.tracks.iter().position(|t| t.target == target) {
            self.current_track = existing;
            return Ok(());
        }
        if self.tracks.len() >= self.quota.max_sequencer_tracks() {
            return Err(ByteCursor::err_at(
                MmlErrorKind::TooManyTracks,
                self.tracks.len(),
                snap,
            ));
        }
        let idx = self.tracks.len();
        self.tracks.push(TrackCompileState::new(target, self.ppqn));
        self.current_track = idx;
        Ok(())
    }

    pub(crate) fn ensure_current_track(&mut self, default_target: TrackTarget) -> usize {
        if self.tracks.is_empty() {
            self.tracks
                .push(TrackCompileState::new(default_target, self.ppqn));
            self.current_track = 0;
        }
        self.current_track
    }

    fn find_repeat_by_open(&self, open_pos: usize) -> Option<RepeatSpan> {
        self.spans.iter().copied().find(|s| s.open_pos == open_pos)
    }

    fn note_semitone(letter: u8) -> Option<i32> {
        match letter.to_ascii_lowercase() {
            b'c' => Some(0),
            b'd' => Some(2),
            b'e' => Some(4),
            b'f' => Some(5),
            b'g' => Some(7),
            b'a' => Some(9),
            b'b' => Some(11),
            _ => None,
        }
    }

    fn make_letter_pitch(st: &TrackCompileState, semitone: i32, accidental: i32) -> NotePitch {
        let raw_midi = st
            .octave
            .saturating_add(1)
            .saturating_mul(12)
            .saturating_add(semitone)
            .saturating_add(accidental)
            .saturating_add(st.transpose);
        let midi = raw_midi.clamp(0, 127) as u8;
        match st.target {
            TrackTarget::ChiptuneNoise => NotePitch::NoisePeriod {
                period_index: midi % 16,
                short_mode: st.noise_short_mode,
            },
            TrackTarget::ChiptuneDpcm => NotePitch::DpcmTrigger {
                preset_id: st.dpcm_preset_id,
                rate_index: midi % 16,
                delta_start: st.dpcm_delta_start,
            },
            _ => NotePitch::Midi(midi),
        }
    }

    fn parse_accidental(cursor: &mut ByteCursor<'_>) -> i32 {
        let mut acc = 0i32;
        while let Some(b) = cursor.peek() {
            match b {
                b'+' | b'#' => {
                    acc = acc.saturating_add(1);
                    let _ = cursor.advance();
                }
                b'-' => {
                    acc = acc.saturating_sub(1);
                    let _ = cursor.advance();
                }
                b'=' => {
                    acc = 0;
                    let _ = cursor.advance();
                }
                _ => break,
            }
        }
        acc
    }

    fn parse_optional_tie(cursor: &mut ByteCursor<'_>) -> bool {
        let mut saved = *cursor;
        saved.skip_hws();
        if saved.peek() == Some(b'&') {
            let _ = saved.advance();
            *cursor = saved;
            true
        } else {
            false
        }
    }

    fn make_numeric_pitch(
        &self,
        track_index: usize,
        num: u32,
        snap: CursorPos,
    ) -> Result<NotePitch, MmlParseError> {
        let Some(st) = self.tracks.get(track_index) else {
            return Err(ByteCursor::err_at(
                MmlErrorKind::EmptySource,
                track_index,
                snap,
            ));
        };
        let (max_num, is_noise, is_dpcm) = match st.target {
            TrackTarget::ChiptuneNoise => (15, true, false),
            TrackTarget::ChiptuneDpcm => (15, false, true),
            _ => (127, false, false),
        };
        if num > max_num {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                track_index,
                snap,
            ));
        }
        if is_noise {
            Ok(NotePitch::NoisePeriod {
                period_index: num as u8,
                short_mode: st.noise_short_mode,
            })
        } else if is_dpcm {
            Ok(NotePitch::DpcmTrigger {
                preset_id: st.dpcm_preset_id,
                rate_index: num as u8,
                delta_start: st.dpcm_delta_start,
            })
        } else {
            Ok(NotePitch::Midi(num as u8))
        }
    }

    fn handle_tuplet(&mut self, cursor: &mut ByteCursor<'_>) -> Result<(), MmlParseError> {
        let open_snap = cursor.snapshot();
        let _ = cursor.advance();
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        let items = self.collect_tuplet_items(cursor, idx, open_snap)?;
        let default_ticks = self
            .tracks
            .get(idx)
            .map(|t| t.default_len_ticks)
            .unwrap_or(u64::from(self.ppqn));
        let total_ticks = cursor.read_duration_ticks(self.ppqn, default_ticks, idx)?;
        let count = items.len() as u64;
        let base_ticks = (total_ticks / count).max(1);
        let last_ticks = total_ticks
            .saturating_sub(base_ticks.saturating_mul(count.saturating_sub(1)))
            .max(1);
        let last_pos = items.len().saturating_sub(1);
        for (i, item) in items.into_iter().enumerate() {
            let step = if i == last_pos {
                last_ticks
            } else {
                base_ticks
            };
            if let Some(st) = self.tracks.get_mut(idx) {
                match item {
                    TupletItem::Note { pitch, tied } => {
                        st.emit_note(pitch, step, tied, self.quota, idx, open_snap)?;
                    }
                    TupletItem::Rest => st.emit_rest(step, idx, open_snap)?,
                }
            }
        }
        self.has_events_emitted = true;
        Ok(())
    }

    fn collect_tuplet_items(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        idx: usize,
        open_snap: CursorPos,
    ) -> Result<Vec<TupletItem>, MmlParseError> {
        let mut items: Vec<TupletItem> = Vec::new();
        loop {
            cursor.skip_trivia();
            let Some(b) = cursor.peek() else {
                return Err(ByteCursor::err_at(
                    MmlErrorKind::UnclosedTuplet,
                    idx,
                    open_snap,
                ));
            };
            if b == b'}' {
                let _ = cursor.advance();
                if items.is_empty() {
                    return Err(ByteCursor::err_at(
                        MmlErrorKind::EmptyTuplet,
                        idx,
                        open_snap,
                    ));
                }
                return Ok(items);
            }
            match b.to_ascii_lowercase() {
                b'o' => {
                    let _ = cursor.advance();
                    let oct = cursor.read_required_u32(idx)?;
                    if oct > 8 {
                        return Err(ByteCursor::err_at(
                            MmlErrorKind::InvalidOctave,
                            idx,
                            cursor.snapshot(),
                        ));
                    }
                    if let Some(st) = self.tracks.get_mut(idx) {
                        st.octave = oct as i32;
                    }
                }
                b'>' | b'<' => {
                    let _ = cursor.advance();
                    if let Some(st) = self.tracks.get_mut(idx) {
                        let next_oct = if b == b'>' {
                            st.octave.saturating_add(1)
                        } else {
                            st.octave.saturating_sub(1)
                        };
                        if next_oct < 0 || next_oct > 8 {
                            return Err(ByteCursor::err_at(
                                MmlErrorKind::InvalidOctave,
                                idx,
                                cursor.snapshot(),
                            ));
                        }
                        st.octave = next_oct;
                    }
                }
                b'r' => {
                    let _ = cursor.advance();
                    items.push(TupletItem::Rest);
                }
                b'n' => {
                    let _ = cursor.advance();
                    let num = cursor.read_required_u32(idx)?;
                    let tied = Self::parse_optional_tie(cursor);
                    items.push(TupletItem::Note {
                        pitch: self.make_numeric_pitch(idx, num, open_snap)?,
                        tied,
                    });
                }
                letter => {
                    let Some(semi) = Self::note_semitone(letter) else {
                        return Err(cursor.err_here(MmlErrorKind::UnexpectedByte, idx));
                    };
                    let _ = cursor.advance();
                    let acc = Self::parse_accidental(cursor);
                    let tied = Self::parse_optional_tie(cursor);
                    let Some(st) = self.tracks.get(idx) else {
                        return Err(ByteCursor::err_at(
                            MmlErrorKind::EmptySource,
                            idx,
                            open_snap,
                        ));
                    };
                    items.push(TupletItem::Note {
                        pitch: Self::make_letter_pitch(st, semi, acc),
                        tied,
                    });
                }
            }
        }
    }

    fn run(&mut self, src: &str, default_target: TrackTarget) -> Result<(), MmlParseError> {
        let mut cursor = ByteCursor::new(src);
        loop {
            cursor.skip_trivia();
            if cursor.is_eof() {
                break;
            }
            let snap = cursor.snapshot();
            if !self.single_track_mode
                && let Some(target) = cursor
                    .try_read_track_header(self.repeat_stack.is_empty(), self.current_track)?
            {
                if !self.repeat_stack.is_empty() {
                    return Err(ByteCursor::err_at(
                        MmlErrorKind::UnclosedRepeatBracket,
                        self.current_track,
                        snap,
                    ));
                }
                self.select_or_create_track(target, snap)?;
                continue;
            }
            let Some(b) = cursor.peek() else { break };
            match b {
                b'[' => {
                    let span = self.find_repeat_by_open(cursor.pos).ok_or_else(|| {
                        ByteCursor::err_at(
                            MmlErrorKind::UnclosedRepeatBracket,
                            self.current_track,
                            snap,
                        )
                    })?;
                    cursor.restore(span.after_open);
                    self.repeat_stack.push(ActiveRepeat {
                        span,
                        remaining_iterations: span.iterations,
                    });
                }
                b':' => {
                    if let Some(top) = self.repeat_stack.last()
                        && top.span.colon_pos == Some(cursor.pos)
                        && top.remaining_iterations == 1
                    {
                        let after = top.span.after_close;
                        let _ = self.repeat_stack.pop();
                        cursor.restore(after);
                        continue;
                    }
                    let _ = cursor.advance();
                }
                b']' => {
                    let Some(top) = self.repeat_stack.last_mut() else {
                        return Err(ByteCursor::err_at(
                            MmlErrorKind::UnmatchedRepeatEnd,
                            self.current_track,
                            snap,
                        ));
                    };
                    if top.remaining_iterations > 1 {
                        top.remaining_iterations = top.remaining_iterations.saturating_sub(1);
                        cursor.restore(top.span.after_open);
                    } else {
                        let after = top.span.after_close;
                        let _ = self.repeat_stack.pop();
                        cursor.restore(after);
                    }
                }
                b'@' => self.handle_at_command(&mut cursor)?,
                b'{' => self.handle_tuplet(&mut cursor)?,
                b'$' => {
                    let _ = cursor.advance();
                    let idx = self.ensure_current_track(default_target);
                    if let Some(st) = self.tracks.get_mut(idx) {
                        if st.loop_start_tick.is_some() {
                            return Err(ByteCursor::err_at(
                                MmlErrorKind::DuplicateMasterLoopPoint,
                                idx,
                                snap,
                            ));
                        }
                        st.loop_start_tick = Some(st.cursor_tick);
                    }
                }
                b'>' | b'<' => {
                    let _ = cursor.advance();
                    let idx = self.ensure_current_track(default_target);
                    if let Some(st) = self.tracks.get_mut(idx) {
                        let next_oct = if b == b'>' {
                            st.octave.saturating_add(1)
                        } else {
                            st.octave.saturating_sub(1)
                        };
                        if next_oct < 0 || next_oct > 8 {
                            return Err(ByteCursor::err_at(MmlErrorKind::InvalidOctave, idx, snap));
                        }
                        st.octave = next_oct;
                    }
                }
                b'(' | b')' => {
                    let _ = cursor.advance();
                    let idx = self.ensure_current_track(default_target);
                    if let Some(st) = self.tracks.get_mut(idx) {
                        st.volume = if b == b'(' {
                            st.volume.saturating_sub(1)
                        } else {
                            st.volume.saturating_add(1).min(15)
                        };
                        let v = st.volume;
                        st.push_event(SeqEvent::SetVolume(v), self.quota, idx, snap)?;
                    }
                }
                other => {
                    self.handle_letter_command(other, &mut cursor, default_target, snap)?;
                }
            }
        }
        Ok(())
    }

    fn handle_letter_command(
        &mut self,
        other: u8,
        cursor: &mut ByteCursor<'_>,
        default_target: TrackTarget,
        snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        match other.to_ascii_lowercase() {
            b'o' => {
                let _ = cursor.advance();
                let idx = self.ensure_current_track(default_target);
                let oct = cursor.read_required_u32(idx)?;
                if oct > 8 {
                    return Err(ByteCursor::err_at(MmlErrorKind::InvalidOctave, idx, snap));
                }
                if let Some(st) = self.tracks.get_mut(idx) {
                    st.octave = oct as i32;
                }
            }
            b'k' => {
                if cursor.peek_at(1).map(|c| c.to_ascii_lowercase()) != Some(b't') {
                    return Err(ByteCursor::err_at(
                        MmlErrorKind::UnexpectedByte,
                        self.current_track,
                        snap,
                    ));
                }
                let _ = cursor.advance();
                let _ = cursor.advance();
                let idx = self.ensure_current_track(default_target);
                let semi = cursor.read_required_i32(idx)?;
                if semi < -24 || semi > 24 {
                    return Err(ByteCursor::err_at(
                        MmlErrorKind::InvalidParameter,
                        idx,
                        snap,
                    ));
                }
                if let Some(st) = self.tracks.get_mut(idx) {
                    st.transpose = semi;
                }
            }
            b't' => {
                let _ = cursor.advance();
                let idx = self.ensure_current_track(default_target);
                let bpm_u32 = cursor.read_required_u32(idx)?;
                if bpm_u32 < u32::from(MIN_BPM) || bpm_u32 > u32::from(MAX_BPM) {
                    return Err(ByteCursor::err_at(MmlErrorKind::InvalidTempo, idx, snap));
                }
                let bpm = bpm_u32 as u16;
                if !self.has_events_emitted && self.tracks.iter().all(|t| t.events.is_empty()) {
                    self.initial_bpm = bpm;
                } else if let Some(st) = self.tracks.get_mut(idx) {
                    st.push_event(SeqEvent::SetTempoBpm(bpm), self.quota, idx, snap)?;
                }
            }
            b'l' => {
                let _ = cursor.advance();
                let idx = self.ensure_current_track(default_target);
                if !cursor
                    .peek()
                    .is_some_and(|c| c.is_ascii_digit() || c == b'%')
                {
                    return Err(ByteCursor::err_at(
                        MmlErrorKind::InvalidNoteLength,
                        idx,
                        snap,
                    ));
                }
                let len = cursor.read_duration_ticks(self.ppqn, 0, idx)?;
                if let Some(st) = self.tracks.get_mut(idx) {
                    st.default_len_ticks = len;
                }
            }
            b'q' => {
                let _ = cursor.advance();
                let idx = self.ensure_current_track(default_target);
                let q = cursor.read_required_u32(idx)?;
                if q == 0 || q > 8 {
                    return Err(ByteCursor::err_at(
                        MmlErrorKind::InvalidParameter,
                        idx,
                        snap,
                    ));
                }
                if let Some(st) = self.tracks.get_mut(idx) {
                    st.gate_num = q;
                    st.gate_den = 8;
                }
            }
            b'v' => {
                let _ = cursor.advance();
                let idx = self.ensure_current_track(default_target);
                let vol = cursor.read_required_u32(idx)?;
                if vol > 15 {
                    return Err(ByteCursor::err_at(
                        MmlErrorKind::InvalidParameter,
                        idx,
                        snap,
                    ));
                }
                if let Some(st) = self.tracks.get_mut(idx) {
                    st.volume = vol as u8;
                    st.push_event(SeqEvent::SetVolume(vol as u8), self.quota, idx, snap)?;
                }
            }
            b'r' => {
                let _ = cursor.advance();
                let idx = self.ensure_current_track(default_target);
                let default_len = self
                    .tracks
                    .get(idx)
                    .map(|t| t.default_len_ticks)
                    .unwrap_or(u64::from(self.ppqn));
                let ticks = cursor.read_duration_ticks(self.ppqn, default_len, idx)?;
                if let Some(st) = self.tracks.get_mut(idx) {
                    st.emit_rest(ticks, idx, snap)?;
                }
                self.has_events_emitted = true;
            }
            b'n' => {
                let _ = cursor.advance();
                let idx = self.ensure_current_track(default_target);
                let num = cursor.read_required_u32(idx)?;
                let default_len = self
                    .tracks
                    .get(idx)
                    .map(|t| t.default_len_ticks)
                    .unwrap_or(u64::from(self.ppqn));
                let ticks = if cursor.peek() == Some(b',') {
                    let _ = cursor.advance();
                    cursor.skip_hws();
                    cursor.read_duration_ticks(self.ppqn, default_len, idx)?
                } else if cursor.peek() == Some(b'%') {
                    cursor.read_duration_ticks(self.ppqn, default_len, idx)?
                } else {
                    default_len
                };
                let tied = Self::parse_optional_tie(cursor);
                let pitch = self.make_numeric_pitch(idx, num, snap)?;
                if let Some(st) = self.tracks.get_mut(idx) {
                    st.emit_note(pitch, ticks, tied, self.quota, idx, snap)?;
                }
                self.has_events_emitted = true;
            }
            note_ch => {
                let Some(semi) = Self::note_semitone(note_ch) else {
                    return Err(ByteCursor::err_at(
                        MmlErrorKind::UnexpectedByte,
                        self.current_track,
                        snap,
                    ));
                };
                let _ = cursor.advance();
                let idx = self.ensure_current_track(default_target);
                let acc = Self::parse_accidental(cursor);
                let default_len = self
                    .tracks
                    .get(idx)
                    .map(|t| t.default_len_ticks)
                    .unwrap_or(u64::from(self.ppqn));
                let ticks = cursor.read_duration_ticks(self.ppqn, default_len, idx)?;
                let tied = Self::parse_optional_tie(cursor);
                if let Some(st) = self.tracks.get_mut(idx) {
                    let pitch = Self::make_letter_pitch(st, semi, acc);
                    st.emit_note(pitch, ticks, tied, self.quota, idx, snap)?;
                }
                self.has_events_emitted = true;
            }
        }
        Ok(())
    }
}

fn run_single_or_song(
    mml: &str,
    quota: &SequencerQuota,
    single: Option<TrackTarget>,
) -> Result<(u32, u16, Vec<CompiledTrack>), MmlParseError> {
    if mml.len() > quota.max_mml_source_bytes() {
        return Err(MmlParseError::new(MmlErrorKind::SourceTooLarge, 0, 1, 1, 0));
    }
    let spans = prematch_repeat_spans(mml, quota)?;
    let default_target = single.unwrap_or(TrackTarget::ChiptunePulse1);
    let mut ctx = CompileContext {
        ppqn: DEFAULT_PPQN,
        initial_bpm: DEFAULT_BPM,
        has_events_emitted: false,
        single_track_mode: single.is_some(),
        tracks: Vec::new(),
        current_track: 0,
        quota,
        spans: &spans,
        repeat_stack: Vec::new(),
    };
    if let Some(t) = single {
        ctx.tracks.push(TrackCompileState::new(t, ctx.ppqn));
    }
    ctx.run(mml, default_target)?;
    let compiled = ctx
        .tracks
        .into_iter()
        .map(TrackCompileState::into_compiled)
        .collect();
    Ok((ctx.ppqn, ctx.initial_bpm, compiled))
}

/// 単一トラック MML を解析し、`CompiledTrack` を生成します。
pub fn parse_mml_track(
    target: TrackTarget,
    mml: &str,
    quota: &SequencerQuota,
) -> Result<CompiledTrack, MmlParseError> {
    let (_, _, tracks) = run_single_or_song(mml, quota, Some(target))?;
    let Some(compiled) = tracks.into_iter().next() else {
        return Err(MmlParseError::new(MmlErrorKind::EmptySource, 0, 1, 1, 0));
    };
    if compiled.events().is_empty() && compiled.total_ticks() == 0 {
        return Err(MmlParseError::new(MmlErrorKind::EmptySource, 0, 1, 1, 0));
    }
    Ok(compiled)
}

/// マルチトラック MML を解析・終端整列し、`SongScore` を生成します。
pub fn parse_mml_song(mml: &str, quota: &SequencerQuota) -> Result<SongScore, MmlParseError> {
    let (ppqn, initial_bpm, tracks) = run_single_or_song(mml, quota, None)?;
    finalize_song_score(ppqn, initial_bpm, tracks, quota)
}
