#[cfg(feature = "fs")]
pub use crate::codec_bridge::decode_audio_file_to_f32;
#[cfg(feature = "codec-aiff")]
pub use crate::codec_bridge::encode_aiff_bytes_with_options;
#[cfg(feature = "codec-au")]
pub use crate::codec_bridge::encode_au_bytes_with_options;
#[cfg(feature = "codec-qoa")]
pub use crate::codec_bridge::encode_qoa_bytes_with_options;
#[cfg(feature = "codec-wav")]
pub use crate::codec_bridge::encode_wav_bytes_with_options;
#[cfg(all(feature = "codec-aiff", feature = "fs"))]
pub use crate::codec_bridge::write_aiff_file_with_options;
#[cfg(all(feature = "codec-au", feature = "fs"))]
pub use crate::codec_bridge::write_au_file_with_options;
#[cfg(all(feature = "codec-qoa", feature = "fs"))]
pub use crate::codec_bridge::write_qoa_file_with_options;
#[cfg(all(feature = "codec-wav", feature = "fs"))]
pub use crate::codec_bridge::write_wav_file_with_options;
pub use crate::codec_bridge::{
    decode_audio_bytes_to_f32, fill_stream_from_decoder, map_codec_error, pump_decoder_to_stream,
    quota_to_codec_quota,
};
#[cfg(feature = "codec-alac")]
pub use crate::codec_bridge::{
    decode_caf_bytes, decode_caf_bytes_to_f32, decode_caf_bytes_to_i32, decode_m4a_bytes,
    decode_m4a_bytes_to_f32, decode_m4a_bytes_to_i32, encode_caf_bytes,
    encode_caf_bytes_with_options, encode_caf_i32_with_options, encode_m4a_bytes,
    encode_m4a_bytes_with_options, encode_m4a_i32_with_options, probe_m4a_bytes_with_quota,
};
#[cfg(all(feature = "codec-alac", feature = "fs"))]
pub use crate::codec_bridge::{
    decode_caf_file, decode_caf_file_to_f32, decode_caf_file_to_i32, decode_m4a_file,
    decode_m4a_file_to_f32, decode_m4a_file_to_i32, encode_caf_file, encode_m4a_file,
    probe_m4a_file_with_quota, write_caf_file_with_options, write_caf_i32_file_with_options,
    write_m4a_file_with_options, write_m4a_i32_file_with_options,
};
#[cfg(feature = "codec-flac")]
pub use crate::codec_bridge::{decode_flac_bytes_to_f32, decode_flac_bytes_to_i32};
#[cfg(all(feature = "codec-flac", feature = "fs"))]
pub use crate::codec_bridge::{decode_flac_file_to_f32, decode_flac_file_to_i32};
#[cfg(feature = "codec-mp3")]
pub use crate::codec_bridge::{decode_mp3_bytes_to_f32, decode_mp3_bytes_with_gapless};
#[cfg(all(feature = "codec-mp3", feature = "fs"))]
pub use crate::codec_bridge::{decode_mp3_file_to_f32, decode_mp3_file_with_gapless};
#[cfg(feature = "codec-opus")]
pub use crate::codec_bridge::{
    decode_opus_bytes_to_f32, decode_opus_bytes_with_loop, encode_opus_bytes,
    encode_opus_bytes_with_options,
};
#[cfg(all(feature = "codec-opus", feature = "fs"))]
pub use crate::codec_bridge::{
    decode_opus_file_to_f32, decode_opus_file_with_loop, encode_opus_file,
    write_opus_file_with_options,
};
#[cfg(feature = "codec-vorbis")]
pub use crate::codec_bridge::{
    decode_vorbis_bytes_to_f32, decode_vorbis_bytes_with_loop, encode_vorbis_bytes,
    encode_vorbis_bytes_with_options,
};
#[cfg(all(feature = "codec-vorbis", feature = "fs"))]
pub use crate::codec_bridge::{
    decode_vorbis_file_to_f32, decode_vorbis_file_with_loop, encode_vorbis_file,
    write_vorbis_file_with_options,
};
#[cfg(feature = "codec-ogg")]
pub use crate::codec_bridge::{
    demux_ogg_bytes_with_quota, mux_ogg_bytes_with_options, probe_ogg_bytes_with_quota,
};
#[cfg(all(feature = "codec-ogg", feature = "fs"))]
pub use crate::codec_bridge::{
    demux_ogg_file_with_quota, probe_ogg_file_with_quota, write_ogg_file_with_options,
};
#[cfg(feature = "codec-flac")]
pub use crate::codec_bridge::{encode_flac_bytes_with_options, encode_flac_i32_with_options};
#[cfg(all(feature = "codec-flac", feature = "fs"))]
pub use crate::codec_bridge::{write_flac_file_with_options, write_flac_i32_file_with_options};
#[cfg(all(feature = "codec-smf", feature = "fs"))]
pub use crate::codec_bridge_smf::{
    convert_smf_bytes_to_wav_file, convert_smf_file_to_wav_file, parse_smf_file_with_quota,
    render_smf_file_to_f32, render_smf_file_with_options, write_smf_file_with_quota,
};
#[cfg(feature = "codec-smf")]
pub use crate::codec_bridge_smf::{
    encode_smf_bytes_with_quota, encode_smf_to_wav_f32, encode_smf_to_wav_pcm16,
    parse_smf_bytes_with_quota, pump_smf_to_stream, render_smf_bytes_to_f32,
    render_smf_bytes_with_options,
};
#[cfg(feature = "codec-wavpack")]
pub use crate::codec_bridge_wavpack::{
    decode_wavpack_bytes, decode_wavpack_bytes_to_f32, decode_wavpack_bytes_to_i32,
    decode_wavpack_bytes_with_correction_to_f32, decode_wavpack_bytes_with_correction_to_i32,
    encode_wavpack_bytes, encode_wavpack_bytes_with_options,
    encode_wavpack_hybrid_pair_bytes_with_options, encode_wavpack_hybrid_pair_i32_with_options,
    encode_wavpack_i32_with_options, pump_wavpack_bytes_to_stream,
};
#[cfg(all(feature = "codec-wavpack", feature = "fs"))]
pub use crate::codec_bridge_wavpack::{
    decode_wavpack_file_to_f32, decode_wavpack_file_to_i32,
    decode_wavpack_files_with_correction_to_f32, decode_wavpack_files_with_correction_to_i32,
    encode_wavpack_file, write_wavpack_file_with_options, write_wavpack_hybrid_files_with_options,
    write_wavpack_hybrid_i32_files_with_options, write_wavpack_i32_file_with_options,
};
#[cfg(feature = "codec-aiff")]
pub use dotrs_audio_codec::{
    AIFC_VERSION_1, AiffDecoder, AiffEncodeOptions, AiffEncoder, IMA4_PACKET_BYTES_PER_CHANNEL,
    IMA4_SAMPLES_PER_PACKET, decode_ieee80_f64, decode_ieee80_sample_rate, encode_aiff_bytes_f32,
    encode_aiff_bytes_f64, encode_aiff_bytes_i16, encode_aiff_bytes_i32, encode_ieee80_f64,
    encode_ieee80_u32,
};
#[cfg(feature = "codec-alac")]
pub use dotrs_audio_codec::{
    ALAC_CHANNEL_LAYOUT_INFO_BYTES, ALAC_DEFAULT_FRAME_LENGTH, ALAC_DEFAULT_KB,
    ALAC_DEFAULT_MAX_RUN, ALAC_DEFAULT_MB, ALAC_DEFAULT_PB, ALAC_MAX_CHANNELS,
    ALAC_MAX_FRAME_LENGTH, ALAC_SPECIFIC_CONFIG_BYTES, AlacBitReader, AlacBitWriter,
    AlacChannelLayoutTag, AlacChannelOrder, AlacConfig, AlacEncodeOptions, AlacPacketDecoder,
    AlacPacketEncoder, BmffBoxHeader, CAF_DESC_CHUNK_BYTES, CAF_LPCM_FLAG_IS_FLOAT,
    CAF_LPCM_FLAG_IS_LITTLE_ENDIAN, CAF_MAGIC, CAF_PAKT_HEADER_BYTES, CAF_VARINT_MAX_BYTES,
    CAF_VERSION, CafAudioDescription, CafDecoder, CafEncodeOptions, CafEncoder, CafOutputEncoding,
    CafPacketTable, ElstEntry, M4A_MAX_BOX_DEPTH, M4aDecoder, M4aEncodeOptions, M4aEncoder,
    M4aTrackInfo, ParsedAudioTrack, ParsedCafContainer, StscEntry, SttsEntry, combine_shifted_lsb,
    decode_caf_bytes_f32, decode_caf_bytes_i16, decode_caf_bytes_i32, decode_caf_i32,
    decode_m4a_bytes_f32, decode_m4a_bytes_i16, decode_m4a_bytes_i32, decode_m4a_i32,
    encode_caf_bytes_f32, encode_caf_bytes_i16, encode_caf_i32, encode_caf_varint_u64,
    encode_m4a_bytes_f32, encode_m4a_bytes_i16, encode_m4a_i32, mix_stereo_pair,
    parse_caf_container, parse_caf_pakt, parse_moov_audio_tracks, probe_m4a_tracks,
    probe_m4a_tracks_core, probe_m4a_tracks_from_bytes, read_box_header, read_caf_varint_u64,
    sign_extend, split_shifted_lsb, standard_slot_to_pcm, unmix_stereo_pair, validate_alac_config,
};
#[cfg(feature = "codec-mp3")]
pub use dotrs_audio_codec::{
    ALIAS_C, COUNT1_A_HCOD, COUNT1_A_HLEN, COUNT1_A_LUT, GranuleInfo, HUFF_LINBITS, HUFF_TAB_INDEX,
    HUFF_TABS, Id3v2SkipResult, ItunSmpbInfo, MP3_BIT_RESERVOIR_BYTES, MP3_DECODER_DELAY,
    MP3_HEADER_BYTES, MPEG1_FRAME_SAMPLES, MPEG2_FRAME_SAMPLES, Mp3BitReader, Mp3BitReservoir,
    Mp3ChannelMode, Mp3ChannelSynthState, Mp3DecodeOptions, Mp3DecodedAudio, Mp3Decoder,
    Mp3FrameHeader, Mp3GaplessInfo, Mp3SideInfo, Mp3SynthTables, Mp3VbrHeaderKind, MpegVersion,
    NR_OF_SFB_BLOCK, PRETAB, SFB_LONG_BOUNDS, SFB_SHORT_BOUNDS, SLEN1_MPEG1, SLEN2_MPEG1,
    ScaleFactors, VbrTagParseResult, alias_cs_ca, apply_alias_reduction, apply_joint_stereo,
    compute_frame_crc16, compute_region_bounds, decode_big_values_pair, decode_count1_quad,
    decode_mp3_bytes_f32, decode_mp3_bytes_f32_with_gapless, decode_mp3_bytes_f64,
    decode_mp3_bytes_i16, decode_mp3_bytes_i32, decode_scalefactors_lsf, decode_scalefactors_mpeg1,
    decode_synchsafe_u32, find_first_sync_in_slice, find_trailing_tag_end,
    hybrid_synthesize_channel, imdct_36_windowed, imdct_short_windowed, is_trailing_tag_prefix,
    is_valid_id3v2_header, mixed_long_lines, mixed_long_sfb_count, mixed_long_subbands,
    mpeg1_is_ratios, parse_side_info, parse_vbr_header_frame, polyphase_synth_step,
    reorder_short_block, requantize_channel, requantize_sample, sample_rate_table_index,
    sfb_long_table, sfb_short_table, skip_leading_id3v2, synth_window_d,
    synthesize_granule_channel,
};
#[cfg(feature = "codec-au")]
pub use dotrs_audio_codec::{
    AU_HEADER_MIN_BYTES, AU_MAGIC, AU_UNKNOWN_SIZE, AuDecoder, AuEncodeOptions, AuEncoder,
    encode_au_bytes_f32, encode_au_bytes_f64, encode_au_bytes_i16, encode_au_bytes_i32,
};
pub use dotrs_audio_codec::{
    AiffContainerMode, AiffSampleEncoding, AuSampleEncoding, AudioDecoder, AudioEncoder,
    AudioStreamInfo, CodecError, CodecErrorKind, CodecQuota, CodecRead, CodecReadSeek, CodecResult,
    CodecSeek, CodecWrite, CodecWriteSeek, ContainerFormat, GUID_W64_RIFF, GUID_W64_WAVE,
    SliceReader, VecWriter, WavContainerMode, WavEncodeOptions, WaveSampleEncoding, decode_all_f32,
    decode_all_f64, decode_all_i16, decode_all_i32, decode_bytes_to_f32, decode_bytes_to_f64,
    decode_bytes_to_i16, decode_bytes_to_i32, open_decoder, open_decoder_from_bytes, probe_bytes,
    probe_container, probe_stream,
};
#[cfg(feature = "codec-vorbis")]
pub use dotrs_audio_codec::{
    CB_FLOOR1_DELTA, CB_RESIDUE_CLASS, CB_RESIDUE_COARSE, CB_RESIDUE_FINE, CB_RESIDUE_MEDIUM,
    EncCodebook, FLOOR1_INVERSE_DB_TABLE, Floor1Encoder, LATTICE_BASE, LATTICE_ENTRIES,
    OggVorbisEncoder, RESIDUE_ENC_PARTITION_SIZE, ResidueEncoder, VORBIS_CODEBOOK_SYNC,
    VORBIS_DEFAULT_BLOCKSIZE_0, VORBIS_DEFAULT_BLOCKSIZE_1, VORBIS_DEFAULT_QUALITY,
    VORBIS_DEFAULT_VENDOR_STRING, VORBIS_ENC_CODEBOOK_COUNT, VORBIS_FLOOR1_MAX_POSTS,
    VORBIS_MAX_ENCODE_CHANNELS, VORBIS_MAX_ENCODE_SAMPLE_RATE, VORBIS_MAX_QUALITY,
    VORBIS_MIN_QUALITY, VORBIS_PACKET_COMMENT, VORBIS_PACKET_IDENTIFICATION, VORBIS_PACKET_SETUP,
    VorbisBitReader, VorbisBitWriter, VorbisBlockMode, VorbisCodebook, VorbisComment,
    VorbisCommentEntry, VorbisCouplingStep, VorbisDecodeOptions, VorbisDecodedAudio, VorbisDecoder,
    VorbisEncodeOptions, VorbisEncoder, VorbisFloor, VorbisFloor0, VorbisFloor1, VorbisIdentHeader,
    VorbisImdct, VorbisLookupType, VorbisLoopInfo, VorbisMapping, VorbisMdct, VorbisMode,
    VorbisOverlapState, VorbisResidue, VorbisResidueType, VorbisSetup, VorbisWindow,
    apply_vorbis_hybrid_window, assign_canonical_codes_msb, build_comment_packet,
    build_encoder_codebooks, build_ident_packet, build_setup_packet, compute_vorbis_window_slope,
    decode_vorbis_bytes_f32, decode_vorbis_bytes_f32_with_loop, decode_vorbis_bytes_f64,
    decode_vorbis_bytes_i16, decode_vorbis_bytes_i32, detect_transient_in_window,
    encode_residue_packet, encode_vorbis_bytes_f32, encode_vorbis_bytes_f64,
    encode_vorbis_bytes_i16, encode_vorbis_bytes_i32, floor1_fold_delta, floor1_quantize_amp_ceil,
    floor1_render_line, floor1_render_point, forward_mdct_reference_f32, imdct_reference_f32,
    lookup1_values, vorbis_float32_pack, vorbis_float32_unpack, vorbis_ilog, vorbis_ilog_u32,
    vorbis_stereo_couple, vorbis_stereo_decouple,
};
#[cfg(feature = "codec-wav")]
pub use dotrs_audio_codec::{
    DEFAULT_IMA_ADPCM_SAMPLES_PER_BLOCK, DEFAULT_MS_ADPCM_COEFFS,
    DEFAULT_MS_ADPCM_SAMPLES_PER_BLOCK, WavDecoder, WavEncoder, encode_wav_bytes_f32,
    encode_wav_bytes_f64, encode_wav_bytes_i16, encode_wav_bytes_i32,
};
#[cfg(feature = "codec-ogg")]
pub use dotrs_audio_codec::{
    DEFAULT_OGG_MAX_PAGE_PAYLOAD_BYTES, DEFAULT_OGG_STREAM_SERIAL, OGG_CAPTURE_PATTERN,
    OGG_CRC32_POLY, OGG_CRC32_TABLE, OGG_GRANULE_UNKNOWN, OGG_MAX_PAGE_BODY_BYTES,
    OGG_MAX_PAGE_BYTES, OGG_MAX_SEGMENT_LEN, OGG_MAX_SEGMENTS, OGG_PAGE_FIXED_HEADER_BYTES,
    OGG_STREAM_STRUCTURE_VERSION, OggBosInfo, OggDemuxOptions, OggDemuxer, OggMuxOptions, OggMuxer,
    OggPacket, OggPage, OggPageFlags, OggPageHeader, OggSeekResult, OggStreamCodec, OggSyncReader,
    compute_ogg_page_crc, demux_ogg_bytes, identify_ogg_bos_payload, mux_ogg_bytes, ogg_crc32,
    ogg_crc32_byte, ogg_crc32_update, parse_ogg_bos_info, probe_ogg_bytes, probe_ogg_header_codec,
    probe_ogg_stream, sync_next_page,
};
#[cfg(feature = "codec-flac")]
pub use dotrs_audio_codec::{
    FLAC_DEFAULT_VENDOR_STRING, FLAC_MAGIC, FLAC_MAX_CHANNELS, FLAC_MAX_METADATA_BLOCK_BYTES,
    FLAC_MAX_SAMPLE_RATE, FLAC_SEEKPOINT_BYTES, FLAC_SEEKPOINT_PLACEHOLDER, FLAC_STREAMINFO_BYTES,
    FlacChannelAssignment, FlacCompressionLevel, FlacDecodeOptions, FlacDecoder, FlacEncodeOptions,
    FlacEncoder, FlacFrameHeader, FlacFrameIndexEntry, FlacMd5, FlacSeekPoint, FlacStereoMode,
    FlacStreamInfo, FlacVorbisComments, decode_flac_bytes_f32, decode_flac_bytes_f64,
    decode_flac_bytes_i16, decode_flac_bytes_i32, decode_flac_i32, decode_flac_i32_with_options,
    encode_flac_bytes_f32, encode_flac_bytes_f64, encode_flac_bytes_i16, encode_flac_bytes_i32,
    encode_flac_i32, flac_crc8, flac_crc8_byte, flac_crc16, flac_crc16_byte,
};
#[cfg(feature = "fs")]
pub use dotrs_audio_codec::{
    FileReader, FileWriter, decode_file_to_f32, open_decoder_from_file, probe_file,
};
#[cfg(feature = "codec-smf")]
pub use dotrs_audio_codec::{
    MidiChannelEvent, SMF_DEFAULT_TEMPO_US_PER_QN, SMF_HEADER_MAGIC, SMF_TRACK_MAGIC, SMF_VLQ_MAX,
    ScheduledMidiEvent, SmfDecodeOptions, SmfDecoder, SmfEventKind, SmfFile, SmfFormat,
    SmfLoopInfo, SmfMetaEvent, SmfTimbreProfile, SmfTimeDivision, SmfTimeline, SmfTrack,
    SmfTrackEvent, TimedSmfEvent, build_smf_timeline, decode_smf_bytes_f32,
    decode_smf_bytes_f32_with_options, decode_smf_bytes_i16, encode_smf_bytes, parse_smf_bytes,
    parse_smf_reader, read_vlq_u32, smf_tick_to_frame_single_tempo, write_smf_to_writer,
    write_vlq_u32,
};
#[cfg(feature = "codec-opus")]
pub use dotrs_audio_codec::{
    OPUS_DEFAULT_MONO_BITRATE_BPS, OPUS_DEFAULT_PRESKIP_48K, OPUS_DEFAULT_SAMPLE_RATE,
    OPUS_DEFAULT_STEREO_BITRATE_BPS, OPUS_DEFAULT_VENDOR_STRING, OPUS_HEAD_MAGIC,
    OPUS_HEAD_MIN_BYTES, OPUS_LOWDELAY_PRESKIP_48K, OPUS_MAX_BITRATE_BPS,
    OPUS_MAX_FRAME_SAMPLES_48K, OPUS_MAX_FRAMES_PER_PACKET, OPUS_MAX_PACKET_SAMPLES_48K,
    OPUS_MIN_BITRATE_BPS, OPUS_PREROLL_SAMPLES_48K, OPUS_TAGS_MAGIC, OggOpusEncodeOptions,
    OggOpusEncoder, OpusApplication, OpusBandwidth, OpusBitrateMode, OpusDecodeOptions,
    OpusDecodedAudio, OpusDecoder, OpusEncodeOptions, OpusFrameDuration, OpusFrameInfo,
    OpusGaplessInfo, OpusHead, OpusLoopInfo, OpusMode, OpusModePolicy, OpusMultistreamDecoder,
    OpusMultistreamEncoder, OpusPacketDecoder, OpusPacketEncoder, OpusPacketToc, OpusParsedPacket,
    OpusRangeEncoder, OpusSampleRate, OpusTagEntry, OpusTags, RangeDecoder, cwrs_encode_pulses,
    cwrs_ncwrs_v, cwrs_unrank_pulses, decode_opus_bytes_f32, decode_opus_bytes_f32_with_loop,
    decode_opus_bytes_f64, decode_opus_bytes_i16, decode_opus_bytes_i32, ec_ilog,
    encode_opus_bytes_f32, encode_opus_bytes_f64, encode_opus_bytes_i16, encode_opus_bytes_i32,
    imdct_celt_fast_f32, imdct_celt_reference_f32, normalize_pvq_pulses, opus_q8_gain_to_linear,
    parse_opus_frame_length, parse_opus_packet, parse_opus_packet_self_delimiting,
    split_multistream_packet,
};
#[cfg(feature = "codec-qoa")]
pub use dotrs_audio_codec::{
    QOA_DEQUANT_TAB, QOA_FILE_HEADER_BYTES, QOA_FRAME_HEADER_BYTES, QOA_FRAME_LEN,
    QOA_INITIAL_WEIGHTS, QOA_LMS_BYTES_PER_CHANNEL, QOA_LMS_LEN, QOA_MAGIC, QOA_MAX_CHANNELS,
    QOA_MAX_SAMPLE_RATE, QOA_RECIPROCAL_TAB, QOA_SCALEFACTOR_TAB, QOA_SLICE_BYTES, QOA_SLICE_LEN,
    QOA_SLICES_PER_FRAME, QoaDecoder, QoaEncodeOptions, QoaEncoder, QoaFrameHeader, QoaLms,
    decode_qoa_bytes_f32, decode_qoa_bytes_f64, decode_qoa_bytes_i16, decode_qoa_bytes_i32,
    encode_qoa_bytes_f32, encode_qoa_bytes_f64, encode_qoa_bytes_i16, encode_qoa_bytes_i32,
    expected_qoa_frame_bytes, pack_qoa_slice, qoa_dequant, qoa_div, qoa_quant, qoa_scalefactor,
    unpack_qoa_slice,
};
#[cfg(feature = "codec-wavpack")]
pub use dotrs_audio_codec::{
    WAVPACK_HEADER_BYTES, WAVPACK_MAGIC, WAVPACK_STANDARD_SAMPLE_RATES,
    WAVPACK_TOTAL_SAMPLES_UNKNOWN, WAVPACK_VERSION_ENCODE, WAVPACK_VERSION_MAX,
    WAVPACK_VERSION_MIN, WavPackBlockHeader, WavPackCompressionLevel, WavPackCorrectionDecoder,
    WavPackDecoder, WavPackEncodeMode, WavPackEncodeOptions, WavPackEncoder,
    WavPackHybridPairEncoder, WavPackSampleFormat, decode_wavpack_bytes_f32,
    decode_wavpack_bytes_i16, decode_wavpack_bytes_i32, decode_wavpack_i32, decode_wavpack_raw_f32,
    decode_wavpack_with_correction_f32, decode_wavpack_with_correction_i32,
    encode_wavpack_bytes_f32, encode_wavpack_bytes_i16, encode_wavpack_bytes_i32,
    encode_wavpack_hybrid_pair_f32, encode_wavpack_hybrid_pair_i32, encode_wavpack_i32,
    encode_wavpack_raw_f32, wavpack_crc_init, wavpack_crc_update,
};
#[cfg(any(feature = "codec-aiff", feature = "codec-au", feature = "codec-wav"))]
pub use dotrs_audio_codec::{alaw_decode_i16, alaw_encode_i16, mulaw_decode_i16, mulaw_encode_i16};
#[cfg(all(feature = "codec-alac", feature = "fs"))]
pub use dotrs_audio_codec::{
    decode_caf_file_f32, decode_caf_file_i32, decode_m4a_file_f32, decode_m4a_file_i32,
    probe_m4a_tracks_from_file, write_caf_file_f32, write_caf_file_i32, write_m4a_file_f32,
    write_m4a_file_i32,
};
#[cfg(all(feature = "codec-flac", feature = "fs"))]
pub use dotrs_audio_codec::{
    decode_flac_file_f32, decode_flac_file_i16, decode_flac_file_i32, write_flac_file_f32,
    write_flac_file_f64, write_flac_file_i16, write_flac_file_i32,
};
#[cfg(all(feature = "codec-mp3", feature = "fs"))]
pub use dotrs_audio_codec::{decode_mp3_file_f32, decode_mp3_file_f32_with_gapless};
#[cfg(all(feature = "codec-opus", feature = "fs"))]
pub use dotrs_audio_codec::{
    decode_opus_file_f32, decode_opus_file_f32_with_loop, write_opus_file_f32, write_opus_file_i16,
};
#[cfg(all(feature = "codec-smf", feature = "fs"))]
pub use dotrs_audio_codec::{
    decode_smf_file_f32, decode_smf_file_f32_with_options, parse_smf_file, write_smf_file,
};
#[cfg(all(feature = "codec-vorbis", feature = "fs"))]
pub use dotrs_audio_codec::{
    decode_vorbis_file_f32, decode_vorbis_file_f32_with_loop, write_vorbis_file_f32,
    write_vorbis_file_i16,
};
#[cfg(all(feature = "codec-wavpack", feature = "fs"))]
pub use dotrs_audio_codec::{
    decode_wavpack_file_f32, decode_wavpack_file_i32, decode_wavpack_files_with_correction_f32,
    decode_wavpack_files_with_correction_i32, write_wavpack_file_f32, write_wavpack_file_i32,
    write_wavpack_hybrid_files_f32, write_wavpack_hybrid_files_i32,
};
#[cfg(all(feature = "codec-ogg", feature = "fs"))]
pub use dotrs_audio_codec::{demux_ogg_file, probe_ogg_file, write_ogg_file};
#[cfg(all(feature = "codec-aiff", feature = "fs"))]
pub use dotrs_audio_codec::{
    write_aiff_file_f32, write_aiff_file_f64, write_aiff_file_i16, write_aiff_file_i32,
};
#[cfg(all(feature = "codec-au", feature = "fs"))]
pub use dotrs_audio_codec::{
    write_au_file_f32, write_au_file_f64, write_au_file_i16, write_au_file_i32,
};
#[cfg(all(feature = "codec-qoa", feature = "fs"))]
pub use dotrs_audio_codec::{
    write_qoa_file_f32, write_qoa_file_f64, write_qoa_file_i16, write_qoa_file_i32,
};
#[cfg(all(feature = "codec-wav", feature = "fs"))]
pub use dotrs_audio_codec::{
    write_wav_file_f32, write_wav_file_f64, write_wav_file_i16, write_wav_file_i32,
};
