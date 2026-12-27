use core::ffi::c_void;

use crate::backend::{PalError, PalSampleFormat, PalStreamFormat};

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

const WAVEFORMATEX_BASE_BYTES: usize = 18;
const WAVEFORMATEXTENSIBLE_BYTES: usize = 40;
const EXTENSIBLE_MIN_CB_SIZE: u16 = 22;

const SUBTYPE_PCM_LE: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

const SUBTYPE_IEEE_FLOAT_LE: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// 対応する WASAPI デバイス側 PCM エンコーディング種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceWireEncoding {
    Float32,
    Pcm16,
    Pcm24Packed,
    Pcm32,
}

impl DeviceWireEncoding {
    /// 1 サンプルあたりのバイト数を返します。
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Float32 => 4,
            Self::Pcm16 => 2,
            Self::Pcm24Packed => 3,
            Self::Pcm32 => 4,
        }
    }

    /// 対応する `PalSampleFormat` を返します。
    pub const fn to_pal_sample_format(self) -> PalSampleFormat {
        match self {
            Self::Float32 => PalSampleFormat::F32,
            Self::Pcm16 => PalSampleFormat::I16,
            Self::Pcm24Packed => PalSampleFormat::I24,
            Self::Pcm32 => PalSampleFormat::I32,
        }
    }
}

/// 解析済み WASAPI ミックスフォーマット情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParsedMixFormat {
    pub stream_format: PalStreamFormat,
    pub encoding: DeviceWireEncoding,
    pub block_align: usize,
    pub valid_bits_per_sample: u16,
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = bytes.get(offset..end)?;
    let arr = <[u8; 2]>::try_from(slice).ok()?;
    Some(u16::from_le_bytes(arr))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    let arr = <[u8; 4]>::try_from(slice).ok()?;
    Some(u32::from_le_bytes(arr))
}

fn classify_encoding(
    is_float: bool,
    bits_per_sample: u16,
    channels: u16,
    block_align: u16,
) -> Result<DeviceWireEncoding, PalError> {
    let encoding = match (is_float, bits_per_sample) {
        (true, 32) => DeviceWireEncoding::Float32,
        (false, 16) => DeviceWireEncoding::Pcm16,
        (false, 24) => DeviceWireEncoding::Pcm24Packed,
        (false, 32) => DeviceWireEncoding::Pcm32,
        _ => return Err(PalError::UnsupportedFormat),
    };
    let expected_align = (channels as usize).checked_mul(encoding.bytes_per_sample());
    if expected_align != Some(block_align as usize) {
        return Err(PalError::UnsupportedFormat);
    }
    Ok(encoding)
}

/// `GetMixFormat` が返した 18/40 バイト構造を非アライン安全に解析します。
pub unsafe fn parse_mix_format_ptr(
    raw_ptr: *const c_void,
    max_sample_rate: u32,
    max_channels: u16,
) -> Result<ParsedMixFormat, PalError> {
    if raw_ptr.is_null() {
        return Err(PalError::DeviceUnavailable);
    }
    let base =
        unsafe { core::slice::from_raw_parts(raw_ptr.cast::<u8>(), WAVEFORMATEX_BASE_BYTES) };
    let format_tag = read_u16_le(base, 0).ok_or(PalError::UnsupportedFormat)?;
    let channels = read_u16_le(base, 2).ok_or(PalError::UnsupportedFormat)?;
    let sample_rate = read_u32_le(base, 4).ok_or(PalError::UnsupportedFormat)?;
    let block_align = read_u16_le(base, 12).ok_or(PalError::UnsupportedFormat)?;
    let bits_per_sample = read_u16_le(base, 14).ok_or(PalError::UnsupportedFormat)?;
    let cb_size = read_u16_le(base, 16).ok_or(PalError::UnsupportedFormat)?;

    if sample_rate == 0 || channels == 0 {
        return Err(PalError::InvalidConfig);
    }
    if sample_rate > max_sample_rate || channels > max_channels {
        return Err(PalError::QuotaExceeded);
    }

    let (is_float, valid_bits_per_sample) = match format_tag {
        WAVE_FORMAT_PCM => (false, bits_per_sample),
        WAVE_FORMAT_IEEE_FLOAT => (true, bits_per_sample),
        WAVE_FORMAT_EXTENSIBLE => {
            if cb_size < EXTENSIBLE_MIN_CB_SIZE {
                return Err(PalError::UnsupportedFormat);
            }
            let ext = unsafe {
                core::slice::from_raw_parts(raw_ptr.cast::<u8>(), WAVEFORMATEXTENSIBLE_BYTES)
            };
            let raw_valid = read_u16_le(ext, 18).ok_or(PalError::UnsupportedFormat)?;
            let valid_bits = if raw_valid == 0 {
                bits_per_sample
            } else {
                raw_valid
            };
            let subformat = ext.get(24..40).ok_or(PalError::UnsupportedFormat)?;
            if subformat == SUBTYPE_IEEE_FLOAT_LE {
                (true, valid_bits)
            } else if subformat == SUBTYPE_PCM_LE {
                (false, valid_bits)
            } else {
                return Err(PalError::UnsupportedFormat);
            }
        }
        _ => return Err(PalError::UnsupportedFormat),
    };

    if is_float {
        if valid_bits_per_sample != 32 {
            return Err(PalError::UnsupportedFormat);
        }
    } else if valid_bits_per_sample < 2 || valid_bits_per_sample > bits_per_sample {
        return Err(PalError::UnsupportedFormat);
    }

    let encoding = classify_encoding(is_float, bits_per_sample, channels, block_align)?;
    Ok(ParsedMixFormat {
        stream_format: PalStreamFormat::new(sample_rate, channels, encoding.to_pal_sample_format()),
        encoding,
        block_align: block_align as usize,
        valid_bits_per_sample,
    })
}

const fn clamp_sample_f32(sample: f32) -> f32 {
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

const fn sample_f32_to_i16_le(sample: f32) -> [u8; 2] {
    let clean = clamp_sample_f32(sample);
    let value = if clean >= 1.0 {
        i16::MAX
    } else if clean <= -1.0 {
        i16::MIN
    } else {
        let scaled = clean * 32_768.0f32;
        let rounded = if scaled >= 0.0 {
            scaled + 0.5f32
        } else {
            scaled - 0.5f32
        };
        if rounded >= 32_767.0f32 {
            i16::MAX
        } else if rounded <= -32_768.0f32 {
            i16::MIN
        } else {
            rounded as i16
        }
    };
    value.to_le_bytes()
}

const fn sample_f32_to_i24_le(sample: f32) -> [u8; 3] {
    let clean = clamp_sample_f32(sample);
    let value: i32 = if clean >= 1.0 {
        8_388_607
    } else if clean <= -1.0 {
        -8_388_608
    } else {
        let scaled = (clean as f64) * 8_388_608.0f64;
        let rounded = if scaled >= 0.0 {
            scaled + 0.5f64
        } else {
            scaled - 0.5f64
        };
        if rounded >= 8_388_607.0f64 {
            8_388_607
        } else if rounded <= -8_388_608.0f64 {
            -8_388_608
        } else {
            rounded as i32
        }
    };
    let bits = value as u32;
    [
        (bits & 0xFF) as u8,
        ((bits >> 8) & 0xFF) as u8,
        ((bits >> 16) & 0xFF) as u8,
    ]
}

const fn sample_f32_to_i32_le(sample: f32) -> [u8; 4] {
    let clean = clamp_sample_f32(sample);
    let value: i32 = if clean >= 1.0 {
        i32::MAX
    } else if clean <= -1.0 {
        i32::MIN
    } else {
        let scaled = (clean as f64) * 2_147_483_648.0f64;
        let rounded = if scaled >= 0.0 {
            scaled + 0.5f64
        } else {
            scaled - 0.5f64
        };
        if rounded >= 2_147_483_647.0f64 {
            i32::MAX
        } else if rounded <= -2_147_483_648.0f64 {
            i32::MIN
        } else {
            rounded as i32
        }
    };
    value.to_le_bytes()
}

/// サニタイズ済み `f32` サンプル列を WASAPI デバイスのバイト形式へ変換書き込みします。
pub fn encode_f32_to_device_bytes(
    encoding: DeviceWireEncoding,
    samples: &[f32],
    out_bytes: &mut [u8],
) {
    match encoding {
        DeviceWireEncoding::Float32 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(4).zip(samples.iter()) {
                let clean = clamp_sample_f32(sample);
                dst.copy_from_slice(&clean.to_le_bytes());
            }
        }
        DeviceWireEncoding::Pcm16 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(2).zip(samples.iter()) {
                let bytes = sample_f32_to_i16_le(sample);
                dst.copy_from_slice(&bytes);
            }
        }
        DeviceWireEncoding::Pcm24Packed => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(3).zip(samples.iter()) {
                let bytes = sample_f32_to_i24_le(sample);
                dst.copy_from_slice(&bytes);
            }
        }
        DeviceWireEncoding::Pcm32 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(4).zip(samples.iter()) {
                let bytes = sample_f32_to_i32_le(sample);
                dst.copy_from_slice(&bytes);
            }
        }
    }
}

const fn normalize_capture_float32(sample: f32) -> f32 {
    if !sample.is_finite() || sample == 0.0 {
        return f32::from_bits(0);
    }
    if sample > 64.0 {
        64.0
    } else if sample < -64.0 {
        -64.0
    } else {
        sample
    }
}

const fn pcm_valid_bits_scale(valid_bits: u16, container_bits: u16) -> (u32, f64) {
    let clamped = if valid_bits < 2 {
        2
    } else if valid_bits > container_bits {
        container_bits
    } else {
        valid_bits
    };
    let shift = (container_bits as u32).saturating_sub(clamped as u32);
    let denom = 1u64 << ((clamped.saturating_sub(1)) as u32);
    (shift, 1.0f64 / (denom as f64))
}

/// WASAPI デバイス受信バイト列を正規化 `f32` サンプル列へ変換します。
pub fn decode_device_bytes_to_f32(
    encoding: DeviceWireEncoding,
    valid_bits_per_sample: u16,
    in_bytes: &[u8],
    out_samples: &mut [f32],
) {
    match encoding {
        DeviceWireEncoding::Float32 => {
            for (src, dst) in in_bytes.chunks_exact(4).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2, b3] = *src {
                    let raw = f32::from_le_bytes([b0, b1, b2, b3]);
                    *dst = normalize_capture_float32(raw);
                }
            }
        }
        DeviceWireEncoding::Pcm16 => {
            let (shift, scale) = pcm_valid_bits_scale(valid_bits_per_sample, 16);
            for (src, dst) in in_bytes.chunks_exact(2).zip(out_samples.iter_mut()) {
                if let [b0, b1] = *src {
                    let raw = (i16::from_le_bytes([b0, b1]) as i32) >> shift;
                    *dst = if raw == 0 {
                        f32::from_bits(0)
                    } else {
                        clamp_sample_f32(((raw as f64) * scale) as f32)
                    };
                }
            }
        }
        DeviceWireEncoding::Pcm24Packed => {
            let (shift, scale) = pcm_valid_bits_scale(valid_bits_per_sample, 24);
            for (src, dst) in in_bytes.chunks_exact(3).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2] = *src {
                    let packed = (b0 as i32) | ((b1 as i32) << 8) | ((b2 as i32) << 16);
                    let raw24 = (packed << 8) >> 8;
                    let raw = raw24 >> shift;
                    *dst = if raw == 0 {
                        f32::from_bits(0)
                    } else {
                        clamp_sample_f32(((raw as f64) * scale) as f32)
                    };
                }
            }
        }
        DeviceWireEncoding::Pcm32 => {
            let (shift, scale) = pcm_valid_bits_scale(valid_bits_per_sample, 32);
            for (src, dst) in in_bytes.chunks_exact(4).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2, b3] = *src {
                    let raw = i32::from_le_bytes([b0, b1, b2, b3]) >> shift;
                    *dst = if raw == 0 {
                        f32::from_bits(0)
                    } else {
                        clamp_sample_f32(((raw as f64) * scale) as f32)
                    };
                }
            }
        }
    }
}
