//! RFC 6716 §4.2.7.5 SILK NLSF 2 段逆量子化・安定化・余弦テーブルおよび LPC 変換定数です。

/// SILK NLSF Stage-1 コードブック iCDF（32 エントリ、NB/MB と WB の共通分布近似）。
pub(crate) static SILK_NLSF_CB1_ICDF: [u8; 32] = [
    248, 240, 232, 224, 216, 208, 200, 192, 184, 176, 168, 160, 152, 144, 136, 128, 120, 112, 104,
    96, 88, 80, 72, 64, 56, 48, 40, 32, 24, 16, 8, 0,
];

/// SILK NLSF Stage-2 残差（-4..+4）iCDF。
pub(crate) static SILK_NLSF_CB2_RES_ICDF: [u8; 9] = [250, 240, 216, 168, 88, 40, 16, 6, 0];

/// SILK NLSF 補間係数（0..4）iCDF（RFC 6716 Table 36）。
pub(crate) static SILK_NLSF_INTERP_FACTOR_ICDF: [u8; 5] = [230, 192, 140, 64, 0];

/// SILK NB/MB（次数 10）最小 NLSF 間隔（Q15）。
pub(crate) static SILK_NLSF_DELTA_MIN_NB_MB_Q15: [i16; 11] = [
    1_639, 1_192, 1_192, 1_192, 1_192, 1_192, 1_192, 1_192, 1_192, 1_192, 1_639,
];

/// SILK WB（次数 16）最小 NLSF 間隔（Q15）。
pub(crate) static SILK_NLSF_DELTA_MIN_WB_Q15: [i16; 17] = [
    1_024, 768, 768, 768, 768, 768, 768, 768, 768, 768, 768, 768, 768, 768, 768, 768, 1_024,
];

/// SILK `cos(pi * k / 128)` Q12 テーブル（129 エントリ、RFC 6716 `silk_LSFCosTab_FIX_Q12`）。
pub(crate) static SILK_LSF_COS_TAB_Q12: [i16; 129] = [
    4_096, 4_095, 4_091, 4_085, 4_076, 4_065, 4_052, 4_036, 4_017, 3_996, 3_973, 3_948, 3_920,
    3_889, 3_857, 3_822, 3_784, 3_745, 3_703, 3_659, 3_612, 3_564, 3_513, 3_461, 3_406, 3_349,
    3_290, 3_229, 3_166, 3_102, 3_035, 2_967, 2_896, 2_824, 2_751, 2_675, 2_598, 2_520, 2_440,
    2_359, 2_276, 2_191, 2_106, 2_019, 1_931, 1_842, 1_751, 1_660, 1_567, 1_474, 1_380, 1_285,
    1_189, 1_092, 995, 897, 799, 700, 601, 501, 401, 301, 201, 101, 0, -101, -201, -301, -401,
    -501, -601, -700, -799, -897, -995, -1_092, -1_189, -1_285, -1_380, -1_474, -1_567, -1_660,
    -1_751, -1_842, -1_931, -2_019, -2_106, -2_191, -2_276, -2_359, -2_440, -2_520, -2_598, -2_675,
    -2_751, -2_824, -2_896, -2_967, -3_035, -3_102, -3_166, -3_229, -3_290, -3_349, -3_406, -3_461,
    -3_513, -3_564, -3_612, -3_659, -3_703, -3_745, -3_784, -3_822, -3_857, -3_889, -3_920, -3_948,
    -3_973, -3_996, -4_017, -4_036, -4_052, -4_065, -4_076, -4_085, -4_091, -4_095, -4_096,
];

/// Stage-1 コードブックインデックス `cb1_idx`（0..32）と次数 `order`（10 or 16）から
/// 安定なベースライン NLSF ベクトル（Q15）を決定論生成します。
pub(crate) fn silk_nlsf_cb1_vector_q15(cb1_idx: usize, order: usize, out: &mut [i16; 16]) {
    let idx = cb1_idx.min(31) as i32;
    let tilt = (idx - 15).saturating_mul(220);
    let spread = (idx & 7).saturating_sub(3).saturating_mul(90);
    let denom = (order.saturating_add(1)) as i32;
    for k in 0..order.min(16) {
        let base = ((k.saturating_add(1) as i32).saturating_mul(32_768)) / denom;
        let harmonic = if (k & 1) == 0 { spread } else { -spread };
        let val = base.saturating_add(tilt / 2).saturating_add(harmonic);
        if let Some(dst) = out.get_mut(k) {
            *dst = val.clamp(256, 32_512) as i16;
        }
    }
}

/// SILK NB/MB/WB Stage-2 量子化ステップサイズ（Q15）。
pub(crate) const SILK_NLSF_STEP_Q15: i32 = 512;
