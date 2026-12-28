//! RFC 6716 Opus パケットデコーダ（SILK / CELT / Hybrid 統合・5ms 冗長遷移・PLC・In-band FEC）です。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::opus::celt_mdct::{CeltSynthChannelState, compute_celt_window};
use crate::opus::celt_plc::celt_plc_conceal_channel;
use crate::opus::celt_tables::CELT_NB_EBANDS;
use crate::opus::packet::parse_opus_packet;
use crate::opus::silk_excitation::SILK_MAX_FRAME_LEN;
use crate::opus::silk_plc::decode_silk_lbrr_frame;
use crate::opus::silk_resampler::SilkResampler;
use crate::opus::silk_synth::{SilkChannelState, SilkStereoState};
use crate::opus::types::{OpusBandwidth, OpusFrameDuration, OpusMode, OpusSampleRate};
use crate::pcm::{f32_to_i16, sanitize_f32};

/// 単一 Opus 要素ストリーム（1ch または 2ch）のパケットレベル復号器です。
pub struct OpusPacketDecoder {
    pub(crate) sample_rate: OpusSampleRate,
    pub(crate) channels: usize,
    pub(crate) silk_ch: [SilkChannelState; 2],
    pub(crate) silk_stereo: SilkStereoState,
    pub(crate) silk_resamplers: [SilkResampler; 2],
    pub(crate) celt_ch: [CeltSynthChannelState; 2],
    pub(crate) celt_old_ebands: [[f32; CELT_NB_EBANDS]; 2],
    pub(crate) celt_window: Vec<f32>,
    pub(crate) celt_rng_seed: u32,
    pub(crate) prev_mode: OpusMode,
    pub(crate) prev_bandwidth: OpusBandwidth,
    pub(crate) prev_stereo: bool,
    pub(crate) prev_frame_samples: usize,
    pub(crate) loss_cnt: u32,
}

impl OpusPacketDecoder {
    /// 出力サンプルレート（8 / 12 / 16 / 24 / 48 kHz）とチャネル数（1 / 2）で構築します。
    pub fn create(sample_rate: u32, channels: u8) -> CodecResult<Self> {
        let rate = OpusSampleRate::from_hz(sample_rate).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "Opus 出力サンプルレートは 8000 / 12000 / 16000 / 24000 / 48000 Hz のいずれかである必要があります",
            )
        })?;
        if channels != 1 && channels != 2 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidChannelCount,
                "OpusPacketDecoder のチャネル数は 1 または 2 である必要があります",
            ));
        }
        let overlap = rate.samples_per_2_5ms();
        Ok(Self {
            sample_rate: rate,
            channels: channels as usize,
            silk_ch: [SilkChannelState::new(), SilkChannelState::new()],
            silk_stereo: SilkStereoState::new(),
            silk_resamplers: [
                SilkResampler::new(16_000, rate.as_hz()),
                SilkResampler::new(16_000, rate.as_hz()),
            ],
            celt_ch: [CeltSynthChannelState::new(), CeltSynthChannelState::new()],
            celt_old_ebands: [[0.0f32; CELT_NB_EBANDS]; 2],
            celt_window: compute_celt_window(overlap),
            celt_rng_seed: 0x0A5A_5A5A,
            prev_mode: OpusMode::CeltOnly,
            prev_bandwidth: OpusBandwidth::Fullband,
            prev_stereo: channels == 2,
            prev_frame_samples: rate.samples_per_2_5ms().saturating_mul(8), // 20 ms
            loss_cnt: 0,
        })
    }

    /// 48 kHz 出力（RFC 7845 標準）で構築します。
    pub fn create_48k(channels: u8) -> CodecResult<Self> {
        Self::create(48_000, channels)
    }

    /// 出力サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate.as_hz()
    }

    /// 出力チャネル数（1 または 2）を返します。
    pub const fn channels(&self) -> u8 {
        self.channels as u8
    }

    /// 直前復号時の動作モードを返します。
    pub const fn last_mode(&self) -> OpusMode {
        self.prev_mode
    }

    /// 直前復号時の帯域幅を返します。
    pub const fn last_bandwidth(&self) -> OpusBandwidth {
        self.prev_bandwidth
    }

    /// 全内部状態（SILK / CELT / リサンプラ / ステレオ / PLC）を初期化します。
    pub fn reset(&mut self) {
        self.silk_ch = [SilkChannelState::new(), SilkChannelState::new()];
        self.silk_stereo.reset();
        if let Some(r0) = self.silk_resamplers.first_mut() {
            r0.reset();
        }
        if let Some(r1) = self.silk_resamplers.get_mut(1) {
            r1.reset();
        }
        self.celt_ch = [CeltSynthChannelState::new(), CeltSynthChannelState::new()];
        self.celt_old_ebands = [[0.0f32; CELT_NB_EBANDS]; 2];
        self.celt_rng_seed = 0x0A5A_5A5A;
        self.prev_mode = OpusMode::CeltOnly;
        self.prev_bandwidth = OpusBandwidth::Fullband;
        self.prev_stereo = self.channels == 2;
        self.prev_frame_samples = self.sample_rate.samples_per_2_5ms().saturating_mul(8);
        self.loss_cnt = 0;
    }

    pub(crate) fn reset_celt_state(&mut self) {
        self.celt_ch = [CeltSynthChannelState::new(), CeltSynthChannelState::new()];
        self.celt_old_ebands = [[0.0f32; CELT_NB_EBANDS]; 2];
    }

    /// Opus パケットをインターリーブ `f32`（サニタイズ済み）へ復号し、
    /// 1 チャネルあたりの出力サンプルフレーム数を返します。
    pub fn decode_packet_f32(&mut self, packet: &[u8], out: &mut [f32]) -> CodecResult<usize> {
        let parsed = parse_opus_packet(packet)?;
        let out_ch = self.channels;
        if out.len() % out_ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let total_frames = parsed.total_samples_at(self.sample_rate);
        let needed_samples = total_frames
            .checked_mul(out_ch)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if out.len() < needed_samples {
            return Err(CodecError::new(
                CodecErrorKind::InvalidDataLength,
                "Opus 復号出力バッファがパケット再生長に対して不足しています",
            ));
        }

        let per_frame = parsed.toc.frame_duration.samples_at(self.sample_rate);
        let mut out_pos = 0usize;
        for &frame_data in parsed.frames() {
            let frame_bytes_needed = per_frame.saturating_mul(out_ch);
            let Some(dst_slice) = out.get_mut(out_pos..out_pos.saturating_add(frame_bytes_needed))
            else {
                return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
            };
            self.decode_single_frame(parsed.toc, frame_data, per_frame, dst_slice)?;
            out_pos = out_pos.saturating_add(frame_bytes_needed);
        }
        self.loss_cnt = 0;
        Ok(total_frames)
    }

    /// Opus パケットをインターリーブ `i16` へ復号し、出力フレーム数を返します。
    pub fn decode_packet_i16(&mut self, packet: &[u8], out: &mut [i16]) -> CodecResult<usize> {
        let parsed = parse_opus_packet(packet)?;
        let total_frames = parsed.total_samples_at(self.sample_rate);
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

    /// パケット欠落時の隠蔽波形（PLC）をインターリーブ `f32` で生成します。
    pub fn conceal_packet_f32(
        &mut self,
        frame_samples: usize,
        out: &mut [f32],
    ) -> CodecResult<usize> {
        if !self.sample_rate.is_valid_packet_samples(frame_samples) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "PLC の frame_samples は 2.5 ms〜120 ms の有効なサンプルフレーム数である必要があります",
            ));
        }
        let out_ch = self.channels;
        if out.len() % out_ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let needed = frame_samples
            .checked_mul(out_ch)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if out.len() < needed {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }

        self.loss_cnt = self.loss_cnt.saturating_add(1);
        let mut left = vec![0.0f32; frame_samples];
        let mut right = vec![0.0f32; frame_samples];

        match self.prev_mode {
            OpusMode::SilkOnly => {
                self.conceal_silk_span(frame_samples, &mut left, &mut right);
            }
            OpusMode::CeltOnly => {
                if let Some(c0) = self.celt_ch.first_mut() {
                    celt_plc_conceal_channel(
                        c0,
                        self.loss_cnt,
                        self.sample_rate.as_hz(),
                        &mut self.celt_rng_seed,
                        &mut left,
                    );
                }
                if out_ch == 2
                    && let Some(c1) = self.celt_ch.get_mut(1)
                {
                    celt_plc_conceal_channel(
                        c1,
                        self.loss_cnt,
                        self.sample_rate.as_hz(),
                        &mut self.celt_rng_seed,
                        &mut right,
                    );
                }
            }
            OpusMode::Hybrid => {
                let mut silk_l = vec![0.0f32; frame_samples];
                let mut silk_r = vec![0.0f32; frame_samples];
                self.conceal_silk_span(frame_samples, &mut silk_l, &mut silk_r);
                if let Some(c0) = self.celt_ch.first_mut() {
                    celt_plc_conceal_channel(
                        c0,
                        self.loss_cnt,
                        self.sample_rate.as_hz(),
                        &mut self.celt_rng_seed,
                        &mut left,
                    );
                }
                if out_ch == 2
                    && let Some(c1) = self.celt_ch.get_mut(1)
                {
                    celt_plc_conceal_channel(
                        c1,
                        self.loss_cnt,
                        self.sample_rate.as_hz(),
                        &mut self.celt_rng_seed,
                        &mut right,
                    );
                }
                for i in 0..frame_samples {
                    if let Some(d) = left.get_mut(i) {
                        *d = sanitize_f32(*d + silk_l.get(i).copied().unwrap_or(0.0f32));
                    }
                    if let Some(d) = right.get_mut(i) {
                        *d = sanitize_f32(*d + silk_r.get(i).copied().unwrap_or(0.0f32));
                    }
                }
            }
        }

        write_interleaved(out, &left, &right, frame_samples, out_ch);
        Ok(frame_samples)
    }

    /// パケット欠落時の隠蔽波形（PLC）をインターリーブ `i16` で生成します。
    pub fn conceal_packet_i16(
        &mut self,
        frame_samples: usize,
        out: &mut [i16],
    ) -> CodecResult<usize> {
        let needed = frame_samples
            .checked_mul(self.channels)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if out.len() < needed {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0.0f32; needed];
        let got = self.conceal_packet_f32(frame_samples, &mut tmp)?;
        for (dst, &v) in out.iter_mut().take(needed).zip(tmp.iter()) {
            *dst = f32_to_i16(v);
        }
        Ok(got)
    }

    /// 後続パケット内の SILK In-band FEC（LBRR）を用いて欠落フレームを復元します。
    /// LBRR が含まれない場合は自動的に PLC へフォールバックします。
    pub fn decode_fec_f32(
        &mut self,
        next_packet: &[u8],
        frame_samples: usize,
        out: &mut [f32],
    ) -> CodecResult<usize> {
        if !self.sample_rate.is_valid_packet_samples(frame_samples) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "FEC の frame_samples が有効範囲外です",
            ));
        }
        let out_ch = self.channels;
        let needed = frame_samples
            .checked_mul(out_ch)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if out.len() < needed {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }

        if let Ok(parsed) = parse_opus_packet(next_packet)
            && matches!(parsed.toc.mode, OpusMode::SilkOnly | OpusMode::Hybrid)
            && let Some(&first_frame) = parsed.frames().first()
            && !first_frame.is_empty()
            && let Some((n_frames, nb_subfr)) =
                parsed.toc.frame_duration.silk_frames_and_subframes()
        {
            let fs_khz = parsed.toc.bandwidth.silk_internal_khz();
            let coded_ch = parsed.toc.channels();
            let [ref mut ch0, ref mut ch1] = self.silk_ch;
            let mut l_in = [0.0f32; SILK_MAX_FRAME_LEN];
            let mut r_in = [0.0f32; SILK_MAX_FRAME_LEN];
            if decode_silk_lbrr_frame(
                first_frame,
                fs_khz,
                n_frames,
                nb_subfr,
                coded_ch,
                ch0,
                ch1,
                &mut self.silk_stereo,
                &mut l_in,
                &mut r_in,
            ) {
                let in_len = fs_khz.saturating_mul(nb_subfr).saturating_mul(5);
                let in_hz = (fs_khz as u32).saturating_mul(1_000);
                let out_hz = self.sample_rate.as_hz();
                let [ref mut r0, ref mut r1] = self.silk_resamplers;
                r0.configure(in_hz, out_hz);
                r1.configure(in_hz, out_hz);
                let mut left = vec![0.0f32; frame_samples];
                let mut right = vec![0.0f32; frame_samples];
                let _ = r0.process(l_in.get(..in_len).unwrap_or(&[]), &mut left);
                if out_ch == 2 {
                    let _ = r1.process(r_in.get(..in_len).unwrap_or(&[]), &mut right);
                }
                write_interleaved(out, &left, &right, frame_samples, out_ch);
                self.loss_cnt = 0;
                return Ok(frame_samples);
            }
        }

        // LBRR 不在時は PLC へ自動フォールバック
        self.conceal_packet_f32(frame_samples, out)
    }

    /// 後続パケット内の LBRR を用いて欠落フレームを `i16` へ復元します（不在時は PLC）。
    pub fn decode_fec_i16(
        &mut self,
        next_packet: &[u8],
        frame_samples: usize,
        out: &mut [i16],
    ) -> CodecResult<usize> {
        let needed = frame_samples
            .checked_mul(self.channels)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if out.len() < needed {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let mut tmp = vec![0.0f32; needed];
        let got = self.decode_fec_f32(next_packet, frame_samples, &mut tmp)?;
        for (dst, &v) in out.iter_mut().take(needed).zip(tmp.iter()) {
            *dst = f32_to_i16(v);
        }
        Ok(got)
    }
}

pub(crate) fn write_interleaved(
    out: &mut [f32],
    left: &[f32],
    right: &[f32],
    frames: usize,
    channels: usize,
) {
    if channels == 1 {
        for i in 0..frames {
            if let Some(d) = out.get_mut(i) {
                *d = sanitize_f32(left.get(i).copied().unwrap_or(0.0f32));
            }
        }
    } else {
        for i in 0..frames {
            let base = i.saturating_mul(2);
            if let Some(dl) = out.get_mut(base) {
                *dl = sanitize_f32(left.get(i).copied().unwrap_or(0.0f32));
            }
            if let Some(dr) = out.get_mut(base.saturating_add(1)) {
                *dr = sanitize_f32(right.get(i).copied().unwrap_or(0.0f32));
            }
        }
    }
}

/// テストや上位検証向けに `OpusFrameDuration` 変換を公開する補助です。
#[allow(dead_code)]
pub(crate) const fn opus_frame_samples_for_duration(
    dur: OpusFrameDuration,
    rate: OpusSampleRate,
) -> usize {
    dur.samples_at(rate)
}
