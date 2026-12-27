//! RFC 9639 FLAC 可逆ストリーミングデコーダです。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::flac::bitreader::FlacBitReader;
use crate::flac::crc_md5::FlacMd5;
use crate::flac::frame::{decorrelate_and_interleave, read_frame_header};
use crate::flac::metadata::{
    FlacSeekPoint, FlacStreamInfo, FlacVorbisComments, parse_flac_metadata_reader,
};
use crate::flac::subframe::decode_subframe;
use crate::io::{CodecRead, CodecReadSeek, CodecSeek};
use crate::pcm::{i32_to_f32, i32_to_f64, i32_to_i16};
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::AudioStreamInfo;

/// FLAC デコード動作オプションです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FlacDecodeOptions {
    verify_md5: bool,
    quota: CodecQuota,
}

impl Default for FlacDecodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl FlacDecodeOptions {
    /// 既定オプション（MD5 検証有効・既定クォータ）を構築します。
    pub const fn new() -> Self {
        Self {
            verify_md5: true,
            quota: CodecQuota::new(),
        }
    }

    /// ストリーム終端での MD5 整合性検証の有効／無効を設定します。
    pub const fn with_verify_md5(mut self, verify_md5: bool) -> Self {
        self.verify_md5 = verify_md5;
        self
    }

    /// コーデッククォータ上限を設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// MD5 検証が有効かを返します。
    pub const fn verify_md5(&self) -> bool {
        self.verify_md5
    }

    /// 適用中のコーデッククォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}

/// 学習済み FLAC フレーム索引エントリです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FlacFrameIndexEntry {
    pub sample_number: u64,
    pub byte_offset: u64,
}

struct FlacDecoderCore {
    info: AudioStreamInfo,
    stream_info: FlacStreamInfo,
    options: FlacDecodeOptions,
    seek_points: Vec<FlacSeekPoint>,
    vorbis_comments: Option<FlacVorbisComments>,
    first_frame_offset: u64,
    learned_index: Vec<FlacFrameIndexEntry>,

    br: FlacBitReader,
    md5: FlacMd5,
    md5_active: bool,
    md5_verified: bool,
    expected_variable_bs: Option<bool>,

    pos_frames: u64,
    decoded_frames_total: u64,
    eof_reached: bool,

    frame_cursor: usize,
    frame_len: usize,
    subframe_buf: Vec<i64>,
    frame_i32: Vec<i32>,
}

impl FlacDecoderCore {
    fn open(
        reader: &mut dyn CodecRead,
        options: &FlacDecodeOptions,
        stream_len: Option<u64>,
        start_pos: u64,
    ) -> CodecResult<Self> {
        let parsed = parse_flac_metadata_reader(reader, &options.quota, stream_len, start_pos)?;
        let ch = parsed.stream_info.channels as usize;
        let max_bs = parsed.stream_info.max_block_size as usize;
        let total_samples = ch
            .checked_mul(max_bs)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        let alloc_bytes = total_samples
            .checked_mul(core::mem::size_of::<i64>().saturating_add(core::mem::size_of::<i32>()))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        options.quota.validate_decode_alloc_bytes(alloc_bytes)?;

        let md5_active = options.verify_md5 && parsed.stream_info.has_md5();
        Ok(Self {
            info: parsed.info,
            stream_info: parsed.stream_info,
            options: *options,
            seek_points: parsed.seek_points,
            vorbis_comments: parsed.vorbis_comments,
            first_frame_offset: parsed.first_frame_offset,
            learned_index: Vec::new(),
            br: FlacBitReader::new(),
            md5: FlacMd5::new(),
            md5_active,
            md5_verified: false,
            expected_variable_bs: None,
            pos_frames: 0,
            decoded_frames_total: 0,
            eof_reached: false,
            frame_cursor: 0,
            frame_len: 0,
            subframe_buf: vec![0i64; total_samples],
            frame_i32: vec![0i32; total_samples],
        })
    }

    fn record_frame_index(&mut self, sample_number: u64, byte_offset: u64) {
        let max_entries = self.options.quota.max_chunks();
        if self.learned_index.len() >= max_entries {
            return;
        }
        if let Some(last) = self.learned_index.last() {
            if sample_number <= last.sample_number {
                return;
            }
        }
        self.learned_index.push(FlacFrameIndexEntry {
            sample_number,
            byte_offset,
        });
    }

    fn verify_eof_integrity(&mut self) -> CodecResult<()> {
        let expected_total = self.stream_info.total_samples;
        if expected_total > 0 && self.decoded_frames_total != expected_total {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "FLAC 実復号サンプル数が STREAMINFO.total_samples と一致しません",
            ));
        }
        if self.md5_active && !self.md5_verified {
            let actual = self.md5.finalize();
            if actual != self.stream_info.md5_signature {
                return Err(CodecError::new(
                    CodecErrorKind::ChecksumMismatch,
                    "FLAC ストリーム終端の MD5 署名が一致しません",
                ));
            }
            self.md5_verified = true;
        }
        self.eof_reached = true;
        Ok(())
    }

    fn decode_next_frame(
        &mut self,
        reader: &mut dyn CodecRead,
        frame_start_offset: Option<u64>,
        strict_sample_pos: bool,
    ) -> CodecResult<bool> {
        if self.eof_reached {
            return Ok(false);
        }

        let Some(fh) = read_frame_header(&mut self.br, reader, &self.stream_info)? else {
            self.verify_eof_integrity()?;
            return Ok(false);
        };

        if let Some(expected_var) = self.expected_variable_bs {
            if fh.variable_block_size != expected_var {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "FLAC ストリーム途中で blocking_strategy が変化しました",
                ));
            }
        } else {
            self.expected_variable_bs = Some(fh.variable_block_size);
        }

        if strict_sample_pos && fh.start_sample != self.decoded_frames_total {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "FLAC フレームの開始サンプル番号が期待位置と一致しません",
            ));
        }

        let block_size = fh.block_size as usize;
        let next_total = self
            .decoded_frames_total
            .checked_add(block_size as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.options.quota.validate_frames(next_total)?;
        if self.stream_info.total_samples > 0 && next_total > self.stream_info.total_samples {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "FLAC 復号サンプル数が STREAMINFO.total_samples を超過しました",
            ));
        }

        let ch = fh.channel_assignment.channels() as usize;
        for c in 0..ch {
            let sub_bps = fh
                .channel_assignment
                .subframe_bps(c, self.stream_info.bits_per_sample);
            let start = c.saturating_mul(block_size);
            let end = start.saturating_add(block_size);
            let dst = self
                .subframe_buf
                .get_mut(start..end)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            decode_subframe(&mut self.br, reader, sub_bps, dst)?;
        }

        self.br.align_to_byte_zero()?;
        let computed_crc16 = self.br.crc16();
        let footer_crc16 = self.br.read_u16_be_no_crc(reader)?;
        if footer_crc16 != computed_crc16 {
            return Err(CodecError::new(
                CodecErrorKind::ChecksumMismatch,
                "FLAC フレームフッタの CRC-16 チェックサムが一致しません",
            ));
        }

        let sample_count = block_size.saturating_mul(ch);
        let inter_dst = self
            .frame_i32
            .get_mut(..sample_count)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        decorrelate_and_interleave(
            fh.channel_assignment,
            self.stream_info.bits_per_sample,
            block_size,
            &self.subframe_buf,
            inter_dst,
        )?;

        if self.md5_active {
            self.md5
                .update_samples_i32(inter_dst, self.stream_info.bits_per_sample);
        }

        if let Some(off) = frame_start_offset {
            self.record_frame_index(fh.start_sample, off);
        }

        self.decoded_frames_total = next_total;
        self.frame_cursor = 0;
        self.frame_len = block_size;

        // STREAMINFO.total_samples にちょうど到達した場合は余剰データ有無と MD5 を即時検証する
        if self.stream_info.total_samples > 0 && next_total == self.stream_info.total_samples {
            if !self.br.peek_is_eof(reader)? {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "FLAC STREAMINFO.total_samples 到達後に余剰データが検出されました",
                ));
            }
            self.verify_eof_integrity()?;
        }

        Ok(true)
    }

    fn ensure_frame_ready(
        &mut self,
        reader: &mut dyn CodecRead,
        frame_offset: Option<u64>,
    ) -> CodecResult<usize> {
        let avail = self.frame_len.saturating_sub(self.frame_cursor);
        if avail > 0 {
            return Ok(avail);
        }
        if !self.decode_next_frame(reader, frame_offset, true)? {
            return Ok(0);
        }
        Ok(self.frame_len.saturating_sub(self.frame_cursor))
    }

    fn current_stream_offset(
        &mut self,
        reader: &mut dyn CodecReadSeek,
    ) -> CodecResult<Option<u64>> {
        let raw_pos = reader.position()?;
        Ok(Some(self.br.stream_position(raw_pos)))
    }

    fn lookup_seek_anchor(&self, target_frame: u64) -> (u64, u64) {
        let mut best_sample = 0u64;
        let mut best_offset = self.first_frame_offset;

        let st_idx = self
            .seek_points
            .partition_point(|p| p.sample_number <= target_frame);
        if st_idx > 0
            && let Some(pt) = self.seek_points.get(st_idx.saturating_sub(1))
            && let Some(abs_off) = self.first_frame_offset.checked_add(pt.stream_offset)
        {
            best_sample = pt.sample_number;
            best_offset = abs_off;
        }

        let lr_idx = self
            .learned_index
            .partition_point(|e| e.sample_number <= target_frame);
        if lr_idx > 0
            && let Some(entry) = self.learned_index.get(lr_idx.saturating_sub(1))
            && entry.sample_number >= best_sample
        {
            best_sample = entry.sample_number;
            best_offset = entry.byte_offset;
        }

        (best_sample, best_offset)
    }

    fn seek_to_frame(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        target_frame: u64,
    ) -> CodecResult<u64> {
        let clamped = if self.stream_info.total_samples > 0 {
            target_frame.min(self.stream_info.total_samples)
        } else {
            target_frame
        };

        if clamped == 0 {
            let _ = reader.seek_abs(self.first_frame_offset)?;
            self.br.reset();
            self.md5.reset();
            self.md5_active = self.options.verify_md5 && self.stream_info.has_md5();
            self.md5_verified = false;
            self.pos_frames = 0;
            self.decoded_frames_total = 0;
            self.eof_reached = false;
            self.frame_cursor = 0;
            self.frame_len = 0;
            return Ok(0);
        }

        // 部分シーク時はストリーム先頭からの MD5 検証を自動無効化する
        self.md5_active = false;
        self.md5_verified = false;
        self.eof_reached = false;
        self.frame_cursor = 0;
        self.frame_len = 0;

        let (anchor_sample, anchor_offset) = self.lookup_seek_anchor(clamped);
        let _ = reader.seek_abs(anchor_offset)?;
        self.br.reset();
        self.decoded_frames_total = anchor_sample;
        self.pos_frames = anchor_sample;

        while self.decoded_frames_total <= clamped {
            let frame_off = self.current_stream_offset(reader)?;
            if !self.decode_next_frame(reader, frame_off, false)? {
                return Ok(self.pos_frames);
            }
            let frame_start = self
                .decoded_frames_total
                .saturating_sub(self.frame_len as u64);
            if clamped < self.decoded_frames_total {
                self.frame_cursor = clamped.saturating_sub(frame_start) as usize;
                self.pos_frames = clamped;
                return Ok(clamped);
            }
            if clamped == self.decoded_frames_total {
                self.frame_cursor = self.frame_len;
                self.pos_frames = clamped;
                return Ok(clamped);
            }
            self.frame_cursor = self.frame_len;
            self.pos_frames = self.decoded_frames_total;
        }
        Ok(self.pos_frames)
    }

    fn decode_raw_i32_loop(
        &mut self,
        reader: &mut dyn CodecRead,
        mut seek_reader: Option<&mut dyn CodecReadSeek>,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let ch = self.stream_info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let mut written = 0usize;
        while written < max_frames {
            let avail = match seek_reader.as_deref_mut() {
                Some(sr) => {
                    let frame_off = Some(self.br.stream_position(sr.position()?));
                    self.ensure_frame_ready(sr, frame_off)?
                }
                None => self.ensure_frame_ready(reader, None)?,
            };
            if avail == 0 {
                break;
            }
            let take = avail.min(max_frames.saturating_sub(written));
            let src_start = self.frame_cursor.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = written.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.frame_i32.get(src_start..src_end),
                out_interleaved.get_mut(dst_start..dst_end),
            ) {
                dst.copy_from_slice(src);
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.frame_cursor = self.frame_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    fn decode_left_shifted_i32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let ch = self.stream_info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let shift = 32u32.saturating_sub(self.stream_info.bits_per_sample as u32);
        let mut written = 0usize;
        while written < max_frames {
            let frame_off = Some(self.br.stream_position(reader.position()?));
            let avail = self.ensure_frame_ready(reader, frame_off)?;
            if avail == 0 {
                break;
            }
            let take = avail.min(max_frames.saturating_sub(written));
            let src_start = self.frame_cursor.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = written.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.frame_i32.get(src_start..src_end),
                out_interleaved.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = s << shift;
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.frame_cursor = self.frame_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    fn decode_scaled_i16(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i16],
    ) -> CodecResult<usize> {
        let ch = self.stream_info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let shift = 32u32.saturating_sub(self.stream_info.bits_per_sample as u32);
        let mut written = 0usize;
        while written < max_frames {
            let frame_off = Some(self.br.stream_position(reader.position()?));
            let avail = self.ensure_frame_ready(reader, frame_off)?;
            if avail == 0 {
                break;
            }
            let take = avail.min(max_frames.saturating_sub(written));
            let src_start = self.frame_cursor.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = written.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.frame_i32.get(src_start..src_end),
                out_interleaved.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = i32_to_i16(s << shift);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.frame_cursor = self.frame_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    fn decode_scaled_f32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [f32],
    ) -> CodecResult<usize> {
        let ch = self.stream_info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let shift = 32u32.saturating_sub(self.stream_info.bits_per_sample as u32);
        let mut written = 0usize;
        while written < max_frames {
            let frame_off = Some(self.br.stream_position(reader.position()?));
            let avail = self.ensure_frame_ready(reader, frame_off)?;
            if avail == 0 {
                break;
            }
            let take = avail.min(max_frames.saturating_sub(written));
            let src_start = self.frame_cursor.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = written.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.frame_i32.get(src_start..src_end),
                out_interleaved.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = i32_to_f32(s << shift);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.frame_cursor = self.frame_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    fn decode_scaled_f64(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [f64],
    ) -> CodecResult<usize> {
        let ch = self.stream_info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let shift = 32u32.saturating_sub(self.stream_info.bits_per_sample as u32);
        let mut written = 0usize;
        while written < max_frames {
            let frame_off = Some(self.br.stream_position(reader.position()?));
            let avail = self.ensure_frame_ready(reader, frame_off)?;
            if avail == 0 {
                break;
            }
            let take = avail.min(max_frames.saturating_sub(written));
            let src_start = self.frame_cursor.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = written.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.frame_i32.get(src_start..src_end),
                out_interleaved.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = i32_to_f64(s << shift);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.frame_cursor = self.frame_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }
}

/// RFC 9639 標準準拠 FLAC 可逆ストリーミングデコーダです。
pub struct FlacDecoder<R> {
    reader: R,
    core: FlacDecoderCore,
}

impl<R: CodecRead> FlacDecoder<R> {
    /// 順次読み取りストリームから既定オプションで FLAC デコーダを開きます。
    pub fn open(reader: R, quota: &CodecQuota) -> CodecResult<Self> {
        let options = FlacDecodeOptions::new().with_quota(*quota);
        Self::open_with_options(reader, &options)
    }

    /// 順次読み取りストリームからオプション指定付きで FLAC デコーダを開きます。
    pub fn open_with_options(mut reader: R, options: &FlacDecodeOptions) -> CodecResult<Self> {
        let core = FlacDecoderCore::open(&mut reader, options, None, 0)?;
        Ok(Self { reader, core })
    }

    /// シーク可能なストリームから長さ情報付きで FLAC デコーダを開きます。
    pub fn open_seekable(mut reader: R, options: &FlacDecodeOptions) -> CodecResult<Self>
    where
        R: CodecSeek,
    {
        let start_pos = reader.position()?;
        let stream_len = reader.stream_len()?;
        let core = FlacDecoderCore::open(&mut reader, options, stream_len, start_pos)?;
        Ok(Self { reader, core })
    }

    /// 変換を行わない生の符号付きサンプル真値 `i32`（例：24-bit なら `-8388608..=8388607`）を
    /// インターリーブ出力し、書き込んだサンプルフレーム数を返します。
    pub fn decode_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core
            .decode_raw_i32_loop(&mut self.reader, None, out_interleaved)
    }

    /// `STREAMINFO` メタデータブロックを返します。
    pub const fn flac_stream_info(&self) -> &FlacStreamInfo {
        &self.core.stream_info
    }

    /// 共通 `AudioStreamInfo` のコピーを返します。
    pub const fn stream_info_copy(&self) -> AudioStreamInfo {
        self.core.info
    }

    /// 有効な `SEEKTABLE` エントリ一覧を返します。
    pub fn seek_points(&self) -> &[FlacSeekPoint] {
        &self.core.seek_points
    }

    /// `VORBIS_COMMENT` メタデータが存在する場合に返します。
    pub const fn vorbis_comments(&self) -> Option<&FlacVorbisComments> {
        self.core.vorbis_comments.as_ref()
    }

    /// 先頭オーディオフレームの絶対バイトオフセットを返します。
    pub const fn first_frame_offset(&self) -> u64 {
        self.core.first_frame_offset
    }

    /// 適用中のデコードオプションを返します。
    pub const fn options(&self) -> &FlacDecodeOptions {
        &self.core.options
    }

    /// 内部リーダーを取り出します。
    pub fn into_inner(self) -> R {
        self.reader
    }
}

impl<R: CodecRead + CodecSeek> AudioDecoder for FlacDecoder<R> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.core.info
    }

    fn position_frames(&self) -> u64 {
        self.core.pos_frames
    }

    fn remaining_frames(&self) -> Option<u64> {
        if self.core.stream_info.total_samples > 0 {
            Some(
                self.core
                    .stream_info
                    .total_samples
                    .saturating_sub(self.core.pos_frames),
            )
        } else if self.core.eof_reached {
            Some(0)
        } else {
            None
        }
    }

    fn is_finished(&self) -> bool {
        if self.core.eof_reached {
            return true;
        }
        self.core.stream_info.total_samples > 0
            && self.core.pos_frames >= self.core.stream_info.total_samples
            && self.core.frame_cursor >= self.core.frame_len
    }

    fn decode_frames_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        self.core
            .decode_scaled_f32(&mut self.reader, out_interleaved)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        self.core
            .decode_scaled_i16(&mut self.reader, out_interleaved)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core
            .decode_left_shifted_i32(&mut self.reader, out_interleaved)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        self.core
            .decode_scaled_f64(&mut self.reader, out_interleaved)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        self.core.seek_to_frame(&mut self.reader, target_frame)
    }
}
