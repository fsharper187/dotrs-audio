//! RFC 7845 §5.1.1 マルチストリーム Opus デコーダ（Channel Mapping Family 0 / 1 / 255）です。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::opus::packet::split_multistream_packet;
use crate::opus::packet_decoder::OpusPacketDecoder;
use crate::opus::types::OpusSampleRate;
use crate::pcm::f32_to_i16;

/// 複数の結合／非結合要素ストリームを統括する Opus マルチストリームデコーダです。
pub struct OpusMultistreamDecoder {
    sample_rate: OpusSampleRate,
    channels: usize,
    stream_count: usize,
    coupled_count: usize,
    mapping: Vec<u8>,
    decoders: Vec<OpusPacketDecoder>,
}

impl OpusMultistreamDecoder {
    /// マッピング仕様（RFC 7845 §5.1.1）を厳密検証してマルチストリームデコーダを構築します。
    pub fn create(
        sample_rate: u32,
        channels: u8,
        stream_count: u8,
        coupled_count: u8,
        mapping: &[u8],
    ) -> CodecResult<Self> {
        let rate = OpusSampleRate::from_hz(sample_rate).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "Opus マルチストリームの出力サンプルレートが不正です",
            )
        })?;
        if channels == 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidChannelCount,
                "Opus マルチストリームのチャネル数は 1 以上である必要があります",
            ));
        }
        if stream_count == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Opus マルチストリームの stream_count は 1 以上である必要があります",
            ));
        }
        if coupled_count > stream_count {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Opus マルチストリームの coupled_count が stream_count を超過しています",
            ));
        }
        let max_coded_channels = (stream_count as u16).saturating_add(coupled_count as u16);
        if max_coded_channels > 255 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Opus マルチストリームの総符号化チャネル数が 255 を超過しています",
            ));
        }
        if mapping.len() != (channels as usize) {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Opus マルチストリームの mapping 長が channels と一致しません",
            ));
        }
        for &m in mapping {
            if m != 255 && (m as u16) >= max_coded_channels {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Opus マルチストリームの mapping インデックスが範囲外です",
                ));
            }
        }

        let mut decoders = Vec::with_capacity(stream_count as usize);
        for s in 0..(stream_count as usize) {
            let ch = if s < (coupled_count as usize) {
                2u8
            } else {
                1u8
            };
            decoders.push(OpusPacketDecoder::create(rate.as_hz(), ch)?);
        }

        Ok(Self {
            sample_rate: rate,
            channels: channels as usize,
            stream_count: stream_count as usize,
            coupled_count: coupled_count as usize,
            mapping: mapping.to_vec(),
            decoders,
        })
    }

    /// 出力サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate.as_hz()
    }

    /// 出力チャネル数を返します。
    pub const fn channels(&self) -> u8 {
        self.channels as u8
    }

    /// 要素ストリーム総数を返します。
    pub const fn stream_count(&self) -> u8 {
        self.stream_count as u8
    }

    /// 結合（2ch）要素ストリーム数を返します。
    pub const fn coupled_count(&self) -> u8 {
        self.coupled_count as u8
    }

    /// 全要素デコーダの内部状態をリセットします。
    pub fn reset(&mut self) {
        for dec in &mut self.decoders {
            dec.reset();
        }
    }

    /// マルチストリーム Opus パケットをインターリーブ `f32` へ復号し、フレーム数を返します。
    pub fn decode_packet_f32(&mut self, packet: &[u8], out: &mut [f32]) -> CodecResult<usize> {
        let out_ch = self.channels;
        if out.len() % out_ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }

        // 単一ストリーム・通常マッピングは自己区切りヘッダ解析なしで高速復号
        if self.stream_count == 1 {
            let dec = self
                .decoders
                .first_mut()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::InvalidParameter))?;
            if self.coupled_count == 1 && out_ch == 2 && self.mapping == [0, 1] {
                return dec.decode_packet_f32(packet, out);
            }
            if self.coupled_count == 0 && out_ch == 1 && self.mapping == [0] {
                return dec.decode_packet_f32(packet, out);
            }
        }

        let streams = split_multistream_packet(packet, self.stream_count)?;
        let first = streams
            .first()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        let total_frames = first.total_samples_at(self.sample_rate);
        let needed = total_frames
            .checked_mul(out_ch)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if out.len() < needed {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }

        // 全出力チャネルを無音クリア（mapping == 255 は厳密 0.0 出力）
        if let Some(target) = out.get_mut(..needed) {
            target.fill(0.0f32);
        }

        // 各要素ストリームを切り出し元バイト範囲で再構築して復号
        let mut raw_offset = 0usize;
        let mut coded_ch_offset = 0usize;
        let mut stream_pcm: Vec<f32> = Vec::new();
        for (s_idx, parsed) in streams.iter().enumerate() {
            let end = raw_offset
                .checked_add(parsed.packet_bytes_consumed)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            let sub_pkt = packet
                .get(raw_offset..end)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            raw_offset = end;

            let dec = self
                .decoders
                .get_mut(s_idx)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::InvalidParameter))?;
            let sub_ch = dec.channels() as usize;
            let sub_len = total_frames.saturating_mul(sub_ch);
            stream_pcm.resize(sub_len, 0.0f32);

            // 自己区切りヘッダ付きの先頭要素はフレーム切片から標準 Code 3 パケットまたは直接復号
            if s_idx.saturating_add(1) < self.stream_count {
                let re_pkt = rebuild_standard_packet(parsed);
                let _ = dec.decode_packet_f32(&re_pkt, &mut stream_pcm)?;
            } else {
                let _ = dec.decode_packet_f32(sub_pkt, &mut stream_pcm)?;
            }

            // マッピングに従い出力チャネルへ配置
            for local_c in 0..sub_ch {
                let coded_idx = coded_ch_offset.saturating_add(local_c) as u8;
                for (out_c, &map_val) in self.mapping.iter().enumerate() {
                    if map_val == coded_idx {
                        for f in 0..total_frames {
                            let v = stream_pcm
                                .get(f.saturating_mul(sub_ch).saturating_add(local_c))
                                .copied()
                                .unwrap_or(0.0f32);
                            if let Some(d) =
                                out.get_mut(f.saturating_mul(out_ch).saturating_add(out_c))
                            {
                                *d = v;
                            }
                        }
                    }
                }
            }
            coded_ch_offset = coded_ch_offset.saturating_add(sub_ch);
        }

        Ok(total_frames)
    }

    /// マルチストリーム Opus パケットをインターリーブ `i16` へ復号します。
    pub fn decode_packet_i16(&mut self, packet: &[u8], out: &mut [i16]) -> CodecResult<usize> {
        let streams = split_multistream_packet(packet, self.stream_count)?;
        let total_frames = streams
            .first()
            .map(|s| s.total_samples_at(self.sample_rate))
            .unwrap_or(0);
        let needed = total_frames
            .checked_mul(self.channels)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if out.len() < needed {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0.0f32; needed];
        let got = self.decode_packet_f32(packet, &mut tmp)?;
        for (dst, &v) in out.iter_mut().take(needed).zip(tmp.iter()) {
            *dst = f32_to_i16(v);
        }
        Ok(got)
    }

    /// マルチストリームパケット欠落時の PLC 隠蔽波形（`f32`）を生成します。
    pub fn conceal_packet_f32(
        &mut self,
        frame_samples: usize,
        out: &mut [f32],
    ) -> CodecResult<usize> {
        let out_ch = self.channels;
        let needed = frame_samples
            .checked_mul(out_ch)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if out.len() < needed {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        if let Some(target) = out.get_mut(..needed) {
            target.fill(0.0f32);
        }
        let mut coded_ch_offset = 0usize;
        let mut stream_pcm: Vec<f32> = Vec::new();
        for dec in &mut self.decoders {
            let sub_ch = dec.channels() as usize;
            stream_pcm.resize(frame_samples.saturating_mul(sub_ch), 0.0f32);
            let _ = dec.conceal_packet_f32(frame_samples, &mut stream_pcm)?;
            for local_c in 0..sub_ch {
                let coded_idx = coded_ch_offset.saturating_add(local_c) as u8;
                for (out_c, &map_val) in self.mapping.iter().enumerate() {
                    if map_val == coded_idx {
                        for f in 0..frame_samples {
                            let v = stream_pcm
                                .get(f.saturating_mul(sub_ch).saturating_add(local_c))
                                .copied()
                                .unwrap_or(0.0f32);
                            if let Some(d) =
                                out.get_mut(f.saturating_mul(out_ch).saturating_add(out_c))
                            {
                                *d = v;
                            }
                        }
                    }
                }
            }
            coded_ch_offset = coded_ch_offset.saturating_add(sub_ch);
        }
        Ok(frame_samples)
    }

    /// マルチストリーム In-band FEC（LBRR、不在時は PLC）を実行します。
    pub fn decode_fec_f32(
        &mut self,
        next_packet: &[u8],
        frame_samples: usize,
        out: &mut [f32],
    ) -> CodecResult<usize> {
        if self.stream_count == 1
            && self.coupled_count == 1
            && self.channels == 2
            && self.mapping == [0, 1]
            && let Some(dec) = self.decoders.first_mut()
        {
            return dec.decode_fec_f32(next_packet, frame_samples, out);
        }
        if self.stream_count == 1
            && self.coupled_count == 0
            && self.channels == 1
            && self.mapping == [0]
            && let Some(dec) = self.decoders.first_mut()
        {
            return dec.decode_fec_f32(next_packet, frame_samples, out);
        }
        self.conceal_packet_f32(frame_samples, out)
    }
}

/// 自己区切り解析済みパケットから標準 Code 0 / Code 3 VBR パケットへ再梱包します。
fn rebuild_standard_packet(parsed: &crate::opus::types::OpusParsedPacket<'_>) -> Vec<u8> {
    let frames = parsed.frames();
    let count = frames.len();
    let mut out = Vec::new();
    if count == 1 {
        let toc = (parsed.toc.config << 3) | (u8::from(parsed.toc.stereo) << 2);
        out.push(toc);
        if let Some(&f0) = frames.first() {
            out.extend_from_slice(f0);
        }
        return out;
    }
    let toc = (parsed.toc.config << 3) | (u8::from(parsed.toc.stereo) << 2) | 3;
    out.push(toc);
    out.push(0x80 | (count as u8));
    for (i, &frame) in frames.iter().enumerate() {
        if i.saturating_add(1) < count {
            let len = frame.len();
            if len < 252 {
                out.push(len as u8);
            } else {
                let b0 = 252u8.saturating_add((len & 3) as u8);
                let b1 = ((len.saturating_sub(b0 as usize)) / 4) as u8;
                out.push(b0);
                out.push(b1);
            }
        }
    }
    for &frame in frames {
        out.extend_from_slice(frame);
    }
    out
}
