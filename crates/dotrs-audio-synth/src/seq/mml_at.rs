use crate::seq::mml_lexer::{ByteCursor, CursorPos};
use crate::seq::quota::{MmlErrorKind, MmlParseError};
use crate::seq::score::{MAX_BPM, MAX_PPQN, MIN_BPM, MIN_PPQN, SeqEvent, TrackTarget};

use crate::seq::mml_compiler::CompileContext;

impl<'a> CompileContext<'a> {
    pub(crate) fn handle_at_command(
        &mut self,
        cursor: &mut ByteCursor<'_>,
    ) -> Result<(), MmlParseError> {
        let at_snap = cursor.snapshot();
        let _ = cursor.advance();
        let trk = self.current_track;

        if let Some(d) = cursor.peek()
            && (b'0'..=b'3').contains(&d)
        {
            let _ = cursor.advance();
            let duty = d - b'0';
            let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
            if let Some(st) = self.tracks.get_mut(idx) {
                st.push_event(SeqEvent::SetPulseDuty(duty), self.quota, idx, at_snap)?;
            }
            return Ok(());
        }

        let (word_buf, word_len) = cursor.read_ascii_word_lower();
        let cmd = word_buf.get(..word_len).unwrap_or(&[]);
        cursor.skip_hws();
        match cmd {
            b"tempo" => self.at_tempo(cursor, trk, at_snap),
            b"ppqn" => self.at_ppqn(cursor, trk, at_snap),
            b"ch" => self.at_ch(cursor, trk, at_snap),
            b"g" => self.at_gate_pct(cursor, trk, at_snap),
            b"d" => self.at_duty(cursor, trk, at_snap),
            b"w" => self.at_waveform(cursor, trk, at_snap),
            b"ec" => self.at_env_const(cursor, trk, at_snap),
            b"env" => self.at_env_period(cursor, trk, at_snap),
            b"adsr" => self.at_adsr(cursor, trk, at_snap),
            b"flt" => self.at_filter(cursor, trk, at_snap),
            b"pan" => self.at_pan(cursor, trk, at_snap),
            b"nm" => self.at_noise_mode(cursor, trk, at_snap),
            b"dpcm" => self.at_dpcm(cursor, trk, at_snap),
            b"vib" => self.at_vib(cursor, trk, at_snap),
            b"arp" => self.at_arp(cursor, trk, at_snap),
            b"dt" => self.at_detune(cursor, trk, at_snap),
            b"slide" => self.at_slide(cursor, trk, at_snap),
            _ => Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            )),
        }
    }

    fn at_tempo(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        cursor.skip_hws();
        let bpm_u32 = cursor.read_required_u32(trk)?;
        if bpm_u32 < u32::from(MIN_BPM) || bpm_u32 > u32::from(MAX_BPM) {
            return Err(ByteCursor::err_at(MmlErrorKind::InvalidTempo, trk, at_snap));
        }
        let bpm = bpm_u32 as u16;
        if !self.has_events_emitted && self.tracks.iter().all(|t| t.events.is_empty()) {
            self.initial_bpm = bpm;
        } else {
            let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
            if let Some(st) = self.tracks.get_mut(idx) {
                st.push_event(SeqEvent::SetTempoBpm(bpm), self.quota, idx, at_snap)?;
            }
        }
        Ok(())
    }

    fn at_ppqn(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        cursor.skip_hws();
        let new_ppqn = cursor.read_required_u32(trk)?;
        if new_ppqn < MIN_PPQN || new_ppqn > MAX_PPQN {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        self.ppqn = new_ppqn;
        for st in self.tracks.iter_mut() {
            if st.events.is_empty() && st.cursor_tick == 0 {
                st.default_len_ticks = u64::from(new_ppqn);
            }
        }
        Ok(())
    }

    fn at_ch(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        if self.single_track_mode {
            return Err(ByteCursor::err_at(
                MmlErrorKind::UnknownTrackHeader,
                trk,
                at_snap,
            ));
        }
        if !self.repeat_stack.is_empty() {
            return Err(ByteCursor::err_at(
                MmlErrorKind::UnclosedRepeatBracket,
                trk,
                at_snap,
            ));
        }
        let target = cursor.read_track_ident_target(trk)?;
        self.select_or_create_track(target, at_snap)
    }

    fn at_gate_pct(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let pct = cursor.read_required_u32(trk)?;
        if pct == 0 || pct > 100 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.gate_num = pct;
            st.gate_den = 100;
        }
        Ok(())
    }

    fn at_duty(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let duty = cursor.read_required_u32(trk)?;
        if duty > 3 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(SeqEvent::SetPulseDuty(duty as u8), self.quota, idx, at_snap)?;
        }
        Ok(())
    }

    fn at_waveform(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let wf = cursor.read_required_u32(trk)?;
        if wf > 5 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(
                SeqEvent::SetSynthWaveform(wf as u8),
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }

    fn at_env_const(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let flag = cursor.read_required_u32(trk)?;
        if flag > 1 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            let vol = st.volume;
            st.push_event(
                SeqEvent::SetChiptuneEnvelope {
                    constant_volume: flag == 1,
                    period_or_vol: vol,
                },
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }

    fn at_env_period(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let period = cursor.read_required_u32(trk)?;
        if period > 15 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(
                SeqEvent::SetChiptuneEnvelope {
                    constant_volume: false,
                    period_or_vol: period as u8,
                },
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }

    fn at_adsr(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let a = cursor.read_required_u32(trk)?;
        cursor.consume_comma(trk)?;
        let d = cursor.read_required_u32(trk)?;
        cursor.consume_comma(trk)?;
        let s = cursor.read_required_u32(trk)?;
        cursor.consume_comma(trk)?;
        let r = cursor.read_required_u32(trk)?;
        if a > u32::from(u16::MAX) || d > u32::from(u16::MAX) || s > 100 || r > u32::from(u16::MAX)
        {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(
                SeqEvent::SetSynthAdsr {
                    attack_ms: a as u16,
                    decay_ms: d as u16,
                    sustain_pct: s as u8,
                    release_ms: r as u16,
                },
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }

    fn at_filter(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let mode = cursor.read_required_u32(trk)?;
        cursor.consume_comma(trk)?;
        let cutoff = cursor.read_required_u32(trk)?;
        cursor.consume_comma(trk)?;
        let q_x100 = cursor.read_required_u32(trk)?;
        if mode > 3 || cutoff > u32::from(u16::MAX) || q_x100 > u32::from(u16::MAX) {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(
                SeqEvent::SetSynthFilter {
                    mode: mode as u8,
                    cutoff_hz: cutoff as u16,
                    q_x100: q_x100 as u16,
                },
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }

    fn at_pan(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let pan = cursor.read_required_i32(trk)?;
        if pan < -100 || pan > 100 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(SeqEvent::SetStereoPan(pan as i8), self.quota, idx, at_snap)?;
        }
        Ok(())
    }

    fn at_noise_mode(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let mode = cursor.read_required_u32(trk)?;
        if mode > 1 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptuneNoise);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.noise_short_mode = mode == 1;
            st.push_event(
                SeqEvent::SetNoiseShortMode(mode == 1),
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }

    fn at_dpcm(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let preset = cursor.read_required_u32(trk)?;
        cursor.consume_comma(trk)?;
        let delta = cursor.read_required_u32(trk)?;
        if preset > 255 || delta > 127 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptuneDpcm);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.dpcm_preset_id = preset as u8;
            st.dpcm_delta_start = delta as u8;
        }
        Ok(())
    }

    fn at_vib(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let first = cursor.read_required_u32(trk)?;
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if first == 0 && cursor.peek() != Some(b',') {
            if let Some(st) = self.tracks.get_mut(idx) {
                st.push_event(
                    SeqEvent::SetVibrato {
                        delay_ticks: 0,
                        period_ticks: 0,
                        depth_cents: 0,
                    },
                    self.quota,
                    idx,
                    at_snap,
                )?;
            }
            return Ok(());
        }
        cursor.consume_comma(trk)?;
        let period = cursor.read_required_u32(trk)?;
        cursor.consume_comma(trk)?;
        let depth = cursor.read_required_u32(trk)?;
        if first > u32::from(u16::MAX)
            || period > u32::from(u16::MAX)
            || depth > u32::from(u16::MAX)
        {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(
                SeqEvent::SetVibrato {
                    delay_ticks: first as u16,
                    period_ticks: period as u16,
                    depth_cents: depth as u16,
                },
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }

    fn at_arp(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let semi1 = cursor.read_required_i32(trk)?;
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if semi1 == 0 && cursor.peek() != Some(b',') {
            if let Some(st) = self.tracks.get_mut(idx) {
                st.push_event(
                    SeqEvent::SetArpeggio {
                        semitone_1: 0,
                        semitone_2: 0,
                        step_ticks: 0,
                    },
                    self.quota,
                    idx,
                    at_snap,
                )?;
            }
            return Ok(());
        }
        cursor.consume_comma(trk)?;
        let semi2 = cursor.read_required_i32(trk)?;
        let step_ticks = if cursor.peek() == Some(b',') {
            let _ = cursor.advance();
            cursor.skip_hws();
            let st = cursor.read_required_u32(trk)?;
            if st == 0 || st > u32::from(u16::MAX) {
                return Err(ByteCursor::err_at(
                    MmlErrorKind::InvalidParameter,
                    trk,
                    at_snap,
                ));
            }
            st as u16
        } else {
            ((self.ppqn / 12).max(1)) as u16
        };
        if semi1 < -48 || semi1 > 48 || semi2 < -48 || semi2 > 48 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(
                SeqEvent::SetArpeggio {
                    semitone_1: semi1 as i8,
                    semitone_2: semi2 as i8,
                    step_ticks,
                },
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }

    fn at_detune(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let cents = cursor.read_required_i32(trk)?;
        if cents < -200 || cents > 200 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(
                SeqEvent::SetDetuneCents(cents as i16),
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }

    fn at_slide(
        &mut self,
        cursor: &mut ByteCursor<'_>,
        trk: usize,
        at_snap: CursorPos,
    ) -> Result<(), MmlParseError> {
        let cpt = cursor.read_required_i32(trk)?;
        if cpt < -200 || cpt > 200 {
            return Err(ByteCursor::err_at(
                MmlErrorKind::InvalidParameter,
                trk,
                at_snap,
            ));
        }
        let idx = self.ensure_current_track(TrackTarget::ChiptunePulse1);
        if let Some(st) = self.tracks.get_mut(idx) {
            st.push_event(
                SeqEvent::SetPitchSlideCentsPerTick(cpt as i16),
                self.quota,
                idx,
                at_snap,
            )?;
        }
        Ok(())
    }
}
