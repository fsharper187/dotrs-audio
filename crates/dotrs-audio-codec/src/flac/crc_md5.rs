//! RFC 9639 FLAC CRC-8 / CRC-16 および RFC 1321 ストリーミング MD5 検証器です。

const fn crc8_step_byte(mut crc: u8, byte: u8) -> u8 {
    crc ^= byte;
    let mut i = 0u32;
    while i < 8 {
        crc = if (crc & 0x80) != 0 {
            (crc << 1) ^ 0x07
        } else {
            crc << 1
        };
        i += 1;
    }
    crc
}

const fn build_crc8_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut slice: &mut [u8] = &mut table;
    let mut idx = 0u16;
    while let Some((head, tail)) = slice.split_first_mut() {
        *head = crc8_step_byte(0, idx as u8);
        idx += 1;
        slice = tail;
    }
    table
}

const fn crc16_step_byte(mut crc: u16, byte: u8) -> u16 {
    crc ^= (byte as u16) << 8;
    let mut i = 0u32;
    while i < 8 {
        crc = if (crc & 0x8000) != 0 {
            (crc << 1) ^ 0x8005
        } else {
            crc << 1
        };
        i += 1;
    }
    crc
}

const fn build_crc16_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut slice: &mut [u16] = &mut table;
    let mut idx = 0u16;
    while let Some((head, tail)) = slice.split_first_mut() {
        *head = crc16_step_byte(0, idx as u8);
        idx += 1;
        slice = tail;
    }
    table
}

/// RFC 9639 §9.1.8 CRC-8 テーブル（生成多項式 `0x07`、MSB-first）。
const CRC8_TABLE: [u8; 256] = build_crc8_table();

/// RFC 9639 §9.3 CRC-16 テーブル（生成多項式 `0x8005`、MSB-first）。
const CRC16_TABLE: [u16; 256] = build_crc16_table();

/// 現在の CRC-8 値に 1 バイトを投入した結果を返します。
#[inline]
pub fn flac_crc8_byte(crc: u8, byte: u8) -> u8 {
    let idx = (crc ^ byte) as usize;
    match CRC8_TABLE.get(idx) {
        Some(&v) => v,
        None => crc8_step_byte(crc, byte),
    }
}

/// バイト列全体の FLAC CRC-8 値を算出します。
pub fn flac_crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in bytes {
        crc = flac_crc8_byte(crc, b);
    }
    crc
}

/// 現在の CRC-16 値に 1 バイトを投入した結果を返します。
#[inline]
pub fn flac_crc16_byte(crc: u16, byte: u8) -> u16 {
    let idx = (((crc >> 8) as u8) ^ byte) as usize;
    let entry = match CRC16_TABLE.get(idx) {
        Some(&v) => v,
        None => crc16_step_byte(crc & 0xFF00, byte),
    };
    (crc << 8) ^ entry
}

/// バイト列全体の FLAC CRC-16 値を算出します。
pub fn flac_crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in bytes {
        crc = flac_crc16_byte(crc, b);
    }
    crc
}

/// RFC 1321 MD5 初期状態定数。
const MD5_INIT: [u32; 4] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476];

/// RFC 1321 MD5 ラウンドシフト量。
const MD5_SHIFTS: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

/// RFC 1321 MD5 サイン定数テーブル `floor(2^32 * abs(sin(i + 1)))`。
const MD5_K: [u32; 64] = [
    0xD76A_A478,
    0xE8C7_B756,
    0x2420_70DB,
    0xC1BD_CEEE,
    0xF57C_0FAF,
    0x4787_C62A,
    0xA830_4613,
    0xFD46_9501,
    0x6980_98D8,
    0x8B44_F7AF,
    0xFFFF_5BB1,
    0x895C_D7BE,
    0x6B90_1122,
    0xFD98_7193,
    0xA679_438E,
    0x49B4_0821,
    0xF61E_2562,
    0xC040_B340,
    0x265E_5A51,
    0xE9B6_C7AA,
    0xD62F_105D,
    0x0244_1453,
    0xD8A1_E681,
    0xE7D3_FBC8,
    0x21E1_CDE6,
    0xC337_07D6,
    0xF4D5_0D87,
    0x455A_14ED,
    0xA9E3_E905,
    0xFCEF_A3F8,
    0x676F_02D9,
    0x8D2A_4C8A,
    0xFFFA_3942,
    0x8771_F681,
    0x6D9D_6122,
    0xFDE5_380C,
    0xA4BE_EA44,
    0x4BDE_CFA9,
    0xF6BB_4B60,
    0xBEBF_BC70,
    0x289B_7EC6,
    0xEAA1_27FA,
    0xD4EF_3085,
    0x0488_1D05,
    0xD9D4_D039,
    0xE6DB_99E5,
    0x1FA2_7CF8,
    0xC4AC_5665,
    0xF429_2244,
    0x432A_FF97,
    0xAB94_23A7,
    0xFC93_A039,
    0x655B_59C3,
    0x8F0C_CC92,
    0xFFEF_F47D,
    0x8584_5DD1,
    0x6FA8_7E4F,
    0xFE2C_E6E0,
    0xA301_4314,
    0x4E08_11A1,
    0xF753_7E82,
    0xBD3A_F235,
    0x2AD7_D2BB,
    0xEB86_D391,
];

/// Pure Safe Rust（RFC 1321）のストリーミング MD5 検証器です。
#[derive(Clone, Debug)]
pub struct FlacMd5 {
    state: [u32; 4],
    total_bytes: u64,
    block: [u8; 64],
    block_len: usize,
}

impl Default for FlacMd5 {
    fn default() -> Self {
        Self::new()
    }
}

impl FlacMd5 {
    /// 初期状態の MD5 検証器を構築します。
    pub const fn new() -> Self {
        Self {
            state: MD5_INIT,
            total_bytes: 0,
            block: [0u8; 64],
            block_len: 0,
        }
    }

    /// 検証器を初期状態へ戻します。
    pub fn reset(&mut self) {
        self.state = MD5_INIT;
        self.total_bytes = 0;
        self.block = [0u8; 64];
        self.block_len = 0;
    }

    /// 任意バイト列を MD5 ハッシュ計算へ投入します。
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);

        if self.block_len > 0 {
            let need = 64usize.saturating_sub(self.block_len);
            let take = data.len().min(need);
            if let (Some(src), Some(dst)) = (
                data.get(..take),
                self.block
                    .get_mut(self.block_len..self.block_len.saturating_add(take)),
            ) {
                dst.copy_from_slice(src);
                self.block_len = self.block_len.saturating_add(take);
            }
            data = data.get(take..).unwrap_or(&[]);
            if self.block_len == 64 {
                let blk = self.block;
                self.compress_block(&blk);
                self.block_len = 0;
            }
        }

        let mut chunks = data.chunks_exact(64);
        for chunk in chunks.by_ref() {
            if let Ok(blk) = <[u8; 64]>::try_from(chunk) {
                self.compress_block(&blk);
            }
        }

        let rem = chunks.remainder();
        if !rem.is_empty()
            && let Some(dst) = self.block.get_mut(..rem.len())
        {
            dst.copy_from_slice(rem);
            self.block_len = rem.len();
        }
    }

    /// RFC 9639 §8.2 規則でインターリーブ済み符号付きサンプル列を MD5 へ投入します。
    ///
    /// 左シフトは行わず、`bytes_per_sample = bits_per_sample.div_ceil(8)` の
    /// 符号拡張済み Little-Endian 2 の補数バイト列として直列化します。
    pub fn update_samples_i32(&mut self, samples: &[i32], bits_per_sample: u8) {
        if samples.is_empty() {
            return;
        }
        let mut scratch = [0u8; 512];
        let mut pos = 0usize;
        let width = bits_per_sample.div_ceil(8);
        match width {
            1 => {
                for &s in samples {
                    let b = (s as i8) as u8;
                    if let Some(slot) = scratch.get_mut(pos) {
                        *slot = b;
                    }
                    pos = pos.saturating_add(1);
                    if pos == scratch.len() {
                        self.update(&scratch);
                        pos = 0;
                    }
                }
            }
            2 => {
                for &s in samples {
                    let [b0, b1] = (s as i16).to_le_bytes();
                    if let Some(dst) = scratch.get_mut(pos..pos.saturating_add(2)) {
                        dst.copy_from_slice(&[b0, b1]);
                    }
                    pos = pos.saturating_add(2);
                    if pos == scratch.len() {
                        self.update(&scratch);
                        pos = 0;
                    }
                }
            }
            3 => {
                for &s in samples {
                    let [b0, b1, b2, _] = s.to_le_bytes();
                    if pos.saturating_add(3) > scratch.len() {
                        if let Some(valid) = scratch.get(..pos) {
                            self.update(valid);
                        }
                        pos = 0;
                    }
                    if let Some(dst) = scratch.get_mut(pos..pos.saturating_add(3)) {
                        dst.copy_from_slice(&[b0, b1, b2]);
                    }
                    pos = pos.saturating_add(3);
                }
            }
            _ => {
                for &s in samples {
                    let bytes = s.to_le_bytes();
                    if let Some(dst) = scratch.get_mut(pos..pos.saturating_add(4)) {
                        dst.copy_from_slice(&bytes);
                    }
                    pos = pos.saturating_add(4);
                    if pos == scratch.len() {
                        self.update(&scratch);
                        pos = 0;
                    }
                }
            }
        }
        if pos > 0
            && let Some(valid) = scratch.get(..pos)
        {
            self.update(valid);
        }
    }

    /// 現在の入力全体に対する 16 バイト MD5 ダイジェストを返します（状態は破壊しません）。
    pub fn finalize(&self) -> [u8; 16] {
        let mut copy = self.clone();
        let bit_len = copy.total_bytes.wrapping_mul(8);
        let pad_len = if copy.block_len < 56 {
            56usize.saturating_sub(copy.block_len)
        } else {
            120usize.saturating_sub(copy.block_len)
        };
        let mut pad = [0u8; 64];
        if let Some(first) = pad.first_mut() {
            *first = 0x80;
        }
        if let Some(slice) = pad.get(..pad_len) {
            copy.update(slice);
        }
        copy.update(&bit_len.to_le_bytes());

        let [s0, s1, s2, s3] = copy.state;
        let [a0, a1, a2, a3] = s0.to_le_bytes();
        let [b0, b1, b2, b3] = s1.to_le_bytes();
        let [c0, c1, c2, c3] = s2.to_le_bytes();
        let [d0, d1, d2, d3] = s3.to_le_bytes();
        [
            a0, a1, a2, a3, b0, b1, b2, b3, c0, c1, c2, c3, d0, d1, d2, d3,
        ]
    }

    /// バイト列全体の MD5 ダイジェストを一括計算します。
    pub fn hash(data: &[u8]) -> [u8; 16] {
        let mut md5 = Self::new();
        md5.update(data);
        md5.finalize()
    }

    fn compress_block(&mut self, block: &[u8; 64]) {
        let mut words = [0u32; 16];
        for (dst, src) in words.iter_mut().zip(block.chunks_exact(4)) {
            if let Ok(arr) = <[u8; 4]>::try_from(src) {
                *dst = u32::from_le_bytes(arr);
            }
        }

        let [init_a, init_b, init_c, init_d] = self.state;
        let mut a = init_a;
        let mut b = init_b;
        let mut c = init_c;
        let mut d = init_d;

        let mut i = 0usize;
        while i < 64 {
            let (f, g) = if i < 16 {
                ((b & c) | ((!b) & d), i)
            } else if i < 32 {
                (
                    (d & b) | ((!d) & c),
                    (i.wrapping_mul(5).wrapping_add(1)) & 15,
                )
            } else if i < 48 {
                (b ^ c ^ d, (i.wrapping_mul(3).wrapping_add(5)) & 15)
            } else {
                (c ^ (b | (!d)), i.wrapping_mul(7) & 15)
            };

            let word = words.get(g).copied().unwrap_or(0);
            let k = MD5_K.get(i).copied().unwrap_or(0);
            let shift = MD5_SHIFTS.get(i).copied().unwrap_or(0);

            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(k).wrapping_add(word);
            b = b.wrapping_add(sum.rotate_left(shift));
            a = temp;

            i = i.saturating_add(1);
        }

        self.state = [
            init_a.wrapping_add(a),
            init_b.wrapping_add(b),
            init_c.wrapping_add(c),
            init_d.wrapping_add(d),
        ];
    }
}
