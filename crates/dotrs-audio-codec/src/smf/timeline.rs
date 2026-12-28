//! SMF マルチトラック決定論マージ・128-bit 整数テンポマップ・ループタグ算出です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;
use crate::smf::events::{
    MidiChannelEvent, SMF_DEFAULT_TEMPO_US_PER_QN, SmfEventKind, SmfFile, SmfLoopInfo,
    SmfMetaEvent, SmfTimeDivision,
};

/// レンダリング順に整列・フレーム時刻確定済みの単一イベントです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScheduledMidiEvent {
    GmReset,
    Channel(MidiChannelEvent),
}

/// サンプルフレーム時刻付きイベントです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimedSmfEvent {
    pub frame: u64,
    pub tick: u64,
    pub event: ScheduledMidiEvent,
}

/// 決定論的タイムライン構築結果です。
#[derive(Clone, Debug)]
pub struct SmfTimeline {
    pub sample_rate: u32,
    pub total_ticks: u64,
    pub total_frames: u64,
    pub loop_info: SmfLoopInfo,
    pub events: Vec<TimedSmfEvent>,
}

#[derive(Clone)]
struct RawMergedEvent {
    tick: u64,
    priority: u8,
    track_idx: usize,
    seq: usize,
    kind: SmfEventKind,
}

fn event_priority(kind: &SmfEventKind) -> u8 {
    match kind {
        SmfEventKind::Meta(SmfMetaEvent::SetTempo(_)) => 0,
        _ if kind.is_gm_system_on() => 1,
        SmfEventKind::Meta(_) => 2,
        SmfEventKind::Channel(
            MidiChannelEvent::ControlChange { .. }
            | MidiChannelEvent::ProgramChange { .. }
            | MidiChannelEvent::PitchBend { .. }
            | MidiChannelEvent::ChannelPressure { .. }
            | MidiChannelEvent::PolyPressure { .. },
        ) => 3,
        SmfEventKind::Channel(MidiChannelEvent::NoteOff { .. }) => 4,
        SmfEventKind::Channel(MidiChannelEvent::NoteOn { .. }) => 5,
        SmfEventKind::SysEx(_) => 6,
    }
}

fn is_marker_label(raw: &[u8], target: &[u8]) -> bool {
    let trimmed = raw
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace())
        .collect::<Vec<u8>>();
    let end = trimmed
        .iter()
        .rposition(|b| !b.is_ascii_whitespace() && *b != 0)
        .map(|p| p.saturating_add(1))
        .unwrap_or(0);
    let core = trimmed.get(..end).unwrap_or(&[]);
    core.eq_ignore_ascii_case(target)
}

/// `SmfFile` を 128-bit 整数演算のみで決定論的サンプルフレームタイムラインへ変換します。
pub fn build_smf_timeline(
    smf: &SmfFile,
    sample_rate: u32,
    quota: &CodecQuota,
) -> CodecResult<SmfTimeline> {
    quota.validate_sample_rate(sample_rate)?;
    let mut merged: Vec<RawMergedEvent> = Vec::new();
    let mut seq = 0usize;
    let mut total_ticks = 0u64;

    for (track_idx, track) in smf.tracks.iter().enumerate() {
        let mut tick = 0u64;
        for ev in &track.events {
            tick = tick
                .checked_add(ev.delta_ticks as u64)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            if tick > total_ticks {
                total_ticks = tick;
            }
            merged.push(RawMergedEvent {
                tick,
                priority: event_priority(&ev.kind),
                track_idx,
                seq,
                kind: ev.kind.clone(),
            });
            seq = seq.saturating_add(1);
        }
    }

    merged.sort_by(|a, b| {
        a.tick
            .cmp(&b.tick)
            .then_with(|| a.priority.cmp(&b.priority))
            .then_with(|| a.track_idx.cmp(&b.track_idx))
            .then_with(|| a.seq.cmp(&b.seq))
    });

    let mut tempo_us = SMF_DEFAULT_TEMPO_US_PER_QN;
    let mut last_tick = 0u64;
    let mut accum_num = 0u128;
    let mut events = Vec::with_capacity(merged.len());
    let mut loop_info = SmfLoopInfo::default();

    let ticks_to_frame =
        |cur_tick: u64, prev_tick: &mut u64, cur_tempo: u32, acc: &mut u128| -> CodecResult<u64> {
            let dt = cur_tick.saturating_sub(*prev_tick);
            *prev_tick = cur_tick;
            match smf.division {
                SmfTimeDivision::TicksPerQuarter(tpqn) => {
                    let denom = (tpqn.max(1) as u128).saturating_mul(1_000_000u128);
                    let add = (dt as u128)
                        .checked_mul(cur_tempo.max(1) as u128)
                        .and_then(|v| v.checked_mul(sample_rate as u128))
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
                    *acc = acc
                        .checked_add(add)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
                    let frame_u128 = *acc / denom;
                    let frame = u64::try_from(frame_u128)
                        .map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
                    quota.validate_frames(frame)?;
                    Ok(frame)
                }
                SmfTimeDivision::Smpte {
                    fps_neg,
                    ticks_per_frame,
                } => {
                    let tpf = ticks_per_frame.max(1) as u128;
                    let (num_mul, den_mul): (u128, u128) = match fps_neg {
                        -24 => (sample_rate as u128, 24u128.saturating_mul(tpf)),
                        -25 => (sample_rate as u128, 25u128.saturating_mul(tpf)),
                        -29 => (
                            (sample_rate as u128).saturating_mul(1_001u128),
                            30_000u128.saturating_mul(tpf),
                        ),
                        _ => (sample_rate as u128, 30u128.saturating_mul(tpf)),
                    };
                    let frame_u128 = (cur_tick as u128)
                        .checked_mul(num_mul)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?
                        / den_mul;
                    let frame = u64::try_from(frame_u128)
                        .map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
                    quota.validate_frames(frame)?;
                    Ok(frame)
                }
            }
        };

    for item in merged {
        let frame = ticks_to_frame(item.tick, &mut last_tick, tempo_us, &mut accum_num)?;
        match item.kind {
            SmfEventKind::Meta(SmfMetaEvent::SetTempo(t)) => {
                tempo_us = t.max(1);
            }
            SmfEventKind::Meta(SmfMetaEvent::Marker(ref raw)) => {
                if is_marker_label(raw, b"loopStart") || is_marker_label(raw, b"loop_start") {
                    loop_info.loop_start_tick = Some(item.tick);
                    loop_info.loop_start_frame = Some(frame);
                } else if is_marker_label(raw, b"loopEnd") || is_marker_label(raw, b"loop_end") {
                    loop_info.loop_end_tick = Some(item.tick);
                    loop_info.loop_end_frame = Some(frame);
                }
            }
            SmfEventKind::Channel(ch_ev) => {
                if let MidiChannelEvent::ControlChange {
                    controller: 111, ..
                } = ch_ev
                {
                    if loop_info.loop_start_tick.is_none() {
                        loop_info.loop_start_tick = Some(item.tick);
                        loop_info.loop_start_frame = Some(frame);
                    }
                }
                events.push(TimedSmfEvent {
                    frame,
                    tick: item.tick,
                    event: ScheduledMidiEvent::Channel(ch_ev),
                });
            }
            ref other if other.is_gm_system_on() => {
                events.push(TimedSmfEvent {
                    frame,
                    tick: item.tick,
                    event: ScheduledMidiEvent::GmReset,
                });
            }
            _ => {}
        }
    }

    let raw_end_frame = ticks_to_frame(total_ticks, &mut last_tick, tempo_us, &mut accum_num)?;
    // 最終ノートオフ後のリリース余韻分として最大 250ms を安全に加算（クォータ内）
    let tail_frames = (sample_rate / 4) as u64;
    let total_frames = raw_end_frame.saturating_add(tail_frames);
    let final_frames = if total_frames > quota.max_frames() {
        raw_end_frame
    } else {
        total_frames
    };
    quota.validate_frames(final_frames)?;

    Ok(SmfTimeline {
        sample_rate,
        total_ticks,
        total_frames: final_frames,
        loop_info,
        events,
    })
}

/// 絶対 tick を SMPTE / PPQN 仕様に従い単一テンポでサンプルフレームへ変換する補助関数です。
pub fn smf_tick_to_frame_single_tempo(
    division: SmfTimeDivision,
    tick: u64,
    tempo_us_per_qn: u32,
    sample_rate: u32,
) -> CodecResult<u64> {
    let val = match division {
        SmfTimeDivision::TicksPerQuarter(tpqn) => {
            if tpqn == 0 {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
            }
            let num = (tick as u128)
                .checked_mul(tempo_us_per_qn.max(1) as u128)
                .and_then(|v| v.checked_mul(sample_rate as u128))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            num / ((tpqn as u128).saturating_mul(1_000_000u128))
        }
        SmfTimeDivision::Smpte {
            fps_neg,
            ticks_per_frame,
        } => {
            if ticks_per_frame == 0 {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
            }
            let tpf = ticks_per_frame as u128;
            match fps_neg {
                -24 => (tick as u128).saturating_mul(sample_rate as u128) / (24u128 * tpf),
                -25 => (tick as u128).saturating_mul(sample_rate as u128) / (25u128 * tpf),
                -29 => {
                    (tick as u128)
                        .saturating_mul(sample_rate as u128)
                        .saturating_mul(1_001u128)
                        / (30_000u128 * tpf)
                }
                -30 => (tick as u128).saturating_mul(sample_rate as u128) / (30u128 * tpf),
                _ => return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader)),
            }
        }
    };
    u64::try_from(val).map_err(|_| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))
}
