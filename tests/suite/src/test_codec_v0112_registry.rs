//! `v0.1.12`（WavPack ＆ SMF ＋ 内蔵シンセ）テストケース登録テーブルです（`main.rs` 800 行上限維持用）。

use alloc::string::String;

use crate::{
    test_codec_smf_parser, test_codec_smf_synth, test_codec_wavpack_core, test_codec_wavpack_hybrid,
};

pub type TestFn = fn() -> Result<(), String>;

pub const V0112_TEST_CASES: &[(&str, TestFn)] = &[
    (
        "WavPack 可逆 8/16/24/32-bit & f32",
        test_codec_wavpack_core::test_wavpack_lossless_depths_and_float32,
    ),
    (
        "WavPack FALSE_STEREO/多ch/カスタムレート/シーク",
        test_codec_wavpack_core::test_wavpack_channels_levels_custom_rate_and_seek,
    ),
    (
        "WavPack 異常系/CRC/DSD/クォータ防御",
        test_codec_wavpack_core::test_wavpack_corrupt_dsd_and_quota_defense,
    ),
    (
        "WavPack 可逆 3環境一致ダイジェスト",
        test_codec_wavpack_core::test_wavpack_three_env_deterministic_digests,
    ),
    (
        "WavPack Hybrid .wv 単体SNR & .wvc 完全可逆",
        test_codec_wavpack_hybrid::test_wavpack_hybrid_lossy_and_wvc_exact,
    ),
    (
        "WavPack Hybrid 同期シーク & 不整合拒否",
        test_codec_wavpack_hybrid::test_wavpack_hybrid_seek_and_mismatch_defense,
    ),
    (
        "WavPack Hybrid 3環境一致ダイジェスト",
        test_codec_wavpack_hybrid::test_wavpack_hybrid_three_env_deterministic_digests,
    ),
    (
        "SMF Format 0/1・VLQ・テンポ・SMPTE往復",
        test_codec_smf_parser::test_smf_format01_vlq_and_roundtrip,
    ),
    (
        "SMF Running Status・Meta/SysExリセット規約",
        test_codec_smf_parser::test_smf_running_status_sysex_reset_and_compat,
    ),
    (
        "SMF Midi-bomb・異常系・Format2防御",
        test_codec_smf_parser::test_smf_malicious_and_midi_bomb_defense,
    ),
    (
        "SMF シンセ音色・Ch.10ハイハットチョーク",
        test_codec_smf_synth::test_smf_synth_profiles_programs_and_hihat_choke,
    ),
    (
        "SMF CC/パン/サステイン/PitchBend/CC120",
        test_codec_smf_synth::test_smf_controllers_pan_sustain_pitchbend,
    ),
    (
        "SMF シーク・Stream・WAV・3環境ダイジェスト",
        test_codec_smf_synth::test_smf_seek_stream_wav_and_three_env_digests,
    ),
];
