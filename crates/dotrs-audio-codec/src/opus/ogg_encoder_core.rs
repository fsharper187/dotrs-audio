//! RFC 7845 Ogg Opus 非ジェネリック Mux コア（ヘッダページ・48 kHz リサンプル・`pre_skip` / EOS トリム）です。

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Math;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecWrite;
use crate::ogg::{OggMuxOptions, OggMuxer};
use crate::opus::enc_types::{OPUS_DEFAULT_VENDOR_STRING, OggOpusEncodeOptions};
use crate::opus::header::{OpusHead, OpusTagEntry, OpusTags};
use crate::opus::multistream_enc::OpusMultistreamEncoder;
use crate::opus::types::OPUS_DEFAULT_SAMPLE_RATE;
use crate::pcm::{i16_to_f32, i32_to_f32, sanitize_f32};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// 48 kHz 固定のマルチチャネル Catmull-Rom 補間リサンプラ（任意入力レート対応）。
struct InputTo48kResampler {
    in_hz: u32,
    channels: usize,
    phase: f64,
    step: f64,
    buf: Vec<f32>,
    cursor: usize,
    has_started: bool,
}

impl InputTo48kResampler {
    fn new(in_hz: u32, channels: usize) -> Self {
        Self {
            in_hz: in_hz.max(1),
            channels: channels.max(1),
            phase: 0.0,
            step: (in_hz.max(1) as f64) / (OPUS_DEFAULT_SAMPLE_RATE as f64),
            buf: Vec::new(),
            cursor: 0,
            has_started: false,
        }
    }

    fn push_and_drain(&mut self, interleaved_in: &[f32], out_48k: &mut Vec<f32>, flush: bool) {
        if self.in_hz == OPUS_DEFAULT_SAMPLE_RATE {
            for &s in interleaved_in {
                out_48k.push(sanitize_f32(s));
            }
            return;
        }
        let ch = self.channels;
        if !interleaved_in.is_empty() {
            if !self.has_started {
                self.has_started = true;
            }
            for &s in interleaved_in {
                self.buf.push(sanitize_f32(s));
            }
        }
        let total_frames = self.buf.len() / ch;
        let max_safe = if flush {
            total_frames
        } else {
            total_frames.saturating_sub(2)
        };
        while (self.cursor as f64) + self.phase < (max_safe as f64) {
            let abs_pos = (self.cursor as f64) + self.phase;
            let idx0 = Math::floor(abs_pos) as usize;
            let frac = (abs_pos - (idx0 as f64)) as f32;
            let idx_m1 = idx0.saturating_sub(1);
            let idx1 = idx0.saturating_add(1).min(total_frames.saturating_sub(1));
            let idx2 = idx0.saturating_add(2).min(total_frames.saturating_sub(1));
            for c in 0..ch {
                let xm1 = self
                    .buf
                    .get(idx_m1.saturating_mul(ch).saturating_add(c))
                    .copied()
                    .unwrap_or(0.0f32);
                let x0 = self
                    .buf
                    .get(idx0.saturating_mul(ch).saturating_add(c))
                    .copied()
                    .unwrap_or(0.0f32);
                let x1 = self
                    .buf
                    .get(idx1.saturating_mul(ch).saturating_add(c))
                    .copied()
                    .unwrap_or(x0);
                let x2 = self
                    .buf
                    .get(idx2.saturating_mul(ch).saturating_add(c))
                    .copied()
                    .unwrap_or(x1);
                let c0 = x0;
                let c1 = 0.5f32 * (x1 - xm1);
                let c2 = xm1 - 2.5f32 * x0 + 2.0f32 * x1 - 0.5f32 * x2;
                let c3 = 0.5f32 * (x2 - xm1) + 1.5f32 * (x0 - x1);
                let y = ((c3 * frac + c2) * frac + c1) * frac + c0;
                out_48k.push(sanitize_f32(y));
            }
            let next_pos = abs_pos + self.step;
            let next_base = Math::floor(next_pos) as usize;
            self.cursor = next_base;
            self.phase = next_pos - (next_base as f64);
            if total_frames == 0 {
                break;
            }
        }
        // 不要になった先頭履歴を切り詰める（直前 2 フレーム保持）
        let keep_from = self.cursor.saturating_sub(2);
        if keep_from > 128 {
            let drop_samples = keep_from.saturating_mul(ch);
            if drop_samples <= self.buf.len() {
                self.buf.drain(..drop_samples);
                self.cursor = self.cursor.saturating_sub(keep_from);
            }
        }
    }
}

/// 非ジェネリック Ogg Opus エンコードコア（`OggOpusEncoder<W>` から委譲）。
pub(crate) struct OggOpusEncoderCore {
    pub(crate) info: AudioStreamInfo,
    pub(crate) head: OpusHead,
    pub(crate) tags: OpusTags,
    pub(crate) written_frames_in: u64,
    pub(crate) total_frames_48k: u64,
    pub(crate) finalized: bool,
    input_sample_rate: u32,
    channels: usize,
    pre_skip: u16,
    frame_samples_48k: usize,
    resampler: InputTo48kResampler,
    ms_encoder: OpusMultistreamEncoder,
    pending_48k: Vec<f32>,
    pending_packet: Option<(Vec<u8>, u64)>,
    cumulative_encoded_48k: u64,
    quota: CodecQuota,
    scratch_pkt: Vec<u8>,
}

fn build_opus_tags(options: &OggOpusEncodeOptions, quota: &CodecQuota) -> CodecResult<OpusTags> {
    let vendor = options
        .vendor
        .as_deref()
        .unwrap_or(OPUS_DEFAULT_VENDOR_STRING);
    let mut entries = Vec::with_capacity(options.comments.len().saturating_add(3));
    for (k, v) in &options.comments {
        entries.push(OpusTagEntry {
            key: k.clone(),
            value: v.clone(),
        });
    }
    if let Some(start) = options.loop_start {
        entries.push(OpusTagEntry {
            key: String::from("LOOPSTART"),
            value: alloc::format!("{start}"),
        });
        if let Some(len) = options.loop_length {
            entries.push(OpusTagEntry {
                key: String::from("LOOPLENGTH"),
                value: alloc::format!("{len}"),
            });
        } else if let Some(end) = options.loop_end {
            entries.push(OpusTagEntry {
                key: String::from("LOOPEND"),
                value: alloc::format!("{end}"),
            });
        }
    }
    OpusTags::create(vendor, entries, quota)
}

impl OggOpusEncoderCore {
    pub(crate) fn create(
        writer: &mut dyn CodecWrite,
        sample_rate: u32,
        channels: u16,
        options: &OggOpusEncodeOptions,
        quota: CodecQuota,
    ) -> CodecResult<(Self, OggMuxOptions, u32, u64, u64, u64)> {
        quota.validate_sample_rate(sample_rate)?;
        quota.validate_channels(channels)?;
        if channels > 255 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidChannelCount,
                "Ogg Opus のチャネル数は 1..=255 である必要があります",
            ));
        }
        let ch_u8 = channels as u8;
        let mapping_family = match options.mapping_family_override {
            Some(f) => f,
            None => {
                if ch_u8 <= 2 {
                    0u8
                } else if ch_u8 <= 8 {
                    1u8
                } else {
                    255u8
                }
            }
        };

        let ms_encoder = OpusMultistreamEncoder::create(
            OPUS_DEFAULT_SAMPLE_RATE,
            ch_u8,
            mapping_family,
            options.packet_options,
            quota,
        )?;
        let pre_skip = options.packet_options.recommended_pre_skip_48k();
        let head = OpusHead {
            version: 1,
            channels: ch_u8,
            pre_skip,
            input_sample_rate: sample_rate,
            output_gain_q8: options.output_gain_q8,
            mapping_family,
            stream_count: ms_encoder.stream_count(),
            coupled_count: ms_encoder.coupled_count(),
            channel_mapping: ms_encoder.channel_mapping().to_vec(),
        };
        let head_bytes = head.encode_packet(&quota)?;
        let tags = build_opus_tags(options, &quota)?;
        let tags_bytes = tags.encode_packet(&quota)?;

        let mux_opts = OggMuxOptions::new()
            .with_stream_serial(options.serial_number)
            .with_max_page_payload_bytes(options.max_page_payload_bytes)
            .with_quota(quota);

        // BOS 単独ページ（OpusHead）と OpusTags 独立ページを即時書き出し
        let (hdr_pages, hdr_packets, hdr_bytes) = {
            let mut tmp_mux = OggMuxer::new(&mut *writer, mux_opts);
            tmp_mux.write_bos_packet(&head_bytes, 0)?;
            tmp_mux.write_header_packet(&tags_bytes)?;
            (
                tmp_mux.pages_written(),
                tmp_mux.packets_written(),
                tmp_mux.bytes_written(),
            )
        };

        // 先頭遅延補償（CELT オーバーラップ 120 サンプルと pre_skip の差分を前置無音として挿入）
        let ch_usize = channels as usize;
        let lead_pad_frames = (pre_skip as usize).saturating_sub(120);
        let pending_48k = vec![0.0f32; lead_pad_frames.saturating_mul(ch_usize)];

        let info = AudioStreamInfo {
            container: ContainerFormat::Ogg,
            encoding: WaveSampleEncoding::Opus,
            sample_rate: OPUS_DEFAULT_SAMPLE_RATE,
            channels,
            bits_per_sample: 32,
            valid_bits_per_sample: 32,
            channel_mask: head.channel_mask(),
            block_align: 0,
            samples_per_block: ms_encoder.frame_samples() as u32,
            total_frames: None,
            data_byte_len: 0,
            is_extensible: false,
        };

        Ok((
            Self {
                info,
                head,
                tags,
                written_frames_in: 0,
                total_frames_48k: 0,
                finalized: false,
                input_sample_rate: sample_rate,
                channels: ch_usize,
                pre_skip,
                frame_samples_48k: ms_encoder.frame_samples(),
                resampler: InputTo48kResampler::new(sample_rate, ch_usize),
                ms_encoder,
                pending_48k,
                pending_packet: None,
                cumulative_encoded_48k: 0,
                quota,
                scratch_pkt: Vec::with_capacity(256),
            },
            mux_opts,
            hdr_pages as u32,
            hdr_pages,
            hdr_packets,
            hdr_bytes,
        ))
    }

    pub(crate) fn encode_frames_f32<W: CodecWrite>(
        &mut self,
        muxer: &mut OggMuxer<W>,
        interleaved: &[f32],
    ) -> CodecResult<usize> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        let ch = self.channels;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let in_frames = interleaved.len() / ch;
        let next_in = self
            .written_frames_in
            .checked_add(in_frames as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.quota.validate_frames(next_in)?;

        let before = self.pending_48k.len();
        self.resampler
            .push_and_drain(interleaved, &mut self.pending_48k, false);
        let added_48k = (self.pending_48k.len().saturating_sub(before)) / ch;
        self.total_frames_48k = self.total_frames_48k.saturating_add(added_48k as u64);
        self.written_frames_in = next_in;

        self.flush_full_packets(muxer)?;
        Ok(in_frames)
    }

    pub(crate) fn encode_frames_i16<W: CodecWrite>(
        &mut self,
        muxer: &mut OggMuxer<W>,
        interleaved: &[i16],
    ) -> CodecResult<usize> {
        let mut tmp = Vec::with_capacity(interleaved.len());
        for &s in interleaved {
            tmp.push(i16_to_f32(s));
        }
        self.encode_frames_f32(muxer, &tmp)
    }

    pub(crate) fn encode_frames_i32<W: CodecWrite>(
        &mut self,
        muxer: &mut OggMuxer<W>,
        interleaved: &[i32],
    ) -> CodecResult<usize> {
        let mut tmp = Vec::with_capacity(interleaved.len());
        for &s in interleaved {
            tmp.push(i32_to_f32(s));
        }
        self.encode_frames_f32(muxer, &tmp)
    }

    pub(crate) fn encode_frames_f64<W: CodecWrite>(
        &mut self,
        muxer: &mut OggMuxer<W>,
        interleaved: &[f64],
    ) -> CodecResult<usize> {
        let mut tmp = Vec::with_capacity(interleaved.len());
        for &s in interleaved {
            tmp.push(sanitize_f32(s as f32));
        }
        self.encode_frames_f32(muxer, &tmp)
    }

    fn flush_full_packets<W: CodecWrite>(&mut self, muxer: &mut OggMuxer<W>) -> CodecResult<()> {
        let ch = self.channels;
        let frame_samples = self.frame_samples_48k.max(1);
        let needed = frame_samples.saturating_mul(ch);
        let mut offset = 0usize;

        while self.pending_48k.len().saturating_sub(offset) >= needed {
            let end = offset.saturating_add(needed);
            let Some(chunk) = self.pending_48k.get(offset..end) else {
                break;
            };
            let _ = self
                .ms_encoder
                .encode_frame_f32(chunk, &mut self.scratch_pkt)?;
            self.cumulative_encoded_48k = self
                .cumulative_encoded_48k
                .saturating_add(frame_samples as u64);
            let new_pkt = (self.scratch_pkt.clone(), self.cumulative_encoded_48k);
            if let Some((prev_bytes, prev_g)) = self.pending_packet.replace(new_pkt) {
                muxer.write_packet(&prev_bytes, prev_g as i64, false)?;
            }
            offset = end;
        }
        if offset > 0 {
            self.pending_48k.drain(..offset);
        }
        Ok(())
    }

    pub(crate) fn finalize<W: CodecWrite>(
        &mut self,
        muxer: &mut OggMuxer<W>,
    ) -> CodecResult<AudioStreamInfo> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        let ch = self.channels;
        let frame_samples = self.frame_samples_48k.max(1);
        let needed = frame_samples.saturating_mul(ch);

        // 入力レートが異なる場合、リサンプラ末尾残余をフラッシュして正確な 48kHz 総数を確定
        if self.input_sample_rate != OPUS_DEFAULT_SAMPLE_RATE {
            let before = self.pending_48k.len();
            self.resampler
                .push_and_drain(&[], &mut self.pending_48k, true);
            let added = (self.pending_48k.len().saturating_sub(before)) / ch;
            self.total_frames_48k = self.total_frames_48k.saturating_add(added as u64);
        }

        // RFC 7845 §4: EOS granule_position = pre_skip + total_frames_48k
        let eos_granule = (self.pre_skip as u64).saturating_add(self.total_frames_48k);

        // 端数およびアルゴリズム先読みドレインを満たすまでゼロパディングして符号化
        let min_raw_needed = eos_granule.max(self.pre_skip as u64);
        self.flush_full_packets(muxer)?;

        if !self.pending_48k.is_empty() {
            let rem = self.pending_48k.len();
            let target =
                ((rem.saturating_add(needed.saturating_sub(1))) / needed).saturating_mul(needed);
            self.pending_48k.resize(target, 0.0f32);
            self.flush_full_packets(muxer)?;
        }

        while self.cumulative_encoded_48k < min_raw_needed || self.pending_packet.is_none() {
            let zeros = vec![0.0f32; needed];
            let _ = self
                .ms_encoder
                .encode_frame_f32(&zeros, &mut self.scratch_pkt)?;
            self.cumulative_encoded_48k = self
                .cumulative_encoded_48k
                .saturating_add(frame_samples as u64);
            let new_pkt = (self.scratch_pkt.clone(), self.cumulative_encoded_48k);
            if let Some((prev_bytes, prev_g)) = self.pending_packet.replace(new_pkt) {
                muxer.write_packet(&prev_bytes, prev_g as i64, false)?;
            }
        }

        if let Some((last_bytes, _)) = self.pending_packet.take() {
            muxer.write_packet(&last_bytes, eos_granule as i64, true)?;
        }

        self.info.total_frames = Some(self.total_frames_48k);
        self.finalized = true;
        Ok(self.info)
    }
}
