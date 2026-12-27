//! Xiph.Org Vorbis I 仕様 §6 Floor Type 0（Bark マップ・LSP 余弦積カーブ合成）です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::vorbis::bitreader::{VorbisBitReader, vorbis_ilog};
use crate::vorbis::codebook::{VorbisCodebook, VorbisLookupType};

/// Vorbis I Floor Type 0 構成です。
#[derive(Clone, Debug)]
pub struct VorbisFloor0 {
    order: u8,
    rate: u16,
    bark_map_size: u16,
    amplitude_bits: u8,
    amplitude_offset: u8,
    book_list: Vec<u8>,
    bark_map_0: Vec<u16>,
    bark_map_1: Vec<u16>,
}

fn bark_scale(freq_hz: f32) -> f32 {
    let t1 = 13.1f32 * MathF::atan(0.00074f32 * freq_hz);
    let t2 = 2.24f32 * MathF::atan(0.000_000_018_5f32 * freq_hz * freq_hz);
    let t3 = 0.0001f32 * freq_hz;
    t1 + t2 + t3
}

fn build_bark_map(n: usize, rate: u16, bark_map_size: u16) -> Vec<u16> {
    let mut map = Vec::with_capacity(n);
    if n == 0 || bark_map_size == 0 {
        return map;
    }
    let rate_f = rate as f32;
    let map_size_f = bark_map_size as f32;
    let denom = bark_scale(0.5f32 * rate_f);
    let max_idx = (bark_map_size.saturating_sub(1)) as f32;
    let inv_2n = 1.0f32 / (2.0f32 * (n as f32));
    for i in 0..n {
        let freq = rate_f * (i as f32) * inv_2n;
        let val = if denom > 0.0f32 {
            MathF::floor(bark_scale(freq) * map_size_f / denom)
        } else {
            0.0f32
        };
        let clamped = if val < 0.0f32 {
            0.0f32
        } else if val > max_idx {
            max_idx
        } else {
            val
        };
        map.push(clamped as u16);
    }
    map
}

impl VorbisFloor0 {
    /// Setup パケットの現在ビット位置から Floor Type 0 構成を解析します。
    pub fn parse(
        br: &mut VorbisBitReader<'_>,
        codebooks: &[VorbisCodebook],
        blocksize_0: u16,
        blocksize_1: u16,
    ) -> CodecResult<Self> {
        let order = br
            .read_bits(8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u8;
        let rate = br
            .read_bits(16)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u16;
        let bark_map_size = br
            .read_bits(16)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u16;
        let amplitude_bits = br
            .read_bits(6)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u8;
        let amplitude_offset = br
            .read_bits(8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u8;
        let num_books = (br
            .read_bits(4)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as usize)
            .saturating_add(1);

        if order == 0 || rate == 0 || bark_map_size == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Floor 0 の order/rate/bark_map_size が 0 です",
            ));
        }

        let mut book_list = Vec::with_capacity(num_books);
        for _ in 0..num_books {
            let book_idx = br
                .read_bits(8)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                as u8;
            let Some(cb) = codebooks.get(book_idx as usize) else {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Floor 0 の参照コードブック番号が範囲外です",
                ));
            };
            if cb.lookup_type() == VorbisLookupType::None || cb.dimensions() == 0 {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Floor 0 は VQ 対応（次元 1 以上）のコードブックが必要です",
                ));
            }
            book_list.push(book_idx);
        }

        let n0 = (blocksize_0 / 2) as usize;
        let n1 = (blocksize_1 / 2) as usize;
        let bark_map_0 = build_bark_map(n0, rate, bark_map_size);
        let bark_map_1 = build_bark_map(n1, rate, bark_map_size);

        Ok(Self {
            order,
            rate,
            bark_map_size,
            amplitude_bits,
            amplitude_offset,
            book_list,
            bark_map_0,
            bark_map_1,
        })
    }

    /// テスト・検証用に直接パラメータから Floor Type 0 を構築します。
    pub fn from_params_for_test(
        order: u8,
        rate: u16,
        bark_map_size: u16,
        amplitude_bits: u8,
        amplitude_offset: u8,
        book_list: Vec<u8>,
        blocksize_0: u16,
        blocksize_1: u16,
    ) -> CodecResult<Self> {
        if order == 0 || rate == 0 || bark_map_size == 0 || book_list.is_empty() {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidParameter));
        }
        let n0 = (blocksize_0 / 2) as usize;
        let n1 = (blocksize_1 / 2) as usize;
        Ok(Self {
            order,
            rate,
            bark_map_size,
            amplitude_bits,
            amplitude_offset,
            book_list,
            bark_map_0: build_bark_map(n0, rate, bark_map_size),
            bark_map_1: build_bark_map(n1, rate, bark_map_size),
        })
    }

    /// 事前計算済み Bark マップを返します。
    pub fn bark_map(&self, is_long: bool) -> &[u16] {
        if is_long {
            &self.bark_map_1
        } else {
            &self.bark_map_0
        }
    }

    /// `order` 値を返します。
    pub const fn order(&self) -> u8 {
        self.order
    }

    /// 基準レート値を返します。
    pub const fn rate(&self) -> u16 {
        self.rate
    }

    /// 既知の LSP 係数角（ラジアン）と正規化振幅から Floor 0 線形カーブを合成します。
    pub fn synthesize_from_lsp(
        &self,
        amp: u64,
        lsp_angles: &[f32],
        is_long: bool,
        out_floor: &mut [f32],
    ) {
        let map = self.bark_map(is_long);
        let n = map.len().min(out_floor.len());
        if amp == 0 || lsp_angles.is_empty() {
            for slot in out_floor.iter_mut() {
                *slot = 0.0f32;
            }
            return;
        }
        let max_amp = if self.amplitude_bits == 0 {
            0.0f32
        } else if self.amplitude_bits >= 64 {
            u64::MAX as f32
        } else {
            ((1u64 << self.amplitude_bits).saturating_sub(1)) as f32
        };
        if max_amp <= 0.0f32 {
            for slot in out_floor.iter_mut() {
                *slot = 0.0f32;
            }
            return;
        }

        let order = lsp_angles.len();
        let lsp_cos: Vec<f32> = lsp_angles.iter().map(|&a| MathF::cos(a)).collect();
        let pi_over_map = MathF::PI / (self.bark_map_size as f32);
        let amp_f = amp as f32;
        let offset_f = self.amplitude_offset as f32;
        let mut prev_map_val: Option<u16> = None;
        let mut prev_gain = 0.0f32;

        for (i, dst) in out_floor.iter_mut().take(n).enumerate() {
            let map_val = map.get(i).copied().unwrap_or(0);
            if prev_map_val == Some(map_val) {
                *dst = prev_gain;
                continue;
            }
            let omega = pi_over_map * (map_val as f32);
            let cos_w = MathF::cos(omega);
            let mut p_prod = 1.0f32;
            let mut q_prod = 1.0f32;
            for (j, &lc) in lsp_cos.iter().enumerate() {
                let factor = 2.0f32 * (lc - cos_w);
                if (j & 1) == 0 {
                    q_prod *= factor;
                } else {
                    p_prod *= factor;
                }
            }
            let r = if (order & 1) == 0 {
                0.5f32 * (p_prod * p_prod * (1.0f32 - cos_w) + q_prod * q_prod * (1.0f32 + cos_w))
            } else {
                p_prod * p_prod * (1.0f32 - cos_w * cos_w) + 0.25f32 * q_prod * q_prod
            };
            let sqrt_r = MathF::sqrt(MathF::max(r, 0.0f32));
            let denom = max_amp * sqrt_r;
            let gain = if denom > 0.0f32 {
                let exp_arg = 0.115_129_25f32 * ((amp_f * offset_f) / denom - offset_f);
                let g = MathF::exp(exp_arg);
                if g.is_finite() { g } else { 0.0f32 }
            } else {
                0.0f32
            };
            prev_map_val = Some(map_val);
            prev_gain = gain;
            *dst = gain;
        }
        for slot in out_floor.iter_mut().skip(n) {
            *slot = 0.0f32;
        }
    }

    /// オーディオパケットから Floor Type 0 を復号し、使用中であれば `Ok(true)` を返します。
    pub fn decode_packet(
        &self,
        br: &mut VorbisBitReader<'_>,
        codebooks: &[VorbisCodebook],
        is_long: bool,
        out_floor: &mut [f32],
    ) -> CodecResult<bool> {
        let Some(amp) = br.read_bits_u64(self.amplitude_bits) else {
            for slot in out_floor.iter_mut() {
                *slot = 0.0f32;
            }
            return Ok(false);
        };
        if amp == 0 {
            for slot in out_floor.iter_mut() {
                *slot = 0.0f32;
            }
            return Ok(false);
        }

        let book_bits = vorbis_ilog(self.book_list.len() as i64);
        let book_slot = br.read_bits(book_bits).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptData,
                "Vorbis Floor 0 のコードブック番号読み取りに失敗しました",
            )
        })? as usize;
        let &book_idx = self.book_list.get(book_slot).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptData,
                "Vorbis Floor 0 のコードブック選択番号が範囲外です",
            )
        })?;
        let cb = codebooks.get(book_idx as usize).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptData,
                "Vorbis Floor 0 のコードブック参照が範囲外です",
            )
        })?;
        let dim = cb.dimensions() as usize;
        if dim == 0 {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
        }

        let order = self.order as usize;
        let mut lsp = Vec::with_capacity(order.saturating_add(dim));
        let mut chunk = vec![0.0f32; dim];
        let mut last = 0.0f32;
        while lsp.len() < order {
            let sym = cb.decode_scalar(br)?;
            cb.lookup_vq(sym, &mut chunk)?;
            for &val in &chunk {
                lsp.push(val + last);
            }
            if let Some(&tail) = lsp.last() {
                last = tail;
            }
        }
        lsp.truncate(order);
        self.synthesize_from_lsp(amp, &lsp, is_long, out_floor);
        Ok(true)
    }
}
