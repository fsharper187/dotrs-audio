//! SMF（Format 0 / Format 1）バイナリシリアライザです。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecWrite;
#[cfg(feature = "fs")]
use crate::io::FileWriter;
use crate::quota::CodecQuota;
use crate::smf::events::{
    MidiChannelEvent, SMF_HEADER_MAGIC, SMF_TRACK_MAGIC, SMF_VLQ_MAX, SmfEventKind, SmfFile,
    SmfFormat, SmfMetaEvent, SmfTimeDivision, SmfTrack,
};

/// 28-bit 以下の整数を SMF 可変長数値（VLQ）で出力します。
pub fn write_vlq_u32(val: u32, out: &mut Vec<u8>) -> CodecResult<()> {
    if val > SMF_VLQ_MAX {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "SMF VLQ 値が 28-bit 上限（0x0FFF_FFFF）を超過しました",
        ));
    }
    let mut buf = [0u8; 4];
    let mut count = 1usize;
    if let Some(slot) = buf.first_mut() {
        *slot = (val & 0x7F) as u8;
    }
    let mut rem = val >> 7;
    while rem > 0 {
        if let Some(slot) = buf.get_mut(count) {
            *slot = ((rem & 0x7F) as u8) | 0x80;
            count = count.saturating_add(1);
        }
        rem >>= 7;
    }
    let mut i = count;
    while i > 0 {
        i = i.saturating_sub(1);
        if let Some(&b) = buf.get(i) {
            out.push(b);
        }
    }
    Ok(())
}

fn encode_meta(meta: &SmfMetaEvent, out: &mut Vec<u8>) -> CodecResult<()> {
    out.push(0xFF);
    match meta {
        SmfMetaEvent::SetTempo(tempo) => {
            out.push(0x51);
            out.push(0x03);
            let [_, b1, b2, b3] = (*tempo).clamp(1, 0x00FF_FFFF).to_be_bytes();
            out.extend_from_slice(&[b1, b2, b3]);
        }
        SmfMetaEvent::TimeSignature {
            numerator,
            denominator_pow2,
            clocks_per_click,
            thirty_seconds_per_quarter,
        } => {
            out.push(0x58);
            out.push(0x04);
            out.extend_from_slice(&[
                *numerator,
                *denominator_pow2,
                *clocks_per_click,
                *thirty_seconds_per_quarter,
            ]);
        }
        SmfMetaEvent::KeySignature {
            sharps_flats,
            is_minor,
        } => {
            out.push(0x59);
            out.push(0x02);
            out.push(*sharps_flats as u8);
            out.push(u8::from(*is_minor));
        }
        SmfMetaEvent::Text(bytes) => {
            out.push(0x01);
            write_vlq_u32(bytes.len() as u32, out)?;
            out.extend_from_slice(bytes);
        }
        SmfMetaEvent::TrackName(bytes) => {
            out.push(0x03);
            write_vlq_u32(bytes.len() as u32, out)?;
            out.extend_from_slice(bytes);
        }
        SmfMetaEvent::Marker(bytes) => {
            out.push(0x06);
            write_vlq_u32(bytes.len() as u32, out)?;
            out.extend_from_slice(bytes);
        }
        SmfMetaEvent::CuePoint(bytes) => {
            out.push(0x07);
            write_vlq_u32(bytes.len() as u32, out)?;
            out.extend_from_slice(bytes);
        }
        SmfMetaEvent::EndOfTrack => {
            out.push(0x2F);
            out.push(0x00);
        }
        SmfMetaEvent::Other { meta_type, data } => {
            out.push(*meta_type);
            write_vlq_u32(data.len() as u32, out)?;
            out.extend_from_slice(data);
        }
    }
    Ok(())
}

fn encode_channel_event(ev: &MidiChannelEvent, out: &mut Vec<u8>) {
    match *ev {
        MidiChannelEvent::NoteOff {
            channel,
            note,
            velocity,
        } => {
            out.extend_from_slice(&[0x80 | (channel & 0x0F), note & 0x7F, velocity & 0x7F]);
        }
        MidiChannelEvent::NoteOn {
            channel,
            note,
            velocity,
        } => {
            out.extend_from_slice(&[0x90 | (channel & 0x0F), note & 0x7F, velocity & 0x7F]);
        }
        MidiChannelEvent::PolyPressure {
            channel,
            note,
            pressure,
        } => {
            out.extend_from_slice(&[0xA0 | (channel & 0x0F), note & 0x7F, pressure & 0x7F]);
        }
        MidiChannelEvent::ControlChange {
            channel,
            controller,
            value,
        } => {
            out.extend_from_slice(&[0xB0 | (channel & 0x0F), controller & 0x7F, value & 0x7F]);
        }
        MidiChannelEvent::ProgramChange { channel, program } => {
            out.extend_from_slice(&[0xC0 | (channel & 0x0F), program & 0x7F]);
        }
        MidiChannelEvent::ChannelPressure { channel, pressure } => {
            out.extend_from_slice(&[0xD0 | (channel & 0x0F), pressure & 0x7F]);
        }
        MidiChannelEvent::PitchBend { channel, value } => {
            let clamped = value.min(0x3FFF);
            let lsb = (clamped & 0x7F) as u8;
            let msb = ((clamped >> 7) & 0x7F) as u8;
            out.extend_from_slice(&[0xE0 | (channel & 0x0F), lsb, msb]);
        }
    }
}

fn encode_track_body(track: &SmfTrack, quota: &CodecQuota) -> CodecResult<Vec<u8>> {
    let mut body = Vec::new();
    let mut saw_eot = false;
    for ev in &track.events {
        write_vlq_u32(ev.delta_ticks, &mut body)?;
        match &ev.kind {
            SmfEventKind::Channel(ch_ev) => encode_channel_event(ch_ev, &mut body),
            SmfEventKind::Meta(meta) => {
                encode_meta(meta, &mut body)?;
                if matches!(meta, SmfMetaEvent::EndOfTrack) {
                    saw_eot = true;
                    break;
                }
            }
            SmfEventKind::SysEx(payload) => {
                body.push(0xF0);
                write_vlq_u32(payload.len() as u32, &mut body)?;
                body.extend_from_slice(payload);
            }
        }
        quota.validate_memory_encode_bytes(body.len())?;
    }
    if !saw_eot {
        body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
    }
    Ok(body)
}

/// `SmfFile` を標準 SMF 1.0 バイナリバイト列へ変換します。
pub fn encode_smf_bytes(smf: &SmfFile, quota: &CodecQuota) -> CodecResult<Vec<u8>> {
    if smf.format == SmfFormat::Format0 && smf.tracks.len() != 1 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "SMF Format 0 のトラック数は 1 である必要があります",
        ));
    }
    if smf.tracks.is_empty() {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "SMF には少なくとも 1 トラック必要です",
        ));
    }
    let division_raw = match smf.division {
        SmfTimeDivision::TicksPerQuarter(tpqn) => {
            if tpqn == 0 || (tpqn & 0x8000) != 0 {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "SMF PPQN は 1〜32767 の範囲で指定してください",
                ));
            }
            tpqn
        }
        SmfTimeDivision::Smpte {
            fps_neg,
            ticks_per_frame,
        } => {
            if !matches!(fps_neg, -24 | -25 | -29 | -30) || ticks_per_frame == 0 {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "SMF SMPTE タイムディビジョン指定が不正です",
                ));
            }
            u16::from_be_bytes([fps_neg as u8, ticks_per_frame])
        }
    };

    let format_raw: u16 = match smf.format {
        SmfFormat::Format0 => 0,
        SmfFormat::Format1 => 1,
    };
    let num_tracks = u16::try_from(smf.tracks.len()).map_err(|_| {
        CodecError::new(
            CodecErrorKind::InvalidParameter,
            "SMF トラック数が u16 上限を超過しました",
        )
    })?;

    let mut out = Vec::new();
    out.extend_from_slice(&SMF_HEADER_MAGIC);
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&format_raw.to_be_bytes());
    out.extend_from_slice(&num_tracks.to_be_bytes());
    out.extend_from_slice(&division_raw.to_be_bytes());

    for track in &smf.tracks {
        let body = encode_track_body(track, quota)?;
        let len_u32 = u32::try_from(body.len()).map_err(|_| {
            CodecError::new(
                CodecErrorKind::ContainerSizeOverflow,
                "SMF MTrk サイズが 32-bit 上限を超過しました",
            )
        })?;
        out.extend_from_slice(&SMF_TRACK_MAGIC);
        out.extend_from_slice(&len_u32.to_be_bytes());
        out.extend_from_slice(&body);
        quota.validate_memory_encode_bytes(out.len())?;
    }
    Ok(out)
}

/// `SmfFile` を `CodecWrite` へ書き出します。
pub fn write_smf_to_writer(
    writer: &mut dyn CodecWrite,
    smf: &SmfFile,
    quota: &CodecQuota,
) -> CodecResult<()> {
    let bytes = encode_smf_bytes(smf, quota)?;
    writer.write_all_bytes(&bytes)?;
    writer.flush_bytes()
}

#[cfg(feature = "fs")]
fn write_smf_file_path(path: Path<'_>, smf: &SmfFile, quota: &CodecQuota) -> CodecResult<()> {
    let mut writer = FileWriter::create(path)?;
    write_smf_to_writer(&mut writer, smf, quota)
}

/// `SmfFile` を `.mid` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_smf_file(path: impl AsPath, smf: &SmfFile, quota: &CodecQuota) -> CodecResult<()> {
    write_smf_file_path(path.as_path(), smf, quota)
}
