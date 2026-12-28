//! `v0.1.12`（WavPack ＆ SMF ＋ 内蔵シンセレンダリング）非リンク監査用到達プローブです。

use core::hint::black_box;
use dotrs_audio::{AudioOutputStream, AudioQuota};

pub(crate) fn touch_v0112(opts_stream: &mut Option<AudioOutputStream>) {
    let aq = AudioQuota::new();
    let wave = [0.0f32, 0.25f32, -0.25f32, 0.125f32];
    let raw_i32 = [0i32, 1000, -1000, 2000];

    // WavPack (Lossless / Hybrid / .wvc 補正 / ファイル / Stream)
    let wv_opts = dotrs_audio::codec::WavPackEncodeOptions::new(48_000, 2)
        .with_bits_per_sample(24)
        .with_compression_level(dotrs_audio::codec::WavPackCompressionLevel::Normal)
        .with_block_frames(64);
    if let Ok(wv_bytes) = dotrs_audio::codec::encode_wavpack_i32_with_options(&raw_i32, &wv_opts) {
        let _ = black_box(dotrs_audio::codec::decode_wavpack_bytes_to_i32(
            &wv_bytes, &aq,
        ));
        let _ = black_box(dotrs_audio::codec::decode_wavpack_bytes_to_f32(
            &wv_bytes, &aq,
        ));
        if let Some(stream) = opts_stream.as_mut() {
            let _ = black_box(dotrs_audio::codec::pump_wavpack_bytes_to_stream(
                &wv_bytes, stream, 4, &aq,
            ));
        }
    }
    let wv_hyb_opts =
        wv_opts.with_mode(dotrs_audio::codec::WavPackEncodeMode::hybrid_bps(4.0, true));
    if let Ok((wv, wvc)) =
        dotrs_audio::codec::encode_wavpack_hybrid_pair_i32_with_options(&raw_i32, &wv_hyb_opts)
    {
        let _ = black_box(
            dotrs_audio::codec::decode_wavpack_bytes_with_correction_to_i32(&wv, &wvc, &aq),
        );
        let _ = black_box(
            dotrs_audio::codec::decode_wavpack_bytes_with_correction_to_f32(&wv, &wvc, &aq),
        );
    }
    let _ = black_box(dotrs_audio::codec::write_wavpack_file_with_options(
        "__wv_probe__.wv",
        &wave,
        &wv_opts,
    ));
    let _ = black_box(dotrs_audio::codec::write_wavpack_hybrid_files_with_options(
        "__wv_probe__.wv",
        "__wv_probe__.wvc",
        &wave,
        &wv_hyb_opts,
    ));

    // SMF (パーサ / ライター / GeneralSynth ＆ ChiptuneNes レンダリング / Stream / WAV)
    let mut smf = dotrs_audio::codec::SmfFile::new(
        dotrs_audio::codec::SmfFormat::Format0,
        dotrs_audio::codec::SmfTimeDivision::TicksPerQuarter(480),
    );
    let mut trk = dotrs_audio::codec::SmfTrack::new();
    trk.push(dotrs_audio::codec::SmfTrackEvent::channel(
        0,
        dotrs_audio::codec::MidiChannelEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 100,
        },
    ));
    trk.push(dotrs_audio::codec::SmfTrackEvent::channel(
        120,
        dotrs_audio::codec::MidiChannelEvent::NoteOff {
            channel: 0,
            note: 60,
            velocity: 0,
        },
    ));
    trk.push(dotrs_audio::codec::SmfTrackEvent::meta(
        0,
        dotrs_audio::codec::SmfMetaEvent::EndOfTrack,
    ));
    smf.tracks.push(trk);
    if let Ok(mid_bytes) = dotrs_audio::codec::encode_smf_bytes_with_quota(&smf, &aq) {
        let _ = black_box(dotrs_audio::codec::parse_smf_bytes_with_quota(
            &mid_bytes, &aq,
        ));
        let gm_opts = dotrs_audio::codec::SmfDecodeOptions::new()
            .with_sample_rate(48_000)
            .with_timbre_profile(dotrs_audio::codec::SmfTimbreProfile::GeneralSynth);
        let chip_opts = dotrs_audio::codec::SmfDecodeOptions::new()
            .with_sample_rate(48_000)
            .with_timbre_profile(dotrs_audio::codec::SmfTimbreProfile::ChiptuneNes);
        let _ = black_box(dotrs_audio::codec::render_smf_bytes_with_options(
            &mid_bytes, &gm_opts,
        ));
        let _ = black_box(dotrs_audio::codec::render_smf_bytes_with_options(
            &mid_bytes, &chip_opts,
        ));
        if let Some(stream) = opts_stream.as_mut() {
            let _ = black_box(dotrs_audio::codec::pump_smf_to_stream(
                &mid_bytes, &gm_opts, stream, 4,
            ));
        }
        let _ = black_box(dotrs_audio::codec::encode_smf_to_wav_pcm16(
            &mid_bytes, &gm_opts, &aq,
        ));
        let _ = black_box(dotrs_audio::codec::convert_smf_bytes_to_wav_file(
            "__smf_probe__.wav",
            &mid_bytes,
            &gm_opts,
            &aq,
        ));
    }
    let _ = black_box(dotrs_audio::codec::write_smf_file_with_quota(
        "__smf_probe__.mid",
        &smf,
        &aq,
    ));
}
