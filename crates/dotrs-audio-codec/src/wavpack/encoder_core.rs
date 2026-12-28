//! 非ジェネリック WavPack ストリーミングエンコーダコア（Lossless / Hybrid ＋ `.wvc` 閉ループ同時生成）です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecWriteSeek;
use crate::pcm::sanitize_f32;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};
use crate::wavpack::decorr::{
    DecorrPass, build_preset_passes, decorr_decode_mono_sample, decorr_decode_stereo_frame,
    decorr_encode_mono_sample, decorr_encode_stereo_frame, joint_stereo_encode,
    write_decorr_passes,
};
pub use crate::wavpack::encode_options::{
    WavPackCompressionLevel, WavPackEncodeMode, WavPackEncodeOptions, WavPackSampleFormat,
};
use crate::wavpack::entropy::{
    EntropyChannelState, HybridProfile, WvBitWriter, encode_residuals_with_zero_runs,
    hybrid_quantize_residual, write_entropy_vars,
};
use crate::wavpack::extended::{
    encode_float32_to_int, scan_and_split_int32, write_wvx_if_non_empty,
};
use crate::wavpack::header::{
    WAVPACK_HEADER_BYTES, WAVPACK_VERSION_ENCODE, WV_FALSE_STEREO, WV_FINAL_BLOCK, WV_FLOAT_DATA,
    WV_HYBRID_BITRATE, WV_HYBRID_FLAG, WV_HYBRID_SHAPE, WV_INITIAL_BLOCK, WV_INT32_DATA,
    WV_JOINT_STEREO, WV_MONO_FLAG, WV_SRATE_SHIFT, WavPackBlockHeader, sample_rate_to_index,
    wavpack_crc_init, wavpack_crc_update,
};
use crate::wavpack::subblocks::{
    ID_WV_BITSTREAM, ID_WVC_BITSTREAM, write_channel_info_subblock, write_sample_rate_subblock,
    write_subblock,
};

fn compute_crc_i32(samples: &[i32]) -> u32 {
    let mut crc = wavpack_crc_init();
    for &s in samples {
        crc = wavpack_crc_update(crc, s);
    }
    crc
}

fn encode_hybrid_mono(
    passes_init: &[DecorrPass],
    samples: &[i32],
    profile: HybridProfile,
) -> (Vec<i32>, Vec<i32>, Vec<i32>) {
    let step = profile.step_size();
    let mut q_residuals = Vec::with_capacity(samples.len());
    let mut wv_recon = Vec::with_capacity(samples.len());
    let mut corr_vals = Vec::with_capacity(samples.len());
    let mut passes = passes_init.to_vec();
    let mut shaping_err = 0i64;

    for (i, &orig) in samples.iter().enumerate() {
        let mut pred_sum = 0i32;
        for pass in passes.iter().rev() {
            if pass.term < 0 {
                continue;
            }
            let sam = pass.predict_a(i);
            pred_sum = pred_sum.wrapping_add(DecorrPass::apply_weight(pass.weight_a, sam));
        }
        let raw_res = orig.wrapping_sub(pred_sum);
        let (q_res, deq_res, err) =
            hybrid_quantize_residual(raw_res, step, shaping_err, profile.noise_shaping);
        shaping_err = err;
        let recon = decorr_decode_mono_sample(&mut passes, i, deq_res);
        q_residuals.push(q_res);
        wv_recon.push(recon);
        corr_vals.push(orig.wrapping_sub(recon));
    }
    (q_residuals, wv_recon, corr_vals)
}

fn encode_hybrid_stereo(
    passes_init: &[DecorrPass],
    samples: &[i32],
    use_js: bool,
    profile: HybridProfile,
) -> (Vec<i32>, Vec<i32>, Vec<i32>) {
    let step = profile.step_size();
    let frames = samples.len() / 2;
    let mut q_residuals = Vec::with_capacity(frames.saturating_mul(2));
    let mut wv_recon = Vec::with_capacity(frames.saturating_mul(2));
    let mut corr_vals = Vec::with_capacity(frames.saturating_mul(2));
    // 閉ループ同期のため Hybrid ステレオでは独立予測（term > 0 のみ）でドリフトゼロを保証する
    let mut passes: Vec<DecorrPass> = passes_init.iter().copied().filter(|p| p.term > 0).collect();
    let mut err_a = 0i64;
    let mut err_b = 0i64;

    for (frame_idx, pair) in samples.chunks_exact(2).enumerate() {
        let orig_l = pair.first().copied().unwrap_or(0);
        let orig_r = pair.get(1).copied().unwrap_or(0);
        let (src_a, src_b) = if use_js {
            joint_stereo_encode(orig_l, orig_r)
        } else {
            (orig_l, orig_r)
        };

        let mut pred_a = 0i32;
        let mut pred_b = 0i32;
        for pass in passes.iter().rev() {
            pred_a = pred_a.wrapping_add(DecorrPass::apply_weight(
                pass.weight_a,
                pass.predict_a(frame_idx),
            ));
            pred_b = pred_b.wrapping_add(DecorrPass::apply_weight(
                pass.weight_b,
                pass.predict_b(frame_idx),
            ));
        }
        let raw_ra = src_a.wrapping_sub(pred_a);
        let raw_rb = src_b.wrapping_sub(pred_b);
        let (qa, deq_a, ea) = hybrid_quantize_residual(raw_ra, step, err_a, profile.noise_shaping);
        let (qb, deq_b, eb) = hybrid_quantize_residual(raw_rb, step, err_b, profile.noise_shaping);
        err_a = ea;
        err_b = eb;

        let (rec_a, rec_b) = decorr_decode_stereo_frame(&mut passes, frame_idx, deq_a, deq_b);
        let (rec_l, rec_r) = if use_js {
            crate::wavpack::decorr::joint_stereo_decode(rec_a, rec_b)
        } else {
            (rec_a, rec_b)
        };
        q_residuals.push(qa);
        q_residuals.push(qb);
        wv_recon.push(rec_l);
        wv_recon.push(rec_r);
        corr_vals.push(orig_l.wrapping_sub(rec_l));
        corr_vals.push(orig_r.wrapping_sub(rec_r));
    }
    (q_residuals, wv_recon, corr_vals)
}

fn encode_sub_block_pair(
    options: &WavPackEncodeOptions,
    block_index: u64,
    block_frames: u32,
    is_initial: bool,
    is_final: bool,
    block_ch: usize,
    is_false_stereo: bool,
    int_samples: &[i32],
    float_samples: Option<&[f32]>,
    emit_wvc: bool,
) -> CodecResult<(Vec<u8>, Option<Vec<u8>>)> {
    let is_mono = block_ch == 1;
    let sr_idx = sample_rate_to_index(options.sample_rate);
    let is_float = float_samples.is_some();
    let eff_bps = match options.sample_format {
        WavPackSampleFormat::Float32 => 32u8,
        WavPackSampleFormat::Lpcm { bits_per_sample } => bits_per_sample,
    };
    let bytes_stored = if is_float {
        3u32
    } else {
        ((eff_bps.clamp(8, 32).saturating_add(7)) / 8).saturating_sub(1) as u32
    };

    let mut flags = bytes_stored | ((sr_idx as u32) << WV_SRATE_SHIFT);
    if is_mono {
        flags |= WV_MONO_FLAG;
    }
    if is_false_stereo {
        flags |= WV_FALSE_STEREO;
    }
    if is_initial {
        flags |= WV_INITIAL_BLOCK;
    }
    if is_final {
        flags |= WV_FINAL_BLOCK;
    }
    if is_float {
        flags |= WV_FLOAT_DATA;
    }

    let use_js = !is_mono && options.joint_stereo && !is_float;
    if use_js {
        flags |= WV_JOINT_STEREO;
    }

    let mut wv_body = Vec::new();
    let mut wvc_body = Vec::new();

    if is_initial && sr_idx == 15 {
        write_sample_rate_subblock(&mut wv_body, options.sample_rate)?;
    }
    if is_initial && (options.channels > 2 || options.channel_mask.is_some()) {
        let mask = options
            .channel_mask
            .unwrap_or_else(|| AudioStreamInfo::default_channel_mask(options.channels));
        write_channel_info_subblock(&mut wv_body, options.channels, mask)?;
    }

    // Float または Int32 拡張分離
    let (main_samples, wvx_bytes, is_int32_ext) = if let Some(fs) = float_samples {
        let (fi, main, wvx) = encode_float32_to_int(fs);
        fi.write_subblock(&mut wv_body)?;
        (main, wvx, false)
    } else {
        let (i32i, main, wvx) = scan_and_split_int32(int_samples);
        let active = i32i.is_active();
        if active {
            flags |= WV_INT32_DATA;
            i32i.write_subblock(&mut wv_body)?;
        }
        (main, wvx, active)
    };

    let init_passes = build_preset_passes(options.compression_level.as_u8(), !is_mono);
    let init_entropy = [EntropyChannelState::new(); 2];

    let (wv_crc, wvc_crc, used_passes, q_residuals, corr_opt, hybrid_profile_opt) =
        match options.mode {
            WavPackEncodeMode::Lossless => {
                let mut passes = init_passes.clone();
                let mut residuals = Vec::with_capacity(main_samples.len());
                if is_mono {
                    for (i, &s) in main_samples.iter().enumerate() {
                        residuals.push(decorr_encode_mono_sample(&mut passes, i, s));
                    }
                } else {
                    for (fi, pair) in main_samples.chunks_exact(2).enumerate() {
                        let l = pair.first().copied().unwrap_or(0);
                        let r = pair.get(1).copied().unwrap_or(0);
                        let (a, b) = if use_js {
                            joint_stereo_encode(l, r)
                        } else {
                            (l, r)
                        };
                        let (ra, rb) = decorr_encode_stereo_frame(&mut passes, fi, a, b);
                        residuals.push(ra);
                        residuals.push(rb);
                    }
                }
                let crc = compute_crc_i32(if is_int32_ext || is_float {
                    if is_float { &main_samples } else { int_samples }
                } else {
                    &main_samples
                });
                (crc, None, init_passes, residuals, None, None)
            }
            WavPackEncodeMode::HybridLossy {
                target_bps_q8,
                noise_shaping,
            } => {
                flags |= WV_HYBRID_FLAG | WV_HYBRID_BITRATE;
                if noise_shaping {
                    flags |= WV_HYBRID_SHAPE;
                }
                let step_shift = HybridProfile::compute_step_shift(eff_bps, target_bps_q8);
                let profile = HybridProfile::new(target_bps_q8, step_shift, noise_shaping);
                let filtered_passes: Vec<DecorrPass> = if is_mono {
                    init_passes.iter().copied().filter(|p| p.term > 0).collect()
                } else {
                    init_passes.iter().copied().filter(|p| p.term > 0).collect()
                };
                let (q_res, wv_recon, corr) = if is_mono {
                    encode_hybrid_mono(&filtered_passes, &main_samples, profile)
                } else {
                    encode_hybrid_stereo(&filtered_passes, &main_samples, use_js, profile)
                };
                let wv_crc = compute_crc_i32(&wv_recon);
                let wvc_crc = compute_crc_i32(&main_samples);
                (
                    wv_crc,
                    Some(wvc_crc),
                    filtered_passes,
                    q_res,
                    Some(corr),
                    Some(profile),
                )
            }
        };

    // デコリレーションパスとエントロピー初期状態はゼロ初期化のまま出力
    write_decorr_passes(&mut wv_body, &used_passes, is_mono)?;
    write_entropy_vars(&mut wv_body, &init_entropy, is_mono)?;
    if let Some(hp) = hybrid_profile_opt {
        hp.write_subblock(&mut wv_body)?;
    }

    let mut bw = WvBitWriter::new();
    let mut enc_states = [EntropyChannelState::new(); 2];
    encode_residuals_with_zero_runs(&q_residuals, block_ch, &mut enc_states, &mut bw);
    let wv_bits = bw.finish();
    write_subblock(&mut wv_body, ID_WV_BITSTREAM, &wv_bits)?;
    write_wvx_if_non_empty(&mut wv_body, &wvx_bytes)?;

    let wv_header = WavPackBlockHeader {
        ck_size: (wv_body.len() as u32).saturating_add(24),
        version: WAVPACK_VERSION_ENCODE,
        block_index,
        total_samples: None,
        block_samples: block_frames,
        flags,
        crc: wv_crc,
    };
    let mut wv_block = Vec::with_capacity(WAVPACK_HEADER_BYTES.saturating_add(wv_body.len()));
    wv_block.extend_from_slice(&wv_header.to_bytes());
    wv_block.extend_from_slice(&wv_body);

    let wvc_block = if emit_wvc && let (Some(corr), Some(ccrc)) = (corr_opt, wvc_crc) {
        let mut cw = WvBitWriter::new();
        let mut c_states = [EntropyChannelState::new(); 2];
        encode_residuals_with_zero_runs(&corr, block_ch, &mut c_states, &mut cw);
        let c_bits = cw.finish();
        write_subblock(&mut wvc_body, ID_WVC_BITSTREAM, &c_bits)?;
        let c_header = WavPackBlockHeader {
            ck_size: (wvc_body.len() as u32).saturating_add(24),
            version: WAVPACK_VERSION_ENCODE,
            block_index,
            total_samples: None,
            block_samples: block_frames,
            flags,
            crc: ccrc,
        };
        let mut out = Vec::with_capacity(WAVPACK_HEADER_BYTES.saturating_add(wvc_body.len()));
        out.extend_from_slice(&c_header.to_bytes());
        out.extend_from_slice(&wvc_body);
        Some(out)
    } else {
        None
    };

    Ok((wv_block, wvc_block))
}

/// 非ジェネリック WavPack ストリーミングエンコーダコアです。
pub struct WavPackEncoderCore {
    options: WavPackEncodeOptions,
    info: AudioStreamInfo,
    buf_i32: Vec<i32>,
    buf_f32: Vec<f32>,
    written_frames: u64,
    wv_header_positions: Vec<u64>,
    wvc_header_positions: Vec<u64>,
    finalized: bool,
}

impl WavPackEncoderCore {
    /// 設定を検証してエンコーダコアを構築します。
    pub fn create(options: &WavPackEncodeOptions) -> CodecResult<Self> {
        options.quota.validate_sample_rate(options.sample_rate)?;
        options.quota.validate_channels(options.channels)?;
        if options.block_frames == 0 || options.block_frames > 131_072 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "WavPack ブロックフレーム長は 1〜131072 の範囲で指定してください",
            ));
        }
        let bits = match options.sample_format {
            WavPackSampleFormat::Lpcm { bits_per_sample } => {
                if !(8..=32).contains(&bits_per_sample) {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidBitsPerSample,
                        "WavPack 整数ビット深度は 8〜32 の範囲で指定してください",
                    ));
                }
                bits_per_sample as u16
            }
            WavPackSampleFormat::Float32 => 32u16,
        };
        let channel_mask = options
            .channel_mask
            .unwrap_or_else(|| AudioStreamInfo::default_channel_mask(options.channels));
        let info = AudioStreamInfo {
            container: ContainerFormat::WavPack,
            encoding: WaveSampleEncoding::WavPack,
            sample_rate: options.sample_rate,
            channels: options.channels,
            bits_per_sample: bits,
            valid_bits_per_sample: bits,
            channel_mask,
            block_align: 0,
            samples_per_block: options.block_frames,
            total_frames: None,
            data_byte_len: 0,
            is_extensible: false,
        };
        Ok(Self {
            options: *options,
            info,
            buf_i32: Vec::new(),
            buf_f32: Vec::new(),
            written_frames: 0,
            wv_header_positions: Vec::new(),
            wvc_header_positions: Vec::new(),
            finalized: false,
        })
    }

    /// ストリーム情報を返します。
    pub const fn stream_info(&self) -> &AudioStreamInfo {
        &self.info
    }

    /// 書き込み済み総フレーム数を返します。
    pub const fn written_frames(&self) -> u64 {
        self.written_frames
    }

    /// 確定済みかどうかを返します。
    pub const fn is_finalized(&self) -> bool {
        self.finalized
    }

    fn flush_one_block(
        &mut self,
        wv_writer: &mut dyn CodecWriteSeek,
        mut wvc_writer: Option<&mut (dyn CodecWriteSeek + '_)>,
    ) -> CodecResult<()> {
        let ch = self.options.channels as usize;
        let is_float = matches!(self.options.sample_format, WavPackSampleFormat::Float32);
        let frames = if is_float {
            self.buf_f32.len() / ch
        } else {
            self.buf_i32.len() / ch
        };
        if frames == 0 {
            return Ok(());
        }
        let block_index = self.written_frames;
        let emit_wvc = wvc_writer.is_some();

        // 2ch かつ FALSE_STEREO 自動検出有効かつ左右完全一致の場合
        if ch == 2 && self.options.false_stereo_detection {
            let identical = if is_float {
                self.buf_f32
                    .chunks_exact(2)
                    .all(|p| p.first().map(|v| v.to_bits()) == p.get(1).map(|v| v.to_bits()))
            } else {
                self.buf_i32.chunks_exact(2).all(|p| p.first() == p.get(1))
            };
            if identical {
                let mono_i: Vec<i32> = if is_float {
                    Vec::new()
                } else {
                    self.buf_i32
                        .chunks_exact(2)
                        .filter_map(|p| p.first().copied())
                        .collect()
                };
                let mono_f: Vec<f32> = if is_float {
                    self.buf_f32
                        .chunks_exact(2)
                        .filter_map(|p| p.first().copied())
                        .collect()
                } else {
                    Vec::new()
                };
                let (wv_blk, wvc_blk) = encode_sub_block_pair(
                    &self.options,
                    block_index,
                    frames as u32,
                    true,
                    true,
                    1,
                    true,
                    &mono_i,
                    if is_float { Some(&mono_f) } else { None },
                    emit_wvc,
                )?;
                let wv_pos = wv_writer.position()?;
                wv_writer.write_all_bytes(&wv_blk)?;
                self.wv_header_positions.push(wv_pos);
                if let (Some(cw), Some(cb)) = (wvc_writer.as_mut(), wvc_blk) {
                    let cpos = cw.position()?;
                    cw.write_all_bytes(&cb)?;
                    self.wvc_header_positions.push(cpos);
                }
                self.buf_i32.clear();
                self.buf_f32.clear();
                self.written_frames = self.written_frames.saturating_add(frames as u64);
                return Ok(());
            }
        }

        // マルチチャンネル分割（2ch ペア単位＋末尾 1ch）
        let mut ch_pos = 0usize;
        while ch_pos < ch {
            let blk_ch = (ch.saturating_sub(ch_pos)).min(2);
            let is_initial = ch_pos == 0;
            let is_final = ch_pos.saturating_add(blk_ch) == ch;

            let mut sub_i = Vec::new();
            let mut sub_f = Vec::new();
            if is_float {
                sub_f.reserve(frames.saturating_mul(blk_ch));
                for f in 0..frames {
                    for c in 0..blk_ch {
                        let idx = f
                            .saturating_mul(ch)
                            .saturating_add(ch_pos)
                            .saturating_add(c);
                        sub_f.push(self.buf_f32.get(idx).copied().unwrap_or(0.0f32));
                    }
                }
            } else {
                sub_i.reserve(frames.saturating_mul(blk_ch));
                for f in 0..frames {
                    for c in 0..blk_ch {
                        let idx = f
                            .saturating_mul(ch)
                            .saturating_add(ch_pos)
                            .saturating_add(c);
                        sub_i.push(self.buf_i32.get(idx).copied().unwrap_or(0));
                    }
                }
            }

            let (wv_blk, wvc_blk) = encode_sub_block_pair(
                &self.options,
                block_index,
                frames as u32,
                is_initial,
                is_final,
                blk_ch,
                false,
                &sub_i,
                if is_float { Some(&sub_f) } else { None },
                emit_wvc,
            )?;
            let wv_pos = wv_writer.position()?;
            wv_writer.write_all_bytes(&wv_blk)?;
            self.wv_header_positions.push(wv_pos);
            if let (Some(cw), Some(cb)) = (wvc_writer.as_mut(), wvc_blk) {
                let cpos = cw.position()?;
                cw.write_all_bytes(&cb)?;
                self.wvc_header_positions.push(cpos);
            }
            ch_pos = ch_pos.saturating_add(blk_ch);
        }

        self.buf_i32.clear();
        self.buf_f32.clear();
        self.written_frames = self.written_frames.saturating_add(frames as u64);
        Ok(())
    }

    /// 宣言ビット幅の右詰め生 `i32` フレームを投入します。
    pub fn encode_raw_i32(
        &mut self,
        wv_writer: &mut dyn CodecWriteSeek,
        mut wvc_writer: Option<&mut (dyn CodecWriteSeek + '_)>,
        interleaved_raw: &[i32],
    ) -> CodecResult<usize> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        if matches!(self.options.sample_format, WavPackSampleFormat::Float32) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Float32 モードでは encode_raw_f32 / encode_frames_f32 を使用してください",
            ));
        }
        let ch = self.options.channels as usize;
        if ch == 0 || interleaved_raw.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved_raw.len() / ch;
        let max_blk = self.options.block_frames as usize;
        let mut cursor = 0usize;
        while cursor < frames {
            let buffered = self.buf_i32.len() / ch;
            let room = max_blk.saturating_sub(buffered);
            let take = room.min(frames.saturating_sub(cursor));
            let s = cursor.saturating_mul(ch);
            let e = s.saturating_add(take.saturating_mul(ch));
            if let Some(slice) = interleaved_raw.get(s..e) {
                self.buf_i32.extend_from_slice(slice);
            }
            cursor = cursor.saturating_add(take);
            if self.buf_i32.len() / ch >= max_blk {
                self.flush_one_block(wv_writer, wvc_writer.as_deref_mut())?;
            }
        }
        Ok(frames)
    }

    /// 生の有限 `f32` フレームを投入します（Float32 完全可逆モード向け）。
    pub fn encode_raw_f32(
        &mut self,
        wv_writer: &mut dyn CodecWriteSeek,
        mut wvc_writer: Option<&mut (dyn CodecWriteSeek + '_)>,
        interleaved_f32: &[f32],
    ) -> CodecResult<usize> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        let ch = self.options.channels as usize;
        if ch == 0 || interleaved_f32.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        if !matches!(self.options.sample_format, WavPackSampleFormat::Float32) {
            let mut conv = Vec::with_capacity(interleaved_f32.len());
            let bits = match self.options.sample_format {
                WavPackSampleFormat::Lpcm { bits_per_sample } => bits_per_sample,
                WavPackSampleFormat::Float32 => 32,
            };
            let shift = 32u32.saturating_sub(bits as u32);
            for &fv in interleaved_f32 {
                let left_i32 = crate::pcm::f32_to_i32(sanitize_f32(fv));
                conv.push(left_i32 >> shift);
            }
            return self.encode_raw_i32(wv_writer, wvc_writer, &conv);
        }

        let frames = interleaved_f32.len() / ch;
        let max_blk = self.options.block_frames as usize;
        let mut cursor = 0usize;
        while cursor < frames {
            let buffered = self.buf_f32.len() / ch;
            let room = max_blk.saturating_sub(buffered);
            let take = room.min(frames.saturating_sub(cursor));
            let s = cursor.saturating_mul(ch);
            let e = s.saturating_add(take.saturating_mul(ch));
            if let Some(slice) = interleaved_f32.get(s..e) {
                self.buf_f32.extend_from_slice(slice);
            }
            cursor = cursor.saturating_add(take);
            if self.buf_f32.len() / ch >= max_blk {
                self.flush_one_block(wv_writer, wvc_writer.as_deref_mut())?;
            }
        }
        Ok(frames)
    }

    /// 未フラッシュの端数ブロックを確定し、全ブロックヘッダの 40-bit `total_samples` を更新します。
    pub fn finalize(
        &mut self,
        wv_writer: &mut dyn CodecWriteSeek,
        mut wvc_writer: Option<&mut (dyn CodecWriteSeek + '_)>,
    ) -> CodecResult<AudioStreamInfo> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        self.flush_one_block(wv_writer, wvc_writer.as_deref_mut())?;
        let total = self.written_frames;
        let ts_hi = ((total >> 32) & 0xFF) as u8;
        let [ts0, ts1, ts2, ts3] = (total as u32).to_le_bytes();
        let patch = [ts_hi, ts0, ts1, ts2, ts3];

        let end_wv = wv_writer.position()?;
        for &pos in &self.wv_header_positions {
            let _ = wv_writer.seek_abs(pos.saturating_add(11))?;
            wv_writer.write_all_bytes(&patch)?;
        }
        let _ = wv_writer.seek_abs(end_wv)?;
        wv_writer.flush_bytes()?;

        if let Some(cw) = wvc_writer.as_mut() {
            let end_c = cw.position()?;
            for &pos in &self.wvc_header_positions {
                let _ = cw.seek_abs(pos.saturating_add(11))?;
                cw.write_all_bytes(&patch)?;
            }
            let _ = cw.seek_abs(end_c)?;
            cw.flush_bytes()?;
        }

        self.info.total_frames = Some(total);
        self.info.data_byte_len = end_wv;
        self.finalized = true;
        Ok(self.info)
    }
}
