//! ALAC ステレオ相関除去（`mix` / `unmix`）および Shifted LSB 分離・再結合です。

/// ステレオ相関除去（エンコード側）：`(l, r)` から `(u, v)` を算出します。
#[inline]
pub fn mix_stereo_pair(l: i32, r: i32, mix_bits: u8, mix_res: i8) -> (i32, i32) {
    if mix_res == 0 {
        return (l, r);
    }
    let v = l.wrapping_sub(r);
    let weighted = (i64::from(mix_res).wrapping_mul(i64::from(v))) >> u32::from(mix_bits);
    let u = r.wrapping_add(weighted as i32);
    (u, v)
}

/// ステレオ相関復元（デコード側）：`(u, v)` から `(l, r)` を復元します。
#[inline]
pub fn unmix_stereo_pair(u: i32, v: i32, mix_bits: u8, mix_res: i8) -> (i32, i32) {
    if mix_res == 0 {
        return (u, v);
    }
    let weighted = (i64::from(mix_res).wrapping_mul(i64::from(v))) >> u32::from(mix_bits);
    let r = u.wrapping_sub(weighted as i32);
    let l = r.wrapping_add(v);
    (l, r)
}

/// 符号付きサンプル列を上位ビットと下位 shifted LSB に分離します。
pub fn split_shifted_lsb(samples: &[i32], bytes_shifted: u8, upper: &mut [i32], lower: &mut [u16]) {
    if bytes_shifted == 0 {
        for (d, &s) in upper.iter_mut().zip(samples.iter()) {
            *d = s;
        }
        return;
    }
    let shift = u32::from(bytes_shifted).saturating_mul(8);
    let mask = (1u32 << shift).saturating_sub(1);
    for (i, &s) in samples.iter().enumerate() {
        if let Some(u) = upper.get_mut(i) {
            *u = s >> shift;
        }
        if let Some(l) = lower.get_mut(i) {
            *l = ((s as u32) & mask) as u16;
        }
    }
}

/// 上位ビットと下位 shifted LSB を誤差ゼロで再結合します。
#[inline]
pub const fn combine_shifted_lsb(upper: i32, lower: u16, bytes_shifted: u8) -> i32 {
    if bytes_shifted == 0 {
        upper
    } else {
        let shift = (bytes_shifted as u32) * 8;
        (upper << shift) | (lower as i32)
    }
}

/// ステレオブロックの最適な `(mix_bits, mix_res)` を高速に選定します。
pub fn choose_stereo_mix(left: &[i32], right: &[i32]) -> (u8, i8) {
    const CANDIDATES: [(u8, i8); 3] = [(0, 0), (2, 2), (2, 1)];
    let mut best = (0u8, 0i8);
    let mut best_cost = u128::MAX;
    let step = if left.len() > 256 {
        left.len() / 256
    } else {
        1
    };

    for &(mb, mr) in &CANDIDATES {
        let mut cost = 0u128;
        let mut prev_u = 0i32;
        let mut prev_v = 0i32;
        let mut i = 0usize;
        let mut first = true;
        while i < left.len() {
            let l = left.get(i).copied().unwrap_or(0);
            let r = right.get(i).copied().unwrap_or(0);
            let (u, v) = mix_stereo_pair(l, r, mb, mr);
            if first {
                cost = cost
                    .saturating_add(i64::from(u).unsigned_abs() as u128)
                    .saturating_add(i64::from(v).unsigned_abs() as u128);
                first = false;
            } else {
                let du = i64::from(u).wrapping_sub(i64::from(prev_u)).unsigned_abs() as u128;
                let dv = i64::from(v).wrapping_sub(i64::from(prev_v)).unsigned_abs() as u128;
                cost = cost.saturating_add(du).saturating_add(dv);
            }
            prev_u = u;
            prev_v = v;
            i = i.saturating_add(step);
        }
        if cost < best_cost {
            best_cost = cost;
            best = (mb, mr);
        }
    }
    best
}
