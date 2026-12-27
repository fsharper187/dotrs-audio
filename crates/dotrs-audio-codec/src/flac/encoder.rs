//! RFC 9639 標準準拠 FLAC 可逆ストリーミングエンコーダです。

use alloc::vec;
use alloc::vec::Vec;

use dotrs::System::Math;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::flac::bitwriter::FlacBitWriter;
use crate::flac::crc_md5::FlacMd5;
use crate::flac::frame_enc::{
    FrameEncodeParams, encode_frame_into_bitwriter, verify_encoded_frame,
};
use crate::flac::metadata::{
    FLAC_MAGIC, FLAC_SEEKPOINT_BYTES, FLAC_SEEKPOINT_PLACEHOLDER, FLAC_STREAMINFO_BYTES,
    FlacSeekPoint, FlacStreamInfo,
};
use crate::flac::options::{FlacEncodeOptions, FlacStereoMode, validate_encode_options};
use crate::flac::subframe_enc::SubframeWorkspace;
use crate::io::{CodecWrite, CodecWriteSeek, write_zeros};
use crate::pcm::{sanitize_f32, sanitize_f64};
use crate::traits::AudioEncoder;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// RFC 9639 `STREAMINFO.total_samples` の 36-bit 上限値です。
const MAX_TOTAL_SAMPLES_36BIT: u64 = (1u64 << 36) - 1;

/// メタデータブロックヘッダ（1 バイト is_last|type + 3 バイト BE 長）を書き込みます。
fn write_meta_header(
    writer: &mut dyn CodecWrite,
    is_last: bool,
    block_type: u8,
    length: usize,
) -> CodecResult<()> {
    let b0 = if is_last {
        0x80 | (block_type & 0x7F)
    } else {
        block_type & 0x7F
    };
    let [_, l1, l2, l3] = (length as u32).to_be_bytes();
    writer.write_all_bytes(&[b0, l1, l2, l3])
}

/// 符号付き `bps`-bit の有効範囲 `[min, max]` を返します。
#[inline]
const fn signed_range_i64(bps: u8) -> (i64, i64) {
    if bps >= 32 {
        (i32::MIN as i64, i32::MAX as i64)
    } else {
        let half = 1i64 << (bps.saturating_sub(1) as u32);
        (-half, half.saturating_sub(1))
    }
}

/// 正規化 `f64` を対象ビット深度 `bps` の符号付き整数へ決定論的に量子化します。
#[inline]
fn f64_to_raw_bps(sample: f64, bps: u8) -> i32 {
    let clean = sanitize_f64(sample);
    if clean >= 1.0 {
        return signed_range_i64(bps).1 as i32;
    }
    if clean <= -1.0 {
        return signed_range_i64(bps).0 as i32;
    }
    let scale = (1u64 << (bps.saturating_sub(1) as u32)) as f64;
    let scaled = Math::round(clean * scale);
    let (min_val, max_val) = signed_range_i64(bps);
    if scaled >= (max_val as f64) {
        max_val as i32
    } else if scaled <= (min_val as f64) {
        min_val as i32
    } else {
        scaled as i32
    }
}

fn build_seek_placeholder() -> [u8; FLAC_SEEKPOINT_BYTES] {
    let mut entry = [0u8; FLAC_SEEKPOINT_BYTES];
    let [s0, s1, s2, s3, s4, s5, s6, s7] = FLAC_SEEKPOINT_PLACEHOLDER.to_be_bytes();
    if let Some(dst) = entry.get_mut(..8) {
        dst.copy_from_slice(&[s0, s1, s2, s3, s4, s5, s6, s7]);
    }
    entry
}

struct FlacEncoderCore {
    info: AudioStreamInfo,
    stream_info: FlacStreamInfo,
    block_size: usize,
    bps: u8,
    channels: usize,
    max_lpc_order: usize,
    qlp_precision: Option<u8>,
    lpc_candidates: usize,
    max_partition_order: u32,
    rice_search_radius: u32,
    stereo_mode: FlacStereoMode,
    verify: bool,
    max_frames: u64,

    streaminfo_payload_pos: u64,
    seektable_payload_pos: Option<u64>,
    seek_point_capacity: usize,
    seek_interval_frames: u64,
    next_seek_sample: u64,
    seek_points: Vec<FlacSeekPoint>,

    md5: FlacMd5,
    written_frames: u64,
    frame_number: u64,
    data_bytes: u64,
    min_frame_size: u32,
    max_frame_size: u32,
    finalized: bool,

    pending_raw: Vec<i32>,
    pending_frames: usize,

    ch_buf: Vec<Vec<i64>>,
    mid_buf: Vec<i64>,
    side_buf: Vec<i64>,
    sub_bw: [FlacBitWriter; 4],
    frame_bw: FlacBitWriter,
    sub_ws: SubframeWorkspace,
    verify_sub_buf: Vec<i64>,
    verify_out_buf: Vec<i32>,
}

impl FlacEncoderCore {
    fn create(
        writer: &mut dyn CodecWrite,
        start_pos: u64,
        options: &FlacEncodeOptions,
    ) -> CodecResult<Self> {
        let vc_payload = validate_encode_options(options)?;
        let quota = options.quota();
        let channels = options.channels() as u8;
        let sample_rate = options.sample_rate();
        let bps = options.bits_per_sample();
        let block_size_u16 = options.effective_block_size();
        let block_size = block_size_u16 as usize;
        let level = options.compression_level();
        let max_lpc_order = options.effective_max_lpc_order() as usize;
        let lpc_candidates = if max_lpc_order > 0 {
            level.lpc_candidates().max(1)
        } else {
            0
        };

        let seek_cap = options.seek_point_capacity();
        let has_seek = seek_cap > 0;
        let has_vc = vc_payload.is_some();
        let pad_bytes = options.padding_bytes();
        let has_pad = pad_bytes > 0;

        writer.write_all_bytes(&FLAC_MAGIC)?;
        let si_last = !has_seek && !has_vc && !has_pad;
        let stream_info = FlacStreamInfo {
            min_block_size: block_size_u16,
            max_block_size: block_size_u16,
            min_frame_size: 0,
            max_frame_size: 0,
            sample_rate,
            channels,
            bits_per_sample: bps,
            total_samples: 0,
            md5_signature: [0u8; 16],
        };
        write_meta_header(writer, si_last, 0, FLAC_STREAMINFO_BYTES)?;
        let streaminfo_payload_pos = start_pos
            .checked_add(8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        writer.write_all_bytes(&stream_info.encode_bytes())?;
        let mut cursor = streaminfo_payload_pos
            .checked_add(FLAC_STREAMINFO_BYTES as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;

        let seektable_payload_pos = if has_seek {
            let seek_bytes = seek_cap.saturating_mul(FLAC_SEEKPOINT_BYTES);
            write_meta_header(writer, !has_vc && !has_pad, 3, seek_bytes)?;
            let pos = cursor
                .checked_add(4)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            let placeholder = build_seek_placeholder();
            for _ in 0..seek_cap {
                writer.write_all_bytes(&placeholder)?;
            }
            cursor = pos
                .checked_add(seek_bytes as u64)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            Some(pos)
        } else {
            None
        };

        if let Some(ref vc) = vc_payload {
            write_meta_header(writer, !has_pad, 4, vc.len())?;
            writer.write_all_bytes(vc)?;
            cursor = cursor
                .checked_add(4)
                .and_then(|v| v.checked_add(vc.len() as u64))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        }
        if has_pad {
            write_meta_header(writer, true, 1, pad_bytes as usize)?;
            write_zeros(writer, pad_bytes as u64)?;
            let _ = cursor;
        }

        let ch_usize = channels as usize;
        let pending_cap = ch_usize
            .checked_mul(block_size)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let info = AudioStreamInfo {
            container: ContainerFormat::Flac,
            encoding: WaveSampleEncoding::Flac,
            sample_rate,
            channels: channels as u16,
            bits_per_sample: bps as u16,
            valid_bits_per_sample: bps as u16,
            channel_mask: AudioStreamInfo::default_channel_mask(channels as u16),
            block_align: 0,
            samples_per_block: block_size as u32,
            total_frames: Some(0),
            data_byte_len: 0,
            is_extensible: false,
        };
        let verify_len = if options.verify() { pending_cap } else { 0 };
        Ok(Self {
            info,
            stream_info,
            block_size,
            bps,
            channels: ch_usize,
            max_lpc_order,
            qlp_precision: options.qlp_precision(),
            lpc_candidates,
            max_partition_order: options.effective_max_partition_order() as u32,
            rice_search_radius: level.rice_search_radius(),
            stereo_mode: options.effective_stereo_mode(),
            verify: options.verify(),
            max_frames: quota.max_frames(),
            streaminfo_payload_pos,
            seektable_payload_pos,
            seek_point_capacity: seek_cap,
            seek_interval_frames: options.seek_interval_frames(),
            next_seek_sample: 0,
            seek_points: Vec::with_capacity(seek_cap.min(256)),
            md5: FlacMd5::new(),
            written_frames: 0,
            frame_number: 0,
            data_bytes: 0,
            min_frame_size: u32::MAX,
            max_frame_size: 0,
            finalized: false,
            pending_raw: vec![0i32; pending_cap],
            pending_frames: 0,
            ch_buf: vec![vec![0i64; block_size]; ch_usize],
            mid_buf: if ch_usize == 2 {
                vec![0i64; block_size]
            } else {
                Vec::new()
            },
            side_buf: if ch_usize == 2 {
                vec![0i64; block_size]
            } else {
                Vec::new()
            },
            sub_bw: [
                FlacBitWriter::new(),
                FlacBitWriter::new(),
                FlacBitWriter::new(),
                FlacBitWriter::new(),
            ],
            frame_bw: FlacBitWriter::new(),
            sub_ws: SubframeWorkspace::new(),
            verify_sub_buf: vec![0i64; verify_len],
            verify_out_buf: vec![0i32; verify_len],
        })
    }

    fn ensure_open(&self) -> CodecResult<()> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        Ok(())
    }

    fn check_input_frames(&self, sample_len: usize) -> CodecResult<usize> {
        self.ensure_open()?;
        let ch = self.channels;
        if ch == 0 || sample_len % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = sample_len / ch;
        let next = self
            .written_frames
            .checked_add(frames as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if next > self.max_frames {
            return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
        }
        if next > MAX_TOTAL_SAMPLES_36BIT {
            return Err(CodecError::new(
                CodecErrorKind::ContainerSizeOverflow,
                "FLAC STREAMINFO.total_samples の 36-bit 上限を超過しました",
            ));
        }
        Ok(frames)
    }

    fn record_seek_point_if_due(&mut self, sample_number: u64, frame_samples: usize) {
        if self.seek_point_capacity == 0 || self.seek_points.len() >= self.seek_point_capacity {
            return;
        }
        if sample_number < self.next_seek_sample {
            return;
        }
        self.seek_points.push(FlacSeekPoint {
            sample_number,
            stream_offset: self.data_bytes,
            frame_samples: frame_samples as u16,
        });
        let step = if self.seek_interval_frames > 0 {
            self.seek_interval_frames
        } else {
            self.block_size as u64
        };
        self.next_seek_sample = sample_number.saturating_add(step);
    }

    fn flush_pending_frame(&mut self, writer: &mut dyn CodecWrite) -> CodecResult<()> {
        let n_frames = self.pending_frames;
        if n_frames == 0 {
            return Ok(());
        }
        let ch = self.channels;
        let sample_count = n_frames.saturating_mul(ch);
        let start_sample = self.frame_number.saturating_mul(self.block_size as u64);

        if let Some(valid_inter) = self.pending_raw.get(..sample_count) {
            self.md5.update_samples_i32(valid_inter, self.bps);
            for (c, c_vec) in self.ch_buf.iter_mut().enumerate() {
                if let Some(dst) = c_vec.get_mut(..n_frames) {
                    for (f, slot) in dst.iter_mut().enumerate() {
                        *slot = valid_inter
                            .get(f.saturating_mul(ch).saturating_add(c))
                            .copied()
                            .unwrap_or(0) as i64;
                    }
                }
            }
        }

        let params = FrameEncodeParams {
            sample_rate: self.stream_info.sample_rate,
            bps: self.bps,
            channels: ch,
            frame_number: self.frame_number,
            n_frames,
            max_lpc_order: self.max_lpc_order,
            qlp_precision: self.qlp_precision,
            lpc_candidates: self.lpc_candidates,
            max_partition_order: self.max_partition_order,
            rice_search_radius: self.rice_search_radius,
            stereo_mode: self.stereo_mode,
        };
        encode_frame_into_bitwriter(
            &params,
            &self.ch_buf,
            &mut self.mid_buf,
            &mut self.side_buf,
            &mut self.sub_bw,
            &mut self.sub_ws,
            &mut self.frame_bw,
        )?;

        let frame_bytes = self.frame_bw.as_bytes();
        let frame_len = frame_bytes.len();
        let frame_len_u32 = u32::try_from(frame_len)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::ContainerSizeOverflow))?;
        if self.verify
            && let Some(valid_inter) = self.pending_raw.get(..sample_count)
        {
            verify_encoded_frame(
                &self.stream_info,
                self.bps,
                &mut self.verify_sub_buf,
                &mut self.verify_out_buf,
                frame_bytes,
                valid_inter,
                n_frames,
            )?;
        }
        writer.write_all_bytes(frame_bytes)?;

        self.record_seek_point_if_due(start_sample, n_frames);
        self.data_bytes = self
            .data_bytes
            .checked_add(frame_len as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if frame_len_u32 < self.min_frame_size {
            self.min_frame_size = frame_len_u32;
        }
        if frame_len_u32 > self.max_frame_size {
            self.max_frame_size = frame_len_u32;
        }
        self.frame_number = self.frame_number.saturating_add(1);
        self.pending_frames = 0;
        Ok(())
    }

    fn push_converted<T: Copy>(
        &mut self,
        writer: &mut dyn CodecWrite,
        interleaved: &[T],
        frames: usize,
        mut conv: impl FnMut(T) -> i32,
    ) -> CodecResult<usize> {
        let ch = self.channels;
        let mut consumed = 0usize;
        while consumed < frames {
            let space = self.block_size.saturating_sub(self.pending_frames);
            let take = space.min(frames.saturating_sub(consumed));
            let src_start = consumed.saturating_mul(ch);
            let src_end = src_start.saturating_add(take.saturating_mul(ch));
            let dst_start = self.pending_frames.saturating_mul(ch);
            let dst_end = dst_start.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                interleaved.get(src_start..src_end),
                self.pending_raw.get_mut(dst_start..dst_end),
            ) {
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    *d = conv(s);
                }
            } else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            }
            self.pending_frames = self.pending_frames.saturating_add(take);
            consumed = consumed.saturating_add(take);
            if self.pending_frames == self.block_size {
                self.flush_pending_frame(writer)?;
            }
        }
        self.written_frames = self.written_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    fn encode_raw_i32(
        &mut self,
        writer: &mut dyn CodecWrite,
        interleaved: &[i32],
    ) -> CodecResult<usize> {
        let frames = self.check_input_frames(interleaved.len())?;
        if self.bps < 32 {
            let (min_v, max_v) = signed_range_i64(self.bps);
            for &s in interleaved {
                let sv = s as i64;
                if sv < min_v || sv > max_v {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidParameter,
                        "生整数サンプル値が宣言ビット深度の有効範囲を超過しています",
                    ));
                }
            }
        }
        self.push_converted(writer, interleaved, frames, |s| s)
    }

    fn finalize_core(&mut self, writer: &mut dyn CodecWriteSeek) -> CodecResult<AudioStreamInfo> {
        self.ensure_open()?;
        self.flush_pending_frame(writer)?;

        let (min_fs, max_fs, md5_sig) = if self.written_frames == 0 {
            (0u32, 0u32, [0u8; 16])
        } else {
            (
                self.min_frame_size,
                self.max_frame_size,
                self.md5.finalize(),
            )
        };
        self.stream_info.min_frame_size = min_fs;
        self.stream_info.max_frame_size = max_fs;
        self.stream_info.total_samples = self.written_frames;
        self.stream_info.md5_signature = md5_sig;

        let end_pos = writer.position()?;
        let _ = writer.seek_abs(self.streaminfo_payload_pos)?;
        writer.write_all_bytes(&self.stream_info.encode_bytes())?;

        if let Some(st_pos) = self.seektable_payload_pos {
            let _ = writer.seek_abs(st_pos)?;
            for pt in &self.seek_points {
                writer.write_all_bytes(&pt.sample_number.to_be_bytes())?;
                writer.write_all_bytes(&pt.stream_offset.to_be_bytes())?;
                writer.write_all_bytes(&pt.frame_samples.to_be_bytes())?;
            }
            let rem = self
                .seek_point_capacity
                .saturating_sub(self.seek_points.len());
            if rem > 0 {
                let placeholder = build_seek_placeholder();
                for _ in 0..rem {
                    writer.write_all_bytes(&placeholder)?;
                }
            }
        }

        let _ = writer.seek_abs(end_pos)?;
        writer.flush_bytes()?;

        self.info.total_frames = Some(self.written_frames);
        self.info.data_byte_len = self.data_bytes;
        self.finalized = true;
        Ok(self.info)
    }
}

/// RFC 9639 標準準拠 FLAC 可逆ストリーミングエンコーダです。
pub struct FlacEncoder<W> {
    writer: W,
    core: FlacEncoderCore,
}

impl<W: CodecWriteSeek> FlacEncoder<W> {
    /// シーク可能なライターへ FLAC エンコーダを作成し、`fLaC` マーカと初期メタデータを書き出します。
    pub fn create(mut writer: W, options: &FlacEncodeOptions) -> CodecResult<Self> {
        let start_pos = writer.position()?;
        let core = FlacEncoderCore::create(&mut writer, start_pos, options)?;
        Ok(Self { writer, core })
    }

    /// 宣言ビット深度の右詰め符号付き真値 `i32`（`4..=32`-bit）を完全可逆書き込みします。
    ///
    /// `bits_per_sample < 32` 時に有効ビット幅を超過した値がある場合は `InvalidParameter` を返します。
    pub fn encode_i32(&mut self, interleaved_samples: &[i32]) -> CodecResult<usize> {
        self.core
            .encode_raw_i32(&mut self.writer, interleaved_samples)
    }

    /// 宣言ビット深度の右詰め符号付き真値 `i32` を完全可逆書き込みします（`encode_i32` の別名）。
    pub fn write_frames_i32(&mut self, interleaved_samples: &[i32]) -> CodecResult<usize> {
        self.encode_i32(interleaved_samples)
    }

    /// 現在の `STREAMINFO` メタデータを返します（`finalize()` 後に確定値が入ります）。
    pub const fn flac_stream_info(&self) -> &FlacStreamInfo {
        &self.core.stream_info
    }

    /// 内部のライターを取り出します。
    pub fn into_inner(self) -> W {
        self.writer
    }
}

impl<W: CodecWriteSeek> AudioEncoder for FlacEncoder<W> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.core.info
    }

    fn written_frames(&self) -> u64 {
        self.core.written_frames
    }

    fn is_finalized(&self) -> bool {
        self.core.finalized
    }

    fn encode_frames_f32(&mut self, interleaved: &[f32]) -> CodecResult<usize> {
        let frames = self.core.check_input_frames(interleaved.len())?;
        let bps = self.core.bps;
        self.core
            .push_converted(&mut self.writer, interleaved, frames, |s| {
                f64_to_raw_bps(sanitize_f32(s) as f64, bps)
            })
    }

    fn encode_frames_i16(&mut self, interleaved: &[i16]) -> CodecResult<usize> {
        let frames = self.core.check_input_frames(interleaved.len())?;
        let bps = self.core.bps;
        self.core
            .push_converted(&mut self.writer, interleaved, frames, |s| {
                if bps == 16 {
                    s as i32
                } else if bps > 16 {
                    (s as i32) << (bps.saturating_sub(16) as u32)
                } else {
                    (s as i32) >> (16u8.saturating_sub(bps) as u32)
                }
            })
    }

    fn encode_frames_i32(&mut self, interleaved: &[i32]) -> CodecResult<usize> {
        let frames = self.core.check_input_frames(interleaved.len())?;
        let shift = 32u32.saturating_sub(self.core.bps as u32);
        self.core
            .push_converted(&mut self.writer, interleaved, frames, |s| s >> shift)
    }

    fn encode_frames_f64(&mut self, interleaved: &[f64]) -> CodecResult<usize> {
        let frames = self.core.check_input_frames(interleaved.len())?;
        let bps = self.core.bps;
        self.core
            .push_converted(&mut self.writer, interleaved, frames, |s| {
                f64_to_raw_bps(s, bps)
            })
    }

    fn finalize(&mut self) -> CodecResult<AudioStreamInfo> {
        self.core.finalize_core(&mut self.writer)
    }
}
