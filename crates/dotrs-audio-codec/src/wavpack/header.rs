//! WavPack 4/5 の 32 バイト `"wvpk"` ブロックヘッダ・フラグ・標準サンプルレート表・CRC-32 代替チェックサムです。

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecRead;
use crate::quota::CodecQuota;

/// WavPack ブロック先頭マジックバイト（`b"wvpk"`）。
pub const WAVPACK_MAGIC: [u8; 4] = *b"wvpk";

/// WavPack ブロックヘッダ固定長（バイト）。
pub const WAVPACK_HEADER_BYTES: usize = 32;

/// エンコーダ出力の標準 WavPack バージョン識別子（`0x0410`）。
pub const WAVPACK_VERSION_ENCODE: u16 = 0x0410;

/// デコーダ受理最小バージョン（`0x0402`）。
pub const WAVPACK_VERSION_MIN: u16 = 0x0402;

/// デコーダ受理最大バージョン（`0x0410`）。
pub const WAVPACK_VERSION_MAX: u16 = 0x0410;

/// 40-bit 総フレーム数未定マーカー（全ビット 1）。
pub const WAVPACK_TOTAL_SAMPLES_UNKNOWN: u64 = 0x00FF_FFFF_FFFF;

/// WavPack 標準 15 サンプルレート表（Hz）。
pub const WAVPACK_STANDARD_SAMPLE_RATES: [u32; 15] = [
    6_000, 8_000, 9_600, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 64_000,
    88_200, 96_000, 192_000,
];

/// フラグ: `bytes_stored - 1`（bits 0..=1: `0`=8b, `1`=16b, `2`=24b, `3`=32b）。
pub const WV_BYTES_STORED_MASK: u32 = 0x0000_0003;
/// フラグ: モノラルブロック（bit 2）。
pub const WV_MONO_FLAG: u32 = 1 << 2;
/// フラグ: ハイブリッド非可逆／補正モード（bit 3）。
pub const WV_HYBRID_FLAG: u32 = 1 << 3;
/// フラグ: Joint Stereo M/S 相関除去（bit 4）。
pub const WV_JOINT_STEREO: u32 = 1 << 4;
/// フラグ: チャンネル間交差デコリレーション（bit 5）。
pub const WV_CROSS_DECORR: u32 = 1 << 5;
/// フラグ: ハイブリッドノイズシェーピング（bit 6）。
pub const WV_HYBRID_SHAPE: u32 = 1 << 6;
/// フラグ: IEEE 754 `f32` 浮動小数点データ（bit 7）。
pub const WV_FLOAT_DATA: u32 = 1 << 7;
/// フラグ: 拡張整数情報 `ID_INT32_INFO` 使用（bit 8）。
pub const WV_INT32_DATA: u32 = 1 << 8;
/// フラグ: ハイブリッドビットレート指定（bit 9）。
pub const WV_HYBRID_BITRATE: u32 = 1 << 9;
/// フラグ: ハイブリッド左右バランス（bit 10）。
pub const WV_HYBRID_BALANCE: u32 = 1 << 10;
/// フラグ: マルチチャンネルブロック群の先頭（bit 11）。
pub const WV_INITIAL_BLOCK: u32 = 1 << 11;
/// フラグ: マルチチャンネルブロック群の末尾（bit 12）。
pub const WV_FINAL_BLOCK: u32 = 1 << 12;
/// フラグ: 整数左シフト量 LSB 位置（bits 13..=17）。
pub const WV_SHIFT_LSB_SHIFT: u32 = 13;
/// フラグ: 整数左シフト量マスク。
pub const WV_SHIFT_LSB_MASK: u32 = 0x1F << WV_SHIFT_LSB_SHIFT;
/// フラグ: 最大振幅ビット位置シフト（bits 18..=22）。
pub const WV_MAX_MAG_SHIFT: u32 = 18;
/// フラグ: 最大振幅ビット位置マスク。
pub const WV_MAX_MAG_MASK: u32 = 0x1F << WV_MAX_MAG_SHIFT;
/// フラグ: 標準サンプルレートインデックスシフト（bits 23..=26）。
pub const WV_SRATE_SHIFT: u32 = 23;
/// フラグ: 標準サンプルレートインデックスマスク（`15` は `ID_SAMPLE_RATE` 参照）。
pub const WV_SRATE_MASK: u32 = 0x0F << WV_SRATE_SHIFT;
/// フラグ: 左右同一波形の擬似ステレオ（bit 29）。
pub const WV_FALSE_STEREO: u32 = 1 << 29;
/// フラグ: DSD 音声（bit 31、未対応のため明示拒否）。
pub const WV_DSD_FLAG: u32 = 1 << 31;

/// 32 バイト WavPack ブロックヘッダです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WavPackBlockHeader {
    pub ck_size: u32,
    pub version: u16,
    pub block_index: u64,
    pub total_samples: Option<u64>,
    pub block_samples: u32,
    pub flags: u32,
    pub crc: u32,
}

impl WavPackBlockHeader {
    /// 32 バイト LE ヘッダを解析・検証します。
    pub fn parse_bytes(raw: &[u8; WAVPACK_HEADER_BYTES], quota: &CodecQuota) -> CodecResult<Self> {
        let [
            m0,
            m1,
            m2,
            m3,
            s0,
            s1,
            s2,
            s3,
            v0,
            v1,
            bi_hi,
            ts_hi,
            ts0,
            ts1,
            ts2,
            ts3,
            bi0,
            bi1,
            bi2,
            bi3,
            bs0,
            bs1,
            bs2,
            bs3,
            f0,
            f1,
            f2,
            f3,
            c0,
            c1,
            c2,
            c3,
        ] = *raw;

        if [m0, m1, m2, m3] != WAVPACK_MAGIC {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic));
        }

        let ck_size = u32::from_le_bytes([s0, s1, s2, s3]);
        if ck_size < 24 || (ck_size & 1) != 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack ブロックサイズ（ck_size）が不正です",
            ));
        }
        let total_block_bytes = (ck_size as u64).saturating_add(8);
        quota.validate_stream_bytes(total_block_bytes)?;
        let body_bytes = (ck_size - 24) as usize;
        quota.validate_decode_alloc_bytes(body_bytes)?;

        let version = u16::from_le_bytes([v0, v1]);
        if !(WAVPACK_VERSION_MIN..=WAVPACK_VERSION_MAX).contains(&version) {
            return Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "未対応の WavPack ブロックバージョンです",
            ));
        }

        let total_samples_low = u32::from_le_bytes([ts0, ts1, ts2, ts3]);
        let total_samples_raw = ((ts_hi as u64) << 32) | (total_samples_low as u64);
        let total_samples = if total_samples_raw == WAVPACK_TOTAL_SAMPLES_UNKNOWN {
            None
        } else {
            quota.validate_frames(total_samples_raw)?;
            Some(total_samples_raw)
        };

        let block_index_low = u32::from_le_bytes([bi0, bi1, bi2, bi3]);
        let block_index = ((bi_hi as u64) << 32) | (block_index_low as u64);
        let block_samples = u32::from_le_bytes([bs0, bs1, bs2, bs3]);
        quota.validate_frames(block_samples as u64)?;

        let flags = u32::from_le_bytes([f0, f1, f2, f3]);
        if (flags & WV_DSD_FLAG) != 0 {
            return Err(CodecError::new(
                CodecErrorKind::UnsupportedEncoding,
                "WavPack DSD 音声ストリームは未対応です",
            ));
        }

        let crc = u32::from_le_bytes([c0, c1, c2, c3]);

        Ok(Self {
            ck_size,
            version,
            block_index,
            total_samples,
            block_samples,
            flags,
            crc,
        })
    }

    /// リーダーから 32 バイトヘッダを読み取って解析します。
    pub fn read_from(reader: &mut dyn CodecRead, quota: &CodecQuota) -> CodecResult<Self> {
        let mut raw = [0u8; WAVPACK_HEADER_BYTES];
        reader.read_exact_bytes(&mut raw)?;
        Self::parse_bytes(&raw, quota)
    }

    /// 32 バイト LE バイナリ表現へ変換します。
    pub fn to_bytes(&self) -> [u8; WAVPACK_HEADER_BYTES] {
        let [s0, s1, s2, s3] = self.ck_size.to_le_bytes();
        let [v0, v1] = self.version.to_le_bytes();
        let ts_raw = self.total_samples.unwrap_or(WAVPACK_TOTAL_SAMPLES_UNKNOWN);
        let ts_hi = ((ts_raw >> 32) & 0xFF) as u8;
        let [ts0, ts1, ts2, ts3] = (ts_raw as u32).to_le_bytes();
        let bi_hi = ((self.block_index >> 32) & 0xFF) as u8;
        let [bi0, bi1, bi2, bi3] = (self.block_index as u32).to_le_bytes();
        let [bs0, bs1, bs2, bs3] = self.block_samples.to_le_bytes();
        let [f0, f1, f2, f3] = self.flags.to_le_bytes();
        let [c0, c1, c2, c3] = self.crc.to_le_bytes();
        [
            b'w', b'v', b'p', b'k', s0, s1, s2, s3, v0, v1, bi_hi, ts_hi, ts0, ts1, ts2, ts3, bi0,
            bi1, bi2, bi3, bs0, bs1, bs2, bs3, f0, f1, f2, f3, c0, c1, c2, c3,
        ]
    }

    /// ヘッダ残りバイト長（`ck_size - 24`）を返します。
    pub const fn body_bytes(&self) -> usize {
        (self.ck_size.saturating_sub(24)) as usize
    }

    /// 格納バイト幅（`1..=4`）を返します。
    pub const fn bytes_stored(&self) -> u8 {
        ((self.flags & WV_BYTES_STORED_MASK) as u8).saturating_add(1)
    }

    /// ブロック内部がモノラル符号化（`MONO_FLAG`）かどうかを返します。
    pub const fn is_mono_flag(&self) -> bool {
        (self.flags & WV_MONO_FLAG) != 0
    }

    /// ハイブリッドモード（`HYBRID_FLAG`）かどうかを返します。
    pub const fn is_hybrid(&self) -> bool {
        (self.flags & WV_HYBRID_FLAG) != 0
    }

    /// Joint Stereo M/S かどうかを返します。
    pub const fn is_joint_stereo(&self) -> bool {
        (self.flags & WV_JOINT_STEREO) != 0
    }

    /// ハイブリッドノイズシェーピングが有効かどうかを返します。
    pub const fn is_hybrid_shape(&self) -> bool {
        (self.flags & WV_HYBRID_SHAPE) != 0
    }

    /// IEEE `f32` データかどうかを返します。
    pub const fn is_float(&self) -> bool {
        (self.flags & WV_FLOAT_DATA) != 0
    }

    /// 拡張整数情報（`ID_INT32_INFO`）使用かどうかを返します。
    pub const fn is_int32_data(&self) -> bool {
        (self.flags & WV_INT32_DATA) != 0
    }

    /// マルチチャンネルブロック群の先頭かどうかを返します。
    pub const fn is_initial_block(&self) -> bool {
        (self.flags & WV_INITIAL_BLOCK) != 0
    }

    /// マルチチャンネルブロック群の末尾かどうかを返します。
    pub const fn is_final_block(&self) -> bool {
        (self.flags & WV_FINAL_BLOCK) != 0
    }

    /// 擬似ステレオ（`FALSE_STEREO`）かどうかを返します。
    pub const fn is_false_stereo(&self) -> bool {
        (self.flags & WV_FALSE_STEREO) != 0
    }

    /// 整数左シフト量（`0..=31`）を返します。
    pub const fn shift_lsb(&self) -> u8 {
        ((self.flags & WV_SHIFT_LSB_MASK) >> WV_SHIFT_LSB_SHIFT) as u8
    }

    /// 最大振幅ビット位置（`0..=31`）を返します。
    pub const fn max_magnitude(&self) -> u8 {
        ((self.flags & WV_MAX_MAG_MASK) >> WV_MAX_MAG_SHIFT) as u8
    }

    /// 標準サンプルレート表インデックス（`0..=15`）を返します。
    pub const fn sample_rate_index(&self) -> u8 {
        ((self.flags & WV_SRATE_MASK) >> WV_SRATE_SHIFT) as u8
    }

    /// サンプルレートを返します（カスタムレート `15` の場合は `None`）。
    pub fn standard_sample_rate(&self) -> Option<u32> {
        let idx = self.sample_rate_index() as usize;
        if idx >= WAVPACK_STANDARD_SAMPLE_RATES.len() {
            None
        } else {
            WAVPACK_STANDARD_SAMPLE_RATES.get(idx).copied()
        }
    }
}

/// サンプルレートに対応する標準表インデックスを返します（非標準は `15`）。
pub fn sample_rate_to_index(sample_rate: u32) -> u8 {
    for (idx, &sr) in WAVPACK_STANDARD_SAMPLE_RATES.iter().enumerate() {
        if sr == sample_rate {
            return idx as u8;
        }
    }
    15
}

/// WavPack CRC 初期値（`0xFFFF_FFFF`）を返します。
pub const fn wavpack_crc_init() -> u32 {
    0xFFFF_FFFF
}

/// WavPack CRC を 1 整数サンプル分更新します。
pub const fn wavpack_crc_update(crc: u32, sample: i32) -> u32 {
    crc.wrapping_mul(3).wrapping_add(sample as u32)
}

/// 40-bit `total_samples` フィールドのみを 32 バイトヘッダ内で更新した値を返します。
pub fn patch_header_total_samples(raw: &mut [u8; WAVPACK_HEADER_BYTES], total_samples: u64) {
    let ts_hi = ((total_samples >> 32) & 0xFF) as u8;
    let [ts0, ts1, ts2, ts3] = (total_samples as u32).to_le_bytes();
    if let Some(slot) = raw.get_mut(11) {
        *slot = ts_hi;
    }
    if let Some(dst) = raw.get_mut(12..16) {
        dst.copy_from_slice(&[ts0, ts1, ts2, ts3]);
    }
}
