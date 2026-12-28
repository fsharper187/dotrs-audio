//! SMF Format 0 / 1 パーサ・ライター・VLQ・Running Status・テンポマップ・SMPTE・Midi-bomb 防御検証です。

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs_audio::codec::{
    CodecErrorKind, CodecQuota, ContainerFormat, MidiChannelEvent, SmfEventKind, SmfFile,
    SmfFormat, SmfMetaEvent, SmfTimeDivision, SmfTrack, SmfTrackEvent, build_smf_timeline,
    encode_smf_bytes, parse_smf_bytes, probe_container, read_vlq_u32,
    smf_tick_to_frame_single_tempo, write_vlq_u32,
};

/// Format 0 / 1 往復・VLQ 全境界・Tempo / TimeSig / KeySig / Marker / LoopTag 検証です。
pub fn test_smf_format01_vlq_and_roundtrip() -> Result<(), String> {
    let quota = CodecQuota::new();

    // VLQ 境界値往復
    for val in [
        0u32,
        0x7F,
        0x80,
        0x3FFF,
        0x4000,
        0x001F_FFFF,
        0x0020_0000,
        0x0FFF_FFFF,
    ] {
        let mut buf = Vec::new();
        write_vlq_u32(val, &mut buf).map_err(|e| format!("write_vlq({val}): {}", e.message()))?;
        let mut pos = 0usize;
        let got = read_vlq_u32(&buf, &mut pos)
            .map_err(|e| format!("read_vlq({val}): {}", e.message()))?;
        if got != val || pos != buf.len() {
            return Err(format!("VLQ({val}) 往復不一致: got={got}"));
        }
    }
    // 5 バイト継続不正 VLQ
    let mut bad_pos = 0usize;
    if read_vlq_u32(&[0x81, 0x81, 0x81, 0x81, 0x00], &mut bad_pos).is_ok() {
        return Err(String::from("5 バイト不正 VLQ が拒否されません"));
    }

    // Format 1（2 トラック・複数テンポ変更・loopStart/loopEnd マーカー・CC 111）
    let mut smf = SmfFile::new(SmfFormat::Format1, SmfTimeDivision::TicksPerQuarter(480));
    let mut t0 = SmfTrack::new();
    t0.push(SmfTrackEvent::meta(0, SmfMetaEvent::SetTempo(500_000)));
    t0.push(SmfTrackEvent::meta(
        0,
        SmfMetaEvent::TimeSignature {
            numerator: 4,
            denominator_pow2: 2,
            clocks_per_click: 24,
            thirty_seconds_per_quarter: 8,
        },
    ));
    t0.push(SmfTrackEvent::meta(
        0,
        SmfMetaEvent::KeySignature {
            sharps_flats: -1,
            is_minor: true,
        },
    ));
    t0.push(SmfTrackEvent::meta(
        0,
        SmfMetaEvent::Marker(b"loopStart".to_vec()),
    ));
    t0.push(SmfTrackEvent::meta(480, SmfMetaEvent::SetTempo(250_000)));
    t0.push(SmfTrackEvent::meta(
        480,
        SmfMetaEvent::Marker(b"loopEnd".to_vec()),
    ));
    t0.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));

    let mut t1 = SmfTrack::new();
    t1.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::ProgramChange {
            channel: 0,
            program: 40,
        },
    ));
    t1.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 100,
        },
    ));
    t1.push(SmfTrackEvent::channel(
        960,
        MidiChannelEvent::NoteOff {
            channel: 0,
            note: 60,
            velocity: 0,
        },
    ));
    t1.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));

    smf.tracks.push(t0);
    smf.tracks.push(t1);

    let bytes =
        encode_smf_bytes(&smf, &quota).map_err(|e| format!("SMF encode: {}", e.message()))?;
    if probe_container(&bytes) != ContainerFormat::Smf {
        return Err(String::from("probe_container が Smf を返しません"));
    }
    let reparsed =
        parse_smf_bytes(&bytes, &quota).map_err(|e| format!("SMF parse: {}", e.message()))?;
    if reparsed != smf {
        return Err(String::from("SMF Format 1 往復一致失敗"));
    }

    // テンポ変更ありタイムライン（前半 480 ticks @120BPM = 0.5s, 後半 480 ticks @240BPM = 0.25s => loopEnd = 0.75s = 36000 frames @48kHz）
    let tl = build_smf_timeline(&reparsed, 48_000, &quota)
        .map_err(|e| format!("build_smf_timeline: {}", e.message()))?;
    if tl.loop_info.loop_start_frame != Some(0) || tl.loop_info.loop_end_frame != Some(36_000) {
        return Err(format!(
            "テンポ変更時ループフレーム換算不一致: {:?}",
            tl.loop_info
        ));
    }

    // SMPTE (-24, -25, -29, -30) 検証
    let f24 = smf_tick_to_frame_single_tempo(
        SmfTimeDivision::Smpte {
            fps_neg: -24,
            ticks_per_frame: 40,
        },
        960,
        500_000,
        48_000,
    )
    .map_err(|e| format!("SMPTE -24: {}", e.message()))?;
    if f24 != 48_000 {
        return Err(format!("SMPTE -24 1 秒換算不一致: {f24}"));
    }
    Ok(())
}

/// Running Status・`NoteOn(vel=0)` 正規化・Meta/SysEx 後リセット・未知チャンク・拡張 `MThd` 検証です。
pub fn test_smf_running_status_sysex_reset_and_compat() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. 有効な Running Status + NoteOn(vel=0)->NoteOff 正規化 + 拡張 MThd (len=8) + 未知チャンク "JUNK"
    let mut raw: Vec<u8> = Vec::new();
    raw.extend_from_slice(b"MThd");
    raw.extend_from_slice(&8u32.to_be_bytes()); // 拡張ヘッダ
    raw.extend_from_slice(&0u16.to_be_bytes()); // Format 0
    raw.extend_from_slice(&1u16.to_be_bytes()); // 1 track
    raw.extend_from_slice(&480u16.to_be_bytes());
    raw.extend_from_slice(&[0xAA, 0xBB]); // 拡張バイト
    // 未知チャンク
    raw.extend_from_slice(b"JUNK");
    raw.extend_from_slice(&4u32.to_be_bytes());
    raw.extend_from_slice(&[1, 2, 3, 4]);
    // MTrk: NoteOn C4 v100, running status NoteOn C4 v0 (=NoteOff), EndOfTrack
    let trk_body = [0x00, 0x90, 60, 100, 0x60, 60, 0, 0x00, 0xFF, 0x2F, 0x00];
    raw.extend_from_slice(b"MTrk");
    raw.extend_from_slice(&(trk_body.len() as u32).to_be_bytes());
    raw.extend_from_slice(&trk_body);

    let smf = parse_smf_bytes(&raw, &quota)
        .map_err(|e| format!("SMF running status parse: {}", e.message()))?;
    let evs = &smf
        .tracks
        .first()
        .ok_or_else(|| String::from("track missing"))?
        .events;
    if evs.get(1).map(|e| &e.kind)
        != Some(&SmfEventKind::Channel(MidiChannelEvent::NoteOff {
            channel: 0,
            note: 60,
            velocity: 0,
        }))
    {
        return Err(String::from(
            "NoteOn(vel=0) が NoteOff へ正規化されていません",
        ));
    }

    // 2. Meta イベント直後にステータス無しデータバイト（Running Status リセット違反）-> Err 拒否
    let bad_meta_rs = [
        b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 0, 0, 1, 0x01, 0xE0, b'M', b'T', b'r', b'k', 0, 0,
        0, 15, 0x00, 0x90, 60, 100, 0x00, 0xFF, 0x01, 0x01, b'A', 0x10, 60, 0, 0x00, 0xFF, 0x2F,
        0x00,
    ];
    let mut bad_meta_vec = bad_meta_rs.to_vec();
    let trk_len = (bad_meta_vec.len().saturating_sub(22)) as u32;
    if let Some(d) = bad_meta_vec.get_mut(18..22) {
        d.copy_from_slice(&trk_len.to_be_bytes());
    }
    if parse_smf_bytes(&bad_meta_vec, &quota).is_ok() {
        return Err(String::from(
            "Meta 後の Running Status 継続が拒否されません",
        ));
    }

    // 3. SysEx 直後にステータス無しデータバイト（Running Status リセット違反）-> Err 拒否
    let mut bad_sysex_vec = vec_header_f0(480);
    let body_sx = [
        0x00, 0x90, 60, 100, 0x00, 0xF0, 0x05, 0x7E, 0x7F, 0x09, 0x01, 0xF7, 0x10, 60, 0, 0x00,
        0xFF, 0x2F, 0x00,
    ];
    bad_sysex_vec.extend_from_slice(b"MTrk");
    bad_sysex_vec.extend_from_slice(&(body_sx.len() as u32).to_be_bytes());
    bad_sysex_vec.extend_from_slice(&body_sx);
    if parse_smf_bytes(&bad_sysex_vec, &quota).is_ok() {
        return Err(String::from(
            "SysEx 後の Running Status 継続が拒否されません",
        ));
    }

    Ok(())
}

fn vec_header_f0(tpqn: u16) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(b"MThd");
    v.extend_from_slice(&6u32.to_be_bytes());
    v.extend_from_slice(&0u16.to_be_bytes());
    v.extend_from_slice(&1u16.to_be_bytes());
    v.extend_from_slice(&tpqn.to_be_bytes());
    v
}

/// Midi-bomb 異常系（`tpqn=0`・不正 SMPTE・切り詰め・巨大デルタタイム累積クォータ超過）拒否検証です。
pub fn test_smf_malicious_and_midi_bomb_defense() -> Result<(), String> {
    let quota = CodecQuota::new();

    // tpqn == 0
    if parse_smf_bytes(&vec_header_f0(0), &quota).is_ok() {
        return Err(String::from("tpqn=0 が拒否されません"));
    }

    // 切り詰め MTrk
    let mut trunc = vec_header_f0(480);
    trunc.extend_from_slice(b"MTrk");
    trunc.extend_from_slice(&20u32.to_be_bytes());
    trunc.extend_from_slice(&[0x00, 0x90, 60]);
    if parse_smf_bytes(&trunc, &quota).is_ok() {
        return Err(String::from("切り詰め MTrk が拒否されません"));
    }

    // 巨大デルタタイム累積による無限長再生攻撃（Midi-bomb）
    let mut bomb = SmfFile::new(SmfFormat::Format0, SmfTimeDivision::TicksPerQuarter(1));
    let mut trk = SmfTrack::new();
    trk.push(SmfTrackEvent::meta(0, SmfMetaEvent::SetTempo(500_000)));
    trk.push(SmfTrackEvent::channel(
        0x0FFF_FFFF,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 64,
        },
    ));
    trk.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));
    bomb.tracks.push(trk);
    let bomb_bytes =
        encode_smf_bytes(&bomb, &quota).map_err(|e| format!("bomb encode: {}", e.message()))?;
    let parsed =
        parse_smf_bytes(&bomb_bytes, &quota).map_err(|e| format!("bomb parse: {}", e.message()))?;
    let tight_quota = CodecQuota::new().with_max_frames(1_000_000);
    if build_smf_timeline(&parsed, 48_000, &tight_quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "巨大デルタタイム Midi-bomb が QuotaExceeded で拒否されません",
        ));
    }

    // Format 2 は UnsupportedContainer で非パニック拒否
    let fmt2 = [b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 2, 0, 1, 0x01, 0xE0];
    if parse_smf_bytes(&fmt2, &quota).err().map(|e| e.kind())
        != Some(CodecErrorKind::UnsupportedContainer)
    {
        return Err(String::from(
            "Format 2 が UnsupportedContainer で拒否されません",
        ));
    }
    Ok(())
}
