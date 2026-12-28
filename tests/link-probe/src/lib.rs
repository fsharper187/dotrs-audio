#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod probe_v0112;

use core::hint::black_box;
use dotrs::System::MathF;
use dotrs_audio::{
    ActiveBackend, AudioCaptureOptions, AudioCaptureStream, AudioDeviceId, AudioMixer,
    AudioMixerOptions, AudioOutputOptions, AudioOutputStream, AudioQuota, BiquadConfig,
    BiquadFilter, CaptureMode, CaptureTarget, ChiptuneChannelMask, ChiptuneSequencer,
    ChiptuneSynth, DeviceDirection, DeviceFallbackPolicy, DeviceSelector, DriveMode, GateLength,
    GeneralSynth, LinuxBackendPolicy, LinuxCaptureOptions, LinuxOutputOptions, MixerBus, Note,
    OutputTarget, PcmClip, Pitch, ReconnectMode, ReconnectPolicy, SequencerLoopMode,
    SequencerQuota, SfxArchetype, SfxGenerator, ShareMode, SoftClipMode, SynthSequencer,
    VirtualDeviceBus, VoicePlayParams, WindowsCaptureOptions, WindowsOutputOptions,
    default_capture_device, default_output_device, encode_mixer_wav_pcm16, encode_mml_wav_pcm16,
    encode_sfx_wav_pcm16, encode_synth_wav_pcm16, encode_wav_pcm16, enumerate_capture_devices,
    enumerate_capture_devices_with_options, enumerate_output_devices,
    enumerate_output_devices_with_options, fill_stream_from_chiptune_sequencer,
    is_alsa_output_implemented, is_native_output_implemented, is_pulse_output_implemented,
    is_wasapi_output_implemented, parse_mml_song_with_quota, write_mixer_wav_f32_file,
    write_mml_wav_f32_file, write_sfx_wav_f32_file, write_synth_wav_f32_file, write_wav_f32_file,
};

#[used]
static LINK_ANCHOR: extern "C" fn(usize) -> usize =
    dotrs_audio_pal::dotrs_audio_cdylib_probe_anchor;

#[panic_handler]
fn probe_panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    let opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(48_000, 2);
    if let Ok(mut stream) = AudioOutputStream::create(&opts) {
        let wave = [MathF::sin(0.5f32)];
        let _ = black_box(stream.write_frames_f32(&wave));
        let _ = black_box(stream.pump_device_frames(4));
        let quota = AudioQuota::new();
        let pcm = [0i16, 16_384i16];
        let _ = black_box(encode_wav_pcm16(&pcm, 48_000, 1, &quota));
        let _ = black_box(write_wav_f32_file(
            "__probe__.wav",
            &wave,
            48_000,
            1,
            &quota,
        ));
    }
    let _ = black_box(is_alsa_output_implemented());
    let _ = black_box(is_native_output_implemented());
    let _ = black_box(is_pulse_output_implemented());
    let _ = black_box(is_wasapi_output_implemented());
    let hw_opts = black_box(
        AudioOutputOptions::new()
            .with_sample_rate(44_100)
            .with_channels(1)
            .with_target(OutputTarget::Hardware)
            .with_linux(LinuxOutputOptions::new().with_backend(LinuxBackendPolicy::AlsaThenPulse)),
    );
    if let Ok(mut hw_stream) = AudioOutputStream::create(&hw_opts) {
        let _ = black_box(hw_stream.active_backend() == ActiveBackend::AlsaLib);
        let silence = [0.0f32; 4];
        let _ = black_box(hw_stream.write_frames_f32(&silence));
        hw_stream.pause();
        hw_stream.resume();
        hw_stream.simulate_disconnect();
        hw_stream.close();
    }
    let alsa_opts = black_box(
        AudioOutputOptions::new()
            .with_sample_rate(44_100)
            .with_channels(1)
            .with_target(OutputTarget::Hardware)
            .with_linux(LinuxOutputOptions::new().with_backend(LinuxBackendPolicy::AlsaOnly)),
    );
    if let Ok(mut alsa_stream) = AudioOutputStream::create(&alsa_opts) {
        let _ = black_box(alsa_stream.active_backend());
        alsa_stream.close();
    }
    if let Ok(mut synth) = ChiptuneSynth::create(44_100, 1) {
        let _ = black_box(
            synth
                .pulse1_mut()
                .note_on(Pitch::note(Note::A4), GateLength::Frames(16)),
        );
        let mut frame = [0.0f32; 1];
        let _ = black_box(synth.render_frames_f32(&mut frame));
        if let Ok(mut mem_stream) = AudioOutputStream::create(&opts) {
            let _ = black_box(mem_stream.fill_from_synth(&mut synth, 8));
            mem_stream.close();
        }
        let quota = AudioQuota::new();
        let _ = black_box(encode_synth_wav_pcm16(&mut synth, 4, &quota));
        let _ = black_box(write_synth_wav_f32_file(
            "__synth_probe__.wav",
            &mut synth,
            4,
            &quota,
        ));
    }
    let mut filter = BiquadFilter::new(BiquadConfig::low_pass(1_000.0f32, 0.7071f32), 44_100);
    let _ = black_box(filter.process_sample(MathF::sin(0.25f32)));
    let patch = SfxGenerator::generate(SfxArchetype::Laser, 0x1234_5678);
    if let Ok(mut gsynth) = GeneralSynth::create(44_100, 1) {
        let _ = black_box(gsynth.trigger_patch_oneshot(&patch));
        let mut gframe = [0.0f32; 4];
        let _ = black_box(gsynth.render_interleaved(&mut gframe));
        if let Ok(mut gstream) = AudioOutputStream::create(&opts) {
            let _ = black_box(gstream.fill_from_synth(&mut gsynth, 8));
            let _ = black_box(gstream.write_sfx_oneshot(&patch, 16));
            gstream.close();
        }
        let quota = AudioQuota::new();
        let _ = black_box(encode_sfx_wav_pcm16(&patch, 44_100, 1, 16, &quota));
        let _ = black_box(write_sfx_wav_f32_file(
            "__sfx_probe__.wav",
            &patch,
            44_100,
            1,
            16,
            &quota,
        ));
    }
    let mix_opts = AudioMixerOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_max_synth_voices(4)
        .with_max_clip_voices(4)
        .with_soft_clip_mode(SoftClipMode::Tanh);
    if let Ok((mut mixer, mut tx)) = AudioMixer::create_with_sender(&mix_opts) {
        let quota = AudioQuota::new();
        let samples = [0.0f32, 0.25f32, -0.25f32, 0.0f32];
        if let Ok(clip) = PcmClip::create_from_f32(&samples, 48_000, 1, &quota)
            && let Ok(clip_id) = mixer.register_clip(clip)
        {
            let params = VoicePlayParams::new()
                .with_bus(MixerBus::Sfx)
                .with_chiptune_duck(ChiptuneChannelMask::PULSE2);
            let _ = black_box(tx.play_clip(clip_id, params));
        }
        let mut mix_buf = [0.0f32; 8];
        let _ = black_box(mixer.render_interleaved(&mut mix_buf));
        let _ = black_box(encode_mixer_wav_pcm16(&mut mixer, 4, &quota));
        let _ = black_box(write_mixer_wav_f32_file(
            "__mixer_probe__.wav",
            &mut mixer,
            4,
            &quota,
        ));
        let _ = black_box(mixer.play_bgm_mml("P1: t140 @d1 c8 e8 g8", SequencerLoopMode::Infinite));
        let _ = black_box(tx.send_set_bgm_tempo_scale(1.25f32));
    }
    let mml_probe = "P1: t150 @d2 c8 e8 g8";
    let seq_quota = SequencerQuota::new();
    let quota = AudioQuota::new();
    let _ = black_box(parse_mml_song_with_quota(mml_probe, &quota));
    if let Ok(mut cseq) = ChiptuneSequencer::create_from_mml(
        mml_probe,
        44_100,
        SequencerLoopMode::Infinite,
        &seq_quota,
    ) {
        if let Ok(mut sstream) = AudioOutputStream::create(&opts) {
            let _ = black_box(fill_stream_from_chiptune_sequencer(&mut cseq, &mut sstream));
            sstream.close();
        }
    }
    let _ = black_box(SynthSequencer::create_from_mml(
        "S1: t140 @w3 c8 e8 g8",
        44_100,
        SequencerLoopMode::Infinite,
        &seq_quota,
    ));
    let _ = black_box(encode_mml_wav_pcm16(mml_probe, 44_100, 2, 16, &quota));
    let _ = black_box(write_mml_wav_f32_file(
        "__mml_probe__.wav",
        mml_probe,
        44_100,
        2,
        16,
        &quota,
    ));
    let cap_opts = black_box(
        AudioCaptureOptions::new()
            .with_sample_rate(16_000)
            .with_channels(1)
            .with_target(CaptureTarget::Memory)
            .with_capture_mode(CaptureMode::Loopback)
            .with_simulated_device_format(48_000, 2)
            .with_windows(WindowsCaptureOptions::new())
            .with_linux(LinuxCaptureOptions::new()),
    );
    if let Ok(mut cap) = AudioCaptureStream::create(&cap_opts) {
        let dev_wave = [MathF::sin(0.25f32), MathF::sin(0.5f32)];
        let _ = black_box(cap.inject_memory_device_frames_f32(&dev_wave));
        let _ = black_box(cap.pump_device_frames(1));
        let mut out_f32 = [0.0f32; 4];
        let _ = black_box(cap.read_frames_f32(&mut out_f32));
        let mut out_i16 = [0i16; 4];
        let _ = black_box(cap.read_frames_i16(&mut out_i16));
        cap.close();
    }
    let cap_hw_opts = black_box(
        AudioCaptureOptions::new()
            .with_target(CaptureTarget::Hardware)
            .with_capture_mode(CaptureMode::Loopback)
            .with_drive_mode(DriveMode::Polling)
            .with_windows(
                WindowsCaptureOptions::new()
                    .with_share_mode(ShareMode::Shared)
                    .with_drive_mode_override(DriveMode::EventAsync),
            )
            .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull),
    );
    if let Ok(mut cap_hw) = AudioCaptureStream::create(&cap_hw_opts) {
        let _ = black_box(cap_hw.pump_device_frames(4));
        let _ = black_box(cap_hw.pause());
        let _ = black_box(cap_hw.resume());
        cap_hw.simulate_disconnect();
        cap_hw.close();
    }
    let cap_mic_opts = black_box(
        AudioCaptureOptions::new()
            .with_target(CaptureTarget::Hardware)
            .with_capture_mode(CaptureMode::Microphone)
            .with_drive_mode(DriveMode::Polling)
            .with_windows(WindowsCaptureOptions::new().with_share_mode(ShareMode::Shared))
            .with_linux(
                LinuxCaptureOptions::new()
                    .with_backend(LinuxBackendPolicy::AlsaThenPulse)
                    .with_drive_mode_override(DriveMode::EventAsync),
            )
            .with_fallback_policy(DeviceFallbackPolicy::ReturnError),
    );
    if let Ok(mut cap_mic) = AudioCaptureStream::create(&cap_mic_opts) {
        let _ = black_box(cap_mic.active_backend());
        cap_mic.close();
    }
    let cap_linux_policies = [
        LinuxBackendPolicy::PulseThenAlsa,
        LinuxBackendPolicy::AlsaThenPulse,
        LinuxBackendPolicy::PulseSocketOnly,
        LinuxBackendPolicy::AlsaOnly,
    ];
    for policy in cap_linux_policies {
        let lp_opts = black_box(
            AudioCaptureOptions::new()
                .with_target(CaptureTarget::Hardware)
                .with_capture_mode(CaptureMode::Loopback)
                .with_drive_mode(DriveMode::EventAsync)
                .with_linux(
                    LinuxCaptureOptions::new()
                        .with_backend(policy)
                        .with_capture_mode_override(CaptureMode::Microphone)
                        .with_drive_mode_override(DriveMode::Polling),
                )
                .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull),
        );
        if let Ok(mut lp_cap) = AudioCaptureStream::create(&lp_opts) {
            let _ = black_box(lp_cap.active_backend());
            lp_cap.close();
        }
    }
    let _ = black_box(DeviceDirection::Output);
    let _ = black_box(enumerate_output_devices());
    let _ = black_box(enumerate_capture_devices());
    let _ = black_box(default_output_device());
    let _ = black_box(default_capture_device());
    let vbus = VirtualDeviceBus::new();
    let _ = black_box(vbus.register_output_device("probe:out", "Probe Out", 48_000, 2, true));
    let _ = black_box(vbus.register_capture_device("probe:in", "Probe In", 48_000, 1, true));
    let rec_pol = ReconnectPolicy::same_or_default()
        .with_max_attempts(2)
        .with_retry_interval_ms(10);
    let _ = black_box(rec_pol.mode() == ReconnectMode::SameDeviceThenDefault);
    let dev_id = AudioDeviceId::create("probe:out");
    let dev_sel = match dev_id {
        Ok(id) => DeviceSelector::from_id(id),
        Err(_) => DeviceSelector::SystemDefault,
    };
    let ex_out_opts = AudioOutputOptions::new()
        .with_target(OutputTarget::Hardware)
        .with_device(dev_sel)
        .with_reconnect_policy(rec_pol)
        .with_virtual_bus(vbus.clone())
        .with_windows(
            WindowsOutputOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_period_micros(10_000)
                .with_exclusive_fallback_to_shared(true),
        );
    let _ = black_box(enumerate_output_devices_with_options(&ex_out_opts));
    if let Ok(mut ex_stream) = AudioOutputStream::create(&ex_out_opts) {
        let _ = black_box(ex_stream.active_device_id());
        let _ = black_box(ex_stream.effective_share_mode());
        let _ = black_box(ex_stream.hardware_buffer_frames());
        let _ = black_box(ex_stream.try_reconnect_now());
        ex_stream.close();
    }
    let ex_cap_opts = AudioCaptureOptions::new()
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Microphone)
        .with_reconnect_policy(rec_pol)
        .with_virtual_bus(vbus)
        .with_windows(
            WindowsCaptureOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_period_micros(10_000)
                .with_exclusive_fallback_to_shared(true),
        );
    let _ = black_box(enumerate_capture_devices_with_options(&ex_cap_opts));
    if let Ok(mut mx) = AudioMixer::create_with_output(&mix_opts, &ex_out_opts) {
        let _ = black_box(mx.active_device_id());
        let _ = black_box(mx.effective_share_mode());
        mx.close_output();
    }
    let codec_probe_opts = dotrs_audio::codec::WavEncodeOptions::new(
        44_100,
        1,
        dotrs_audio::codec::WaveSampleEncoding::ImaAdpcm,
    )
    .with_container_mode(dotrs_audio::codec::WavContainerMode::AutoRf64);
    let codec_wave = [0.0f32, 0.25f32, -0.25f32, 0.125f32];
    let _ = black_box(dotrs_audio::codec::probe_container(
        b"RIFF\x00\x00\x00\x00WAVE",
    ));
    if let Ok(encoded) =
        dotrs_audio::codec::encode_wav_bytes_with_options(&codec_wave, &codec_probe_opts)
    {
        let cq = dotrs_audio::codec::CodecQuota::new();
        let _ = black_box(dotrs_audio::codec::probe_bytes(&encoded, &cq));
        if let Ok(mut dec) = dotrs_audio::codec::open_decoder_from_bytes(&encoded, &cq)
            && let Ok(mut cstream) = AudioOutputStream::create(&opts)
        {
            let _ = black_box(dotrs_audio::codec::pump_decoder_to_stream(
                dec.as_mut(),
                &mut cstream,
                4,
            ));
            cstream.close();
        }
    }
    let aiff_probe_opts = dotrs_audio::codec::AiffEncodeOptions::new(
        44_100,
        1,
        dotrs_audio::codec::AiffSampleEncoding::Ima4Adpcm,
    );
    if let Ok(aiff_encoded) =
        dotrs_audio::codec::encode_aiff_bytes_with_options(&codec_wave, &aiff_probe_opts)
    {
        let cq = dotrs_audio::codec::CodecQuota::new();
        let _ = black_box(dotrs_audio::codec::probe_bytes(&aiff_encoded, &cq));
        if let Ok(mut dec) = dotrs_audio::codec::open_decoder_from_bytes(&aiff_encoded, &cq)
            && let Ok(mut cstream) = AudioOutputStream::create(&opts)
        {
            let _ = black_box(dotrs_audio::codec::pump_decoder_to_stream(
                dec.as_mut(),
                &mut cstream,
                4,
            ));
            cstream.close();
        }
    }
    let au_probe_opts = dotrs_audio::codec::AuEncodeOptions::new(
        44_100,
        1,
        dotrs_audio::codec::AuSampleEncoding::G711MuLaw,
    )
    .with_annotation("probe");
    if let Ok(au_encoded) =
        dotrs_audio::codec::encode_au_bytes_with_options(&codec_wave, &au_probe_opts)
    {
        let cq = dotrs_audio::codec::CodecQuota::new();
        let _ = black_box(dotrs_audio::codec::probe_bytes(&au_encoded, &cq));
        if let Ok(mut dec) = dotrs_audio::codec::open_decoder_from_bytes(&au_encoded, &cq)
            && let Ok(mut cstream) = AudioOutputStream::create(&opts)
        {
            let _ = black_box(dotrs_audio::codec::pump_decoder_to_stream(
                dec.as_mut(),
                &mut cstream,
                4,
            ));
            cstream.close();
        }
    }
    let qoa_probe_opts = dotrs_audio::codec::QoaEncodeOptions::new(44_100, 1);
    if let Ok(qoa_encoded) =
        dotrs_audio::codec::encode_qoa_bytes_with_options(&codec_wave, &qoa_probe_opts)
    {
        let cq = dotrs_audio::codec::CodecQuota::new();
        let _ = black_box(dotrs_audio::codec::probe_bytes(&qoa_encoded, &cq));
        if let Ok(mut dec) = dotrs_audio::codec::open_decoder_from_bytes(&qoa_encoded, &cq)
            && let Ok(mut cstream) = AudioOutputStream::create(&opts)
        {
            let _ = black_box(dotrs_audio::codec::pump_decoder_to_stream(
                dec.as_mut(),
                &mut cstream,
                4,
            ));
            cstream.close();
        }
    }
    // RFC 9639 最小有効 FLAC（1ch 16-bit 44.1kHz 16 サンプル CONSTANT 0 + MD5）到達プローブ
    const MIN_FLAC: &[u8] = &[
        0x66, 0x4C, 0x61, 0x43, 0x80, 0x00, 0x00, 0x22, 0x00, 0x10, 0x00, 0x10, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x0A, 0xC4, 0x40, 0xF0, 0x00, 0x00, 0x00, 0x10, 0x70, 0xBC, 0x8F, 0x4B,
        0x72, 0xA8, 0x69, 0x21, 0x46, 0x8B, 0xF8, 0xE8, 0x44, 0x1D, 0xCE, 0x51, 0xFF, 0xF8, 0x69,
        0x08, 0x00, 0x0F, 0x30, 0x00, 0x00, 0x00, 0x46, 0x80,
    ];
    let flac_cq = dotrs_audio::codec::CodecQuota::new();
    let _ = black_box(dotrs_audio::codec::probe_bytes(MIN_FLAC, &flac_cq));
    let _ = black_box(dotrs_audio::codec::decode_flac_bytes_to_i32(
        MIN_FLAC,
        &AudioQuota::new(),
    ));
    if let Ok(mut fdec) = dotrs_audio::codec::open_decoder_from_bytes(MIN_FLAC, &flac_cq)
        && let Ok(mut cstream) = AudioOutputStream::create(&opts)
    {
        let _ = black_box(dotrs_audio::codec::pump_decoder_to_stream(
            fdec.as_mut(),
            &mut cstream,
            4,
        ));
        cstream.close();
    }
    let flac_enc_opts = dotrs_audio::codec::FlacEncodeOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_bits_per_sample(24)
        .with_compression_level(dotrs_audio::codec::FlacCompressionLevel::Level5)
        .with_block_size(32)
        .with_stereo_mode(dotrs_audio::codec::FlacStereoMode::Adaptive)
        .with_seek_table(2, 32)
        .with_vorbis_comment("TITLE", "probe")
        .with_padding_bytes(16)
        .with_verify(true);
    let flac_raw_stereo = [0i32, 100, -100, 200, 300, -300, 400, -400];
    let _ = black_box(dotrs_audio::codec::encode_flac_i32_with_options(
        &flac_raw_stereo,
        &flac_enc_opts,
    ));
    let _ = black_box(dotrs_audio::codec::encode_flac_bytes_with_options(
        &codec_wave,
        &flac_enc_opts,
    ));
    let _ = black_box(dotrs_audio::codec::write_flac_file_with_options(
        "__flac_probe__.flac",
        &codec_wave,
        &flac_enc_opts,
    ));
    let ogg_crc = black_box(dotrs_audio::codec::ogg_crc32(b"OggS"));
    let _ = black_box(ogg_crc);
    let ogg_bos = [
        b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 1, 2, 0x38, 0x01, 0x80, 0xBB, 0x00, 0x00,
        0, 0, 0,
    ];
    let ogg_mux_opts = dotrs_audio::codec::OggMuxOptions::new()
        .with_stream_serial(7)
        .with_max_page_payload_bytes(512);
    let ogg_hdrs: [&[u8]; 1] = [b"OpusTags"];
    let ogg_data: [(&[u8], i64); 1] = [(b"packet0", 960)];
    if let Ok(ogg_bytes) = dotrs_audio::codec::mux_ogg_bytes_with_options(
        &ogg_bos,
        &ogg_hdrs,
        &ogg_data,
        &ogg_mux_opts,
    ) {
        let aq = AudioQuota::new();
        let _ = black_box(dotrs_audio::codec::probe_ogg_bytes_with_quota(
            &ogg_bytes, &aq,
        ));
        let _ = black_box(dotrs_audio::codec::demux_ogg_bytes_with_quota(
            &ogg_bytes, &aq,
        ));
        let demux_opts = dotrs_audio::codec::OggDemuxOptions::new();
        if let Ok(mut odemux) = dotrs_audio::codec::OggDemuxer::open(
            dotrs_audio::codec::SliceReader::new(&ogg_bytes),
            demux_opts,
        ) {
            let _ = black_box(odemux.total_granules());
            let _ = black_box(odemux.seek_to_granule(960, 0));
            let _ = black_box(odemux.next_packet());
        }
    }
    let _ = black_box(dotrs_audio::codec::write_ogg_file_with_options(
        "__ogg_probe__.ogg",
        &ogg_bos,
        &ogg_hdrs,
        &ogg_data,
        &ogg_mux_opts,
    ));
    let mut vbr = dotrs_audio::codec::VorbisBitReader::new(&[0xB5u8]);
    let _ = black_box(vbr.read_bits(3));
    let _ = black_box(dotrs_audio::codec::vorbis_ilog(16));
    let _ = black_box(dotrs_audio::codec::vorbis_float32_unpack(0x3F80_0000));
    let _ = black_box(dotrs_audio::codec::lookup1_values(16, 2));
    let _ = black_box(dotrs_audio::codec::FLOOR1_INVERSE_DB_TABLE.first());
    let _ = black_box(dotrs_audio::codec::floor1_render_point(0, 0, 10, 10, 5));
    if let Ok(vimdct) = dotrs_audio::codec::VorbisImdct::create(64) {
        let spec = [0.0f32; 32];
        let mut re = [0.0f32; 16];
        let mut im = [0.0f32; 16];
        let mut wc = [0.0f32; 32];
        let mut out_y = [0.0f32; 64];
        vimdct.transform(&spec, &mut re, &mut im, &mut wc, &mut out_y);
        let _ = black_box(out_y.first());
    }
    let vcomment_pkt = [
        0x03, b'v', b'o', b'r', b'b', b'i', b's', 0, 0, 0, 0, 1, 0, 0, 0, 11, 0, 0, 0, b'L', b'O',
        b'O', b'P', b'S', b'T', b'A', b'R', b'T', b'=', b'0', 1,
    ];
    let vcq = dotrs_audio::codec::CodecQuota::new();
    if let Ok(vc) = dotrs_audio::codec::VorbisComment::parse_packet(&vcomment_pkt, &vcq) {
        let _ = black_box(vc.loop_info());
    }
    let aq = AudioQuota::new();
    let _ = black_box(dotrs_audio::codec::decode_vorbis_bytes_to_f32(&[], &aq));
    let _ = black_box(dotrs_audio::codec::decode_vorbis_bytes_with_loop(&[], &aq));
    let _ = black_box(dotrs_audio::codec::decode_vorbis_file_with_loop(
        "__vorbis_probe__.ogg",
        &aq,
    ));
    let mut vbw = dotrs_audio::codec::VorbisBitWriter::new();
    vbw.write_bits(0x05, 3);
    let _ = black_box(vbw.into_bytes());
    let _ = black_box(dotrs_audio::codec::vorbis_float32_pack(1.0f32));
    if let Ok(vmdct) = dotrs_audio::codec::VorbisMdct::create(64) {
        let time_in = [0.0f32; 64];
        let mut re = [0.0f32; 16];
        let mut im = [0.0f32; 16];
        let mut wc = [0.0f32; 32];
        let mut spec_out = [0.0f32; 32];
        vmdct.transform(&time_in, &mut re, &mut im, &mut wc, &mut spec_out);
        let _ = black_box(spec_out.first());
    }
    let vorbis_enc_opts = dotrs_audio::codec::VorbisEncodeOptions::new()
        .with_quality(0.5f32)
        .with_loop_region(0, 64);
    let _ = black_box(dotrs_audio::codec::encode_vorbis_bytes_with_options(
        &codec_wave,
        48_000,
        1,
        &vorbis_enc_opts,
        &aq,
    ));
    let _ = black_box(dotrs_audio::codec::encode_vorbis_file(
        "__vorbis_enc_probe__.ogg",
        &codec_wave,
        48_000,
        1,
        &aq,
    ));
    let mp3_opts = dotrs_audio::codec::Mp3DecodeOptions::new()
        .with_gapless_trim(true)
        .with_quota(dotrs_audio::codec::CodecQuota::new());
    let _ = black_box(dotrs_audio::codec::Mp3Decoder::open_with_options(
        dotrs_audio::codec::SliceReader::new(&[]),
        &mp3_opts,
    ));
    let _ = black_box(dotrs_audio::codec::decode_mp3_bytes_to_f32(&[], &aq));
    let _ = black_box(dotrs_audio::codec::decode_mp3_bytes_with_gapless(
        &[],
        true,
        &aq,
    ));
    let _ = black_box(dotrs_audio::codec::decode_mp3_file_with_gapless(
        "__mp3_probe__.mp3",
        true,
        &aq,
    ));
    if let Ok(mut odec) = dotrs_audio::codec::OpusPacketDecoder::create_48k(2) {
        let mut opus_out = [0.0f32; 1_920];
        let _ = black_box(odec.decode_packet_f32(&[0xFC, 0xFF, 0xFE], &mut opus_out));
        let _ = black_box(odec.conceal_packet_f32(960, &mut opus_out));
        let _ = black_box(odec.decode_fec_f32(&[0x48, 0x00, 0x00], 960, &mut opus_out));
    }
    let opus_opts = dotrs_audio::codec::OpusDecodeOptions::new()
        .with_quota(dotrs_audio::codec::CodecQuota::new());
    let _ = black_box(dotrs_audio::codec::OpusDecoder::open_with_options(
        dotrs_audio::codec::SliceReader::new(&[]),
        &opus_opts,
    ));
    let _ = black_box(dotrs_audio::codec::decode_opus_bytes_with_loop(&[], &aq));
    let _ = black_box(dotrs_audio::codec::decode_opus_file_with_loop(
        "__opus_probe__.opus",
        &aq,
    ));
    let opus_enc_opts = dotrs_audio::codec::OpusEncodeOptions::new()
        .with_application(dotrs_audio::codec::OpusApplication::Audio)
        .with_bitrate_bps(64_000);
    if let Ok(mut oenc) = dotrs_audio::codec::OpusPacketEncoder::create(
        48_000,
        2,
        opus_enc_opts,
        dotrs_audio::codec::CodecQuota::new(),
    ) {
        let pcm_in = [0.0f32; 1_920];
        let mut pkt_out = alloc::vec::Vec::new();
        let _ = black_box(oenc.encode_frame_f32(&pcm_in, &mut pkt_out));
    }
    let ogg_opus_enc_opts = dotrs_audio::codec::OggOpusEncodeOptions::new()
        .with_packet_options(opus_enc_opts)
        .with_loop_start(0)
        .with_loop_length(960);
    let _ = black_box(dotrs_audio::codec::encode_opus_bytes_with_options(
        &codec_wave,
        48_000,
        1,
        &ogg_opus_enc_opts,
        &aq,
    ));
    let _ = black_box(dotrs_audio::codec::encode_opus_file(
        "__opus_enc_probe__.opus",
        &codec_wave,
        48_000,
        1,
        &aq,
    ));
    let alac_cfg = dotrs_audio::codec::AlacConfig::new(48_000, 2, 24).with_frame_length(64);
    let alac_opts = dotrs_audio::codec::AlacEncodeOptions::new().with_frame_length(64);
    if let Ok(mut aenc) = dotrs_audio::codec::AlacPacketEncoder::create(alac_cfg, &alac_opts) {
        let mut apkt = alloc::vec::Vec::new();
        let pcm_alac = [0i32; 16];
        let _ = black_box(aenc.encode_packet_i32(&pcm_alac, &mut apkt));
        if let Ok(mut adec) = dotrs_audio::codec::AlacPacketDecoder::create(
            alac_cfg,
            &dotrs_audio::codec::CodecQuota::new(),
        ) {
            let mut out_alac = [0i32; 16];
            let _ = black_box(adec.decode_packet_i32(&apkt, &mut out_alac));
        }
    }
    let caf_opts = dotrs_audio::codec::CafEncodeOptions::new(48_000, 2)
        .with_alac_bit_depth(24)
        .with_alac_options(alac_opts);
    if let Ok(caf_bytes) = dotrs_audio::codec::encode_caf_bytes_with_options(&codec_wave, &caf_opts)
    {
        let _ = black_box(dotrs_audio::codec::decode_caf_bytes_to_f32(&caf_bytes, &aq));
    }
    let _ = black_box(dotrs_audio::codec::write_caf_file_with_options(
        "__caf_probe__.caf",
        &codec_wave,
        &caf_opts,
    ));
    let m4a_opts = dotrs_audio::codec::M4aEncodeOptions::new(48_000, 2)
        .with_bit_depth(24)
        .with_alac_options(alac_opts);
    if let Ok(m4a_bytes) = dotrs_audio::codec::encode_m4a_bytes_with_options(&codec_wave, &m4a_opts)
    {
        let _ = black_box(dotrs_audio::codec::probe_m4a_bytes_with_quota(
            &m4a_bytes, &aq,
        ));
        let _ = black_box(dotrs_audio::codec::decode_m4a_bytes_to_f32(&m4a_bytes, &aq));
    }
    let _ = black_box(dotrs_audio::codec::write_m4a_file_with_options(
        "__m4a_probe__.m4a",
        &codec_wave,
        &m4a_opts,
    ));
    let mut opt_stream = AudioOutputStream::create(&opts).ok();
    probe_v0112::touch_v0112(&mut opt_stream);
    if let Some(s) = opt_stream.as_mut() {
        s.close();
    }
    let _ = black_box(LINK_ANCHOR(16));
    dotrs::runtime::exit_process(101)
}
