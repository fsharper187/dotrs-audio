//! SMF 1.0 厳密パーサ（28-bit VLQ・Running Status 規約・Meta/SysEx・`CodecQuota` Midi-bomb 防御）です。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecRead;
use crate::quota::CodecQuota;
use crate::smf::events::{
    MidiChannelEvent, SMF_HEADER_MAGIC, SMF_TRACK_MAGIC, SmfEventKind, SmfFile, SmfFormat,
    SmfMetaEvent, SmfTimeDivision, SmfTrack, SmfTrackEvent,
};

const MAX_ABS_TICK: u64 = 1u64 << 42;
const EVENT_QUOTA_EST_BYTES: usize = 32;

/// 最大 4 バイト（28-bit）の SMF 可変長数値（VLQ）を読み取ります。
pub fn read_vlq_u32(data: &[u8], pos: &mut usize) -> CodecResult<u32> {
    let mut val = 0u32;
    for i in 0..4usize {
        let b = data
            .get(*pos)
            .copied()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        *pos = pos.saturating_add(1);
        val = (val << 7) | u32::from(b & 0x7F);
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        if i == 3 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "SMF 可変長数値（VLQ）が 4 バイト（28-bit）上限を超過しました",
            ));
        }
    }
    Err(CodecError::new(
        CodecErrorKind::CorruptData,
        "SMF 可変長数値（VLQ）の形式が不正です",
    ))
}

fn read_data_byte(data: &[u8], pos: &mut usize) -> CodecResult<u8> {
    let b = data
        .get(*pos)
        .copied()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    if b >= 0x80 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "SMF チャンネルイベントのデータバイトに MSB=1 が混入しています",
        ));
    }
    *pos = pos.saturating_add(1);
    Ok(b)
}

fn read_u16_be_slice(data: &[u8], pos: usize) -> CodecResult<u16> {
    let b0 = data
        .get(pos)
        .copied()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    let b1 = data
        .get(pos.saturating_add(1))
        .copied()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    Ok(u16::from_be_bytes([b0, b1]))
}

fn read_u32_be_slice(data: &[u8], pos: usize) -> CodecResult<u32> {
    let b0 = data
        .get(pos)
        .copied()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    let b1 = data
        .get(pos.saturating_add(1))
        .copied()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    let b2 = data
        .get(pos.saturating_add(2))
        .copied()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    let b3 = data
        .get(pos.saturating_add(3))
        .copied()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    Ok(u32::from_be_bytes([b0, b1, b2, b3]))
}

fn parse_meta_event(meta_type: u8, payload: &[u8]) -> CodecResult<SmfMetaEvent> {
    match meta_type {
        0x2F => Ok(SmfMetaEvent::EndOfTrack),
        0x51 => {
            let (Some(&b0), Some(&b1), Some(&b2)) =
                (payload.first(), payload.get(1), payload.get(2))
            else {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "SMF Set Tempo メタイベント長が 3 バイト未満です",
                ));
            };
            let tempo = u32::from_be_bytes([0, b0, b1, b2]);
            Ok(SmfMetaEvent::SetTempo(tempo.max(1)))
        }
        0x58 => {
            let (Some(&numerator), Some(&denominator_pow2), Some(&clocks_per_click), Some(&ts)) = (
                payload.first(),
                payload.get(1),
                payload.get(2),
                payload.get(3),
            ) else {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "SMF Time Signature メタイベント長が 4 バイト未満です",
                ));
            };
            Ok(SmfMetaEvent::TimeSignature {
                numerator,
                denominator_pow2,
                clocks_per_click,
                thirty_seconds_per_quarter: ts,
            })
        }
        0x59 => {
            let (Some(&sf), Some(&mi)) = (payload.first(), payload.get(1)) else {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "SMF Key Signature メタイベント長が 2 バイト未満です",
                ));
            };
            Ok(SmfMetaEvent::KeySignature {
                sharps_flats: sf as i8,
                is_minor: mi != 0,
            })
        }
        0x01 => Ok(SmfMetaEvent::Text(payload.to_vec())),
        0x03 => Ok(SmfMetaEvent::TrackName(payload.to_vec())),
        0x06 => Ok(SmfMetaEvent::Marker(payload.to_vec())),
        0x07 => Ok(SmfMetaEvent::CuePoint(payload.to_vec())),
        other => Ok(SmfMetaEvent::Other {
            meta_type: other,
            data: payload.to_vec(),
        }),
    }
}

fn parse_track(
    chunk: &[u8],
    quota: &CodecQuota,
    total_events: &mut usize,
) -> CodecResult<SmfTrack> {
    let mut pos = 0usize;
    let mut running_status: Option<u8> = None;
    let mut abs_tick = 0u64;
    let mut events = Vec::new();

    while pos < chunk.len() {
        let delta_ticks = read_vlq_u32(chunk, &mut pos)?;
        abs_tick = abs_tick
            .checked_add(delta_ticks as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if abs_tick > MAX_ABS_TICK {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "SMF 累積 tick 値が安全上限を超過しました",
            ));
        }

        let next_byte = chunk
            .get(pos)
            .copied()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;

        let status = if next_byte >= 0x80 {
            pos = pos.saturating_add(1);
            if next_byte < 0xF0 {
                running_status = Some(next_byte);
            } else {
                // SMF 1.0 仕様厳密準拠: Meta / SysEx 出現時は必ず Running Status をクリア
                running_status = None;
            }
            next_byte
        } else {
            running_status.ok_or_else(|| {
                CodecError::new(
                    CodecErrorKind::CorruptData,
                    "Running Status 未設定またはクリア後にステータス無しデータバイトが出現しました",
                )
            })?
        };

        *total_events = total_events.saturating_add(1);
        let est_bytes = total_events
            .checked_mul(EVENT_QUOTA_EST_BYTES)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        quota.validate_decode_alloc_bytes(est_bytes)?;

        let kind = match status {
            0xFF => {
                let meta_type = chunk
                    .get(pos)
                    .copied()
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                pos = pos.saturating_add(1);
                let len = read_vlq_u32(chunk, &mut pos)? as usize;
                quota.validate_metadata_bytes(len as u64)?;
                let end = pos
                    .checked_add(len)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let payload = chunk
                    .get(pos..end)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                pos = end;
                let meta = parse_meta_event(meta_type, payload)?;
                let is_eot = matches!(meta, SmfMetaEvent::EndOfTrack);
                events.push(SmfTrackEvent {
                    delta_ticks,
                    kind: SmfEventKind::Meta(meta),
                });
                if is_eot {
                    break;
                }
                continue;
            }
            0xF0 | 0xF7 => {
                let len = read_vlq_u32(chunk, &mut pos)? as usize;
                quota.validate_metadata_bytes(len as u64)?;
                let end = pos
                    .checked_add(len)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let payload = chunk
                    .get(pos..end)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
                pos = end;
                SmfEventKind::SysEx(payload.to_vec())
            }
            st if (0x80..=0xEF).contains(&st) => {
                let hi = st & 0xF0;
                let ch = st & 0x0F;
                let ev = match hi {
                    0x80 => {
                        let note = read_data_byte(chunk, &mut pos)?;
                        let velocity = read_data_byte(chunk, &mut pos)?;
                        MidiChannelEvent::NoteOff {
                            channel: ch,
                            note,
                            velocity,
                        }
                    }
                    0x90 => {
                        let note = read_data_byte(chunk, &mut pos)?;
                        let velocity = read_data_byte(chunk, &mut pos)?;
                        if velocity == 0 {
                            MidiChannelEvent::NoteOff {
                                channel: ch,
                                note,
                                velocity: 0,
                            }
                        } else {
                            MidiChannelEvent::NoteOn {
                                channel: ch,
                                note,
                                velocity,
                            }
                        }
                    }
                    0xA0 => {
                        let note = read_data_byte(chunk, &mut pos)?;
                        let pressure = read_data_byte(chunk, &mut pos)?;
                        MidiChannelEvent::PolyPressure {
                            channel: ch,
                            note,
                            pressure,
                        }
                    }
                    0xB0 => {
                        let controller = read_data_byte(chunk, &mut pos)?;
                        let value = read_data_byte(chunk, &mut pos)?;
                        MidiChannelEvent::ControlChange {
                            channel: ch,
                            controller,
                            value,
                        }
                    }
                    0xC0 => {
                        let program = read_data_byte(chunk, &mut pos)?;
                        MidiChannelEvent::ProgramChange {
                            channel: ch,
                            program,
                        }
                    }
                    0xD0 => {
                        let pressure = read_data_byte(chunk, &mut pos)?;
                        MidiChannelEvent::ChannelPressure {
                            channel: ch,
                            pressure,
                        }
                    }
                    0xE0 => {
                        let lsb = read_data_byte(chunk, &mut pos)?;
                        let msb = read_data_byte(chunk, &mut pos)?;
                        let value = u16::from(lsb) | (u16::from(msb) << 7);
                        MidiChannelEvent::PitchBend { channel: ch, value }
                    }
                    _ => {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptData,
                            "SMF チャンネルステータスが不正です",
                        ));
                    }
                };
                SmfEventKind::Channel(ev)
            }
            _ => {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "未定義の SMF システムステータスバイトが検出されました",
                ));
            }
        };

        events.push(SmfTrackEvent { delta_ticks, kind });
    }

    Ok(SmfTrack { events })
}

/// バイト列から SMF（Format 0 / 1）を解析します。
pub fn parse_smf_bytes(data: &[u8], quota: &CodecQuota) -> CodecResult<SmfFile> {
    quota.validate_stream_bytes(data.len() as u64)?;
    if data.len() < 14 {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    }
    if data.get(0..4) != Some(SMF_HEADER_MAGIC.as_slice()) {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic));
    }
    let header_len = read_u32_be_slice(data, 4)? as usize;
    if header_len < 6 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "SMF MThd ヘッダ長が 6 バイト未満です",
        ));
    }
    quota.validate_metadata_bytes(header_len as u64)?;
    let header_end = 8usize
        .checked_add(header_len)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if header_end > data.len() {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    }

    let format_raw = read_u16_be_slice(data, 8)?;
    let num_tracks = read_u16_be_slice(data, 10)? as usize;
    let division_raw = read_u16_be_slice(data, 12)?;

    let format = match format_raw {
        0 => {
            if num_tracks != 1 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "SMF Format 0 のトラック数は 1 である必要があります",
                ));
            }
            SmfFormat::Format0
        }
        1 => {
            if num_tracks == 0 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "SMF Format 1 のトラック数は 1 以上である必要があります",
                ));
            }
            SmfFormat::Format1
        }
        2 => {
            return Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "SMF Format 2 は未対応です（Format 0 / 1 のみ対応）",
            ));
        }
        _ => {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "SMF フォーマット種別が不正です",
            ));
        }
    };

    quota.validate_chunk_count(num_tracks)?;

    let division = if (division_raw & 0x8000) == 0 {
        if division_raw == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "SMF PPQN（ticks per quarter note）が 0 です",
            ));
        }
        SmfTimeDivision::TicksPerQuarter(division_raw)
    } else {
        let fps_neg = ((division_raw >> 8) as u8) as i8;
        let ticks_per_frame = (division_raw & 0xFF) as u8;
        if !matches!(fps_neg, -24 | -25 | -29 | -30) || ticks_per_frame == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "SMF SMPTE タイムディビジョン指定が不正です",
            ));
        }
        SmfTimeDivision::Smpte {
            fps_neg,
            ticks_per_frame,
        }
    };

    let mut pos = header_end;
    let mut chunks_seen = 0usize;
    let mut total_events = 0usize;
    let mut tracks = Vec::with_capacity(num_tracks.min(64));

    while tracks.len() < num_tracks {
        if pos.saturating_add(8) > data.len() {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        chunks_seen = chunks_seen.saturating_add(1);
        quota.validate_chunk_count(chunks_seen)?;

        let chunk_id = data
            .get(pos..pos.saturating_add(4))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        let chunk_len = read_u32_be_slice(data, pos.saturating_add(4))? as usize;
        pos = pos.saturating_add(8);
        let chunk_end = pos
            .checked_add(chunk_len)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let payload = data
            .get(pos..chunk_end)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        pos = chunk_end;

        if chunk_id == SMF_TRACK_MAGIC.as_slice() {
            tracks.push(parse_track(payload, quota, &mut total_events)?);
        } else {
            quota.validate_metadata_bytes(chunk_len as u64)?;
        }
    }

    Ok(SmfFile {
        format,
        division,
        tracks,
    })
}

/// リーダーから全バイトを上限付きで読み取り、SMF ファイルを解析します。
pub fn parse_smf_reader(reader: &mut dyn CodecRead, quota: &CodecQuota) -> CodecResult<SmfFile> {
    let max_bytes = quota.max_decode_alloc_bytes();
    let mut data = Vec::new();
    let mut chunk = vec![0u8; 4_096];
    loop {
        let n = reader.read_up_to(&mut chunk)?;
        if n == 0 {
            break;
        }
        let next_len = data
            .len()
            .checked_add(n)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if next_len > max_bytes {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "SMF ファイルサイズがデコードクォータ上限を超過しました",
            ));
        }
        if let Some(valid) = chunk.get(..n) {
            data.extend_from_slice(valid);
        }
    }
    parse_smf_bytes(&data, quota)
}
