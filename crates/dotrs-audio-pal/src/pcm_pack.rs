use crate::backend::PalSampleFormat;

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

const SUBTYPE_PCM_LE: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

const SUBTYPE_IEEE_FLOAT_LE: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// OS 非依存・3 環境 0 ULP 決定論の PCM 5 形式種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PcmPackFormat {
    Float32,
    Pcm32,
    Pcm24In32,
    Pcm24Packed,
    Pcm16,
}

impl PcmPackFormat {
    /// 排他モード交渉における標準優先順配列です。
    pub const NEGOTIATION_ORDER: [Self; 5] = [
        Self::Float32,
        Self::Pcm32,
        Self::Pcm24In32,
        Self::Pcm24Packed,
        Self::Pcm16,
    ];

    /// 1 サンプルあたりのコンテナバイト数を返します。
    pub const fn container_bytes(self) -> usize {
        match self {
            Self::Float32 | Self::Pcm32 | Self::Pcm24In32 => 4,
            Self::Pcm24Packed => 3,
            Self::Pcm16 => 2,
        }
    }

    /// 1 サンプルあたりのコンテナビット数を返します。
    pub const fn container_bits(self) -> u16 {
        match self {
            Self::Float32 | Self::Pcm32 | Self::Pcm24In32 => 32,
            Self::Pcm24Packed => 24,
            Self::Pcm16 => 16,
        }
    }

    /// 1 サンプルあたりの有効ビット数を返します。
    pub const fn valid_bits(self) -> u16 {
        match self {
            Self::Float32 | Self::Pcm32 => 32,
            Self::Pcm24In32 | Self::Pcm24Packed => 24,
            Self::Pcm16 => 16,
        }
    }

    /// 対応する `PalSampleFormat` を返します。
    pub const fn to_pal_sample_format(self) -> PalSampleFormat {
        match self {
            Self::Float32 => PalSampleFormat::F32,
            Self::Pcm32 => PalSampleFormat::I32,
            Self::Pcm24In32 | Self::Pcm24Packed => PalSampleFormat::I24,
            Self::Pcm16 => PalSampleFormat::I16,
        }
    }

    /// チャンネル数に応じた `block_align`（1 フレームのバイト数）を返します。
    pub const fn block_align(self, channels: u16) -> Option<usize> {
        (channels as usize).checked_mul(self.container_bytes())
    }
}

/// 18 バイト（`WAVEFORMATEX`）または 40 バイト（`WAVEFORMATEXTENSIBLE`）の LE バイト表現です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaveFormatBlob {
    bytes: [u8; 40],
    len: usize,
}

fn write_u16_le(dst: &mut [u8], offset: usize, val: u16) {
    let end = offset.saturating_add(2);
    if let Some(slot) = dst.get_mut(offset..end) {
        slot.copy_from_slice(&val.to_le_bytes());
    }
}

fn write_u32_le(dst: &mut [u8], offset: usize, val: u32) {
    let end = offset.saturating_add(4);
    if let Some(slot) = dst.get_mut(offset..end) {
        slot.copy_from_slice(&val.to_le_bytes());
    }
}

fn default_channel_mask(channels: u16) -> u32 {
    match channels {
        1 => 0x0004,
        2 => 0x0003,
        3 => 0x0007,
        4 => 0x0033,
        5 => 0x0037,
        6 => 0x003F,
        7 => 0x013F,
        8 => 0x063F,
        _ => 0,
    }
}

impl WaveFormatBlob {
    /// 指定形式で `WAVEFORMATEXTENSIBLE`（40 バイト）を構築します。
    pub fn new_extensible(pack: PcmPackFormat, sample_rate: u32, channels: u16) -> Option<Self> {
        if sample_rate == 0 || channels == 0 {
            return None;
        }
        let block_align_usize = pack.block_align(channels)?;
        let block_align = u16::try_from(block_align_usize).ok()?;
        let byte_rate = sample_rate.checked_mul(block_align as u32)?;
        let mut bytes = [0u8; 40];
        write_u16_le(&mut bytes, 0, WAVE_FORMAT_EXTENSIBLE);
        write_u16_le(&mut bytes, 2, channels);
        write_u32_le(&mut bytes, 4, sample_rate);
        write_u32_le(&mut bytes, 8, byte_rate);
        write_u16_le(&mut bytes, 12, block_align);
        write_u16_le(&mut bytes, 14, pack.container_bits());
        write_u16_le(&mut bytes, 16, 22);
        write_u16_le(&mut bytes, 18, pack.valid_bits());
        write_u32_le(&mut bytes, 20, default_channel_mask(channels));
        let sub = match pack {
            PcmPackFormat::Float32 => SUBTYPE_IEEE_FLOAT_LE,
            _ => SUBTYPE_PCM_LE,
        };
        if let Some(slot) = bytes.get_mut(24..40) {
            slot.copy_from_slice(&sub);
        }
        Some(Self { bytes, len: 40 })
    }

    /// レガシー WDM ドライバ互換の標準 `WAVEFORMATEX`（18 バイト、PCM16）を構築します。
    pub fn build_legacy_pcm16(sample_rate: u32, channels: u16) -> Option<Self> {
        if sample_rate == 0 || channels == 0 {
            return None;
        }
        let block_align_usize = (channels as usize).checked_mul(2)?;
        let block_align = u16::try_from(block_align_usize).ok()?;
        let byte_rate = sample_rate.checked_mul(block_align as u32)?;
        let _ = default_channel_mask(channels);
        let mut bytes = [0u8; 40];
        write_u16_le(&mut bytes, 0, WAVE_FORMAT_PCM);
        write_u16_le(&mut bytes, 2, channels);
        write_u32_le(&mut bytes, 4, sample_rate);
        write_u32_le(&mut bytes, 8, byte_rate);
        write_u16_le(&mut bytes, 12, block_align);
        write_u16_le(&mut bytes, 14, 16);
        write_u16_le(&mut bytes, 16, 0);
        Some(Self { bytes, len: 18 })
    }

    /// 有効なバイトスライスを返します。
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or(&[])
    }

    /// 有効バイト長（18 または 40）を返します。
    pub const fn byte_len(&self) -> usize {
        self.len
    }

    /// レガシー `WAVEFORMATEX`（`WAVE_FORMAT_PCM`）かどうかを返します。
    pub const fn is_legacy_pcm16(&self) -> bool {
        self.len == 18
    }
}

/// 安全弁 3：非有限値と `-0.0` を `+0.0` へ正規化し、`[-1.0, 1.0]` にクランプします。
pub const fn sanitize_unit_f32(sample: f32) -> f32 {
    if !sample.is_finite() || sample == 0.0 {
        return f32::from_bits(0);
    }
    if sample > 1.0 {
        1.0
    } else if sample < -1.0 {
        -1.0
    } else {
        sample
    }
}

const fn round_f64_to_i64(value: f64) -> i64 {
    if value >= 0.0 {
        (value + 0.5) as i64
    } else {
        (value - 0.5) as i64
    }
}

const fn f32_to_i16(sample: f32) -> i16 {
    let clean = sanitize_unit_f32(sample);
    if clean >= 1.0 {
        return i16::MAX;
    }
    if clean <= -1.0 {
        return i16::MIN;
    }
    let rounded = round_f64_to_i64((clean as f64) * 32_768.0);
    if rounded >= 32_767 {
        i16::MAX
    } else if rounded <= -32_768 {
        i16::MIN
    } else {
        rounded as i16
    }
}

const fn f32_to_i24(sample: f32) -> i32 {
    let clean = sanitize_unit_f32(sample);
    if clean >= 1.0 {
        return 8_388_607;
    }
    if clean <= -1.0 {
        return -8_388_608;
    }
    let rounded = round_f64_to_i64((clean as f64) * 8_388_608.0);
    if rounded >= 8_388_607 {
        8_388_607
    } else if rounded <= -8_388_608 {
        -8_388_608
    } else {
        rounded as i32
    }
}

const fn f32_to_i32(sample: f32) -> i32 {
    let clean = sanitize_unit_f32(sample);
    if clean >= 1.0 {
        return i32::MAX;
    }
    if clean <= -1.0 {
        return i32::MIN;
    }
    let rounded = round_f64_to_i64((clean as f64) * 2_147_483_648.0);
    if rounded >= 2_147_483_647 {
        i32::MAX
    } else if rounded <= -2_147_483_648 {
        i32::MIN
    } else {
        rounded as i32
    }
}

/// `f32` サンプル列をサニタイズしつつ PCM 5 形式のいずれかへパックします（処理サンプル数を返却）。
pub fn pack_f32_to_pcm_bytes(
    format: PcmPackFormat,
    samples: &[f32],
    out_bytes: &mut [u8],
) -> usize {
    let mut written = 0usize;
    match format {
        PcmPackFormat::Float32 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(4).zip(samples.iter()) {
                dst.copy_from_slice(&sanitize_unit_f32(sample).to_bits().to_le_bytes());
                written = written.saturating_add(1);
            }
        }
        PcmPackFormat::Pcm32 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(4).zip(samples.iter()) {
                dst.copy_from_slice(&f32_to_i32(sample).to_le_bytes());
                written = written.saturating_add(1);
            }
        }
        PcmPackFormat::Pcm24In32 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(4).zip(samples.iter()) {
                // 上位 24-bit 左詰め・下位 8-bit ゼロ
                let left_aligned = f32_to_i24(sample).wrapping_shl(8);
                dst.copy_from_slice(&left_aligned.to_le_bytes());
                written = written.saturating_add(1);
            }
        }
        PcmPackFormat::Pcm24Packed => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(3).zip(samples.iter()) {
                let bits = f32_to_i24(sample) as u32;
                let triplet = [
                    (bits & 0xFF) as u8,
                    ((bits >> 8) & 0xFF) as u8,
                    ((bits >> 16) & 0xFF) as u8,
                ];
                dst.copy_from_slice(&triplet);
                written = written.saturating_add(1);
            }
        }
        PcmPackFormat::Pcm16 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(2).zip(samples.iter()) {
                dst.copy_from_slice(&f32_to_i16(sample).to_le_bytes());
                written = written.saturating_add(1);
            }
        }
    }
    written
}

/// PCM 5 形式のいずれかの LE バイト列を決定論的にサニタイズ済み `f32` へアンパックします。
pub fn unpack_pcm_bytes_to_f32(
    format: PcmPackFormat,
    in_bytes: &[u8],
    out_samples: &mut [f32],
) -> usize {
    let mut written = 0usize;
    match format {
        PcmPackFormat::Float32 => {
            for (src, dst) in in_bytes.chunks_exact(4).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2, b3] = *src {
                    let raw = f32::from_bits(u32::from_le_bytes([b0, b1, b2, b3]));
                    *dst = sanitize_unit_f32(raw);
                    written = written.saturating_add(1);
                }
            }
        }
        PcmPackFormat::Pcm32 => {
            for (src, dst) in in_bytes.chunks_exact(4).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2, b3] = *src {
                    let raw = i32::from_le_bytes([b0, b1, b2, b3]);
                    *dst = if raw == 0 {
                        f32::from_bits(0)
                    } else {
                        sanitize_unit_f32(((raw as f64) * (1.0 / 2_147_483_648.0)) as f32)
                    };
                    written = written.saturating_add(1);
                }
            }
        }
        PcmPackFormat::Pcm24In32 => {
            for (src, dst) in in_bytes.chunks_exact(4).zip(out_samples.iter_mut()) {
                if let [_, b1, b2, b3] = *src {
                    let container = i32::from_le_bytes([0, b1, b2, b3]);
                    let val24 = container >> 8;
                    *dst = if val24 == 0 {
                        f32::from_bits(0)
                    } else {
                        sanitize_unit_f32(((val24 as f64) * (1.0 / 8_388_608.0)) as f32)
                    };
                    written = written.saturating_add(1);
                }
            }
        }
        PcmPackFormat::Pcm24Packed => {
            for (src, dst) in in_bytes.chunks_exact(3).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2] = *src {
                    let packed = (b0 as i32) | ((b1 as i32) << 8) | ((b2 as i32) << 16);
                    let val24 = (packed << 8) >> 8;
                    *dst = if val24 == 0 {
                        f32::from_bits(0)
                    } else {
                        sanitize_unit_f32(((val24 as f64) * (1.0 / 8_388_608.0)) as f32)
                    };
                    written = written.saturating_add(1);
                }
            }
        }
        PcmPackFormat::Pcm16 => {
            for (src, dst) in in_bytes.chunks_exact(2).zip(out_samples.iter_mut()) {
                if let [b0, b1] = *src {
                    let raw = i16::from_le_bytes([b0, b1]);
                    *dst = if raw == 0 {
                        f32::from_bits(0)
                    } else {
                        sanitize_unit_f32(((raw as f64) * (1.0 / 32_768.0)) as f32)
                    };
                    written = written.saturating_add(1);
                }
            }
        }
    }
    written
}
