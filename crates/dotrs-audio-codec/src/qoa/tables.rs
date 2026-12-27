/// スケールファクタ量子化テーブル（`round((s + 1)^2.75)`）。
pub const QOA_SCALEFACTOR_TAB: [i32; 16] = [
    1, 7, 21, 45, 84, 138, 211, 304, 421, 562, 731, 928, 1157, 1418, 1715, 2048,
];

/// Q.16 固定小数点逆数テーブル（`ceil(65536 / sf)`）。
pub const QOA_RECIPROCAL_TAB: [i32; 16] = [
    65536, 9363, 3121, 1457, 781, 475, 311, 216, 156, 117, 90, 71, 57, 47, 39, 32,
];

/// クランプ済みスケーリング残差（`-8..=8` を `+8` オフセットした `0..=16`）→ 3-bit コード表。
pub const QOA_QUANT_TAB: [u8; 17] = [
    7, 7, 7, 5, 5, 3, 3, 1, // -8..-1
    0, //  0
    0, 2, 2, 4, 4, 6, 6, 6, // +1..+8
];

/// 逆量子化・スケーリング残差テーブル（`sf * [0.75, -0.75, 2.5, -2.5, 4.5, -4.5, 7.0, -7.0]` 四捨五入）。
pub const QOA_DEQUANT_TAB: [[i32; 8]; 16] = [
    [1, -1, 3, -3, 5, -5, 7, -7],
    [5, -5, 18, -18, 32, -32, 49, -49],
    [16, -16, 53, -53, 95, -95, 147, -147],
    [34, -34, 113, -113, 203, -203, 315, -315],
    [63, -63, 210, -210, 378, -378, 588, -588],
    [104, -104, 345, -345, 621, -621, 966, -966],
    [158, -158, 528, -528, 950, -950, 1477, -1477],
    [228, -228, 760, -760, 1368, -1368, 2128, -2128],
    [316, -316, 1053, -1053, 1895, -1895, 2947, -2947],
    [422, -422, 1405, -1405, 2529, -2529, 3934, -3934],
    [548, -548, 1828, -1828, 3290, -3290, 5117, -5117],
    [696, -696, 2320, -2320, 4176, -4176, 6496, -6496],
    [868, -868, 2893, -2893, 5207, -5207, 8099, -8099],
    [1064, -1064, 3545, -3545, 6381, -6381, 9926, -9926],
    [1286, -1286, 4288, -4288, 7718, -7718, 12005, -12005],
    [1536, -1536, 5120, -5120, 9216, -9216, 14336, -14336],
];

/// スケールファクタ値（`sf_quant` は `0..=15`）を取得します。
pub fn qoa_scalefactor(sf_quant: usize) -> i32 {
    QOA_SCALEFACTOR_TAB
        .get(sf_quant & 0x0F)
        .copied()
        .unwrap_or(1)
}

/// 逆量子化テーブルの 16 要素行参照を返します（`sf_quant` は `0..=15`）。
pub fn qoa_dequant_row(sf_quant: usize) -> [i32; 8] {
    QOA_DEQUANT_TAB
        .get(sf_quant & 0x0F)
        .copied()
        .unwrap_or([0; 8])
}

/// 逆量子化済み残差値（`sf_quant` は `0..=15`、`qr` は `0..=7`）を取得します。
pub fn qoa_dequant(sf_quant: usize, qr: usize) -> i32 {
    QOA_DEQUANT_TAB
        .get(sf_quant & 0x0F)
        .and_then(|row| row.get(qr & 0x07))
        .copied()
        .unwrap_or(0)
}

/// クランプ済み残差（`-8..=8`）から 3-bit 量子化残差コード（`0..=7`）を引きます。
pub fn qoa_quant(scaled_clamped: i32) -> u8 {
    let idx = (scaled_clamped.clamp(-8, 8) + 8) as usize;
    QOA_QUANT_TAB.get(idx).copied().unwrap_or(0)
}

/// オーバーフロー安全な QOA 逆数固定小数点除算（0 から遠ざかる丸め）です。
pub fn qoa_div(v: i32, sf_quant: usize) -> i32 {
    let reciprocal = QOA_RECIPROCAL_TAB
        .get(sf_quant & 0x0F)
        .copied()
        .unwrap_or(65536);
    let n = (((v as i64) * (reciprocal as i64) + (1_i64 << 15)) >> 16)
        .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    let sgn_v = i32::from(v > 0) - i32::from(v < 0);
    let sgn_n = i32::from(n > 0) - i32::from(n < 0);
    n.saturating_add(sgn_v - sgn_n)
}

/// スケールファクタ（上位 4-bit）と最大 20 個の 3-bit 残差コードを 64-bit スライスへパックします。
pub fn pack_qoa_slice(sf_quant: usize, qr_codes: &[u8]) -> u64 {
    let mut slice = (sf_quant as u64) & 0x0F;
    let valid = qr_codes.len().min(20);
    for qr in qr_codes.iter().take(valid) {
        slice = (slice << 3) | ((*qr as u64) & 0x07);
    }
    let unused = 20usize.saturating_sub(valid);
    if unused > 0 {
        slice <<= unused.saturating_mul(3);
    }
    slice
}

/// 64-bit スライスから `sf_quant` を返し、最大 `valid_len` 個の 3-bit 残差コードを `out_qr` へ展開します。
pub fn unpack_qoa_slice(slice: u64, valid_len: usize, out_qr: &mut [u8]) -> usize {
    let sf_quant = ((slice >> 60) & 0x0F) as usize;
    let count = valid_len.min(20).min(out_qr.len());
    for (idx, dst) in out_qr.iter_mut().take(count).enumerate() {
        let shift = 57usize.saturating_sub(idx.saturating_mul(3));
        *dst = ((slice >> shift) & 0x07) as u8;
    }
    sf_quant
}
