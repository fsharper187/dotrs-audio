//! RFC 9639 §9.1 / §9.3 FLAC フレームヘッダ符号化・ステレオ相関選択・自己検証補助です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::flac::bitreader::FlacBitReader;
use crate::flac::bitwriter::FlacBitWriter;
use crate::flac::crc_md5::{flac_crc8, flac_crc16};
use crate::flac::frame::{FlacChannelAssignment, decorrelate_and_interleave, read_frame_header};
use crate::flac::metadata::FlacStreamInfo;
use crate::flac::options::FlacStereoMode;
use crate::flac::subframe::decode_subframe;
use crate::flac::subframe_enc::{SubframeWorkspace, encode_best_subframe};
use crate::io::SliceReader;

/// ブロックサイズを RFC 9639 §9.1.1 の 4-bit コードと拡張値へ変換します。
pub(crate) const fn encode_block_size_code(block_size: u32) -> (u8, Option<(u32, u32)>) {
    match block_size {
        192 => (0b0001, None),
        576 => (0b0010, None),
        1_152 => (0b0011, None),
        2_304 => (0b0100, None),
        4_608 => (0b0101, None),
        256 => (0b1000, None),
        512 => (0b1001, None),
        1_024 => (0b1010, None),
        2_048 => (0b1011, None),
        4_096 => (0b1100, None),
        8_192 => (0b1101, None),
        16_384 => (0b1110, None),
        32_768 => (0b1111, None),
        1..=256 => (0b0110, Some((block_size.saturating_sub(1), 8))),
        _ => (0b0111, Some((block_size.saturating_sub(1), 16))),
    }
}

/// サンプルレートを RFC 9639 §9.1.2 の 4-bit コードと拡張値へ変換します。
pub(crate) const fn encode_sample_rate_code(sample_rate: u32) -> (u8, Option<(u32, u32)>) {
    match sample_rate {
        88_200 => (0b0001, None),
        176_400 => (0b0010, None),
        192_000 => (0b0011, None),
        8_000 => (0b0100, None),
        16_000 => (0b0101, None),
        22_050 => (0b0110, None),
        24_000 => (0b0111, None),
        32_000 => (0b1000, None),
        44_100 => (0b1001, None),
        48_000 => (0b1010, None),
        96_000 => (0b1011, None),
        r if r % 1_000 == 0 && (r / 1_000) <= 255 => (0b1100, Some((r / 1_000, 8))),
        r if r <= 65_535 => (0b1101, Some((r, 16))),
        r if r % 10 == 0 && (r / 10) <= 65_535 => (0b1110, Some((r / 10, 16))),
        _ => (0b0000, None),
    }
}

/// 量子化ビット深度を RFC 9639 §9.1.4 の 3-bit コードへ変換します。
pub(crate) const fn encode_bps_code(bps: u8) -> u8 {
    match bps {
        8 => 0b001,
        12 => 0b010,
        16 => 0b100,
        20 => 0b101,
        24 => 0b110,
        32 => 0b111,
        _ => 0b000,
    }
}

/// エンコード直後の 1 フレームをインメモリで復号照合します。
pub(crate) fn verify_encoded_frame(
    stream_info: &FlacStreamInfo,
    bps: u8,
    verify_sub_buf: &mut [i64],
    verify_out_buf: &mut [i32],
    frame_bytes: &[u8],
    expected: &[i32],
    n_frames: usize,
) -> CodecResult<()> {
    let mut br = FlacBitReader::new();
    let mut sr = SliceReader::new(frame_bytes);
    let Some(fh) = read_frame_header(&mut br, &mut sr, stream_info)? else {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC 自己検証でフレームヘッダの復号に失敗しました",
        ));
    };
    if (fh.block_size as usize) != n_frames {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC 自己検証でブロックサイズが一致しません",
        ));
    }
    let ch = fh.channel_assignment.channels() as usize;
    for c in 0..ch {
        let sub_bps = fh.channel_assignment.subframe_bps(c, bps);
        let start = c.saturating_mul(n_frames);
        let end = start.saturating_add(n_frames);
        let dst = verify_sub_buf
            .get_mut(start..end)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
        decode_subframe(&mut br, &mut sr, sub_bps, dst)?;
    }
    br.align_to_byte_zero()?;
    let expected_crc16 = br.crc16();
    let actual_crc16 = br.read_u16_be_no_crc(&mut sr)?;
    if actual_crc16 != expected_crc16 {
        return Err(CodecError::new(
            CodecErrorKind::ChecksumMismatch,
            "FLAC 自己検証で CRC-16 が一致しません",
        ));
    }
    let sample_count = n_frames.saturating_mul(ch);
    let out_dst = verify_out_buf
        .get_mut(..sample_count)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
    decorrelate_and_interleave(
        fh.channel_assignment,
        bps,
        n_frames,
        verify_sub_buf,
        out_dst,
    )?;
    if out_dst != expected {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC 自己検証で復元サンプルが入力と一致しません",
        ));
    }
    Ok(())
}

/// 1 フレーム分のエンコードパラメータ群です。
pub(crate) struct FrameEncodeParams {
    pub sample_rate: u32,
    pub bps: u8,
    pub channels: usize,
    pub frame_number: u64,
    pub n_frames: usize,
    pub max_lpc_order: usize,
    pub qlp_precision: Option<u8>,
    pub lpc_candidates: usize,
    pub max_partition_order: u32,
    pub rice_search_radius: u32,
    pub stereo_mode: FlacStereoMode,
}

/// フレームヘッダ＋サブフレーム群＋ゼロパディング＋CRC-16 フッタを `frame_bw` へ組み立てます。
#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_frame_into_bitwriter(
    params: &FrameEncodeParams,
    ch_buf: &[Vec<i64>],
    mid_buf: &mut [i64],
    side_buf: &mut [i64],
    sub_bw: &mut [FlacBitWriter; 4],
    sub_ws: &mut SubframeWorkspace,
    frame_bw: &mut FlacBitWriter,
) -> CodecResult<()> {
    let ch = params.channels;
    let n_frames = params.n_frames;
    let base_bps = params.bps as u32;

    let (assignment, ch0_idx, ch1_idx) = if ch == 2 {
        let need_mid = matches!(
            params.stereo_mode,
            FlacStereoMode::MidSide | FlacStereoMode::Adaptive
        );
        let need_side = matches!(
            params.stereo_mode,
            FlacStereoMode::LeftSide
                | FlacStereoMode::SideRight
                | FlacStereoMode::MidSide
                | FlacStereoMode::Adaptive
        );
        let need_left = matches!(
            params.stereo_mode,
            FlacStereoMode::Independent | FlacStereoMode::LeftSide | FlacStereoMode::Adaptive
        );
        let need_right = matches!(
            params.stereo_mode,
            FlacStereoMode::Independent | FlacStereoMode::SideRight | FlacStereoMode::Adaptive
        );

        let (Some(l_all), Some(r_all)) = (ch_buf.first(), ch_buf.get(1)) else {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        };
        let (Some(l_s), Some(r_s)) = (l_all.get(..n_frames), r_all.get(..n_frames)) else {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        };

        if need_mid || need_side {
            for (((&l, &r), ms), ss) in l_s
                .iter()
                .zip(r_s.iter())
                .zip(mid_buf.iter_mut())
                .zip(side_buf.iter_mut())
            {
                if need_mid {
                    *ms = (l + r) >> 1;
                }
                if need_side {
                    *ss = l - r;
                }
            }
        }

        let [bw_l, bw_r, bw_m, bw_s] = sub_bw;
        if need_left {
            bw_l.clear();
            encode_best_subframe(
                bw_l,
                sub_ws,
                l_s,
                base_bps,
                params.max_lpc_order,
                params.qlp_precision,
                params.lpc_candidates,
                params.max_partition_order,
                params.rice_search_radius,
            );
        }
        if need_right {
            bw_r.clear();
            encode_best_subframe(
                bw_r,
                sub_ws,
                r_s,
                base_bps,
                params.max_lpc_order,
                params.qlp_precision,
                params.lpc_candidates,
                params.max_partition_order,
                params.rice_search_radius,
            );
        }
        if need_mid {
            bw_m.clear();
            if let Some(m_s) = mid_buf.get(..n_frames) {
                encode_best_subframe(
                    bw_m,
                    sub_ws,
                    m_s,
                    base_bps,
                    params.max_lpc_order,
                    params.qlp_precision,
                    params.lpc_candidates,
                    params.max_partition_order,
                    params.rice_search_radius,
                );
            }
        }
        if need_side {
            bw_s.clear();
            if let Some(s_s) = side_buf.get(..n_frames) {
                encode_best_subframe(
                    bw_s,
                    sub_ws,
                    s_s,
                    base_bps.saturating_add(1),
                    params.max_lpc_order,
                    params.qlp_precision,
                    params.lpc_candidates,
                    params.max_partition_order,
                    params.rice_search_radius,
                );
            }
        }

        match params.stereo_mode {
            FlacStereoMode::Independent => (FlacChannelAssignment::Independent(2), 0usize, 1usize),
            FlacStereoMode::LeftSide => (FlacChannelAssignment::LeftSide, 0usize, 3usize),
            FlacStereoMode::SideRight => (FlacChannelAssignment::SideRight, 3usize, 1usize),
            FlacStereoMode::MidSide => (FlacChannelAssignment::MidSide, 2usize, 3usize),
            FlacStereoMode::Adaptive => {
                let cost_lr = bw_l.bit_len().saturating_add(bw_r.bit_len());
                let cost_ms = bw_m.bit_len().saturating_add(bw_s.bit_len());
                let cost_ls = bw_l.bit_len().saturating_add(bw_s.bit_len());
                let cost_sr = bw_s.bit_len().saturating_add(bw_r.bit_len());
                let mut best = (
                    FlacChannelAssignment::Independent(2),
                    0usize,
                    1usize,
                    cost_lr,
                );
                if cost_ms < best.3 {
                    best = (FlacChannelAssignment::MidSide, 2, 3, cost_ms);
                }
                if cost_ls < best.3 {
                    best = (FlacChannelAssignment::LeftSide, 0, 3, cost_ls);
                }
                if cost_sr < best.3 {
                    best = (FlacChannelAssignment::SideRight, 3, 1, cost_sr);
                }
                (best.0, best.1, best.2)
            }
        }
    } else {
        (FlacChannelAssignment::Independent(ch as u8), 0, 0)
    };

    let ch_code = match assignment {
        FlacChannelAssignment::Independent(n) => n.saturating_sub(1),
        FlacChannelAssignment::LeftSide => 0b1000,
        FlacChannelAssignment::SideRight => 0b1001,
        FlacChannelAssignment::MidSide => 0b1010,
    };
    let (bs_code, ext_bs) = encode_block_size_code(n_frames as u32);
    let (sr_code, ext_sr) = encode_sample_rate_code(params.sample_rate);
    let bps_code = encode_bps_code(params.bps);

    frame_bw.clear();
    frame_bw.write_u8(0xFF);
    frame_bw.write_u8(0xF8);
    frame_bw.write_u8((bs_code << 4) | sr_code);
    frame_bw.write_u8((ch_code << 4) | (bps_code << 1));
    frame_bw.write_utf8_number(params.frame_number)?;
    if let Some((v, bits)) = ext_bs {
        frame_bw.write_bits_u64(v as u64, bits);
    }
    if let Some((v, bits)) = ext_sr {
        frame_bw.write_bits_u64(v as u64, bits);
    }
    let crc8 = flac_crc8(frame_bw.as_bytes());
    frame_bw.write_u8(crc8);

    if ch == 2 {
        if let Some(sb0) = sub_bw.get(ch0_idx) {
            frame_bw.append_bitwriter(sb0);
        }
        if let Some(sb1) = sub_bw.get(ch1_idx) {
            frame_bw.append_bitwriter(sb1);
        }
    } else {
        for c_vec in ch_buf {
            if let Some(c_s) = c_vec.get(..n_frames) {
                encode_best_subframe(
                    frame_bw,
                    sub_ws,
                    c_s,
                    base_bps,
                    params.max_lpc_order,
                    params.qlp_precision,
                    params.lpc_candidates,
                    params.max_partition_order,
                    params.rice_search_radius,
                );
            }
        }
    }

    frame_bw.align_to_byte_zero();
    let crc16 = flac_crc16(frame_bw.as_bytes());
    frame_bw.write_u16_be(crc16);
    Ok(())
}
