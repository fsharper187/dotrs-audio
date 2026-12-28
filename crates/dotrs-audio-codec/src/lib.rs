#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

#[cfg(feature = "aiff")]
pub use aiff::{
    AIFC_VERSION_1, AiffDecoder, AiffEncodeOptions, AiffEncoder, IMA4_PACKET_BYTES_PER_CHANNEL,
    IMA4_SAMPLES_PER_PACKET, decode_ieee80_f64, decode_ieee80_sample_rate, encode_aiff_bytes_f32,
    encode_aiff_bytes_f64, encode_aiff_bytes_i16, encode_aiff_bytes_i32, encode_ieee80_f64,
    encode_ieee80_u32,
};
#[cfg(all(feature = "aiff", feature = "fs"))]
pub use aiff::{
    write_aiff_file_f32, write_aiff_file_f64, write_aiff_file_i16, write_aiff_file_i32,
};
#[cfg(feature = "alac")]
pub use alac::{
    ALAC_CHANNEL_LAYOUT_INFO_BYTES, ALAC_DEFAULT_FRAME_LENGTH, ALAC_DEFAULT_KB,
    ALAC_DEFAULT_MAX_RUN, ALAC_DEFAULT_MB, ALAC_DEFAULT_PB, ALAC_MAX_CHANNELS,
    ALAC_MAX_FRAME_LENGTH, ALAC_SPECIFIC_CONFIG_BYTES, AlacBitReader, AlacBitWriter,
    AlacChannelLayoutTag, AlacChannelOrder, AlacConfig, AlacEncodeOptions, AlacPacketDecoder,
    AlacPacketEncoder, combine_shifted_lsb, mix_stereo_pair, sign_extend, split_shifted_lsb,
    standard_slot_to_pcm, unmix_stereo_pair, validate_alac_config,
};
#[cfg(feature = "au")]
pub use au::{
    AU_HEADER_MIN_BYTES, AU_MAGIC, AU_UNKNOWN_SIZE, AuDecoder, AuEncodeOptions, AuEncoder,
    encode_au_bytes_f32, encode_au_bytes_f64, encode_au_bytes_i16, encode_au_bytes_i32,
};
#[cfg(all(feature = "au", feature = "fs"))]
pub use au::{write_au_file_f32, write_au_file_f64, write_au_file_i16, write_au_file_i32};
#[cfg(feature = "alac")]
pub use caf::{
    CAF_DESC_CHUNK_BYTES, CAF_LPCM_FLAG_IS_FLOAT, CAF_LPCM_FLAG_IS_LITTLE_ENDIAN, CAF_MAGIC,
    CAF_PAKT_HEADER_BYTES, CAF_VARINT_MAX_BYTES, CAF_VERSION, CafAudioDescription, CafDecoder,
    CafEncodeOptions, CafEncoder, CafOutputEncoding, CafPacketTable, ParsedCafContainer,
    decode_caf_bytes_f32, decode_caf_bytes_i16, decode_caf_bytes_i32, decode_caf_i32,
    encode_caf_bytes_f32, encode_caf_bytes_i16, encode_caf_i32, encode_caf_varint_u64,
    parse_caf_container, parse_caf_pakt, read_caf_varint_u64,
};
#[cfg(all(feature = "alac", feature = "fs"))]
pub use caf::{decode_caf_file_f32, decode_caf_file_i32, write_caf_file_f32, write_caf_file_i32};
pub use error::{CodecError, CodecErrorKind, CodecResult};
#[cfg(feature = "flac")]
pub use flac::{
    FLAC_DEFAULT_VENDOR_STRING, FLAC_MAGIC, FLAC_MAX_CHANNELS, FLAC_MAX_METADATA_BLOCK_BYTES,
    FLAC_MAX_SAMPLE_RATE, FLAC_SEEKPOINT_BYTES, FLAC_SEEKPOINT_PLACEHOLDER, FLAC_STREAMINFO_BYTES,
    FlacChannelAssignment, FlacCompressionLevel, FlacDecodeOptions, FlacDecoder, FlacEncodeOptions,
    FlacEncoder, FlacFrameHeader, FlacFrameIndexEntry, FlacMd5, FlacSeekPoint, FlacStereoMode,
    FlacStreamInfo, FlacVorbisComments, decode_flac_bytes_f32, decode_flac_bytes_f64,
    decode_flac_bytes_i16, decode_flac_bytes_i32, decode_flac_i32, decode_flac_i32_with_options,
    encode_flac_bytes_f32, encode_flac_bytes_f64, encode_flac_bytes_i16, encode_flac_bytes_i32,
    encode_flac_i32, flac_crc8, flac_crc8_byte, flac_crc16, flac_crc16_byte,
};
#[cfg(all(feature = "flac", feature = "fs"))]
pub use flac::{
    decode_flac_file_f32, decode_flac_file_i16, decode_flac_file_i32, write_flac_file_f32,
    write_flac_file_f64, write_flac_file_i16, write_flac_file_i32,
};
#[cfg(any(feature = "aiff", feature = "au", feature = "wav"))]
pub use g711::{alaw_decode_i16, alaw_encode_i16, mulaw_decode_i16, mulaw_encode_i16};
pub use io::{
    CodecRead, CodecReadSeek, CodecSeek, CodecWrite, CodecWriteSeek, SliceReader, VecWriter,
};
#[cfg(feature = "fs")]
pub use io::{FileReader, FileWriter};
#[cfg(feature = "alac")]
pub use m4a::{
    BmffBoxHeader, ElstEntry, M4A_MAX_BOX_DEPTH, M4aDecoder, M4aEncodeOptions, M4aEncoder,
    M4aTrackInfo, ParsedAudioTrack, StscEntry, SttsEntry, decode_m4a_bytes_f32,
    decode_m4a_bytes_i16, decode_m4a_bytes_i32, decode_m4a_i32, encode_m4a_bytes_f32,
    encode_m4a_bytes_i16, encode_m4a_i32, parse_moov_audio_tracks, probe_m4a_tracks,
    probe_m4a_tracks_core, probe_m4a_tracks_from_bytes, read_box_header,
};
#[cfg(all(feature = "alac", feature = "fs"))]
pub use m4a::{
    decode_m4a_file_f32, decode_m4a_file_i32, probe_m4a_tracks_from_file, write_m4a_file_f32,
    write_m4a_file_i32,
};
#[cfg(feature = "mp3")]
pub use mp3::{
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
#[cfg(all(feature = "mp3", feature = "fs"))]
pub use mp3::{decode_mp3_file_f32, decode_mp3_file_f32_with_gapless};
#[cfg(feature = "ogg")]
pub use ogg::{
    DEFAULT_OGG_MAX_PAGE_PAYLOAD_BYTES, DEFAULT_OGG_STREAM_SERIAL, OGG_CAPTURE_PATTERN,
    OGG_CRC32_POLY, OGG_CRC32_TABLE, OGG_GRANULE_UNKNOWN, OGG_MAX_PAGE_BODY_BYTES,
    OGG_MAX_PAGE_BYTES, OGG_MAX_SEGMENT_LEN, OGG_MAX_SEGMENTS, OGG_PAGE_FIXED_HEADER_BYTES,
    OGG_STREAM_STRUCTURE_VERSION, OggBosInfo, OggDemuxOptions, OggDemuxer, OggMuxOptions, OggMuxer,
    OggPacket, OggPage, OggPageFlags, OggPageHeader, OggSeekResult, OggStreamCodec, OggSyncReader,
    compute_ogg_page_crc, demux_ogg_bytes, identify_ogg_bos_payload, mux_ogg_bytes, ogg_crc32,
    ogg_crc32_byte, ogg_crc32_update, parse_ogg_bos_info, sync_next_page,
};
#[cfg(all(feature = "ogg", feature = "fs"))]
pub use ogg::{demux_ogg_file, write_ogg_file};
#[cfg(feature = "opus")]
pub use opus::{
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
#[cfg(all(feature = "opus", feature = "fs"))]
pub use opus::{
    decode_opus_file_f32, decode_opus_file_f32_with_loop, write_opus_file_f32, write_opus_file_i16,
};
#[cfg(all(feature = "ogg", feature = "fs"))]
pub use probe::probe_ogg_file;
pub use probe::{
    GUID_W64_RIFF, GUID_W64_WAVE, decode_bytes_to_f32, decode_bytes_to_f64, decode_bytes_to_i16,
    decode_bytes_to_i32, open_decoder, open_decoder_from_bytes, probe_bytes, probe_container,
    probe_stream,
};
#[cfg(feature = "fs")]
pub use probe::{decode_file_to_f32, open_decoder_from_file, probe_file};
#[cfg(feature = "ogg")]
pub use probe::{probe_ogg_bytes, probe_ogg_header_codec, probe_ogg_stream};
#[cfg(feature = "qoa")]
pub use qoa::{
    QOA_DEQUANT_TAB, QOA_FILE_HEADER_BYTES, QOA_FRAME_HEADER_BYTES, QOA_FRAME_LEN,
    QOA_INITIAL_WEIGHTS, QOA_LMS_BYTES_PER_CHANNEL, QOA_LMS_LEN, QOA_MAGIC, QOA_MAX_CHANNELS,
    QOA_MAX_SAMPLE_RATE, QOA_RECIPROCAL_TAB, QOA_SCALEFACTOR_TAB, QOA_SLICE_BYTES, QOA_SLICE_LEN,
    QOA_SLICES_PER_FRAME, QoaDecoder, QoaEncodeOptions, QoaEncoder, QoaFrameHeader, QoaLms,
    decode_qoa_bytes_f32, decode_qoa_bytes_f64, decode_qoa_bytes_i16, decode_qoa_bytes_i32,
    encode_qoa_bytes_f32, encode_qoa_bytes_f64, encode_qoa_bytes_i16, encode_qoa_bytes_i32,
    expected_qoa_frame_bytes, pack_qoa_slice, qoa_dequant, qoa_div, qoa_quant, qoa_scalefactor,
    unpack_qoa_slice,
};
#[cfg(all(feature = "qoa", feature = "fs"))]
pub use qoa::{write_qoa_file_f32, write_qoa_file_f64, write_qoa_file_i16, write_qoa_file_i32};
pub use quota::CodecQuota;
#[cfg(feature = "smf")]
pub use smf::{
    MidiChannelEvent, SMF_DEFAULT_TEMPO_US_PER_QN, SMF_HEADER_MAGIC, SMF_TRACK_MAGIC, SMF_VLQ_MAX,
    ScheduledMidiEvent, SmfDecodeOptions, SmfDecoder, SmfEventKind, SmfFile, SmfFormat,
    SmfLoopInfo, SmfMetaEvent, SmfTimbreProfile, SmfTimeDivision, SmfTimeline, SmfTrack,
    SmfTrackEvent, TimedSmfEvent, build_smf_timeline, decode_smf_bytes_f32,
    decode_smf_bytes_f32_with_options, decode_smf_bytes_i16, encode_smf_bytes, parse_smf_bytes,
    parse_smf_reader, read_vlq_u32, smf_tick_to_frame_single_tempo, write_smf_to_writer,
    write_vlq_u32,
};
#[cfg(all(feature = "smf", feature = "fs"))]
pub use smf::{
    decode_smf_file_f32, decode_smf_file_f32_with_options, parse_smf_file, write_smf_file,
};
pub use traits::{
    AudioDecoder, AudioEncoder, decode_all_f32, decode_all_f64, decode_all_i16, decode_all_i32,
};
pub use types::{
    AiffContainerMode, AiffSampleEncoding, AuSampleEncoding, AudioStreamInfo, ContainerFormat,
    WavContainerMode, WavEncodeOptions, WaveSampleEncoding,
};
#[cfg(feature = "vorbis")]
pub use vorbis::{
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
#[cfg(all(feature = "vorbis", feature = "fs"))]
pub use vorbis::{
    decode_vorbis_file_f32, decode_vorbis_file_f32_with_loop, write_vorbis_file_f32,
    write_vorbis_file_i16,
};
#[cfg(feature = "wav")]
pub use wav::{
    DEFAULT_IMA_ADPCM_SAMPLES_PER_BLOCK, DEFAULT_MS_ADPCM_COEFFS,
    DEFAULT_MS_ADPCM_SAMPLES_PER_BLOCK, WavDecoder, WavEncoder, encode_wav_bytes_f32,
    encode_wav_bytes_f64, encode_wav_bytes_i16, encode_wav_bytes_i32,
};
#[cfg(all(feature = "wav", feature = "fs"))]
pub use wav::{write_wav_file_f32, write_wav_file_f64, write_wav_file_i16, write_wav_file_i32};
#[cfg(feature = "wavpack")]
pub use wavpack::{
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
#[cfg(all(feature = "wavpack", feature = "fs"))]
pub use wavpack::{
    decode_wavpack_file_f32, decode_wavpack_file_i32, decode_wavpack_files_with_correction_f32,
    decode_wavpack_files_with_correction_i32, write_wavpack_file_f32, write_wavpack_file_i32,
    write_wavpack_hybrid_files_f32, write_wavpack_hybrid_files_i32,
};

#[cfg(feature = "aiff")]
pub mod aiff;
#[cfg(feature = "alac")]
pub mod alac;
#[cfg(feature = "au")]
pub mod au;
#[cfg(feature = "alac")]
pub mod caf;
pub mod error;
#[cfg(feature = "flac")]
pub mod flac;
#[cfg(any(feature = "aiff", feature = "au", feature = "wav"))]
pub mod g711;
pub mod io;
#[cfg(feature = "alac")]
pub mod m4a;
#[cfg(feature = "mp3")]
pub mod mp3;
#[cfg(feature = "ogg")]
pub mod ogg;
#[cfg(feature = "opus")]
pub mod opus;
#[cfg(any(
    feature = "aiff",
    feature = "alac",
    feature = "au",
    feature = "flac",
    feature = "mp3",
    feature = "ogg",
    feature = "opus",
    feature = "qoa",
    feature = "smf",
    feature = "vorbis",
    feature = "wav",
    feature = "wavpack"
))]
pub mod pcm;
pub mod probe;
#[cfg(feature = "qoa")]
pub mod qoa;
pub mod quota;
#[cfg(feature = "smf")]
pub mod smf;
pub mod traits;
pub mod types;
#[cfg(feature = "vorbis")]
pub mod vorbis;
#[cfg(feature = "wav")]
pub mod wav;
#[cfg(feature = "wavpack")]
pub mod wavpack;

#[cfg(any(feature = "aiff", feature = "wav"))]
mod ima_core;
mod probe_mpeg;
