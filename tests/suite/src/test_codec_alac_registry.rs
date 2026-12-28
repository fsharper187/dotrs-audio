//! ALAC / CAF / M4A テストケース登録テーブル（`main.rs` 800 行上限維持用）です。

use alloc::string::String;

use crate::{test_codec_alac_caf, test_codec_alac_core, test_codec_alac_m4a};

pub type TestFn = fn() -> Result<(), String>;

pub const ALAC_TEST_CASES: &[(&str, TestFn)] = &[
    (
        "ALAC Magic Cookie 全形式・異常拒否",
        test_codec_alac_core::test_alac_magic_cookies_and_rejections,
    ),
    (
        "ALAC 16〜32bit 1〜8ch 完全可逆",
        test_codec_alac_core::test_alac_all_depths_channels_and_escape_lossless,
    ),
    (
        "ALAC DSE/FIL スキップ・破損防御",
        test_codec_alac_core::test_alac_dse_fil_and_corrupt_packets,
    ),
    (
        "CAF varint・ALAC/LPCM 往復",
        test_codec_alac_caf::test_caf_varint_alac_and_lpcm_roundtrip,
    ),
    (
        "CAF シーク・EOF(-1)・priming・ファイル",
        test_codec_alac_caf::test_caf_seek_eof_data_priming_and_file_bridge,
    ),
    (
        "CAF 3環境一致ダイジェスト",
        test_codec_alac_caf::test_caf_three_env_deterministic_digests,
    ),
    (
        "M4A 往復・シーク・ファイル",
        test_codec_alac_m4a::test_m4a_roundtrip_seek_and_file_bridge,
    ),
    (
        "M4A 複数トラック・co64・elst・防御",
        test_codec_alac_m4a::test_m4a_multitrack_co64_elst_and_defense,
    ),
    (
        "M4A 3環境一致ダイジェスト",
        test_codec_alac_m4a::test_m4a_three_env_deterministic_digests,
    ),
];
