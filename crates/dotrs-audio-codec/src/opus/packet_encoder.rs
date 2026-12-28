//! RFC 6716 Opus パケットエンコーダ（SILK / CELT / Hybrid・CBR / CVBR / VBR）です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::opus::celt_analysis::{
    CeltAnalysisChannelState, is_celt_silence, upsample_to_48k_linear,
};
use crate::opus::celt_bands_enc::encode_celt_frame_section;
use crate::opus::celt_tables::CELT_NB_EBANDS;
use crate::opus::enc_types::{OpusApplication, OpusBitrateMode, OpusEncodeOptions, OpusModePolicy};
use crate::opus::range_encoder::OpusRangeEncoder;
use crate::opus::silk_encoder::SilkEncoderState;
use crate::opus::types::{
    OpusBandwidth, OpusFrameDuration, OpusMode, OpusPacketToc, OpusSampleRate,
};
use crate::pcm::{i16_to_f32, sanitize_f32};
use crate::quota::CodecQuota;

/// Hybrid モードにおける CELT 開始バンド（8 kHz 以上）。
const HYBRID_CELT_START_BAND: usize = 17;

/// 単一フレーム最大ペイロード長（RFC 6716 §3.2.1）。
const MAX_FRAME_PAYLOAD_BYTES: usize = 1_275;

/// 単一フレーム最小ペイロード長（SILK / CELT / Hybrid の安全な最小枠）。
const MIN_FRAME_PAYLOAD_BYTES: usize = 2;

/// 単一 Opus 要素ストリーム（1ch または 2ch）のパケットレベルエンコーダです。
pub struct OpusPacketEncoder {
    sample_rate: OpusSampleRate,
    channels: usize,
    options: OpusEncodeOptions,
    effective_bitrate_bps: u32,
    frame_samples: usize,
    silk: SilkEncoderState,
    celt_ch: [CeltAnalysisChannelState; 2],
    celt_old_ebands: [[f32; CELT_NB_EBANDS]; 2],
    cvbr_reservoir_bits: i64,
    last_mode: OpusMode,
    last_bandwidth: OpusBandwidth,
    frames_encoded: u64,
    silent_run: u32,
}

impl OpusPacketEncoder {
    /// 入力サンプルレート（8/12/16/24/48 kHz）・チャンネル数（1/2）・オプション・クォータを検証して構築します。
    pub fn create(
        sample_rate: u32,
        channels: u8,
        options: OpusEncodeOptions,
        quota: CodecQuota,
    ) -> CodecResult<Self> {
        let rate = OpusSampleRate::from_hz(sample_rate).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "OpusPacketEncoder のサンプルレートは 8000 / 12000 / 16000 / 24000 / 48000 Hz のいずれかである必要があります",
            )
        })?;
        quota.validate_sample_rate(sample_rate)?;
        if channels != 1 && channels != 2 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidChannelCount,
                "OpusPacketEncoder のチャネル数は 1 または 2 である必要があります",
            ));
        }
        quota.validate_channels(channels as u16)?;
        let effective_bitrate_bps = options.resolve_bitrate_bps(channels)?;

        // 強制ポリシーおよびアプリケーション整合性を構築時に即時検証
        let (init_mode, init_bw) = resolve_mode_and_bandwidth(rate, channels, &options, 0.5f32)?;
        if OpusPacketToc::config_from_parts(init_mode, init_bw, options.frame_duration).is_none() {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "指定されたモード・帯域幅・フレーム長の組み合わせは RFC 6716 Table 2 に存在しません",
            ));
        }

        let frame_samples = options.frame_duration.samples_at(rate);
        Ok(Self {
            sample_rate: rate,
            channels: channels as usize,
            options,
            effective_bitrate_bps,
            frame_samples,
            silk: SilkEncoderState::new(),
            celt_ch: [
                CeltAnalysisChannelState::new(),
                CeltAnalysisChannelState::new(),
            ],
            celt_old_ebands: [[-28.0f32; CELT_NB_EBANDS]; 2],
            cvbr_reservoir_bits: 0,
            last_mode: init_mode,
            last_bandwidth: init_bw,
            frames_encoded: 0,
            silent_run: 0,
        })
    }

    /// 既定クォータで構築します。
    pub fn create_default(
        sample_rate: u32,
        channels: u8,
        options: OpusEncodeOptions,
    ) -> CodecResult<Self> {
        Self::create(sample_rate, channels, options, CodecQuota::new())
    }

    /// 入力サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate.as_hz()
    }

    /// 入力チャネル数（1 または 2）を返します。
    pub const fn channels(&self) -> u8 {
        self.channels as u8
    }

    /// 1 フレームあたりの入力サンプルフレーム数を返します。
    pub const fn frame_samples(&self) -> usize {
        self.frame_samples
    }

    /// 実効ビットレート（bps）を返します。
    pub const fn effective_bitrate_bps(&self) -> u32 {
        self.effective_bitrate_bps
    }

    /// 直近フレームで選択された動作モードを返します。
    pub const fn last_mode(&self) -> OpusMode {
        self.last_mode
    }

    /// 直近フレームで選択された帯域幅を返します。
    pub const fn last_bandwidth(&self) -> OpusBandwidth {
        self.last_bandwidth
    }

    /// これまでに符号化したフレーム総数を返します。
    pub const fn frames_encoded(&self) -> u64 {
        self.frames_encoded
    }

    /// 全内部エンコーダ状態を初期化します。
    pub fn reset(&mut self) {
        self.silk.reset();
        let [ref mut c0, ref mut c1] = self.celt_ch;
        c0.reset();
        c1.reset();
        self.celt_old_ebands = [[-28.0f32; CELT_NB_EBANDS]; 2];
        self.cvbr_reservoir_bits = 0;
        self.frames_encoded = 0;
        self.silent_run = 0;
    }

    /// 1 フレーム分のインターリーブ `f32` PCM を符号化して `out_packet` へ書き込み、
    /// 出力パケットバイト長を返します。
    pub fn encode_frame_f32(
        &mut self,
        pcm_interleaved: &[f32],
        out_packet: &mut Vec<u8>,
    ) -> CodecResult<usize> {
        let expected_samples = self
            .frame_samples
            .checked_mul(self.channels)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if pcm_interleaved.len() != expected_samples {
            return Err(CodecError::new(
                CodecErrorKind::InvalidDataLength,
                "入力 PCM サンプル数がフレーム長 × チャネル数と一致しません",
            ));
        }

        let mut left = vec![0.0f32; self.frame_samples];
        let mut right = if self.channels == 2 {
            vec![0.0f32; self.frame_samples]
        } else {
            Vec::new()
        };
        if self.channels == 1 {
            for (dst, &s) in left.iter_mut().zip(pcm_interleaved.iter()) {
                *dst = sanitize_f32(s);
            }
        } else {
            for (i, pair) in pcm_interleaved.chunks_exact(2).enumerate() {
                if let [l, r] = *pair {
                    if let Some(dl) = left.get_mut(i) {
                        *dl = sanitize_f32(l);
                    }
                    if let Some(dr) = right.get_mut(i) {
                        *dr = sanitize_f32(r);
                    }
                }
            }
        }

        let stereo = self.channels == 2;
        let is_silent = is_celt_silence(&left, &right, stereo);
        let complexity_factor = compute_signal_complexity(&left, &right, stereo);
        let (mode, bw) = resolve_mode_and_bandwidth(
            self.sample_rate,
            self.channels as u8,
            &self.options,
            complexity_factor,
        )?;
        let config = OpusPacketToc::config_from_parts(mode, bw, self.options.frame_duration)
            .ok_or_else(|| {
                CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "RFC 6716 Table 2 に適合しない Opus 構成です",
                )
            })?;

        let target_payload_bytes = self.compute_target_payload_bytes(is_silent, complexity_factor);

        // VBR + DTX かつ無音が連続した場合の最小省ビットフレーム
        let dtx_active = self.options.enable_dtx
            && matches!(self.options.bitrate_mode, OpusBitrateMode::Vbr)
            && is_silent
            && self.silent_run >= 4;
        if dtx_active {
            self.silent_run = self.silent_run.saturating_add(1);
            let toc = OpusPacketToc::encode(config, stereo, 0)?;
            out_packet.clear();
            out_packet.push(toc);
            self.last_mode = mode;
            self.last_bandwidth = bw;
            self.frames_encoded = self.frames_encoded.saturating_add(1);
            return Ok(1);
        }
        if is_silent {
            self.silent_run = self.silent_run.saturating_add(1);
        } else {
            self.silent_run = 0;
        }

        let mut enc = OpusRangeEncoder::with_capacity(target_payload_bytes.saturating_add(16));
        let budget_bits_total = (target_payload_bytes as u32).saturating_mul(8);
        let is_cbr = matches!(self.options.bitrate_mode, OpusBitrateMode::Cbr);

        match mode {
            OpusMode::SilkOnly => {
                let Some((n_frames, nb_subfr)) =
                    self.options.frame_duration.silk_frames_and_subframes()
                else {
                    return Err(CodecError::from_kind(CodecErrorKind::InvalidParameter));
                };
                let fs_khz = bw.silk_internal_khz();
                let silk_len = fs_khz
                    .saturating_mul(nb_subfr)
                    .saturating_mul(5)
                    .saturating_mul(n_frames);
                let (sl, sr) = self.silk.resample_input(
                    self.sample_rate.as_hz(),
                    fs_khz,
                    &left,
                    &right,
                    silk_len,
                    false,
                );
                self.silk.encode_packet_section(
                    &mut enc,
                    fs_khz,
                    n_frames,
                    nb_subfr,
                    stereo,
                    &sl,
                    &sr,
                    self.options.complexity,
                    budget_bits_total,
                    self.options.enable_inband_fec,
                    self.options.packet_loss_perc,
                );
                if is_cbr && budget_bits_total.saturating_sub(enc.tell()) >= 17 {
                    enc.encode_bit_logp(0, 1);
                }
            }
            OpusMode::CeltOnly => {
                let lm = self
                    .options
                    .frame_duration
                    .celt_lm()
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::InvalidParameter))?;
                let n_48k = 120usize << lm;
                let l48 = upsample_to_48k_linear(&left, self.sample_rate.as_hz(), n_48k);
                let r48 = if stereo {
                    upsample_to_48k_linear(&right, self.sample_rate.as_hz(), n_48k)
                } else {
                    Vec::new()
                };
                let [ref mut c0, ref mut c1] = self.celt_ch;
                let (spec_l, trans_l) = c0.analyze_frame_48k(&l48, lm, true);
                let (spec_r, trans_r) = if stereo {
                    c1.analyze_frame_48k(&r48, lm, true)
                } else {
                    (Vec::new(), false)
                };
                encode_celt_frame_section(
                    &mut enc,
                    0,
                    bw.celt_end_band(),
                    lm,
                    stereo,
                    target_payload_bytes,
                    trans_l || trans_r,
                    &spec_l,
                    &spec_r,
                    &mut self.celt_old_ebands,
                    self.frames_encoded == 0,
                );
            }
            OpusMode::Hybrid => {
                let Some((n_frames, nb_subfr)) =
                    self.options.frame_duration.silk_frames_and_subframes()
                else {
                    return Err(CodecError::from_kind(CodecErrorKind::InvalidParameter));
                };
                let lm = self
                    .options
                    .frame_duration
                    .celt_lm()
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::InvalidParameter))?;
                let fs_khz = 16usize;
                let silk_len = fs_khz
                    .saturating_mul(nb_subfr)
                    .saturating_mul(5)
                    .saturating_mul(n_frames);
                let (sl, sr) = self.silk.resample_input(
                    self.sample_rate.as_hz(),
                    fs_khz,
                    &left,
                    &right,
                    silk_len,
                    true,
                );
                // Hybrid 時、SILK 側と CELT 側でビット予算を配分（SILK 55% 目安）
                let silk_budget_bits =
                    ((budget_bits_total as u64).saturating_mul(55) / 100).max(96) as u32;
                self.silk.encode_packet_section(
                    &mut enc,
                    fs_khz,
                    n_frames,
                    nb_subfr,
                    stereo,
                    &sl,
                    &sr,
                    self.options.complexity,
                    silk_budget_bits.min(budget_bits_total),
                    self.options.enable_inband_fec,
                    self.options.packet_loss_perc,
                );

                // RFC 6716 §4.5 / v0.1.8 packet_decoder_core.rs と完全一致する redundancy フラグ
                let total_bits_after_silk = budget_bits_total.max(enc.tell());
                if total_bits_after_silk.saturating_sub(enc.tell()) >= 17 {
                    enc.encode_bit_logp(0, 1);
                }

                // Hybrid ではデコーダ側が apply_deemph = false のため Pre-emphasis 無効で分析
                let n_48k = 120usize << lm;
                let l48 = upsample_to_48k_linear(&left, self.sample_rate.as_hz(), n_48k);
                let r48 = if stereo {
                    upsample_to_48k_linear(&right, self.sample_rate.as_hz(), n_48k)
                } else {
                    Vec::new()
                };
                let [ref mut c0, ref mut c1] = self.celt_ch;
                let (spec_l, trans_l) = c0.analyze_frame_48k(&l48, lm, false);
                let (spec_r, trans_r) = if stereo {
                    c1.analyze_frame_48k(&r48, lm, false)
                } else {
                    (Vec::new(), false)
                };
                encode_celt_frame_section(
                    &mut enc,
                    HYBRID_CELT_START_BAND,
                    bw.celt_end_band(),
                    lm,
                    stereo,
                    target_payload_bytes,
                    trans_l || trans_r,
                    &spec_l,
                    &spec_r,
                    &mut self.celt_old_ebands,
                    self.frames_encoded == 0,
                );
            }
        }

        let payload = if is_cbr {
            let need_bytes = target_payload_bytes.max(enc.approx_bytes());
            if need_bytes == target_payload_bytes {
                match enc.snapshot().finish_cbr(target_payload_bytes) {
                    Ok(buf) => buf,
                    Err(_) => enc.finish_vbr(),
                }
            } else {
                // CBR で稀にエントロピー見積りが超過した場合は安全な最小終端＋ゼロ埋めではなくエラー抑止
                enc.finish_vbr()
            }
        } else {
            let mut vbr_buf = enc.finish_vbr();
            if vbr_buf.len() > MAX_FRAME_PAYLOAD_BYTES {
                vbr_buf.truncate(MAX_FRAME_PAYLOAD_BYTES);
            }
            vbr_buf
        };

        // CVBR リザーバ残量更新
        if matches!(self.options.bitrate_mode, OpusBitrateMode::Cvbr) {
            let frame_bits_nom = self.nominal_frame_bits() as i64;
            let actual_bits = (payload.len().saturating_add(1) as i64).saturating_mul(8);
            self.cvbr_reservoir_bits = self
                .cvbr_reservoir_bits
                .saturating_add(frame_bits_nom.saturating_sub(actual_bits))
                .clamp(
                    -frame_bits_nom.saturating_mul(16),
                    frame_bits_nom.saturating_mul(16),
                );
        }

        let toc = OpusPacketToc::encode(config, stereo, 0)?;
        out_packet.clear();
        out_packet.reserve(payload.len().saturating_add(1));
        out_packet.push(toc);
        out_packet.extend_from_slice(&payload);

        self.last_mode = mode;
        self.last_bandwidth = bw;
        self.frames_encoded = self.frames_encoded.saturating_add(1);
        Ok(out_packet.len())
    }

    /// 1 フレーム分のインターリーブ `i16` PCM を符号化して `out_packet` へ書き込みます。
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

    fn nominal_frame_bits(&self) -> u32 {
        let s48 = self.options.frame_duration.samples_at_48k() as u64;
        ((self.effective_bitrate_bps as u64).saturating_mul(s48) / 48_000) as u32
    }

    fn compute_target_payload_bytes(&self, is_silent: bool, complexity_factor: f32) -> usize {
        let nom_total_bytes = ((self.nominal_frame_bits().saturating_add(4)) / 8) as usize;
        let base_payload = nom_total_bytes
            .saturating_sub(1)
            .clamp(MIN_FRAME_PAYLOAD_BYTES, MAX_FRAME_PAYLOAD_BYTES);

        match self.options.bitrate_mode {
            OpusBitrateMode::Cbr => base_payload,
            OpusBitrateMode::Cvbr => {
                let adj = ((self.cvbr_reservoir_bits / 32).clamp(-64, 64)) as isize;
                let scale = if is_silent {
                    0.35f32
                } else {
                    0.65f32 + 0.60f32 * complexity_factor
                };
                let scaled = MathF::round((base_payload as f32) * scale) as isize;
                let final_b = scaled.saturating_add(adj);
                final_b.clamp(
                    MIN_FRAME_PAYLOAD_BYTES as isize,
                    MAX_FRAME_PAYLOAD_BYTES as isize,
                ) as usize
            }
            OpusBitrateMode::Vbr => {
                if is_silent {
                    return MIN_FRAME_PAYLOAD_BYTES;
                }
                let scale = 0.40f32 + 0.85f32 * complexity_factor;
                let scaled = MathF::round((base_payload as f32) * scale) as usize;
                scaled.clamp(MIN_FRAME_PAYLOAD_BYTES, MAX_FRAME_PAYLOAD_BYTES)
            }
        }
    }
}

/// 入力波形の複雑度（`0.0..=1.0`）を簡易算出します（VBR / CVBR / Auto モード判定用）。
fn compute_signal_complexity(left: &[f32], right: &[f32], stereo: bool) -> f32 {
    let n = left.len();
    if n < 2 {
        return 0.0f32;
    }
    let mut e = 1e-8f32;
    let mut diff_e = 0.0f32;
    for i in 1..n {
        let l0 = left.get(i.saturating_sub(1)).copied().unwrap_or(0.0f32);
        let l1 = left.get(i).copied().unwrap_or(0.0f32);
        e += l1 * l1;
        let d = l1 - l0;
        diff_e += d * d;
    }
    if stereo && right.len() >= n {
        for i in 1..n {
            let r0 = right.get(i.saturating_sub(1)).copied().unwrap_or(0.0f32);
            let r1 = right.get(i).copied().unwrap_or(0.0f32);
            e += r1 * r1;
            let d = r1 - r0;
            diff_e += d * d;
        }
    }
    // 高周波成分比を 0..=1 へ写像
    MathF::sqrt((diff_e / e).max(0.0f32)).clamp(0.0f32, 1.0f32)
}

/// `sample_rate`, `channels`, `OpusEncodeOptions`, 信号複雑度から `(OpusMode, OpusBandwidth)` を決定します。
fn resolve_mode_and_bandwidth(
    rate: OpusSampleRate,
    channels: u8,
    options: &OpusEncodeOptions,
    complexity_factor: f32,
) -> CodecResult<(OpusMode, OpusBandwidth)> {
    let dur = options.frame_duration;
    let hz = rate.as_hz();
    let bitrate = options.resolve_bitrate_bps(channels)?;

    let rate_bw = match rate {
        OpusSampleRate::Hz8000 => OpusBandwidth::Narrowband,
        OpusSampleRate::Hz12000 => OpusBandwidth::Mediumband,
        OpusSampleRate::Hz16000 => OpusBandwidth::Wideband,
        OpusSampleRate::Hz24000 => OpusBandwidth::SuperWideband,
        OpusSampleRate::Hz48000 => OpusBandwidth::Fullband,
    };
    let cap_bw = match options.max_bandwidth {
        Some(mb) if mb.rank() < rate_bw.rank() => mb,
        _ => rate_bw,
    };

    match options.mode_policy {
        OpusModePolicy::ForceSilk => {
            if matches!(dur, OpusFrameDuration::Ms2_5 | OpusFrameDuration::Ms5) {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "ForceSilk モードは 2.5ms / 5ms フレーム長に対応していません",
                ));
            }
            let silk_bw = match cap_bw {
                OpusBandwidth::Narrowband => OpusBandwidth::Narrowband,
                OpusBandwidth::Mediumband => OpusBandwidth::Mediumband,
                _ => OpusBandwidth::Wideband,
            };
            Ok((OpusMode::SilkOnly, silk_bw))
        }
        OpusModePolicy::ForceHybrid => {
            if !matches!(dur, OpusFrameDuration::Ms10 | OpusFrameDuration::Ms20) {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "ForceHybrid モードは 10ms / 20ms フレーム長のみ対応しています",
                ));
            }
            if hz < 24_000 {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "ForceHybrid モードは 24000 Hz または 48000 Hz のみ対応しています",
                ));
            }
            let hyb_bw = match cap_bw {
                OpusBandwidth::SuperWideband => OpusBandwidth::SuperWideband,
                OpusBandwidth::Fullband => OpusBandwidth::Fullband,
                _ => {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidParameter,
                        "ForceHybrid モードの帯域幅は SuperWideband または Fullband である必要があります",
                    ));
                }
            };
            Ok((OpusMode::Hybrid, hyb_bw))
        }
        OpusModePolicy::ForceCelt => {
            if matches!(dur, OpusFrameDuration::Ms40 | OpusFrameDuration::Ms60) {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "ForceCelt モードは 40ms / 60ms フレーム長に対応していません",
                ));
            }
            let celt_bw = if matches!(cap_bw, OpusBandwidth::Mediumband) {
                OpusBandwidth::Wideband
            } else {
                cap_bw
            };
            Ok((OpusMode::CeltOnly, celt_bw))
        }
        OpusModePolicy::Auto => {
            if matches!(options.application, OpusApplication::LowDelay)
                || matches!(dur, OpusFrameDuration::Ms2_5 | OpusFrameDuration::Ms5)
            {
                let celt_bw = if matches!(cap_bw, OpusBandwidth::Mediumband) {
                    OpusBandwidth::Wideband
                } else {
                    cap_bw
                };
                return Ok((OpusMode::CeltOnly, celt_bw));
            }
            if matches!(dur, OpusFrameDuration::Ms40 | OpusFrameDuration::Ms60) {
                let silk_bw = match cap_bw {
                    OpusBandwidth::Narrowband => OpusBandwidth::Narrowband,
                    OpusBandwidth::Mediumband => OpusBandwidth::Mediumband,
                    _ => OpusBandwidth::Wideband,
                };
                return Ok((OpusMode::SilkOnly, silk_bw));
            }
            let hyb_hi = if channels == 1 { 44_000u32 } else { 64_000u32 };
            let hyb_lo = if channels == 1 { 16_000u32 } else { 24_000u32 };
            let can_hybrid = hz >= 24_000
                && matches!(
                    cap_bw,
                    OpusBandwidth::SuperWideband | OpusBandwidth::Fullband
                );
            if matches!(options.application, OpusApplication::Voip) {
                if can_hybrid && bitrate >= hyb_lo && bitrate <= hyb_hi {
                    return Ok((OpusMode::Hybrid, cap_bw));
                }
                let silk_bw = match cap_bw {
                    OpusBandwidth::Narrowband => OpusBandwidth::Narrowband,
                    OpusBandwidth::Mediumband => OpusBandwidth::Mediumband,
                    _ => OpusBandwidth::Wideband,
                };
                return Ok((OpusMode::SilkOnly, silk_bw));
            }
            // Audio プロファイル
            if can_hybrid && bitrate >= hyb_lo && bitrate <= hyb_hi && complexity_factor < 0.65f32 {
                return Ok((OpusMode::Hybrid, cap_bw));
            }
            if bitrate < hyb_lo && complexity_factor < 0.5f32 {
                let silk_bw = match cap_bw {
                    OpusBandwidth::Narrowband => OpusBandwidth::Narrowband,
                    OpusBandwidth::Mediumband => OpusBandwidth::Mediumband,
                    _ => OpusBandwidth::Wideband,
                };
                return Ok((OpusMode::SilkOnly, silk_bw));
            }
            let celt_bw = if matches!(cap_bw, OpusBandwidth::Mediumband) {
                OpusBandwidth::Wideband
            } else {
                cap_bw
            };
            Ok((OpusMode::CeltOnly, celt_bw))
        }
    }
}
