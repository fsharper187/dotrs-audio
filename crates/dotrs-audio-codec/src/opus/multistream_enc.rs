//! RFC 7845 §5.1.1 / RFC 6716 Appendix B マルチストリーム Opus エンコーダです。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::opus::enc_types::OpusEncodeOptions;
use crate::opus::packet_encoder::OpusPacketEncoder;
use crate::opus::types::OpusSampleRate;
use crate::pcm::i16_to_f32;
use crate::quota::CodecQuota;

/// RFC 7845 §5.1.1 Family 1（Vorbis サラウンド配置）の既定 `(stream_count, coupled_count, mapping)` を返します。
pub(crate) fn default_family1_mapping(channels: u8) -> CodecResult<(u8, u8, Vec<u8>)> {
    match channels {
        1 => Ok((1, 0, alloc::vec![0])),
        2 => Ok((1, 1, alloc::vec![0, 1])),
        3 => Ok((2, 1, alloc::vec![0, 2, 1])),
        4 => Ok((2, 2, alloc::vec![0, 1, 2, 3])),
        5 => Ok((3, 2, alloc::vec![0, 4, 1, 2, 3])),
        6 => Ok((4, 2, alloc::vec![0, 4, 1, 2, 3, 5])),
        7 => Ok((4, 3, alloc::vec![0, 4, 1, 2, 3, 5, 6])),
        8 => Ok((5, 3, alloc::vec![0, 6, 1, 2, 3, 4, 5, 7])),
        _ => Err(CodecError::new(
            CodecErrorKind::InvalidChannelCount,
            "Opus Mapping Family 1 のチャネル数は 1..=8 である必要があります",
        )),
    }
}

/// 複数の要素ストリーム（1ch / 2ch）を結合して RFC 6716 Appendix B 自己区切りパケットを生成するエンコーダです。
pub struct OpusMultistreamEncoder {
    sample_rate: OpusSampleRate,
    channels: usize,
    mapping_family: u8,
    stream_count: u8,
    coupled_count: u8,
    channel_mapping: Vec<u8>,
    frame_samples: usize,
    encoders: Vec<OpusPacketEncoder>,
}

impl OpusMultistreamEncoder {
    /// マッピングファミリ（`0`: 1..=2ch, `1`: 1..=8ch Vorbis 配置, `255`: 独立チャネル群）で構築します。
    pub fn create(
        sample_rate: u32,
        channels: u8,
        mapping_family: u8,
        options: OpusEncodeOptions,
        quota: CodecQuota,
    ) -> CodecResult<Self> {
        quota.validate_sample_rate(sample_rate)?;
        quota.validate_channels(channels as u16)?;
        let (stream_count, coupled_count, channel_mapping) = match mapping_family {
            0 => {
                if channels != 1 && channels != 2 {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidChannelCount,
                        "Opus Mapping Family 0 のチャネル数は 1 または 2 である必要があります",
                    ));
                }
                let map = if channels == 1 {
                    alloc::vec![0]
                } else {
                    alloc::vec![0, 1]
                };
                (1u8, channels.saturating_sub(1), map)
            }
            1 => default_family1_mapping(channels)?,
            255 => {
                let map: Vec<u8> = (0..channels).collect();
                (channels, 0u8, map)
            }
            _ => {
                return Err(CodecError::new(
                    CodecErrorKind::UnsupportedContainer,
                    "未対応の Opus mapping_family です（0 / 1 / 255 のみ対応）",
                ));
            }
        };
        Self::create_with_mapping(
            sample_rate,
            channels,
            mapping_family,
            stream_count,
            coupled_count,
            &channel_mapping,
            options,
            quota,
        )
    }

    /// 明示的なストリーム数・結合数・チャネルマップを指定して構築します。
    #[allow(clippy::too_many_arguments)]
    pub fn create_with_mapping(
        sample_rate: u32,
        channels: u8,
        mapping_family: u8,
        stream_count: u8,
        coupled_count: u8,
        mapping: &[u8],
        options: OpusEncodeOptions,
        quota: CodecQuota,
    ) -> CodecResult<Self> {
        let rate = OpusSampleRate::from_hz(sample_rate).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "Opus マルチストリームのサンプルレートは 8000 / 12000 / 16000 / 24000 / 48000 Hz のいずれかである必要があります",
            )
        })?;
        quota.validate_sample_rate(sample_rate)?;
        quota.validate_channels(channels as u16)?;
        if stream_count == 0 || coupled_count > stream_count {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Opus マルチストリームの stream_count / coupled_count が不正です",
            ));
        }
        let total_coded = (stream_count as u16).saturating_add(coupled_count as u16);
        if total_coded > 255 || mapping.len() != (channels as usize) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Opus マルチストリームの mapping 長またはチャネル数が不正です",
            ));
        }
        for &m in mapping {
            if m != 255 && (m as u16) >= total_coded {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "Opus マルチストリームの mapping インデックスが範囲外です",
                ));
            }
        }

        // ビットレート指定時は各要素ストリームへ比例配分（未指定時は各ストリーム既定値）
        let total_bitrate = if options.bitrate_bps > 0 {
            options.resolve_bitrate_bps(channels)?
        } else {
            0
        };
        let mut encoders = Vec::with_capacity(stream_count as usize);
        for s in 0..(stream_count as usize) {
            let sub_ch = if s < (coupled_count as usize) {
                2u8
            } else {
                1u8
            };
            let mut sub_opts = options;
            if total_bitrate > 0 {
                let share = ((total_bitrate as u64).saturating_mul(sub_ch as u64)
                    / (total_coded.max(1) as u64))
                    .clamp(6_000, 510_000) as u32;
                sub_opts.bitrate_bps = share;
            }
            encoders.push(OpusPacketEncoder::create(
                rate.as_hz(),
                sub_ch,
                sub_opts,
                quota,
            )?);
        }

        let frame_samples = options.frame_duration.samples_at(rate);
        Ok(Self {
            sample_rate: rate,
            channels: channels as usize,
            mapping_family,
            stream_count,
            coupled_count,
            channel_mapping: mapping.to_vec(),
            frame_samples,
            encoders,
        })
    }

    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate.as_hz()
    }

    pub const fn channels(&self) -> u8 {
        self.channels as u8
    }

    pub const fn mapping_family(&self) -> u8 {
        self.mapping_family
    }

    pub const fn stream_count(&self) -> u8 {
        self.stream_count
    }

    pub const fn coupled_count(&self) -> u8 {
        self.coupled_count
    }

    pub fn channel_mapping(&self) -> &[u8] {
        &self.channel_mapping
    }

    pub const fn frame_samples(&self) -> usize {
        self.frame_samples
    }

    /// 全要素エンコーダの内部状態をリセットします。
    pub fn reset(&mut self) {
        for enc in &mut self.encoders {
            enc.reset();
        }
    }

    /// 1 フレーム分のインターリーブ `f32` PCM をマルチストリーム Opus パケットへ符号化します。
    pub fn encode_frame_f32(
        &mut self,
        pcm_interleaved: &[f32],
        out_packet: &mut Vec<u8>,
    ) -> CodecResult<usize> {
        let expected = self
            .frame_samples
            .checked_mul(self.channels)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if pcm_interleaved.len() != expected {
            return Err(CodecError::new(
                CodecErrorKind::InvalidDataLength,
                "マルチストリーム入力 PCM 長が frame_samples * channels と一致しません",
            ));
        }

        out_packet.clear();
        if self.stream_count == 1
            && ((self.coupled_count == 1 && self.channels == 2 && self.channel_mapping == [0, 1])
                || (self.coupled_count == 0 && self.channels == 1 && self.channel_mapping == [0]))
            && let Some(enc) = self.encoders.first_mut()
        {
            return enc.encode_frame_f32(pcm_interleaved, out_packet);
        }

        let mut coded_ch_offset = 0usize;
        let mut sub_pkt = Vec::new();
        let mut sub_pcm = Vec::new();
        let n_streams = self.encoders.len();

        for (s_idx, enc) in self.encoders.iter_mut().enumerate() {
            let sub_ch = enc.channels() as usize;
            let sub_len = self.frame_samples.saturating_mul(sub_ch);
            sub_pcm.clear();
            sub_pcm.resize(sub_len, 0.0f32);

            for local_c in 0..sub_ch {
                let coded_idx = coded_ch_offset.saturating_add(local_c) as u8;
                if let Some(in_ch) = self.channel_mapping.iter().position(|&m| m == coded_idx) {
                    for f in 0..self.frame_samples {
                        let sample = pcm_interleaved
                            .get(f.saturating_mul(self.channels).saturating_add(in_ch))
                            .copied()
                            .unwrap_or(0.0f32);
                        if let Some(d) =
                            sub_pcm.get_mut(f.saturating_mul(sub_ch).saturating_add(local_c))
                        {
                            *d = sample;
                        }
                    }
                }
            }

            let _ = enc.encode_frame_f32(&sub_pcm, &mut sub_pkt)?;
            if s_idx.saturating_add(1) < n_streams {
                append_self_delimiting_code0(&sub_pkt, out_packet)?;
            } else {
                out_packet.extend_from_slice(&sub_pkt);
            }
            coded_ch_offset = coded_ch_offset.saturating_add(sub_ch);
        }
        Ok(out_packet.len())
    }

    /// 1 フレーム分のインターリーブ `i16` PCM をマルチストリーム Opus パケットへ符号化します。
    pub fn encode_frame_i16(
        &mut self,
        pcm_interleaved: &[i16],
        out_packet: &mut Vec<u8>,
    ) -> CodecResult<usize> {
        let mut tmp = Vec::with_capacity(pcm_interleaved.len());
        for &s in pcm_interleaved {
            tmp.push(i16_to_f32(s));
        }
        self.encode_frame_f32(&tmp, out_packet)
    }
}

/// 標準 Code 0 パケットを RFC 6716 Appendix B 自己区切り Code 0 パケットとして追記します。
fn append_self_delimiting_code0(sub_pkt: &[u8], out: &mut Vec<u8>) -> CodecResult<()> {
    let Some(&toc) = sub_pkt.first() else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
    };
    let payload = sub_pkt.get(1..).unwrap_or(&[]);
    let len = payload.len();
    out.push(toc);
    if len < 252 {
        out.push(len as u8);
    } else {
        let rem = len.saturating_sub(252);
        let b0 = 252u8.saturating_add((rem % 4) as u8);
        let b1_val = rem / 4;
        if b1_val > 255 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidDataLength,
                "自己区切り Opus フレーム長が表現上限を超過しました",
            ));
        }
        out.push(b0);
        out.push(b1_val as u8);
    }
    out.extend_from_slice(payload);
    Ok(())
}
