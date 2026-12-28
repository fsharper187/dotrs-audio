//! ALAC パケットデコーダ（`ID_SCE` / `ID_CPE` / `ID_LFE` / `ID_DSE` / `ID_FIL` / `ID_END`・escape 対応）です。

use alloc::vec;
use alloc::vec::Vec;

use crate::alac::ag::ag_decompress;
use crate::alac::bitstream::AlacBitReader;
use crate::alac::cookie::validate_alac_config;
use crate::alac::dp::{sign_extend, unpc_block};
use crate::alac::matrix::{combine_shifted_lsb, unmix_stereo_pair};
use crate::alac::types::{AlacChannelOrder, AlacConfig, standard_slot_to_pcm};
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;

const ID_SCE: u32 = 0;
const ID_CPE: u32 = 1;
const ID_LFE: u32 = 3;
const ID_DSE: u32 = 4;
const ID_FIL: u32 = 6;
const ID_END: u32 = 7;

struct PredictorHeader {
    prediction_type: u32,
    den_shift: u32,
    pb_factor: u32,
    num_coefs: usize,
    coefs: [i16; 32],
}

fn read_predictor_header(br: &mut AlacBitReader<'_>) -> CodecResult<PredictorHeader> {
    let prediction_type = br.read_bits(4)?;
    if prediction_type != 0 && prediction_type != 15 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "未対応の ALAC prediction_type です（0 または 15 のみ対応）",
        ));
    }
    let den_shift = br.read_bits(4)?;
    let pb_factor = br.read_bits(3)?;
    let num_coefs = br.read_bits(5)? as usize;
    let mut coefs = [0i16; 32];
    for k in 0..num_coefs {
        let val = br.read_signed_bits(16)? as i16;
        if let Some(slot) = coefs.get_mut(k) {
            *slot = val;
        }
    }
    Ok(PredictorHeader {
        prediction_type,
        den_shift,
        pb_factor,
        num_coefs,
        coefs,
    })
}

fn skip_dse_element(br: &mut AlacBitReader<'_>) -> CodecResult<()> {
    let _instance_tag = br.read_bits(4)?;
    let byte_align = br.read_bit()?;
    let mut count = br.read_bits(8)? as usize;
    if count == 255 {
        count = count.saturating_add(br.read_bits(8)? as usize);
    }
    if byte_align != 0 {
        br.align_to_byte()?;
    }
    br.skip_bytes(count)
}

fn skip_fil_element(br: &mut AlacBitReader<'_>) -> CodecResult<()> {
    let mut count = br.read_bits(4)? as usize;
    if count == 15 {
        let extra = br.read_bits(8)? as usize;
        count = count.saturating_add(extra).saturating_sub(1);
    }
    br.skip_bytes(count)
}

fn is_standard_element_layout(num_channels: u8, tags: &[u32]) -> bool {
    match num_channels {
        1 => tags == [ID_SCE],
        2 => tags == [ID_CPE],
        3 => tags == [ID_SCE, ID_CPE],
        4 => tags == [ID_SCE, ID_CPE, ID_SCE],
        5 => tags == [ID_SCE, ID_CPE, ID_CPE],
        6 => tags == [ID_SCE, ID_CPE, ID_CPE, ID_LFE],
        7 => tags == [ID_SCE, ID_CPE, ID_CPE, ID_SCE, ID_LFE],
        8 => tags == [ID_SCE, ID_CPE, ID_CPE, ID_CPE, ID_LFE],
        _ => false,
    }
}

/// ALAC 1 パケットを右詰め符号付き `i32` インターリーブ PCM へ復号するデコーダです。
pub struct AlacPacketDecoder {
    config: AlacConfig,
    channel_order: AlacChannelOrder,
    slot_bufs: Vec<Vec<i32>>,
    res_buf: Vec<i32>,
    tmp_buf: Vec<i32>,
    shifted_u: Vec<u16>,
    shifted_v: Vec<u16>,
}

impl AlacPacketDecoder {
    /// 設定とクォータを検証して ALAC パケットデコーダを構築します。
    pub fn create(config: AlacConfig, quota: &CodecQuota) -> CodecResult<Self> {
        validate_alac_config(&config, quota)?;
        let fl = config.frame_length as usize;
        let ch = config.num_channels as usize;
        Ok(Self {
            config,
            channel_order: AlacChannelOrder::WaveOrder,
            slot_bufs: vec![vec![0i32; fl]; ch],
            res_buf: vec![0i32; fl],
            tmp_buf: vec![0i32; fl],
            shifted_u: vec![0u16; fl],
            shifted_v: vec![0u16; fl],
        })
    }

    /// チャンネル順序マッピング方式を設定します。
    pub fn set_channel_order(&mut self, order: AlacChannelOrder) {
        self.channel_order = order;
    }

    /// 現在の `AlacConfig` を返します。
    pub const fn config(&self) -> &AlacConfig {
        &self.config
    }

    /// 1 個の ALAC パケットを復号し、`out_interleaved`（右詰め符号付き `i32`）へ書き込みます。
    ///
    /// 戻り値は実際に復号したサンプルフレーム数です。
    pub fn decode_packet_i32(
        &mut self,
        packet: &[u8],
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let total_ch = self.config.num_channels as usize;
        let max_fl = self.config.frame_length as usize;
        let bit_depth = u32::from(self.config.bit_depth);
        let mut br = AlacBitReader::new(packet);

        let mut ch_cursor = 0usize;
        let mut packet_frames: Option<usize> = None;
        let mut elem_tags = [0u32; 8];
        let mut elem_count = 0usize;

        loop {
            let tag = br.read_bits(3)?;
            match tag {
                ID_END => {
                    br.align_to_byte()?;
                    break;
                }
                ID_DSE => {
                    skip_dse_element(&mut br)?;
                }
                ID_FIL => {
                    skip_fil_element(&mut br)?;
                }
                ID_SCE | ID_LFE => {
                    if ch_cursor.saturating_add(1) > total_ch {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptData,
                            "ALAC パケット内チャンネル数が設定値を超過しました",
                        ));
                    }
                    if let Some(slot) = elem_tags.get_mut(elem_count) {
                        *slot = tag;
                        elem_count = elem_count.saturating_add(1);
                    }
                    let frames =
                        self.decode_single_element(&mut br, ch_cursor, max_fl, bit_depth)?;
                    if let Some(prev) = packet_frames {
                        if prev != frames {
                            return Err(CodecError::new(
                                CodecErrorKind::CorruptData,
                                "ALAC パケット内エレメントのサンプル数が一致しません",
                            ));
                        }
                    } else {
                        packet_frames = Some(frames);
                    }
                    ch_cursor = ch_cursor.saturating_add(1);
                }
                ID_CPE => {
                    if ch_cursor.saturating_add(2) > total_ch {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptData,
                            "ALAC パケット内チャンネル数が設定値を超過しました",
                        ));
                    }
                    if let Some(slot) = elem_tags.get_mut(elem_count) {
                        *slot = tag;
                        elem_count = elem_count.saturating_add(1);
                    }
                    let frames = self.decode_pair_element(&mut br, ch_cursor, max_fl, bit_depth)?;
                    if let Some(prev) = packet_frames {
                        if prev != frames {
                            return Err(CodecError::new(
                                CodecErrorKind::CorruptData,
                                "ALAC パケット内エレメントのサンプル数が一致しません",
                            ));
                        }
                    } else {
                        packet_frames = Some(frames);
                    }
                    ch_cursor = ch_cursor.saturating_add(2);
                }
                _ => {
                    return Err(CodecError::new(
                        CodecErrorKind::UnsupportedEncoding,
                        "未対応の ALAC エレメントタグです",
                    ));
                }
            }
        }

        if ch_cursor != total_ch {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "ALAC パケット内チャンネル数が設定値と一致しません",
            ));
        }

        let frames = packet_frames.unwrap_or(0);
        let needed = frames
            .checked_mul(total_ch)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if out_interleaved.len() < needed {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }

        let use_wave_map = self.channel_order == AlacChannelOrder::WaveOrder
            && is_standard_element_layout(
                self.config.num_channels,
                elem_tags.get(..elem_count).unwrap_or(&[]),
            );
        let map = standard_slot_to_pcm(self.config.num_channels);

        for slot in 0..total_ch {
            let pcm_ch = if use_wave_map {
                map.get(slot).copied().unwrap_or(slot)
            } else {
                slot
            };
            let src = self
                .slot_bufs
                .get(slot)
                .and_then(|v| v.get(..frames))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            for (f, &sample) in src.iter().enumerate() {
                let dst_idx = f.saturating_mul(total_ch).saturating_add(pcm_ch);
                if let Some(d) = out_interleaved.get_mut(dst_idx) {
                    *d = sample;
                }
            }
        }
        Ok(frames)
    }

    fn read_element_header(
        &self,
        br: &mut AlacBitReader<'_>,
        max_fl: usize,
        bit_depth: u32,
    ) -> CodecResult<(usize, u8, bool)> {
        let _instance_tag = br.read_bits(4)?;
        let unused_header = br.read_bits(12)?;
        if unused_header != 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "ALAC エレメントの unused_header が 0 ではありません",
            ));
        }
        let has_size = br.read_bit()? != 0;
        let bytes_shifted = br.read_bits(2)? as u8;
        if bytes_shifted == 3 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "ALAC bytes_shifted = 3 は不正値です",
            ));
        }
        if u32::from(bytes_shifted).saturating_mul(8) >= bit_depth {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "ALAC bytes_shifted がビット深度以上です",
            ));
        }
        let escape_flag = br.read_bit()? != 0;
        let num_samples = if has_size {
            let sz = br.read_bits(32)? as usize;
            if sz == 0 || sz > max_fl {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "ALAC エレメントのサンプル数が frame_length 範囲外です",
                ));
            }
            sz
        } else {
            max_fl
        };
        Ok((num_samples, bytes_shifted, escape_flag))
    }

    fn decode_single_element(
        &mut self,
        br: &mut AlacBitReader<'_>,
        slot_ch: usize,
        max_fl: usize,
        bit_depth: u32,
    ) -> CodecResult<usize> {
        let (num_samples, bytes_shifted, escape_flag) =
            self.read_element_header(br, max_fl, bit_depth)?;

        if escape_flag {
            let out = self
                .slot_bufs
                .get_mut(slot_ch)
                .and_then(|v| v.get_mut(..num_samples))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            for dst in out.iter_mut() {
                *dst = br.read_signed_bits(bit_depth)?;
            }
            return Ok(num_samples);
        }

        let _mix_bits = br.read_bits(8)?;
        let _mix_res = br.read_signed_bits(8)?;
        let pred = read_predictor_header(br)?;
        let shift_bits = u32::from(bytes_shifted).saturating_mul(8);
        let chan_bits = bit_depth.saturating_sub(shift_bits);
        if chan_bits == 0 || chan_bits > 32 {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
        }

        if bytes_shifted > 0 {
            let sh = self
                .shifted_u
                .get_mut(..num_samples)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            for dst in sh.iter_mut() {
                *dst = br.read_bits(shift_bits)? as u16;
            }
        }

        let res = self
            .res_buf
            .get_mut(..num_samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        ag_decompress(
            br,
            u32::from(self.config.mb),
            u32::from(self.config.pb),
            u32::from(self.config.kb),
            pred.pb_factor,
            u32::from(self.config.max_run),
            chan_bits,
            res,
        )?;

        let out = self
            .slot_bufs
            .get_mut(slot_ch)
            .and_then(|v| v.get_mut(..num_samples))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        if pred.prediction_type == 15 {
            let tmp = self
                .tmp_buf
                .get_mut(..num_samples)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            unpc_block(
                res,
                tmp,
                &pred.coefs,
                pred.num_coefs,
                pred.den_shift,
                chan_bits,
            )?;
            unpc_block(tmp, out, &[], 31, 0, chan_bits)?;
        } else {
            unpc_block(
                res,
                out,
                &pred.coefs,
                pred.num_coefs,
                pred.den_shift,
                chan_bits,
            )?;
        }

        if bytes_shifted > 0 {
            for (i, dst) in out.iter_mut().enumerate() {
                let lo = self.shifted_u.get(i).copied().unwrap_or(0);
                *dst = combine_shifted_lsb(*dst, lo, bytes_shifted);
            }
        }
        for dst in out.iter_mut() {
            *dst = sign_extend(*dst, bit_depth);
        }
        Ok(num_samples)
    }

    fn decode_pair_element(
        &mut self,
        br: &mut AlacBitReader<'_>,
        slot_ch: usize,
        max_fl: usize,
        bit_depth: u32,
    ) -> CodecResult<usize> {
        let (num_samples, bytes_shifted, escape_flag) =
            self.read_element_header(br, max_fl, bit_depth)?;

        if escape_flag {
            for i in 0..num_samples {
                let l = br.read_signed_bits(bit_depth)?;
                let r = br.read_signed_bits(bit_depth)?;
                if let Some(d0) = self.slot_bufs.get_mut(slot_ch).and_then(|v| v.get_mut(i)) {
                    *d0 = l;
                }
                if let Some(d1) = self
                    .slot_bufs
                    .get_mut(slot_ch.saturating_add(1))
                    .and_then(|v| v.get_mut(i))
                {
                    *d1 = r;
                }
            }
            return Ok(num_samples);
        }

        let mix_bits = br.read_bits(8)? as u8;
        let mix_res = br.read_signed_bits(8)? as i8;
        let pred_u = read_predictor_header(br)?;
        let pred_v = read_predictor_header(br)?;
        let shift_bits = u32::from(bytes_shifted).saturating_mul(8);
        let chan_bits = bit_depth.saturating_sub(shift_bits).saturating_add(1);
        if chan_bits == 0 || chan_bits > 32 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "ALAC ステレオ予測器ビット幅 chan_bits が上限 32 を超過しました",
            ));
        }

        if bytes_shifted > 0 {
            for i in 0..num_samples {
                let u_lo = br.read_bits(shift_bits)? as u16;
                let v_lo = br.read_bits(shift_bits)? as u16;
                if let Some(du) = self.shifted_u.get_mut(i) {
                    *du = u_lo;
                }
                if let Some(dv) = self.shifted_v.get_mut(i) {
                    *dv = v_lo;
                }
            }
        }

        // U チャンネル復号
        {
            let res = self
                .res_buf
                .get_mut(..num_samples)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            ag_decompress(
                br,
                u32::from(self.config.mb),
                u32::from(self.config.pb),
                u32::from(self.config.kb),
                pred_u.pb_factor,
                u32::from(self.config.max_run),
                chan_bits,
                res,
            )?;
            let out_u = self
                .slot_bufs
                .get_mut(slot_ch)
                .and_then(|v| v.get_mut(..num_samples))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            if pred_u.prediction_type == 15 {
                let tmp = self
                    .tmp_buf
                    .get_mut(..num_samples)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                unpc_block(
                    res,
                    tmp,
                    &pred_u.coefs,
                    pred_u.num_coefs,
                    pred_u.den_shift,
                    chan_bits,
                )?;
                unpc_block(tmp, out_u, &[], 31, 0, chan_bits)?;
            } else {
                unpc_block(
                    res,
                    out_u,
                    &pred_u.coefs,
                    pred_u.num_coefs,
                    pred_u.den_shift,
                    chan_bits,
                )?;
            }
        }

        // V チャンネル復号
        {
            let res = self
                .res_buf
                .get_mut(..num_samples)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            ag_decompress(
                br,
                u32::from(self.config.mb),
                u32::from(self.config.pb),
                u32::from(self.config.kb),
                pred_v.pb_factor,
                u32::from(self.config.max_run),
                chan_bits,
                res,
            )?;
            let out_v = self
                .slot_bufs
                .get_mut(slot_ch.saturating_add(1))
                .and_then(|v| v.get_mut(..num_samples))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            if pred_v.prediction_type == 15 {
                let tmp = self
                    .tmp_buf
                    .get_mut(..num_samples)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
                unpc_block(
                    res,
                    tmp,
                    &pred_v.coefs,
                    pred_v.num_coefs,
                    pred_v.den_shift,
                    chan_bits,
                )?;
                unpc_block(tmp, out_v, &[], 31, 0, chan_bits)?;
            } else {
                unpc_block(
                    res,
                    out_v,
                    &pred_v.coefs,
                    pred_v.num_coefs,
                    pred_v.den_shift,
                    chan_bits,
                )?;
            }
        }

        // ステレオ逆混合 & Shifted LSB 再結合
        for i in 0..num_samples {
            let u = self
                .slot_bufs
                .get(slot_ch)
                .and_then(|v| v.get(i))
                .copied()
                .unwrap_or(0);
            let v = self
                .slot_bufs
                .get(slot_ch.saturating_add(1))
                .and_then(|v| v.get(i))
                .copied()
                .unwrap_or(0);
            let (mut l, mut r) = unmix_stereo_pair(u, v, mix_bits, mix_res);
            if bytes_shifted > 0 {
                let l_lo = self.shifted_u.get(i).copied().unwrap_or(0);
                let r_lo = self.shifted_v.get(i).copied().unwrap_or(0);
                l = combine_shifted_lsb(l, l_lo, bytes_shifted);
                r = combine_shifted_lsb(r, r_lo, bytes_shifted);
            }
            if let Some(dl) = self.slot_bufs.get_mut(slot_ch).and_then(|v| v.get_mut(i)) {
                *dl = sign_extend(l, bit_depth);
            }
            if let Some(dr) = self
                .slot_bufs
                .get_mut(slot_ch.saturating_add(1))
                .and_then(|v| v.get_mut(i))
            {
                *dr = sign_extend(r, bit_depth);
            }
        }
        Ok(num_samples)
    }
}
