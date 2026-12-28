//! WavPack 単一ブロック・`.wv + .wvc` ペア復号およびヘッダ走査ヘルパーです。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecRead, CodecReadSeek};
use crate::quota::CodecQuota;
use crate::wavpack::decorr::{
    decorr_decode_mono_sample, decorr_decode_stereo_frame, joint_stereo_decode, read_decorr_passes,
};
use crate::wavpack::entropy::{
    EntropyChannelState, HybridProfile, WvBitReader, decode_residuals_with_zero_runs,
    read_entropy_vars,
};
use crate::wavpack::extended::{FloatInfo, Int32Info, decode_int_to_float32, restore_int32};
use crate::wavpack::header::{
    WAVPACK_HEADER_BYTES, WavPackBlockHeader, wavpack_crc_init, wavpack_crc_update,
};
use crate::wavpack::subblocks::parse_subblocks;

pub(crate) fn read_exact_vec(reader: &mut dyn CodecRead, len: usize) -> CodecResult<Vec<u8>> {
    let mut buf = vec![0u8; len];
    reader.read_exact_bytes(&mut buf)?;
    Ok(buf)
}

pub(crate) fn compute_crc_i32(samples: &[i32]) -> u32 {
    let mut crc = wavpack_crc_init();
    for &s in samples {
        crc = wavpack_crc_update(crc, s);
    }
    crc
}

pub(crate) fn decode_single_block_body(
    header: &WavPackBlockHeader,
    body: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(
    Vec<i32>,
    Option<FloatInfo>,
    Option<Int32Info>,
    Option<HybridProfile>,
    u8,
)> {
    let sub = parse_subblocks(body, quota)?;
    let is_mono = header.is_mono_flag();
    let ch = if is_mono { 1usize } else { 2usize };
    let frames = header.block_samples as usize;
    let total_samples = frames
        .checked_mul(ch)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    quota.validate_decode_alloc_bytes(total_samples.saturating_mul(4))?;

    let mut passes = read_decorr_passes(
        sub.decorr_terms,
        sub.decorr_weights,
        sub.decorr_samples,
        is_mono,
    )?;
    let mut entropy = read_entropy_vars(sub.entropy_vars, is_mono)?;
    let hybrid_profile = match sub.hybrid_profile {
        Some(b) => Some(HybridProfile::from_bytes(b)?),
        None => None,
    };
    let int32_info = match sub.int32_info {
        Some(b) => Some(Int32Info::from_bytes(b)?),
        None => None,
    };
    let float_info = match sub.float_info {
        Some(b) => Some(FloatInfo::from_bytes(b)?),
        None => None,
    };

    let mut residuals = vec![0i32; total_samples];
    if let Some(wv_bits) = sub.wv_bitstream {
        let mut br = WvBitReader::new(wv_bits);
        decode_residuals_with_zero_runs(&mut br, total_samples, ch, &mut entropy, &mut residuals)?;
    }

    let step = if header.is_hybrid() {
        let hp = hybrid_profile.ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Hybrid ブロックに ID_HYBRID_PROFILE が欠落しています",
            )
        })?;
        hp.step_size()
    } else {
        1i64
    };

    if header.is_hybrid() && step > 1 {
        for r in residuals.iter_mut() {
            let scaled = (*r as i64).saturating_mul(step);
            *r = scaled.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        }
    }

    let mut decoded = vec![0i32; total_samples];
    if is_mono {
        for (i, &res) in residuals.iter().enumerate() {
            let val = decorr_decode_mono_sample(&mut passes, i, res);
            if let Some(dst) = decoded.get_mut(i) {
                *dst = val;
            }
        }
    } else {
        let is_js = header.is_joint_stereo();
        for (frame_idx, (res_pair, dst_pair)) in residuals
            .chunks_exact(2)
            .zip(decoded.chunks_exact_mut(2))
            .enumerate()
        {
            let r0 = res_pair.first().copied().unwrap_or(0);
            let r1 = res_pair.get(1).copied().unwrap_or(0);
            let (d0, d1) = decorr_decode_stereo_frame(&mut passes, frame_idx, r0, r1);
            let (out_l, out_r) = if is_js {
                joint_stereo_decode(d0, d1)
            } else {
                (d0, d1)
            };
            if let Some(l) = dst_pair.first_mut() {
                *l = out_l;
            }
            if let Some(r) = dst_pair.get_mut(1) {
                *r = out_r;
            }
        }
    }

    if let Some(i32i) = int32_info {
        restore_int32(&mut decoded, i32i, sub.wvx_bitstream)?;
    }

    let _wvx_present = u8::from(sub.wvx_bitstream.is_some());
    Ok((
        decoded,
        float_info,
        int32_info,
        hybrid_profile,
        _wvx_present,
    ))
}

pub(crate) fn decode_block_pair_to_samples(
    wv_header: &WavPackBlockHeader,
    wv_body: &[u8],
    wvc_pair: Option<(&WavPackBlockHeader, &[u8])>,
    quota: &CodecQuota,
) -> CodecResult<(Vec<i32>, Option<Vec<f32>>)> {
    let sub_wv = parse_subblocks(wv_body, quota)?;
    let (mut wv_samples, float_info, _int32_info, _hp, _) =
        decode_single_block_body(wv_header, wv_body, quota)?;

    // まず .wv ブロック自身の CRC を厳密検証する（Hybrid 単体再生時も破損を確実に検知）
    let wv_crc_calc = compute_crc_i32(&wv_samples);
    if wv_crc_calc != wv_header.crc {
        return Err(CodecError::new(
            CodecErrorKind::ChecksumMismatch,
            "WavPack ブロック（.wv）の CRC が一致しません",
        ));
    }

    let is_mono = wv_header.is_mono_flag();
    let ch = if is_mono { 1usize } else { 2usize };
    let total_samples = (wv_header.block_samples as usize).saturating_mul(ch);

    if let Some((wvc_header, wvc_body)) = wvc_pair {
        if wvc_header.block_index != wv_header.block_index
            || wvc_header.block_samples != wv_header.block_samples
            || wvc_header.is_mono_flag() != wv_header.is_mono_flag()
            || !wv_header.is_hybrid()
        {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack .wv と .wvc のブロック属性が一致しません",
            ));
        }
        let sub_wvc = parse_subblocks(wvc_body, quota)?;
        let mut corr = vec![0i32; total_samples];
        if let Some(wvc_bits) = sub_wvc.wvc_bitstream {
            let mut br = WvBitReader::new(wvc_bits);
            let mut corr_states = [EntropyChannelState::new(); 2];
            decode_residuals_with_zero_runs(
                &mut br,
                total_samples,
                ch,
                &mut corr_states,
                &mut corr,
            )?;
        }
        for (dst, &c) in wv_samples.iter_mut().zip(corr.iter()) {
            *dst = dst.wrapping_add(c);
        }
        let wvc_crc_calc = compute_crc_i32(&wv_samples);
        if wvc_crc_calc != wvc_header.crc {
            return Err(CodecError::new(
                CodecErrorKind::ChecksumMismatch,
                "WavPack 補正ブロック（.wvc）適用後のロスレス CRC が一致しません",
            ));
        }
    }

    if wv_header.is_float() {
        let fi = float_info.ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack FLOAT_DATA ブロックに ID_FLOAT_INFO が欠落しています",
            )
        })?;
        let f_vals = decode_int_to_float32(&wv_samples, fi, sub_wv.wvx_bitstream, false)?;
        return Ok((wv_samples, Some(f_vals)));
    }

    let shift_lsb = wv_header.shift_lsb();
    if shift_lsb > 0 {
        for s in wv_samples.iter_mut() {
            *s = (*s as u32).wrapping_shl(shift_lsb as u32) as i32;
        }
    }

    Ok((wv_samples, None))
}

pub(crate) fn skip_to_next_audio_block(
    reader: &mut dyn CodecReadSeek,
    stream_len: Option<u64>,
    quota: &CodecQuota,
) -> CodecResult<Option<(u64, WavPackBlockHeader)>> {
    let mut skipped = 0usize;
    loop {
        let pos = reader.position()?;
        if let Some(len) = stream_len
            && pos >= len
        {
            return Ok(None);
        }
        let mut raw = [0u8; WAVPACK_HEADER_BYTES];
        let n = reader.read_up_to(&mut raw)?;
        if n == 0 {
            return Ok(None);
        }
        if n < WAVPACK_HEADER_BYTES {
            let Some(rest) = raw.get_mut(n..) else {
                return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
            };
            reader.read_exact_bytes(rest)?;
        }
        let hdr = WavPackBlockHeader::parse_bytes(&raw, quota)?;
        if hdr.block_samples > 0 {
            return Ok(Some((pos, hdr)));
        }
        skipped = skipped.saturating_add(1);
        quota.validate_chunk_count(skipped)?;
        let next_pos = pos
            .checked_add((hdr.ck_size as u64).saturating_add(8))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let _ = reader.seek_abs(next_pos)?;
    }
}
