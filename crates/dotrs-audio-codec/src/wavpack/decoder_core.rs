//! 非ジェネリック WavPack デコーダコア（`.wv` 単体可逆/非可逆 ＋ `.wv + .wvc` 完全可逆復元）です。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecReadSeek;
use crate::pcm::{f32_to_i16, f32_to_i32, i32_to_f32, i32_to_f64, i32_to_i16, sanitize_f32};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};
use crate::wavpack::block_decode::{
    decode_block_pair_to_samples, read_exact_vec, skip_to_next_audio_block,
};
use crate::wavpack::subblocks::{
    decode_channel_info_subblock, decode_sample_rate_subblock, parse_subblocks,
};

struct BlockIndexEntry {
    block_index: u64,
    block_samples: u32,
    wv_offset: u64,
    wvc_offset: Option<u64>,
}

/// 1 ブロック分のデコード済みデータ（整数または生 IEEE `f32` ビット列）です。
struct DecodedGroup {
    block_index: u64,
    block_samples: usize,
    frame_cursor: usize,
    int_samples: Vec<i32>,
    float_samples: Vec<f32>,
}

/// `.wv` 単体および `.wv + .wvc` ペアを駆動する非ジェネリック WavPack デコーダコアです。
pub struct WavPackDecoderCore {
    pub info: AudioStreamInfo,
    quota: CodecQuota,
    is_float: bool,
    is_hybrid: bool,
    has_correction: bool,
    raw_bits: u16,
    pos_frames: u64,
    wv_start_pos: u64,
    wvc_start_pos: u64,
    wv_stream_len: Option<u64>,
    wvc_stream_len: Option<u64>,
    current_group: DecodedGroup,
    index: Vec<BlockIndexEntry>,
    indexed_end_frame: u64,
    eof_reached: bool,
}

impl WavPackDecoderCore {
    /// `.wv`（および任意の `.wvc` 補正リーダー）からデコーダコアを開きます。
    pub fn open(
        wv_reader: &mut dyn CodecReadSeek,
        mut wvc_reader: Option<&mut dyn CodecReadSeek>,
        quota: &CodecQuota,
    ) -> CodecResult<Self> {
        let wv_start_pos = wv_reader.position()?;
        let wv_stream_len = wv_reader.stream_len()?;
        let (wvc_start_pos, wvc_stream_len) = match wvc_reader.as_mut() {
            Some(cr) => (cr.position()?, cr.stream_len()?),
            None => (0, None),
        };

        let Some((first_pos, first_hdr)) =
            skip_to_next_audio_block(wv_reader, wv_stream_len, quota)?
        else {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack ストリーム内に有効な音声ブロックが存在しません",
            ));
        };
        if !first_hdr.is_initial_block() {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack 先頭ブロックに INITIAL_BLOCK フラグが設定されていません",
            ));
        }

        let first_body = read_exact_vec(wv_reader, first_hdr.body_bytes())?;
        let first_sub = parse_subblocks(&first_body, quota)?;

        let sample_rate = match first_hdr.standard_sample_rate() {
            Some(sr) => sr,
            None => {
                let sr_bytes = first_sub.sample_rate.ok_or_else(|| {
                    CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "WavPack カスタムサンプルレート用の ID_SAMPLE_RATE が欠落しています",
                    )
                })?;
                decode_sample_rate_subblock(sr_bytes)?
            }
        };
        quota.validate_sample_rate(sample_rate)?;

        let (channels, channel_mask) = if let Some(ci) = first_sub.channel_info {
            decode_channel_info_subblock(ci)?
        } else if first_hdr.is_false_stereo() {
            (2u16, AudioStreamInfo::default_channel_mask(2))
        } else if first_hdr.is_mono_flag() {
            (1u16, AudioStreamInfo::default_channel_mask(1))
        } else {
            (2u16, AudioStreamInfo::default_channel_mask(2))
        };
        quota.validate_channels(channels)?;

        let raw_bits = if first_hdr.is_float() {
            32u16
        } else {
            let stored = (first_hdr.bytes_stored() as u16).saturating_mul(8);
            stored.saturating_sub(first_hdr.shift_lsb() as u16).max(8)
        };
        let is_float = first_hdr.is_float();
        let is_hybrid = first_hdr.is_hybrid();
        let has_correction = wvc_reader.is_some();

        let _ = wv_reader.seek_abs(first_pos)?;
        let mut index = Vec::new();
        index.push(BlockIndexEntry {
            block_index: first_hdr.block_index,
            block_samples: first_hdr.block_samples,
            wv_offset: first_pos,
            wvc_offset: if has_correction {
                Some(wvc_start_pos)
            } else {
                None
            },
        });

        let info = AudioStreamInfo {
            container: ContainerFormat::WavPack,
            encoding: WaveSampleEncoding::WavPack,
            sample_rate,
            channels,
            bits_per_sample: if is_float { 32 } else { raw_bits.min(32) },
            valid_bits_per_sample: raw_bits.min(32),
            channel_mask,
            block_align: 0,
            samples_per_block: first_hdr.block_samples,
            total_frames: first_hdr.total_samples,
            data_byte_len: wv_stream_len.unwrap_or(0).saturating_sub(wv_start_pos),
            is_extensible: false,
        };

        Ok(Self {
            info,
            quota: *quota,
            is_float,
            is_hybrid,
            has_correction,
            raw_bits,
            pos_frames: 0,
            wv_start_pos: first_pos,
            wvc_start_pos,
            wv_stream_len,
            wvc_stream_len,
            current_group: DecodedGroup {
                block_index: 0,
                block_samples: 0,
                frame_cursor: 0,
                int_samples: Vec::new(),
                float_samples: Vec::new(),
            },
            index,
            indexed_end_frame: first_hdr.block_index,
            eof_reached: false,
        })
    }

    /// 浮動小数点 `f32` WavPack ストリームかどうかを返します。
    pub const fn is_float(&self) -> bool {
        self.is_float
    }

    /// ハイブリッドモード（`HYBRID_FLAG`）かどうかを返します。
    pub const fn is_hybrid(&self) -> bool {
        self.is_hybrid
    }

    /// `.wvc` 補正リーダー併用モードかどうかを返します。
    pub const fn has_correction(&self) -> bool {
        self.has_correction
    }

    /// 現在再生位置（フレーム単位）を返します。
    pub const fn position_frames(&self) -> u64 {
        self.pos_frames
    }

    /// 残りフレーム数を返します（不明時は `None`）。
    pub fn remaining_frames(&self) -> Option<u64> {
        self.info
            .total_frames
            .map(|tot| tot.saturating_sub(self.pos_frames))
    }

    /// 終端へ到達しているかを返します。
    pub fn is_finished(&self) -> bool {
        if let Some(tot) = self.info.total_frames
            && self.pos_frames >= tot
        {
            return true;
        }
        self.eof_reached && self.current_group.frame_cursor >= self.current_group.block_samples
    }

    fn record_index_entry(
        &mut self,
        block_index: u64,
        block_samples: u32,
        wv_offset: u64,
        wvc_offset: Option<u64>,
    ) {
        let should_push = match self.index.last() {
            Some(last) => block_index > last.block_index,
            None => true,
        };
        if should_push {
            self.index.push(BlockIndexEntry {
                block_index,
                block_samples,
                wv_offset,
                wvc_offset,
            });
            self.indexed_end_frame = block_index.saturating_add(block_samples as u64);
        }
    }

    fn load_next_group(
        &mut self,
        wv_reader: &mut dyn CodecReadSeek,
        mut wvc_reader: Option<&mut (dyn CodecReadSeek + '_)>,
    ) -> CodecResult<bool> {
        let Some((group_wv_pos, first_hdr)) =
            skip_to_next_audio_block(wv_reader, self.wv_stream_len, &self.quota)?
        else {
            self.eof_reached = true;
            return Ok(false);
        };
        let group_wvc_pos = match wvc_reader.as_mut() {
            Some(cr) => Some(cr.position()?),
            None => None,
        };
        self.record_index_entry(
            first_hdr.block_index,
            first_hdr.block_samples,
            group_wv_pos,
            group_wvc_pos,
        );

        let frames = first_hdr.block_samples as usize;
        let total_ch = self.info.channels as usize;
        let out_total = frames
            .checked_mul(total_ch)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.quota
            .validate_decode_alloc_bytes(out_total.saturating_mul(4))?;

        let mut int_out = vec![0i32; out_total];
        let mut float_out = if self.is_float {
            vec![0.0f32; out_total]
        } else {
            Vec::new()
        };

        let mut cur_hdr = first_hdr;
        let mut ch_offset = 0usize;
        let mut blocks_in_group = 0usize;

        loop {
            blocks_in_group = blocks_in_group.saturating_add(1);
            if blocks_in_group > 64 {
                return Err(CodecError::new(
                    CodecErrorKind::QuotaExceeded,
                    "WavPack マルチチャンネルブロック群の段数が上限を超過しました",
                ));
            }
            if cur_hdr.block_index != first_hdr.block_index
                || cur_hdr.block_samples != first_hdr.block_samples
            {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "WavPack マルチチャンネルブロック群の境界が一致しません",
                ));
            }
            let wv_body = read_exact_vec(wv_reader, cur_hdr.body_bytes())?;

            let wvc_owned = match wvc_reader.as_mut() {
                Some(cr) => {
                    let Some((_, chdr)) =
                        skip_to_next_audio_block(*cr, self.wvc_stream_len, &self.quota)?
                    else {
                        return Err(CodecError::new(
                            CodecErrorKind::UnexpectedEof,
                            "WavPack .wvc 補正ストリームが途中で終端へ到達しました",
                        ));
                    };
                    let cbody = read_exact_vec(*cr, chdr.body_bytes())?;
                    Some((chdr, cbody))
                }
                None => None,
            };

            let wvc_ref = wvc_owned.as_ref().map(|(h, b)| (h, b.as_slice()));
            let (blk_int, blk_float) =
                decode_block_pair_to_samples(&cur_hdr, &wv_body, wvc_ref, &self.quota)?;

            let blk_ch = if cur_hdr.is_mono_flag() {
                1usize
            } else {
                2usize
            };
            if cur_hdr.is_false_stereo() && blk_ch == 1 && ch_offset.saturating_add(2) <= total_ch {
                for f in 0..frames {
                    let base = f.saturating_mul(total_ch).saturating_add(ch_offset);
                    if self.is_float {
                        let fv = blk_float
                            .as_ref()
                            .and_then(|v| v.get(f))
                            .copied()
                            .unwrap_or(0.0f32);
                        if let Some(d0) = float_out.get_mut(base) {
                            *d0 = fv;
                        }
                        if let Some(d1) = float_out.get_mut(base.saturating_add(1)) {
                            *d1 = fv;
                        }
                    } else {
                        let iv = blk_int.get(f).copied().unwrap_or(0);
                        if let Some(d0) = int_out.get_mut(base) {
                            *d0 = iv;
                        }
                        if let Some(d1) = int_out.get_mut(base.saturating_add(1)) {
                            *d1 = iv;
                        }
                    }
                }
                ch_offset = ch_offset.saturating_add(2);
            } else {
                if ch_offset.saturating_add(blk_ch) > total_ch {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "WavPack ブロック群のチャンネル合計数が宣言値を超過しました",
                    ));
                }
                for f in 0..frames {
                    for c in 0..blk_ch {
                        let src_idx = f.saturating_mul(blk_ch).saturating_add(c);
                        let dst_idx = f
                            .saturating_mul(total_ch)
                            .saturating_add(ch_offset)
                            .saturating_add(c);
                        if self.is_float {
                            if let (Some(&fv), Some(dst)) = (
                                blk_float.as_ref().and_then(|v| v.get(src_idx)),
                                float_out.get_mut(dst_idx),
                            ) {
                                *dst = fv;
                            }
                        } else if let (Some(&iv), Some(dst)) =
                            (blk_int.get(src_idx), int_out.get_mut(dst_idx))
                        {
                            *dst = iv;
                        }
                    }
                }
                ch_offset = ch_offset.saturating_add(blk_ch);
            }

            if cur_hdr.is_final_block() {
                break;
            }
            let Some((_, next_hdr)) =
                skip_to_next_audio_block(wv_reader, self.wv_stream_len, &self.quota)?
            else {
                return Err(CodecError::new(
                    CodecErrorKind::UnexpectedEof,
                    "WavPack マルチチャンネルブロック群に FINAL_BLOCK がありません",
                ));
            };
            cur_hdr = next_hdr;
        }

        if ch_offset != total_ch {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack ブロック群のチャンネル数が宣言値と一致しません",
            ));
        }

        self.current_group = DecodedGroup {
            block_index: first_hdr.block_index,
            block_samples: frames,
            frame_cursor: 0,
            int_samples: int_out,
            float_samples: float_out,
        };
        Ok(true)
    }

    fn ensure_ready(
        &mut self,
        wv_reader: &mut dyn CodecReadSeek,
        wvc_reader: Option<&mut (dyn CodecReadSeek + '_)>,
    ) -> CodecResult<usize> {
        if let Some(tot) = self.info.total_frames
            && self.pos_frames >= tot
        {
            return Ok(0);
        }
        let rem = self
            .current_group
            .block_samples
            .saturating_sub(self.current_group.frame_cursor);
        if rem > 0 {
            return Ok(rem);
        }
        if !self.load_next_group(wv_reader, wvc_reader)? {
            return Ok(0);
        }
        Ok(self.current_group.block_samples)
    }

    fn raw_int_to_left_i32(&self, raw: i32) -> i32 {
        let bits = self.raw_bits as u32;
        if bits >= 32 || bits == 0 {
            raw
        } else {
            let shift = 32u32.saturating_sub(bits);
            (raw as u32).wrapping_shl(shift) as i32
        }
    }

    /// 宣言ビット幅の右詰め生 `i32`（Float 時は左詰め `i32` 相当）へ復号します。
    pub fn decode_raw_i32(
        &mut self,
        wv_reader: &mut dyn CodecReadSeek,
        mut wvc_reader: Option<&mut (dyn CodecReadSeek + '_)>,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let req_frames = out_interleaved.len() / ch;
        let mut written = 0usize;
        while written < req_frames {
            let avail = self.ensure_ready(wv_reader, wvc_reader.as_deref_mut())?;
            if avail == 0 {
                break;
            }
            let take = avail.min(req_frames.saturating_sub(written));
            let src_start = self.current_group.frame_cursor.saturating_mul(ch);
            let dst_start = written.saturating_mul(ch);
            let sample_count = take.saturating_mul(ch);
            if self.is_float {
                if let (Some(src), Some(dst)) = (
                    self.current_group
                        .float_samples
                        .get(src_start..src_start.saturating_add(sample_count)),
                    out_interleaved.get_mut(dst_start..dst_start.saturating_add(sample_count)),
                ) {
                    for (d, &fv) in dst.iter_mut().zip(src.iter()) {
                        *d = f32_to_i32(sanitize_f32(fv));
                    }
                }
            } else if let (Some(src), Some(dst)) = (
                self.current_group
                    .int_samples
                    .get(src_start..src_start.saturating_add(sample_count)),
                out_interleaved.get_mut(dst_start..dst_start.saturating_add(sample_count)),
            ) {
                dst.copy_from_slice(src);
            }
            self.current_group.frame_cursor = self.current_group.frame_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    /// 生の有限 IEEE `f32` ビット（`-0.0` や非正規化数を含む完全可逆取得）へ復号します。
    pub fn decode_raw_f32(
        &mut self,
        wv_reader: &mut dyn CodecReadSeek,
        mut wvc_reader: Option<&mut (dyn CodecReadSeek + '_)>,
        out_interleaved: &mut [f32],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let req_frames = out_interleaved.len() / ch;
        let mut written = 0usize;
        while written < req_frames {
            let avail = self.ensure_ready(wv_reader, wvc_reader.as_deref_mut())?;
            if avail == 0 {
                break;
            }
            let take = avail.min(req_frames.saturating_sub(written));
            let src_start = self.current_group.frame_cursor.saturating_mul(ch);
            let dst_start = written.saturating_mul(ch);
            let sample_count = take.saturating_mul(ch);
            if self.is_float {
                if let (Some(src), Some(dst)) = (
                    self.current_group
                        .float_samples
                        .get(src_start..src_start.saturating_add(sample_count)),
                    out_interleaved.get_mut(dst_start..dst_start.saturating_add(sample_count)),
                ) {
                    dst.copy_from_slice(src);
                }
            } else if let (Some(src), Some(dst)) = (
                self.current_group
                    .int_samples
                    .get(src_start..src_start.saturating_add(sample_count)),
                out_interleaved.get_mut(dst_start..dst_start.saturating_add(sample_count)),
            ) {
                for (d, &iv) in dst.iter_mut().zip(src.iter()) {
                    *d = i32_to_f32(self.raw_int_to_left_i32(iv));
                }
            }
            self.current_group.frame_cursor = self.current_group.frame_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    /// 左詰めフルスケール `i32` へ復号します。
    pub fn decode_frames_i32(
        &mut self,
        wv_reader: &mut dyn CodecReadSeek,
        wvc_reader: Option<&mut (dyn CodecReadSeek + '_)>,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let n = self.decode_raw_i32(wv_reader, wvc_reader, out_interleaved)?;
        if !self.is_float && self.raw_bits < 32 {
            let ch = self.info.channels as usize;
            let cnt = n.saturating_mul(ch);
            let shift = 32u32.saturating_sub(self.raw_bits as u32);
            if let Some(slice) = out_interleaved.get_mut(..cnt) {
                for s in slice.iter_mut() {
                    *s = (*s as u32).wrapping_shl(shift) as i32;
                }
            }
        }
        Ok(n)
    }

    /// サニタイズ済み `f32` へ復号します。
    pub fn decode_frames_f32(
        &mut self,
        wv_reader: &mut dyn CodecReadSeek,
        wvc_reader: Option<&mut (dyn CodecReadSeek + '_)>,
        out_interleaved: &mut [f32],
    ) -> CodecResult<usize> {
        let n = self.decode_raw_f32(wv_reader, wvc_reader, out_interleaved)?;
        let ch = self.info.channels as usize;
        if let Some(slice) = out_interleaved.get_mut(..n.saturating_mul(ch)) {
            for s in slice.iter_mut() {
                *s = sanitize_f32(*s);
            }
        }
        Ok(n)
    }

    /// `i16` へ復号します。
    pub fn decode_frames_i16(
        &mut self,
        wv_reader: &mut dyn CodecReadSeek,
        wvc_reader: Option<&mut (dyn CodecReadSeek + '_)>,
        out_interleaved: &mut [i16],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0i32; out_interleaved.len()];
        let n = self.decode_frames_i32(wv_reader, wvc_reader, &mut tmp)?;
        for (d, &s) in out_interleaved
            .iter_mut()
            .zip(tmp.iter())
            .take(n.saturating_mul(ch))
        {
            *d = if self.is_float {
                f32_to_i16(i32_to_f32(s))
            } else {
                i32_to_i16(s)
            };
        }
        Ok(n)
    }

    /// `f64` へ復号します。
    pub fn decode_frames_f64(
        &mut self,
        wv_reader: &mut dyn CodecReadSeek,
        wvc_reader: Option<&mut (dyn CodecReadSeek + '_)>,
        out_interleaved: &mut [f64],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0i32; out_interleaved.len()];
        let n = self.decode_frames_i32(wv_reader, wvc_reader, &mut tmp)?;
        for (d, &s) in out_interleaved
            .iter_mut()
            .zip(tmp.iter())
            .take(n.saturating_mul(ch))
        {
            *d = i32_to_f64(s);
        }
        Ok(n)
    }

    /// サンプルフレーム精度で指定フレームへシークします（`.wvc` 併用時は両ストリーム同期）。
    pub fn seek_to_frame(
        &mut self,
        wv_reader: &mut dyn CodecReadSeek,
        mut wvc_reader: Option<&mut (dyn CodecReadSeek + '_)>,
        target_frame: u64,
    ) -> CodecResult<u64> {
        let clamped = match self.info.total_frames {
            Some(tot) => target_frame.min(tot),
            None => target_frame,
        };
        if let Some(tot) = self.info.total_frames
            && clamped >= tot
        {
            self.pos_frames = tot;
            self.current_group.frame_cursor = self.current_group.block_samples;
            self.eof_reached = true;
            return Ok(tot);
        }

        // 既にロード済みのグループ内に目標フレームがある場合は O(1) で移動
        let g_start = self.current_group.block_index;
        let g_end = g_start.saturating_add(self.current_group.block_samples as u64);
        if self.current_group.block_samples > 0 && clamped >= g_start && clamped < g_end {
            self.current_group.frame_cursor = (clamped.saturating_sub(g_start)) as usize;
            self.pos_frames = clamped;
            self.eof_reached = false;
            return Ok(clamped);
        }

        // 学習済み索引から最寄りのブロックを探す
        let mut hit: Option<(u64, Option<u64>)> = None;
        let mut resume_from: Option<(u64, Option<u64>)> = None;
        for entry in &self.index {
            let e_end = entry.block_index.saturating_add(entry.block_samples as u64);
            if clamped >= entry.block_index && clamped < e_end {
                hit = Some((entry.wv_offset, entry.wvc_offset));
                break;
            }
            if entry.block_index <= clamped {
                resume_from = Some((entry.wv_offset, entry.wvc_offset));
            }
        }

        if let Some((wv_off, wvc_off)) = hit {
            let _ = wv_reader.seek_abs(wv_off)?;
            if let Some(cr) = wvc_reader.as_mut() {
                let target_c = wvc_off.unwrap_or(self.wvc_start_pos);
                let _ = cr.seek_abs(target_c)?;
            }
            self.eof_reached = false;
            if !self.load_next_group(wv_reader, wvc_reader.as_deref_mut())? {
                return Ok(self.pos_frames);
            }
            let off = clamped
                .saturating_sub(self.current_group.block_index)
                .min(self.current_group.block_samples as u64) as usize;
            self.current_group.frame_cursor = off;
            self.pos_frames = self.current_group.block_index.saturating_add(off as u64);
            return Ok(self.pos_frames);
        }

        // 未走査領域をブロックヘッダの高速スキップ（ペイロード復号なし）で探索
        let (start_wv, start_wvc) = resume_from.unwrap_or((
            self.wv_start_pos,
            if self.has_correction {
                Some(self.wvc_start_pos)
            } else {
                None
            },
        ));
        let _ = wv_reader.seek_abs(start_wv)?;
        if let Some(cr) = wvc_reader.as_mut() {
            let _ = cr.seek_abs(start_wvc.unwrap_or(self.wvc_start_pos))?;
        }
        self.eof_reached = false;
        self.current_group.block_samples = 0;
        self.current_group.frame_cursor = 0;

        let mut scan_guard = 0usize;
        loop {
            scan_guard = scan_guard.saturating_add(1);
            if scan_guard > 1_048_576 {
                return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
            }
            let Some((g_wv_pos, hdr)) =
                skip_to_next_audio_block(wv_reader, self.wv_stream_len, &self.quota)?
            else {
                self.eof_reached = true;
                return Ok(self.pos_frames);
            };
            let g_wvc_pos = match wvc_reader.as_mut() {
                Some(cr) => Some(cr.position()?),
                None => None,
            };
            self.record_index_entry(hdr.block_index, hdr.block_samples, g_wv_pos, g_wvc_pos);
            let b_end = hdr.block_index.saturating_add(hdr.block_samples as u64);
            if clamped >= hdr.block_index && clamped < b_end {
                let _ = wv_reader.seek_abs(g_wv_pos)?;
                if let Some(cr) = wvc_reader.as_mut() {
                    let _ = cr.seek_abs(g_wvc_pos.unwrap_or(self.wvc_start_pos))?;
                }
                if !self.load_next_group(wv_reader, wvc_reader.as_deref_mut())? {
                    return Ok(self.pos_frames);
                }
                let off = clamped
                    .saturating_sub(self.current_group.block_index)
                    .min(self.current_group.block_samples as u64)
                    as usize;
                self.current_group.frame_cursor = off;
                self.pos_frames = self.current_group.block_index.saturating_add(off as u64);
                return Ok(self.pos_frames);
            }

            // 現在のマルチチャンネルグループ末尾までヘッダのみスキップ
            let mut cur_hdr = hdr;
            loop {
                let body_end = wv_reader
                    .position()?
                    .checked_add(cur_hdr.body_bytes() as u64)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let _ = wv_reader.seek_abs(body_end)?;
                if let Some(cr) = wvc_reader.as_mut() {
                    let Some((_, chdr)) =
                        skip_to_next_audio_block(*cr, self.wvc_stream_len, &self.quota)?
                    else {
                        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
                    };
                    let c_end = cr
                        .position()?
                        .checked_add(chdr.body_bytes() as u64)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                    let _ = cr.seek_abs(c_end)?;
                }
                if cur_hdr.is_final_block() {
                    break;
                }
                let Some((_, nh)) =
                    skip_to_next_audio_block(wv_reader, self.wv_stream_len, &self.quota)?
                else {
                    return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
                };
                cur_hdr = nh;
            }
        }
    }
}
