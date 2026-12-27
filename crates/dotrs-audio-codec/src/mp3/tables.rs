//! 全 9 サンプルレート `sfb` 境界・LSF パーティション表・IS / Alias Reduction 定数群です。

use dotrs::System::MathF;

use crate::mp3::header::MpegVersion;

/// 全 9 サンプルレートの Long ブロック `sfb` 累積境界表です。
pub const SFB_LONG_BOUNDS: [[u16; 23]; 9] = [
    // 0: 44100 Hz (MPEG-1)
    [
        0, 4, 8, 12, 16, 20, 24, 30, 36, 44, 52, 62, 74, 90, 110, 134, 162, 196, 238, 288, 342,
        418, 576,
    ],
    // 1: 48000 Hz (MPEG-1)
    [
        0, 4, 8, 12, 16, 20, 24, 30, 36, 42, 50, 60, 72, 88, 106, 128, 156, 190, 230, 276, 330,
        384, 576,
    ],
    // 2: 32000 Hz (MPEG-1)
    [
        0, 4, 8, 12, 16, 20, 24, 30, 36, 44, 54, 66, 82, 102, 126, 156, 194, 240, 296, 364, 448,
        550, 576,
    ],
    // 3: 22050 Hz (MPEG-2)
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 116, 140, 168, 200, 238, 284, 336, 396, 464,
        522, 576,
    ],
    // 4: 24000 Hz (MPEG-2)
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 114, 136, 162, 194, 232, 278, 332, 394, 464,
        540, 576,
    ],
    // 5: 16000 Hz (MPEG-2)
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 116, 140, 168, 200, 238, 284, 336, 396, 464,
        522, 576,
    ],
    // 6: 11025 Hz (MPEG-2.5)
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 116, 140, 168, 200, 238, 284, 336, 396, 464,
        522, 576,
    ],
    // 7: 12000 Hz (MPEG-2.5)
    [
        0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 116, 140, 168, 200, 238, 284, 336, 396, 464,
        522, 576,
    ],
    // 8: 8000 Hz (MPEG-2.5)
    [
        0, 12, 24, 36, 48, 60, 72, 88, 108, 132, 160, 192, 232, 280, 336, 400, 476, 566, 568, 570,
        572, 574, 576,
    ],
];

/// 全 9 サンプルレートの Short ブロック単一窓 `sfb` 累積境界表です。
pub const SFB_SHORT_BOUNDS: [[u16; 14]; 9] = [
    // 0: 44100 Hz (MPEG-1)
    [0, 4, 8, 12, 16, 22, 30, 40, 52, 66, 84, 106, 136, 192],
    // 1: 48000 Hz (MPEG-1)
    [0, 4, 8, 12, 16, 22, 28, 38, 50, 64, 80, 100, 126, 192],
    // 2: 32000 Hz (MPEG-1)
    [0, 4, 8, 12, 16, 22, 30, 42, 58, 78, 104, 138, 180, 192],
    // 3: 22050 Hz (MPEG-2)
    [0, 4, 8, 12, 18, 24, 32, 42, 56, 74, 100, 132, 174, 192],
    // 4: 24000 Hz (MPEG-2)
    [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 136, 180, 192],
    // 5: 16000 Hz (MPEG-2)
    [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 134, 174, 192],
    // 6: 11025 Hz (MPEG-2.5)
    [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 134, 174, 192],
    // 7: 12000 Hz (MPEG-2.5)
    [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 134, 174, 192],
    // 8: 8000 Hz (MPEG-2.5)
    [0, 8, 16, 24, 36, 52, 72, 96, 124, 160, 162, 164, 166, 192],
];

/// MPEG-1 `scalefac_compress` から引く `slen1` ビット幅表です。
pub const SLEN1_MPEG1: [u8; 16] = [0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4];

/// MPEG-1 `scalefac_compress` から引く `slen2` ビット幅表です。
pub const SLEN2_MPEG1: [u8; 16] = [0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3];

/// ISO/IEC 11172-3 プリエンファシステーブル `pretab` です。
pub const PRETAB: [u8; 22] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0,
];

/// ISO/IEC 13818-3 §2.4.3.2 の LSF スケールファクタパーティション表 `[row][block_kind][part]` です。
///
/// - `row`: 0..3 通常モード、3..6 Intensity Stereo 右チャンネルモード
/// - `block_kind`: 0=Long (合計21), 1=Short 非Mixed (合計36), 2=Mixed (合計33)
pub const NR_OF_SFB_BLOCK: [[[u8; 4]; 3]; 6] = [
    [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]],
    [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
    [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
    [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
    [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
    [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
];

/// ISO/IEC 11172-3 Annex B Table B.9 アンチエイリアス係数 `c_i` です。
pub const ALIAS_C: [f32; 8] = [
    -0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037,
];

/// MPEG バージョンとサンプルレートからテーブル番号（`0..9`）を返します。
pub const fn sample_rate_table_index(version: MpegVersion, sample_rate: u32) -> Option<usize> {
    match (version, sample_rate) {
        (MpegVersion::Mpeg1, 44_100) => Some(0),
        (MpegVersion::Mpeg1, 48_000) => Some(1),
        (MpegVersion::Mpeg1, 32_000) => Some(2),
        (MpegVersion::Mpeg2, 22_050) => Some(3),
        (MpegVersion::Mpeg2, 24_000) => Some(4),
        (MpegVersion::Mpeg2, 16_000) => Some(5),
        (MpegVersion::Mpeg2_5, 11_025) => Some(6),
        (MpegVersion::Mpeg2_5, 12_000) => Some(7),
        (MpegVersion::Mpeg2_5, 8_000) => Some(8),
        _ => None,
    }
}

/// Long ブロックの `sfb` 累積境界スライスを返します。
pub fn sfb_long_table(sr_idx: usize) -> Option<&'static [u16; 23]> {
    SFB_LONG_BOUNDS.get(sr_idx)
}

/// Short ブロックの単一窓 `sfb` 累積境界スライスを返します。
pub fn sfb_short_table(sr_idx: usize) -> Option<&'static [u16; 14]> {
    SFB_SHORT_BOUNDS.get(sr_idx)
}

/// Mixed block における Long 領域の `sfb` 個数（MPEG-1: 8, LSF: 6）を返します。
pub const fn mixed_long_sfb_count(version: MpegVersion) -> usize {
    match version {
        MpegVersion::Mpeg1 => 8,
        MpegVersion::Mpeg2 | MpegVersion::Mpeg2_5 => 6,
    }
}

/// Mixed block における Long 領域の周波数線数を返します（8000 Hz は 72、他は 36）。
pub fn mixed_long_lines(sr_idx: usize, version: MpegVersion) -> usize {
    let idx = mixed_long_sfb_count(version);
    SFB_LONG_BOUNDS
        .get(sr_idx)
        .and_then(|t| t.get(idx))
        .copied()
        .unwrap_or(36) as usize
}

/// Mixed block における Long 領域のサブバンド数を返します（8000 Hz は 4、他は 2）。
pub fn mixed_long_subbands(sr_idx: usize, version: MpegVersion) -> usize {
    mixed_long_lines(sr_idx, version) / 18
}

/// Table B.9 からアンチエイリアスバタフライ係数 `(cs, ca)` を 0 ULP 決定論生成します。
pub fn alias_cs_ca() -> [(f32, f32); 8] {
    let mut out = [(0.0f32, 0.0f32); 8];
    for (dst, &c) in out.iter_mut().zip(ALIAS_C.iter()) {
        let denom = MathF::sqrt(1.0f32 + c * c);
        *dst = (1.0f32 / denom, c / denom);
    }
    out
}

/// MPEG-1 Intensity Stereo の比率ペア `(c_l, c_r)`（`is_pos = 0..=6`）を NaN なしで生成します。
pub fn mpeg1_is_ratios() -> [(f32, f32); 7] {
    let pi = core::f32::consts::PI;
    let mut out = [(0.0f32, 0.0f32); 7];
    for (is_pos, dst) in out.iter_mut().enumerate() {
        let (s, c) = MathF::sin_cos((is_pos as f32) * (pi / 12.0f32));
        let sum = s + c;
        if sum == 0.0f32 {
            *dst = (0.0f32, 1.0f32);
        } else {
            *dst = (s / sum, c / sum);
        }
    }
    out
}
