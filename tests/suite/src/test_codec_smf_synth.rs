//! SMF 内蔵 `dotrs-audio-synth` レンダリング E2E（GM1 / ChiptuneNes / ドラムチョーク / CC / Stream / WAV / 3環境一致）検証です。

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    AudioDecoder, CodecQuota, MidiChannelEvent, SliceReader, SmfDecodeOptions, SmfDecoder, SmfFile,
    SmfFormat, SmfMetaEvent, SmfTimbreProfile, SmfTimeDivision, SmfTrack, SmfTrackEvent,
    convert_smf_bytes_to_wav_file, decode_bytes_to_f32, decode_smf_bytes_f32_with_options,
    encode_smf_bytes, open_decoder_from_bytes, pump_smf_to_stream,
};
use dotrs_audio::{AudioOutputOptions, AudioOutputStream, AudioQuota, OutputTarget};

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0f32;
    for &s in samples {
        sum += s * s;
    }
    MathF::sqrt(sum / (samples.len() as f32))
}

fn channel_rms(stereo: &[f32], ch_idx: usize) -> f32 {
    let mut sum = 0.0f32;
    let mut cnt = 0usize;
    for pair in stereo.chunks_exact(2) {
        if let Some(&v) = pair.get(ch_idx) {
            sum += v * v;
            cnt = cnt.saturating_add(1);
        }
    }
    if cnt == 0 {
        0.0
    } else {
        MathF::sqrt(sum / (cnt as f32))
    }
}

fn hash_f32_xxh64(samples: &[f32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_bits().to_le_bytes());
    }
    h.finalize()
}

fn hash_f32_crc32(samples: &[f32]) -> u32 {
    let mut bytes = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        bytes.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    Crc32::hash_to_u32(&bytes)
}

fn build_demo_song_bytes() -> Result<Vec<u8>, String> {
    let mut smf = SmfFile::new(SmfFormat::Format1, SmfTimeDivision::TicksPerQuarter(240));
    let mut t_meta = SmfTrack::new();
    t_meta.push(SmfTrackEvent::meta(0, SmfMetaEvent::SetTempo(400_000))); // 150 BPM
    t_meta.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));

    // Melody + Chord (Ch 0, 1)
    let mut t_mel = SmfTrack::new();
    t_mel.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::ProgramChange {
            channel: 0,
            program: 80, // Square Lead
        },
    ));
    t_mel.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note: 72,
            velocity: 110,
        },
    ));
    t_mel.push(SmfTrackEvent::channel(
        120,
        MidiChannelEvent::NoteOff {
            channel: 0,
            note: 72,
            velocity: 0,
        },
    ));
    t_mel.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note: 76,
            velocity: 110,
        },
    ));
    t_mel.push(SmfTrackEvent::channel(
        120,
        MidiChannelEvent::NoteOff {
            channel: 0,
            note: 76,
            velocity: 0,
        },
    ));
    t_mel.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));

    // Bass (Ch 2)
    let mut t_bass = SmfTrack::new();
    t_bass.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::ProgramChange {
            channel: 2,
            program: 38, // Synth Bass
        },
    ));
    t_bass.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 2,
            note: 36,
            velocity: 105,
        },
    ));
    t_bass.push(SmfTrackEvent::channel(
        240,
        MidiChannelEvent::NoteOff {
            channel: 2,
            note: 36,
            velocity: 0,
        },
    ));
    t_bass.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));

    // Drums (Ch 10 / index 9)
    let mut t_drum = SmfTrack::new();
    t_drum.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 9,
            note: 36, // Kick
            velocity: 115,
        },
    ));
    t_drum.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 9,
            note: 46, // Open Hi-Hat
            velocity: 90,
        },
    ));
    t_drum.push(SmfTrackEvent::channel(
        120,
        MidiChannelEvent::NoteOn {
            channel: 9,
            note: 38, // Snare
            velocity: 110,
        },
    ));
    t_drum.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 9,
            note: 42, // Closed Hi-Hat (チョーク)
            velocity: 90,
        },
    ));
    t_drum.push(SmfTrackEvent::meta(120, SmfMetaEvent::EndOfTrack));

    smf.tracks.push(t_meta);
    smf.tracks.push(t_mel);
    smf.tracks.push(t_bass);
    smf.tracks.push(t_drum);
    encode_smf_bytes(&smf, &CodecQuota::new()).map_err(|e| format!("demo smf: {}", e.message()))
}

fn single_note_mid(
    program: u8,
    note: u8,
    cc_list: &[(u8, u8)],
    bend: Option<u16>,
) -> Result<Vec<u8>, String> {
    let mut smf = SmfFile::new(SmfFormat::Format0, SmfTimeDivision::TicksPerQuarter(240));
    let mut trk = SmfTrack::new();
    trk.push(SmfTrackEvent::meta(0, SmfMetaEvent::SetTempo(500_000)));
    trk.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::ProgramChange {
            channel: 0,
            program,
        },
    ));
    for &(cc, val) in cc_list {
        trk.push(SmfTrackEvent::channel(
            0,
            MidiChannelEvent::ControlChange {
                channel: 0,
                controller: cc,
                value: val,
            },
        ));
    }
    if let Some(b) = bend {
        trk.push(SmfTrackEvent::channel(
            0,
            MidiChannelEvent::PitchBend {
                channel: 0,
                value: b,
            },
        ));
    }
    trk.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note,
            velocity: 110,
        },
    ));
    trk.push(SmfTrackEvent::channel(
        120,
        MidiChannelEvent::NoteOff {
            channel: 0,
            note,
            velocity: 0,
        },
    ));
    trk.push(SmfTrackEvent::meta(120, SmfMetaEvent::EndOfTrack));
    smf.tracks.push(trk);
    encode_smf_bytes(&smf, &CodecQuota::new()).map_err(|e| format!("single smf: {}", e.message()))
}

/// マルチトラック再生・`open_decoder` 自動判別・`GeneralSynth` vs `ChiptuneNes`・Ch.10 チョーク検証です。
pub fn test_smf_synth_profiles_programs_and_hihat_choke() -> Result<(), String> {
    let mid = build_demo_song_bytes()?;
    let quota = CodecQuota::new();

    // open_decoder 自動判別
    let mut dyn_dec = open_decoder_from_bytes(&mid, &quota)
        .map_err(|e| format!("open_decoder SMF: {}", e.message()))?;
    let mut head = [0.0f32; 256];
    let got = dyn_dec
        .decode_frames_f32(&mut head)
        .map_err(|e| format!("open_decoder SMF decode: {}", e.message()))?;
    if got != 128 {
        return Err(String::from("open_decoder SMF フレーム数不一致"));
    }

    let opts_gm = SmfDecodeOptions::new()
        .with_sample_rate(24_000)
        .with_timbre_profile(SmfTimbreProfile::GeneralSynth);
    let opts_chip = SmfDecodeOptions::new()
        .with_sample_rate(24_000)
        .with_timbre_profile(SmfTimbreProfile::ChiptuneNes);
    let (_, pcm_gm) = decode_smf_bytes_f32_with_options(&mid, &opts_gm)
        .map_err(|e| format!("SMF GM render: {}", e.message()))?;
    let (_, pcm_chip) = decode_smf_bytes_f32_with_options(&mid, &opts_chip)
        .map_err(|e| format!("SMF Chip render: {}", e.message()))?;

    if rms(&pcm_gm) < 0.01 || rms(&pcm_chip) < 0.01 {
        return Err(String::from("SMF レンダリング出力が無音すぎます"));
    }
    for &s in pcm_gm.iter().chain(pcm_chip.iter()) {
        if !s.is_finite() || s.abs() > 1.0001 {
            return Err(String::from(
                "SMF レンダリング出力に非有限値または振幅超過があります",
            ));
        }
    }
    if hash_f32_xxh64(&pcm_gm) == hash_f32_xxh64(&pcm_chip) {
        return Err(String::from(
            "GeneralSynth と ChiptuneNes で波形が変化していません",
        ));
    }

    // Program Change（Piano 0 vs Violin 40）で波形が異なること
    let p_piano = single_note_mid(0, 60, &[], None)?;
    let p_violin = single_note_mid(40, 60, &[], None)?;
    let (_, w_piano) = decode_smf_bytes_f32_with_options(&p_piano, &opts_gm)
        .map_err(|e| format!("piano: {}", e.message()))?;
    let (_, w_violin) = decode_smf_bytes_f32_with_options(&p_violin, &opts_gm)
        .map_err(|e| format!("violin: {}", e.message()))?;
    if hash_f32_xxh64(&w_piano) == hash_f32_xxh64(&w_violin) {
        return Err(String::from("Program Change で波形が変化していません"));
    }

    // Ch.10 Open Hi-Hat (46) チョーク動作（Closed Hi-Hat 42 挿入後にエネルギーが急減すること）
    let mk_hh = |with_choke: bool| -> Result<Vec<f32>, String> {
        let mut smf = SmfFile::new(SmfFormat::Format0, SmfTimeDivision::TicksPerQuarter(240));
        let mut trk = SmfTrack::new();
        trk.push(SmfTrackEvent::meta(0, SmfMetaEvent::SetTempo(500_000)));
        trk.push(SmfTrackEvent::channel(
            0,
            MidiChannelEvent::NoteOn {
                channel: 9,
                note: 46,
                velocity: 120,
            },
        ));
        if with_choke {
            trk.push(SmfTrackEvent::channel(
                60,
                MidiChannelEvent::NoteOn {
                    channel: 9,
                    note: 42,
                    velocity: 10,
                },
            ));
            trk.push(SmfTrackEvent::meta(240, SmfMetaEvent::EndOfTrack));
        } else {
            trk.push(SmfTrackEvent::meta(300, SmfMetaEvent::EndOfTrack));
        }
        smf.tracks.push(trk);
        let b = encode_smf_bytes(&smf, &quota).map_err(|e| format!("hh enc: {}", e.message()))?;
        let (_, p) = decode_smf_bytes_f32_with_options(&b, &opts_gm)
            .map_err(|e| format!("hh dec: {}", e.message()))?;
        Ok(p)
    };
    let hh_open = mk_hh(false)?;
    let hh_choked = mk_hh(true)?;
    // チョーク発生（tick 60 = 0.125s = 3000f）以降の末尾区間を比較
    let tail_start = 5_000usize.saturating_mul(2);
    let tail_end = 10_000usize.saturating_mul(2);
    let e_open = rms(hh_open.get(tail_start..tail_end).unwrap_or(&[]));
    let e_choked = rms(hh_choked.get(tail_start..tail_end).unwrap_or(&[]));
    if !(e_open > e_choked * 2.0) {
        return Err(format!(
            "Hi-Hat チョーク動作の減衰が不十分です: open={e_open:.4} choked={e_choked:.4}"
        ));
    }
    Ok(())
}

/// CC 7/11 音量・CC 10 パンニング・CC 64 サステイン・PitchBend/RPN・CC 120 All Sound Off 検証です。
pub fn test_smf_controllers_pan_sustain_pitchbend() -> Result<(), String> {
    let opts = SmfDecodeOptions::new().with_sample_rate(24_000);

    // 1. CC 7 音量比較
    let loud = single_note_mid(80, 69, &[(7, 127), (11, 127)], None)?;
    let quiet = single_note_mid(80, 69, &[(7, 32), (11, 127)], None)?;
    let (_, w_loud) = decode_smf_bytes_f32_with_options(&loud, &opts)
        .map_err(|e| format!("cc7 loud: {}", e.message()))?;
    let (_, w_quiet) = decode_smf_bytes_f32_with_options(&quiet, &opts)
        .map_err(|e| format!("cc7 quiet: {}", e.message()))?;
    if !(rms(&w_loud) > rms(&w_quiet) * 2.5) {
        return Err(String::from("CC 7 音量制御が反映されていません"));
    }

    // 2. CC 10 パンニング（ハードレフト 0 vs ハードライト 127）
    let pan_l = single_note_mid(80, 69, &[(10, 0)], None)?;
    let pan_r = single_note_mid(80, 69, &[(10, 127)], None)?;
    let (_, w_l) = decode_smf_bytes_f32_with_options(&pan_l, &opts)
        .map_err(|e| format!("cc10 L: {}", e.message()))?;
    let (_, w_r) = decode_smf_bytes_f32_with_options(&pan_r, &opts)
        .map_err(|e| format!("cc10 R: {}", e.message()))?;
    if !(channel_rms(&w_l, 0) > channel_rms(&w_l, 1) * 5.0
        && channel_rms(&w_r, 1) > channel_rms(&w_r, 0) * 5.0)
    {
        return Err(String::from("CC 10 定電力パンニングが反映されていません"));
    }

    // 3. CC 64 サステインペダル（NoteOff 後持続）
    let no_sus = single_note_mid(16, 69, &[(64, 0)], None)?;
    let with_sus = single_note_mid(16, 69, &[(64, 127)], None)?;
    let (_, w_ns) = decode_smf_bytes_f32_with_options(&no_sus, &opts)
        .map_err(|e| format!("cc64 off: {}", e.message()))?;
    let (_, w_ws) = decode_smf_bytes_f32_with_options(&with_sus, &opts)
        .map_err(|e| format!("cc64 on: {}", e.message()))?;
    let tail_s = 9_000usize.saturating_mul(2);
    let tail_e = 11_000usize.saturating_mul(2);
    if !(rms(w_ws.get(tail_s..tail_e).unwrap_or(&[]))
        > rms(w_ns.get(tail_s..tail_e).unwrap_or(&[])) * 3.0)
    {
        return Err(String::from(
            "CC 64 サステインペダル持続が反映されていません",
        ));
    }

    // 4. PitchBend + RPN 0,0 (12半音幅)
    let no_bend = single_note_mid(80, 69, &[], Some(8_192))?;
    let hi_bend = single_note_mid(80, 69, &[(101, 0), (100, 0), (6, 12)], Some(16_383))?;
    let (_, w_nb) = decode_smf_bytes_f32_with_options(&no_bend, &opts)
        .map_err(|e| format!("bend off: {}", e.message()))?;
    let (_, w_hb) = decode_smf_bytes_f32_with_options(&hi_bend, &opts)
        .map_err(|e| format!("bend on: {}", e.message()))?;
    if hash_f32_xxh64(&w_nb) == hash_f32_xxh64(&w_hb) {
        return Err(String::from(
            "PitchBend / RPN 変更が波形に反映されていません",
        ));
    }

    // 5. CC 120 All Sound Off
    let mut smf_off = SmfFile::new(SmfFormat::Format0, SmfTimeDivision::TicksPerQuarter(240));
    let mut trk = SmfTrack::new();
    trk.push(SmfTrackEvent::meta(0, SmfMetaEvent::SetTempo(500_000)));
    trk.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::ProgramChange {
            channel: 0,
            program: 16,
        },
    ));
    trk.push(SmfTrackEvent::channel(
        0,
        MidiChannelEvent::NoteOn {
            channel: 0,
            note: 69,
            velocity: 120,
        },
    ));
    trk.push(SmfTrackEvent::channel(
        40,
        MidiChannelEvent::ControlChange {
            channel: 0,
            controller: 120,
            value: 0,
        },
    ));
    trk.push(SmfTrackEvent::meta(80, SmfMetaEvent::EndOfTrack));
    smf_off.tracks.push(trk);
    let b_off = encode_smf_bytes(&smf_off, &CodecQuota::new())
        .map_err(|e| format!("cc120 enc: {}", e.message()))?;
    let (_, w_off) = decode_smf_bytes_f32_with_options(&b_off, &opts)
        .map_err(|e| format!("cc120 dec: {}", e.message()))?;
    if rms(w_off.get(6_000usize.saturating_mul(2)..).unwrap_or(&[])) > 0.0001 {
        return Err(String::from(
            "CC 120 All Sound Off 後に音声が残存しています",
        ));
    }
    Ok(())
}

/// シーク・`AudioOutputStream` 送出・`.mid -> .wav` 書き出し往復・3 環境完全一致ダイジェスト検証です。
pub fn test_smf_seek_stream_wav_and_three_env_digests() -> Result<(), String> {
    let mid = build_demo_song_bytes()?;
    let quota = CodecQuota::new();
    let aq = AudioQuota::new();

    // シーク検証
    let opts = SmfDecodeOptions::new()
        .with_sample_rate(24_000)
        .with_timbre_profile(SmfTimbreProfile::GeneralSynth);
    let mut dec = SmfDecoder::open_with_options(SliceReader::new(&mid), &opts)
        .map_err(|e| format!("smf seek open: {}", e.message()))?;
    let moved = dec
        .seek_to_frame(4_800)
        .map_err(|e| format!("smf seek: {}", e.message()))?;
    if moved != 4_800 || dec.position_frames() != 4_800 {
        return Err(String::from("SMF seek_to_frame 位置不一致"));
    }
    let mut sbuf = [0.0f32; 512];
    let n = dec
        .decode_frames_f32(&mut sbuf)
        .map_err(|e| format!("smf seek decode: {}", e.message()))?;
    if n != 256 || rms(&sbuf) < 0.005 {
        return Err(String::from("SMF seek 後のデコードが無効または無音です"));
    }

    // AudioOutputStream 送出
    let out_opts = AudioOutputOptions::new()
        .with_sample_rate(24_000)
        .with_channels(2)
        .with_target(OutputTarget::Memory);
    let mut stream = AudioOutputStream::create(&out_opts)
        .map_err(|e| format!("stream create: {}", e.message()))?;
    let pumped = pump_smf_to_stream(&mid, &opts, &mut stream, 256)
        .map_err(|e| format!("pump_smf_to_stream: {}", e.message()))?;
    if pumped == 0 {
        return Err(String::from("pump_smf_to_stream が 0 フレームでした"));
    }
    stream.close();

    // .mid -> .wav ファイル書き出し & 再デコード
    let temp = TempDirectory::create().map_err(|_| String::from("TempDirectory 作成失敗"))?;
    let wav_path = temp.path().join("smf_out.wav");
    convert_smf_bytes_to_wav_file(&wav_path, &mid, &opts, &aq)
        .map_err(|e| format!("convert_smf_bytes_to_wav_file: {}", e.message()))?;
    let wav_bytes = dotrs::System::IO::File::read_all_bytes(&wav_path)
        .map_err(|_| String::from("smf_out.wav 読み込み失敗"))?;
    let (w_info, w_pcm) = decode_bytes_to_f32(&wav_bytes, &quota)
        .map_err(|e| format!("smf_out.wav re-decode: {}", e.message()))?;
    if w_info.channels != 2 || w_info.sample_rate != 24_000 || w_pcm.is_empty() {
        return Err(String::from("smf_out.wav 再デコード結果が不正です"));
    }

    // 3 環境完全一致ダイジェスト出力（GeneralSynth & ChiptuneNes）
    let (_, gm_pcm) = decode_smf_bytes_f32_with_options(&mid, &opts)
        .map_err(|e| format!("gm digest: {}", e.message()))?;
    let chip_opts = SmfDecodeOptions::new()
        .with_sample_rate(24_000)
        .with_timbre_profile(SmfTimbreProfile::ChiptuneNes);
    let (_, chip_pcm) = decode_smf_bytes_f32_with_options(&mid, &chip_opts)
        .map_err(|e| format!("chip digest: {}", e.message()))?;
    let gm_crc = hash_f32_crc32(&gm_pcm);
    let gm_xxh = hash_f32_xxh64(&gm_pcm);
    let chip_crc = hash_f32_crc32(&chip_pcm);
    let chip_xxh = hash_f32_xxh64(&chip_pcm);
    Console::write_line(&format!(
        "  INFO: SMF_GM frames={} crc32=0x{gm_crc:08X} xxh64=0x{gm_xxh:016X}",
        gm_pcm.len() / 2
    ));
    Console::write_line(&format!(
        "  INFO: SMF_CHIP frames={} crc32=0x{chip_crc:08X} xxh64=0x{chip_xxh:016X}",
        chip_pcm.len() / 2
    ));
    const EXP_FRAMES: usize = 15_600;
    const EXP_GM_CRC: u32 = 0x416A_4BA2;
    const EXP_GM_XXH: u64 = 0x296B_6B1D_EA9B_BBBE;
    const EXP_CHIP_CRC: u32 = 0xB07F_91E1;
    const EXP_CHIP_XXH: u64 = 0xD77A_AD1C_0D90_83BB;
    if gm_pcm.len() / 2 != EXP_FRAMES
        || gm_crc != EXP_GM_CRC
        || gm_xxh != EXP_GM_XXH
        || chip_pcm.len() / 2 != EXP_FRAMES
        || chip_crc != EXP_CHIP_CRC
        || chip_xxh != EXP_CHIP_XXH
    {
        return Err(String::from("SMF レンダリング 3 環境ダイジェスト不一致"));
    }
    Ok(())
}
