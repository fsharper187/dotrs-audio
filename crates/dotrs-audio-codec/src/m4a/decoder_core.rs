//! 非ジェネリック M4A / ISO BMFF 音声トラック抽出＆ストリーミング復号コアです。

use alloc::vec;
use alloc::vec::Vec;

use crate::alac::AlacConfig;
use crate::alac::packet_dec::AlacPacketDecoder;
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecReadSeek;
use crate::m4a::boxes::{M4aTrackInfo, ParsedAudioTrack, parse_moov_audio_tracks, read_box_header};
use crate::pcm::{i32_to_f32, i32_to_f64, i32_to_i16};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// トップレベルから `moov` ボックスを探索して本文バイト列を読み出します（前置・後置両対応）。
fn locate_and_read_moov(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<(Vec<u8>, u64)> {
    let stream_len = reader
        .stream_len()?
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::SeekUnsupported))?;
    quota.validate_stream_bytes(stream_len)?;
    let _ = reader.seek_abs(0)?;
    let mut box_count = 0usize;
    while let Some(hdr) = read_box_header(reader, stream_len)? {
        box_count = box_count.saturating_add(1);
        quota.validate_chunk_count(box_count)?;
        if hdr.box_type == *b"moov" {
            let sz = hdr.end.saturating_sub(hdr.payload_start);
            quota.validate_metadata_bytes(sz)?;
            let mut buf = vec![0u8; sz as usize];
            let _ = reader.seek_abs(hdr.payload_start)?;
            reader.read_exact_bytes(&mut buf)?;
            return Ok((buf, stream_len));
        }
        let _ = reader.seek_abs(hdr.end)?;
    }
    Err(CodecError::new(
        CodecErrorKind::CorruptHeader,
        "ISO BMFF ファイルに必須の moov ボックスが存在しません",
    ))
}

/// ストリーム内の全音声トラック（`hdlr == b"soun"`）メタ情報を列挙します。
pub fn probe_m4a_tracks_core(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<Vec<M4aTrackInfo>> {
    let start = reader.position()?;
    let (moov, _len) = locate_and_read_moov(reader, quota)?;
    let tracks = parse_moov_audio_tracks(&moov, quota)?;
    let _ = reader.seek_abs(start)?;
    Ok(tracks.into_iter().map(|t| t.info).collect())
}

/// 非ジェネリック M4A ALAC ストリーミング復号コアです。
pub struct M4aDecoderCore {
    pub info: AudioStreamInfo,
    pub track_info: M4aTrackInfo,
    pub alac_config: AlacConfig,
    all_tracks: Vec<M4aTrackInfo>,
    track: ParsedAudioTrack,
    decoder: AlacPacketDecoder,
    stream_len: u64,
    pos_frames: u64,
    cur_pkt_idx: usize,
    pkt_buf: Vec<u8>,
    decoded_i32: Vec<i32>,
    decoded_frames: usize,
    frame_cursor: usize,
}

impl M4aDecoderCore {
    /// 指定インデックスの音声トラック（`None` なら最初の対応トラック）を開きます。
    pub fn open_track(
        reader: &mut dyn CodecReadSeek,
        audio_track_index: Option<usize>,
        quota: &CodecQuota,
    ) -> CodecResult<Self> {
        let (moov, stream_len) = locate_and_read_moov(reader, quota)?;
        let mut tracks = parse_moov_audio_tracks(&moov, quota)?;
        if tracks.is_empty() {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "ISO BMFF ファイルに音声トラック（soun）が存在しません",
            ));
        }
        let all_tracks: Vec<M4aTrackInfo> = tracks.iter().map(|t| t.info).collect();

        let sel_idx = match audio_track_index {
            Some(idx) => {
                if idx >= tracks.len() {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidParameter,
                        "指定された音声トラックインデックスが範囲外です",
                    ));
                }
                idx
            }
            None => tracks.iter().position(|t| t.info.is_supported).unwrap_or(0),
        };
        let track = tracks.swap_remove(sel_idx);
        let config = track.alac_config.ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::UnsupportedEncoding,
                "選択された ISO BMFF 音声トラックのコーデックは未対応です（ALAC のみ対応）",
            )
        })?;
        let decoder = AlacPacketDecoder::create(config, quota)?;

        // パケットオフセット・サイズ範囲検査
        for (&off, &sz) in track.packet_offsets.iter().zip(track.packet_sizes.iter()) {
            let end = off
                .checked_add(u64::from(sz))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            if end > stream_len {
                return Err(CodecError::new(
                    CodecErrorKind::UnexpectedEof,
                    "M4A サンプルテーブルのパケット参照がファイル末尾を超過しています",
                ));
            }
        }
        quota.validate_frames(track.valid_frames)?;
        let max_pkt = track.packet_sizes.iter().copied().max().unwrap_or(0) as usize;
        quota.validate_decode_alloc_bytes(max_pkt)?;

        let fl = config.frame_length as usize;
        let ch = u16::from(config.num_channels);
        let buf_samples = fl
            .checked_mul(ch as usize)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let total_data_bytes: u64 = track.packet_sizes.iter().map(|&s| u64::from(s)).sum();

        let info = AudioStreamInfo {
            container: ContainerFormat::IsoBmff,
            encoding: WaveSampleEncoding::Alac,
            sample_rate: config.sample_rate,
            channels: ch,
            bits_per_sample: u16::from(config.bit_depth),
            valid_bits_per_sample: u16::from(config.bit_depth),
            channel_mask: AudioStreamInfo::default_channel_mask(ch),
            block_align: 0,
            samples_per_block: config.frame_length,
            total_frames: Some(track.valid_frames),
            data_byte_len: total_data_bytes,
            is_extensible: false,
        };
        let track_info = track.info;
        let mut core = Self {
            info,
            track_info,
            alac_config: config,
            all_tracks,
            track,
            decoder,
            stream_len,
            pos_frames: 0,
            cur_pkt_idx: 0,
            pkt_buf: Vec::with_capacity(max_pkt.min(65_536)),
            decoded_i32: vec![0i32; buf_samples],
            decoded_frames: 0,
            frame_cursor: 0,
        };
        if core.track.priming_frames > 0 && core.track.valid_frames > 0 {
            let _ = core.seek_to_frame(reader, 0)?;
        }
        Ok(core)
    }

    /// 検出された全音声トラック情報一覧を返します。
    pub fn tracks(&self) -> &[M4aTrackInfo] {
        &self.all_tracks
    }

    pub const fn position_frames(&self) -> u64 {
        self.pos_frames
    }

    pub const fn remaining_frames(&self) -> Option<u64> {
        Some(self.track.valid_frames.saturating_sub(self.pos_frames))
    }

    pub const fn is_finished(&self) -> bool {
        self.pos_frames >= self.track.valid_frames
    }

    /// 累積フレームテーブルに対する二分探索（O(log N)）でサンプル精度シークします。
    pub fn seek_to_frame(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        target_frame: u64,
    ) -> CodecResult<u64> {
        let clamped = target_frame.min(self.track.valid_frames);
        self.pos_frames = clamped;
        self.decoded_frames = 0;
        self.frame_cursor = 0;
        if clamped >= self.track.valid_frames || self.track.packet_sizes.is_empty() {
            self.cur_pkt_idx = self.track.packet_sizes.len();
            return Ok(clamped);
        }
        let raw_target = self.track.priming_frames.saturating_add(clamped);
        let idx = self
            .track
            .cum_frames
            .partition_point(|&start| start <= raw_target)
            .saturating_sub(1);
        let start_f = self.track.cum_frames.get(idx).copied().unwrap_or(0);
        let in_pkt_off = raw_target.saturating_sub(start_f) as usize;
        let off = self.track.packet_offsets.get(idx).copied().unwrap_or(0);
        let sz = self.track.packet_sizes.get(idx).copied().unwrap_or(0) as usize;
        if off.saturating_add(sz as u64) > self.stream_len {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
        let _ = reader.seek_abs(off)?;
        self.pkt_buf.resize(sz, 0);
        reader.read_exact_bytes(&mut self.pkt_buf)?;
        let got = self
            .decoder
            .decode_packet_i32(&self.pkt_buf, &mut self.decoded_i32)?;
        self.cur_pkt_idx = idx.saturating_add(1);
        self.decoded_frames = got;
        self.frame_cursor = in_pkt_off.min(got);
        Ok(clamped)
    }

    fn ensure_packet_ready(&mut self, reader: &mut dyn CodecReadSeek) -> CodecResult<usize> {
        if self.pos_frames >= self.track.valid_frames {
            return Ok(0);
        }
        let avail = self.decoded_frames.saturating_sub(self.frame_cursor);
        if avail > 0 {
            return Ok(avail.min(self.track.valid_frames.saturating_sub(self.pos_frames) as usize));
        }
        if self.cur_pkt_idx >= self.track.packet_sizes.len() {
            return Ok(0);
        }
        let off = self
            .track
            .packet_offsets
            .get(self.cur_pkt_idx)
            .copied()
            .unwrap_or(0);
        let sz = self
            .track
            .packet_sizes
            .get(self.cur_pkt_idx)
            .copied()
            .unwrap_or(0) as usize;
        let _ = reader.seek_abs(off)?;
        self.pkt_buf.resize(sz, 0);
        reader.read_exact_bytes(&mut self.pkt_buf)?;
        let got = self
            .decoder
            .decode_packet_i32(&self.pkt_buf, &mut self.decoded_i32)?;
        self.cur_pkt_idx = self.cur_pkt_idx.saturating_add(1);
        self.decoded_frames = got;
        self.frame_cursor = 0;
        Ok(got.min(self.track.valid_frames.saturating_sub(self.pos_frames) as usize))
    }

    /// 宣言ビット深度の右詰め符号付き生 `i32` へ直接復号します。
    pub fn decode_raw_i32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let max_frames = out_interleaved.len() / ch;
        let mut written = 0usize;
        while written < max_frames {
            let avail = self.ensure_packet_ready(reader)?;
            if avail == 0 {
                break;
            }
            let take = avail.min(max_frames.saturating_sub(written));
            let src_s = self.frame_cursor.saturating_mul(ch);
            let src_e = src_s.saturating_add(take.saturating_mul(ch));
            let dst_s = written.saturating_mul(ch);
            let dst_e = dst_s.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                self.decoded_i32.get(src_s..src_e),
                out_interleaved.get_mut(dst_s..dst_e),
            ) {
                dst.copy_from_slice(src);
            }
            self.frame_cursor = self.frame_cursor.saturating_add(take);
            self.pos_frames = self.pos_frames.saturating_add(take as u64);
            written = written.saturating_add(take);
        }
        Ok(written)
    }

    /// 左詰めフルスケール `i32` へ復号します。
    pub fn decode_frames_i32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i32],
    ) -> CodecResult<usize> {
        let shift = 32u32.saturating_sub(u32::from(self.alac_config.bit_depth));
        let n = self.decode_raw_i32(reader, out_interleaved)?;
        if shift > 0 {
            let ch = self.info.channels as usize;
            for d in out_interleaved.iter_mut().take(n.saturating_mul(ch)) {
                *d <<= shift;
            }
        }
        Ok(n)
    }

    /// `i16` へ復号します。
    pub fn decode_frames_i16(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [i16],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0i32; out_interleaved.len()];
        let n = self.decode_frames_i32(reader, &mut tmp)?;
        for (d, &s) in out_interleaved
            .iter_mut()
            .zip(tmp.iter())
            .take(n.saturating_mul(ch))
        {
            *d = i32_to_i16(s);
        }
        Ok(n)
    }

    /// `f32` へ復号します。
    pub fn decode_frames_f32(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [f32],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0i32; out_interleaved.len()];
        let n = self.decode_frames_i32(reader, &mut tmp)?;
        for (d, &s) in out_interleaved
            .iter_mut()
            .zip(tmp.iter())
            .take(n.saturating_mul(ch))
        {
            *d = i32_to_f32(s);
        }
        Ok(n)
    }

    /// `f64` へ復号します。
    pub fn decode_frames_f64(
        &mut self,
        reader: &mut dyn CodecReadSeek,
        out_interleaved: &mut [f64],
    ) -> CodecResult<usize> {
        let ch = self.info.channels as usize;
        if ch == 0 || out_interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0i32; out_interleaved.len()];
        let n = self.decode_frames_i32(reader, &mut tmp)?;
        for (d, &s) in out_interleaved
            .iter_mut()
            .zip(tmp.iter())
            .take(n.saturating_mul(ch))
        {
            *d = i32_to_f64(s);
        }
        Ok(n)
    }
}
