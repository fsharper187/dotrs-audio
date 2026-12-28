//! RFC 6716 §4.2 SILK iCDF・ゲイン・ピッチ・LTP・シェル符号化定数テーブルです。
//!
//! 全テーブルは静的 `static` 配列で保持し、直接添字を使わず `.get(...)` 経由で参照します。

/// SILK ステレオ予測インデックス粗値 iCDF（RFC 6716 Table 8）。
pub(crate) static SILK_STEREO_PRED_JOINT_ICDF: [u8; 25] = [
    249, 247, 246, 241, 234, 224, 211, 198, 179, 161, 141, 118, 92, 71, 56, 42, 33, 25, 19, 14, 10,
    7, 5, 2, 0,
];

/// SILK ステレオ予測微細値（0..3）一様 iCDF。
pub(crate) static SILK_UNIFORM3_ICDF: [u8; 3] = [171, 85, 0];
/// SILK 4 値一様 iCDF。
pub(crate) static SILK_UNIFORM4_ICDF: [u8; 4] = [192, 128, 64, 0];
/// SILK 6 値一様 iCDF。
pub(crate) static SILK_UNIFORM6_ICDF: [u8; 6] = [213, 171, 128, 85, 43, 0];
/// SILK 8 値一様 iCDF。
pub(crate) static SILK_UNIFORM8_ICDF: [u8; 8] = [224, 192, 160, 128, 96, 64, 32, 0];

/// SILK ステレオ Mid-Only フラグ iCDF（RFC 6716 Table 9）。
pub(crate) static SILK_STEREO_ONLY_CODE_MID_ICDF: [u8; 2] = [64, 0];

/// SILK ステレオ予測量子化レベル表（Q13）。
pub(crate) static SILK_STEREO_PRED_QUANT_Q13: [i16; 16] = [
    -13_107, -10_486, -8_192, -6_226, -4_588, -3_277, -2_130, -1_147, -328, 328, 1_147, 2_130,
    3_277, 4_588, 6_226, 8_192,
];

/// SILK 独立対数ゲイン上位 3 bit（0..7）iCDF（Unvoiced / Voiced）。
pub(crate) static SILK_GAIN_ICDF_UNVOICED: [u8; 8] = [250, 232, 198, 145, 88, 42, 14, 0];
pub(crate) static SILK_GAIN_ICDF_VOICED: [u8; 8] = [248, 224, 184, 128, 72, 34, 12, 0];

/// SILK 差分ゲイン（0..40、中央 = 10）iCDF。
pub(crate) static SILK_DELTA_GAIN_ICDF: [u8; 41] = [
    255, 254, 253, 252, 251, 249, 247, 244, 240, 234, 224, 206, 178, 142, 104, 72, 50, 35, 25, 19,
    15, 12, 10, 9, 8, 7, 6, 5, 4, 4, 3, 3, 2, 2, 2, 1, 1, 1, 1, 1, 0,
];

/// SILK ピッチラグ絶対値上位 iCDF（0..31）。
pub(crate) static SILK_PITCH_LAG_ICDF: [u8; 32] = [
    248, 240, 232, 224, 215, 206, 197, 188, 179, 170, 161, 152, 143, 134, 125, 116, 107, 98, 89,
    80, 72, 64, 56, 48, 41, 34, 28, 22, 17, 12, 6, 0,
];

/// SILK ピッチラグ差分 iCDF（0..33、中央 = 17）。
pub(crate) static SILK_PITCH_DELTA_ICDF: [u8; 21] = [
    254, 252, 249, 245, 239, 230, 216, 194, 160, 120, 82, 50, 30, 18, 11, 7, 5, 3, 2, 1, 0,
];

/// SILK ピッチコンター iCDF（NB 10ms=3, NB 20ms=11, WB 10ms=12, WB 20ms=34）。
pub(crate) static SILK_PITCH_CONTOUR_NB_10MS_ICDF: [u8; 3] = [168, 64, 0];
pub(crate) static SILK_PITCH_CONTOUR_NB_20MS_ICDF: [u8; 11] =
    [236, 208, 180, 152, 124, 96, 72, 52, 34, 16, 0];
pub(crate) static SILK_PITCH_CONTOUR_10MS_ICDF: [u8; 12] =
    [238, 216, 192, 166, 140, 114, 88, 66, 46, 28, 14, 0];
pub(crate) static SILK_PITCH_CONTOUR_ICDF: [u8; 34] = [
    251, 246, 240, 234, 227, 219, 210, 200, 190, 179, 168, 156, 144, 132, 120, 108, 96, 85, 74, 64,
    55, 47, 40, 34, 28, 23, 19, 15, 12, 9, 7, 5, 2, 0,
];

/// SILK ピッチコンター差分ベクトル（20ms 4 サブフレーム, 10ms 2 サブフレーム）。
pub(crate) static SILK_CB_LAGS_STAGE3_20MS: [[i8; 4]; 34] = [
    [0, 0, 0, 0],
    [-1, -1, 0, 0],
    [0, 0, 1, 1],
    [-2, -1, 0, 1],
    [1, 1, 0, 0],
    [0, 0, -1, -1],
    [2, 1, 0, -1],
    [-1, 0, 0, 1],
    [1, 0, 0, -1],
    [-2, -1, 0, 0],
    [0, 0, 1, 2],
    [2, 1, 0, 0],
    [0, 0, -1, -2],
    [-3, -2, -1, 0],
    [0, 1, 2, 3],
    [3, 2, 1, 0],
    [0, -1, -2, -3],
    [-1, 0, 1, 1],
    [1, 0, -1, -1],
    [-1, -1, 1, 1],
    [1, 1, -1, -1],
    [-2, 0, 0, 2],
    [2, 0, 0, -2],
    [-3, -1, 1, 3],
    [3, 1, -1, -3],
    [-4, -2, 0, 2],
    [2, 0, -2, -4],
    [0, -1, 0, 1],
    [0, 1, 0, -1],
    [-1, 1, -1, 1],
    [1, -1, 1, -1],
    [-2, -2, 1, 1],
    [2, 2, -1, -1],
    [0, -2, -1, 1],
];

pub(crate) static SILK_CB_LAGS_STAGE3_10MS: [[i8; 2]; 12] = [
    [0, 0],
    [-1, 0],
    [0, 1],
    [1, 0],
    [0, -1],
    [-1, 1],
    [1, -1],
    [-2, 0],
    [0, 2],
    [2, 0],
    [0, -2],
    [-2, 1],
];

/// SILK LTP 周期性インデックス iCDF（RFC 6716 Table 39）。
pub(crate) static SILK_LTP_PER_INDEX_ICDF: [u8; 3] = [184, 92, 0];

/// SILK LTP フィルタインデックス iCDF（周期性 0/1/2 ごと）。
pub(crate) static SILK_LTP_FILTER_0_ICDF: [u8; 8] = [212, 174, 138, 106, 76, 48, 22, 0];
pub(crate) static SILK_LTP_FILTER_1_ICDF: [u8; 16] = [
    236, 218, 200, 182, 164, 146, 128, 112, 96, 80, 64, 48, 34, 22, 10, 0,
];
pub(crate) static SILK_LTP_FILTER_2_ICDF: [u8; 32] = [
    248, 240, 232, 224, 216, 208, 200, 192, 184, 176, 168, 160, 152, 144, 136, 128, 120, 112, 104,
    96, 88, 80, 72, 64, 56, 48, 40, 32, 24, 16, 8, 0,
];

/// SILK LTP 5 タップ係数コードブック（Q7、周期性 0/1/2 の最大 32 エントリ）。
pub(crate) static SILK_LTP_GAIN_Q7: [[i8; 5]; 32] = [
    [0, 4, 24, 4, 0],
    [-2, 10, 40, 10, -2],
    [-4, 14, 56, 14, -4],
    [0, 12, 64, 12, 0],
    [-4, 16, 72, 16, -4],
    [2, 24, 48, 24, 2],
    [-2, 28, 60, 28, -2],
    [-6, 18, 84, 18, -6],
    [0, 6, 92, 6, 0],
    [-2, 16, 90, 16, -2],
    [-4, 22, 86, 22, -4],
    [2, 36, 44, 36, 2],
    [4, 20, 68, 20, 4],
    [-6, 24, 80, 24, -6],
    [0, 32, 64, 32, 0],
    [-8, 26, 92, 26, -8],
    [0, 2, 106, 2, 0],
    [-2, 10, 104, 10, -2],
    [-4, 16, 98, 16, -4],
    [2, 4, 102, 4, 2],
    [-6, 20, 96, 20, -6],
    [4, 10, 88, 10, 4],
    [-2, 28, 80, 28, -2],
    [0, 42, 44, 42, 0],
    [-4, 34, 72, 34, -4],
    [6, 16, 78, 16, 6],
    [-8, 18, 100, 18, -8],
    [2, 26, 74, 26, 2],
    [-6, 30, 82, 30, -6],
    [4, 32, 56, 32, 4],
    [-10, 22, 102, 22, -10],
    [0, 14, 100, 14, 0],
];

/// SILK LTP スケールインデックス iCDF（RFC 6716 Table 42）。
pub(crate) static SILK_LTP_SCALE_ICDF: [u8; 3] = [128, 64, 0];

/// SILK LTP スケール係数（Q14）。
pub(crate) static SILK_LTP_SCALES_Q14: [i16; 3] = [15_565, 12_288, 8_192];

/// SILK 励振シェル符号化：レートレベル iCDF（0..8）。
pub(crate) static SILK_RATE_LEVELS_ICDF_UNVOICED: [u8; 9] =
    [248, 228, 198, 160, 118, 78, 44, 20, 0];
pub(crate) static SILK_RATE_LEVELS_ICDF_VOICED: [u8; 9] = [246, 220, 184, 144, 104, 68, 38, 16, 0];

/// SILK 励振パルス総数（0..16, 17=エスケープ）iCDF（9 レートレベル × 18）。
pub(crate) static SILK_PULSES_PER_BLOCK_ICDF: [[u8; 18]; 9] = [
    [
        200, 140, 92, 58, 36, 22, 14, 10, 8, 6, 5, 4, 3, 2, 2, 1, 1, 0,
    ],
    [
        224, 176, 128, 86, 54, 34, 22, 14, 10, 8, 6, 5, 4, 3, 2, 2, 1, 0,
    ],
    [
        238, 204, 162, 118, 80, 52, 34, 22, 15, 11, 8, 6, 5, 4, 3, 2, 1, 0,
    ],
    [
        244, 220, 186, 146, 108, 74, 50, 34, 24, 17, 12, 9, 7, 5, 4, 3, 2, 0,
    ],
    [
        248, 232, 206, 172, 134, 98, 70, 48, 34, 24, 17, 12, 9, 7, 5, 3, 2, 0,
    ],
    [
        251, 240, 220, 192, 160, 124, 92, 66, 46, 33, 24, 17, 12, 9, 6, 4, 2, 0,
    ],
    [
        253, 246, 232, 210, 182, 150, 118, 88, 64, 46, 33, 24, 17, 12, 8, 5, 3, 0,
    ],
    [
        254, 250, 240, 224, 202, 174, 144, 114, 86, 64, 46, 33, 23, 16, 11, 7, 4, 0,
    ],
    [
        254, 252, 246, 236, 220, 198, 172, 144, 116, 90, 68, 50, 36, 25, 17, 11, 6, 0,
    ],
];

/// SILK シェル符号化 LSB 追加ビット iCDF。
pub(crate) static SILK_PULSES_PER_BLOCK_LSB_ICDF: [u8; 2] = [128, 0];

/// SILK 励振サイン符号 iCDF（シグナル種別 0..5）。
pub(crate) static SILK_SIGN_ICDF: [[u8; 2]; 6] =
    [[128, 0], [136, 0], [144, 0], [120, 0], [112, 0], [128, 0]];

/// SILK 量子化オフセット（Q10）：Inactive / Unvoiced / Voiced × 2。
pub(crate) static SILK_QUANTIZATION_OFFSETS_Q10: [[i16; 2]; 2] = [[100, 240], [32, 100]];

/// SILK サブフレーム分割ツリー用 2 分割 iCDF（合計パルス数 1..=16）。
pub(crate) static SILK_SHELL_CODE_TABLE0: [u8; 17] = [
    0, 128, 210, 236, 248, 252, 254, 254, 254, 254, 254, 254, 254, 254, 254, 254, 254,
];

/// 合計パルス数 `sum`（1..=16）から左半分のパルス数 `k`（0..=sum）の iCDF を決定論生成します。
pub(crate) fn silk_shell_split_icdf(sum: usize, out: &mut [u8; 17]) -> usize {
    let n = sum.min(16);
    if n == 0 {
        if let Some(s) = out.first_mut() {
            *s = 0;
        }
        return 1;
    }
    // 二項分布近似（中央に対称な単峰 CDF）を純粋整数で生成
    let mut weights = [0u32; 17];
    let mut total = 0u32;
    let mut binom = 1u32;
    for k in 0..=n {
        if let Some(w) = weights.get_mut(k) {
            *w = binom.max(1);
            total = total.saturating_add(*w);
        }
        binom = binom
            .saturating_mul((n.saturating_sub(k)) as u32)
            .checked_div((k.saturating_add(1)) as u32)
            .unwrap_or(1)
            .max(1);
    }
    let mut rem = total;
    for k in 0..=n {
        let w = weights.get(k).copied().unwrap_or(1);
        rem = rem.saturating_sub(w);
        let icdf_val = if k == n {
            0u8
        } else {
            let scaled = ((rem as u64).saturating_mul(256) / (total.max(1) as u64)).clamp(1, 255);
            scaled as u8
        };
        if let Some(dst) = out.get_mut(k) {
            *dst = icdf_val;
        }
    }
    let _ = &SILK_SHELL_CODE_TABLE0;
    n.saturating_add(1)
}

/// SILK 対数ゲイン（0..63）を線形 Q16 ゲインへ変換します（`silk_log2lin` 準拠）。
pub(crate) fn silk_log2lin(in_log_q7: i32) -> i32 {
    let clamped = in_log_q7.clamp(0, 3967);
    let int_part = (clamped >> 7) as u32;
    let frac = clamped & 127;
    // 2^(frac/128) ≈ 1 + frac/128 + frac*(frac-128)*(-122/65536)/128
    let frac_adj = frac.saturating_add((frac.saturating_mul(128 - frac).saturating_mul(179)) >> 16);
    let base = 1i32 << int_part.min(29);
    if int_part < 7 {
        base.saturating_add((base.saturating_mul(frac_adj)) >> 7)
    } else {
        base.saturating_add((base >> 7).saturating_mul(frac_adj))
    }
}
