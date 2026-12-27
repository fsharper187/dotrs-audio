//! RFC 3533 §6 準拠の Ogg 直接 MSB-first CRC-32（生成多項式 `0x04C1_1DB7`）モジュールです。

/// RFC 3533 Ogg CRC-32 生成多項式（MSB-first、非反転）。
pub const OGG_CRC32_POLY: u32 = 0x04C1_1DB7;

const fn ogg_crc32_table_entry(index: u8) -> u32 {
    let mut r = (index as u32) << 24;
    let mut bit = 0u32;
    while bit < 8 {
        r = if (r & 0x8000_0000) != 0 {
            (r << 1) ^ OGG_CRC32_POLY
        } else {
            r << 1
        };
        bit += 1;
    }
    r
}

const fn build_ogg_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut slice: &mut [u32] = &mut table;
    let mut idx = 0u16;
    while let Some((head, tail)) = slice.split_first_mut() {
        *head = ogg_crc32_table_entry(idx as u8);
        idx += 1;
        slice = tail;
    }
    table
}

/// RFC 3533 §6 の 256 エントリ直接 MSB-first CRC-32 ルックアップテーブル。
pub const OGG_CRC32_TABLE: [u32; 256] = build_ogg_crc32_table();

/// 現在の CRC-32 値に 1 バイトを投入した結果を返します（`refin = false`, `refout = false`）。
#[inline]
pub fn ogg_crc32_byte(crc: u32, byte: u8) -> u32 {
    let idx = usize::from(((crc >> 24) as u8) ^ byte);
    let table_val = OGG_CRC32_TABLE.get(idx).copied().unwrap_or(0);
    (crc << 8) ^ table_val
}

/// 現在の CRC-32 値に任意長バイト列を逐次投入した結果を返します。
pub fn ogg_crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc = ogg_crc32_byte(crc, b);
    }
    crc
}

/// バイト列全体の Ogg 直接 CRC-32 値を算出します（初期値 `0`、最終 XOR `0`）。
pub fn ogg_crc32(bytes: &[u8]) -> u32 {
    ogg_crc32_update(0, bytes)
}

/// ページ全体を複製せず、CRC フィールド（`22..26`）をゼロ扱いした状態でページ CRC-32 を算出します。
pub fn compute_ogg_page_crc(fixed_header_27: &[u8; 27], segment_table: &[u8], body: &[u8]) -> u32 {
    const ZERO_CRC: [u8; 4] = [0u8; 4];
    let mut crc = 0u32;
    if let Some(head) = fixed_header_27.get(..22) {
        crc = ogg_crc32_update(crc, head);
    }
    crc = ogg_crc32_update(crc, &ZERO_CRC);
    if let Some(&seg_count) = fixed_header_27.get(26) {
        crc = ogg_crc32_byte(crc, seg_count);
    }
    crc = ogg_crc32_update(crc, segment_table);
    ogg_crc32_update(crc, body)
}
