//! 1 フレーム分の MP3 Layer III DSP 復号（サイド情報→リザーバ→ハフマン→逆量子化→合成）です。

use alloc::boxed::Box;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::mp3::bitreader::{Mp3BitReader, Mp3BitReservoir};
use crate::mp3::header::Mp3FrameHeader;
use crate::mp3::huffman::decode_huffman_spectrum;
use crate::mp3::requant::{
    apply_alias_reduction, apply_joint_stereo, reorder_short_block, requantize_channel,
};
use crate::mp3::side_info::{
    ScaleFactors, decode_scalefactors_lsf, decode_scalefactors_mpeg1, parse_side_info,
};
use crate::mp3::synth::{Mp3ChannelSynthState, synthesize_granule_channel};
use crate::mp3::synth_tables::Mp3SynthTables;
use crate::mp3::tables::mixed_long_subbands;

/// 1 フレーム分の生バイト列を復号し、インターリーブ PCM バッファへ格納します。
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_mp3_frame_into_pcm(
    header: &Mp3FrameHeader,
    sr_idx: usize,
    frame_bytes: &[u8],
    tables: &Mp3SynthTables,
    reservoir: &mut Mp3BitReservoir,
    synth: &mut [Box<Mp3ChannelSynthState>; 2],
    scfsi_sf: &mut [ScaleFactors; 2],
    scratch_sb: &mut Box<[[f32; 32]; 18]>,
    pcm_buf: &mut [f32; 2_304],
) -> CodecResult<()> {
    let channels = header.channels() as usize;
    let granules = header.version.granules_per_frame();
    let mixed_long_sb = mixed_long_subbands(sr_idx, header.version);
    let side_off = header.side_info_offset();
    let side_len = header.side_info_bytes();
    let main_off = header.main_data_offset();

    let Some(side_slice) = frame_bytes.get(side_off..side_off.saturating_add(side_len)) else {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    };
    let side_info = parse_side_info(header, side_slice)?;

    let main_slice = frame_bytes.get(main_off..).unwrap_or(&[]);
    let prepared = reservoir.prepare_frame(side_info.main_data_begin as usize, main_slice);

    pcm_buf.fill(0.0f32);
    let mut bit_cursor = match prepared {
        Some((_, start_byte)) => start_byte.saturating_mul(8),
        None => 0usize,
    };

    let mut is_spec = [[0i32; 576]; 2];
    let mut xr = [[0.0f32; 576]; 2];
    let mut ch_pcm = [[0.0f32; 576]; 2];
    let mut rzero = [0usize; 2];

    for gr_idx in 0..granules {
        if let Some((res_slice, _)) = prepared {
            let mut br = Mp3BitReader::new(res_slice);
            br.seek_bit(bit_cursor);
            for ch in 0..channels {
                let Some(gr) = side_info.granule(gr_idx, ch) else {
                    continue;
                };
                let end_bit = br.bit_pos().saturating_add(gr.part2_3_length as usize);
                let sf_ref = if ch == 0 {
                    let [sf0, _] = scfsi_sf;
                    sf0
                } else {
                    let [_, sf1] = scfsi_sf;
                    sf1
                };
                if header.version.is_lsf() {
                    let is_ir = ch == 1 && header.intensity_stereo();
                    let _ = decode_scalefactors_lsf(&mut br, gr, is_ir, end_bit, sf_ref);
                } else {
                    let scfsi_ch = side_info.scfsi.get(ch).unwrap_or(&[false; 4]);
                    let _ =
                        decode_scalefactors_mpeg1(&mut br, gr, scfsi_ch, gr_idx, end_bit, sf_ref);
                }
                let is_slot = if ch == 0 {
                    let [a, _] = &mut is_spec;
                    a
                } else {
                    let [_, b] = &mut is_spec;
                    b
                };
                let rz =
                    decode_huffman_spectrum(&mut br, gr, sr_idx, header.version, end_bit, is_slot)?;
                if let Some(rz_slot) = rzero.get_mut(ch) {
                    *rz_slot = rz;
                }
                let xr_slot = if ch == 0 {
                    let [a, _] = &mut xr;
                    a
                } else {
                    let [_, b] = &mut xr;
                    b
                };
                requantize_channel(gr, sf_ref, is_slot, sr_idx, header.version, xr_slot);
            }
            bit_cursor = br.bit_pos();
        } else {
            for xr_slot in &mut xr {
                xr_slot.fill(0.0f32);
            }
        }

        if channels == 2
            && prepared.is_some()
            && let Some(gr_r) = side_info.granule(gr_idx, 1)
        {
            let [_, sf_r] = &*scfsi_sf;
            let [_, rz_r] = rzero;
            let [xr_l, xr_r] = &mut xr;
            apply_joint_stereo(header, gr_r, sf_r, rz_r, sr_idx, xr_l, xr_r);
        }

        for ch in 0..channels {
            let Some(gr) = side_info.granule(gr_idx, ch) else {
                continue;
            };
            let xr_slot = if ch == 0 {
                let [a, _] = &mut xr;
                a
            } else {
                let [_, b] = &mut xr;
                b
            };
            if prepared.is_some() && gr.block_type == 2 {
                reorder_short_block(xr_slot, gr.mixed_block_flag, sr_idx, header.version);
            }
            if prepared.is_some() {
                apply_alias_reduction(
                    xr_slot,
                    gr.block_type,
                    gr.mixed_block_flag,
                    sr_idx,
                    header.version,
                );
            }
            let synth_state = if ch == 0 {
                let [a, _] = synth;
                a.as_mut()
            } else {
                let [_, b] = synth;
                b.as_mut()
            };
            let pcm_ch = if ch == 0 {
                let [a, _] = &mut ch_pcm;
                a
            } else {
                let [_, b] = &mut ch_pcm;
                b
            };
            synthesize_granule_channel(
                tables,
                synth_state,
                xr_slot,
                gr.block_type,
                gr.mixed_block_flag,
                mixed_long_sb,
                pcm_ch,
                scratch_sb,
            );
        }

        let gr_frame_base = gr_idx.saturating_mul(576);
        if channels == 1 {
            let [pcm_l, _] = &ch_pcm;
            if let Some(dst) = pcm_buf.get_mut(gr_frame_base..gr_frame_base.saturating_add(576)) {
                dst.copy_from_slice(pcm_l);
            }
        } else {
            let [pcm_l, pcm_r] = &ch_pcm;
            let dst_base = gr_frame_base.saturating_mul(2);
            if let Some(dst) = pcm_buf.get_mut(dst_base..dst_base.saturating_add(1_152)) {
                for (pair, (&l, &r)) in dst.chunks_exact_mut(2).zip(pcm_l.iter().zip(pcm_r.iter()))
                {
                    if let [dl, dr] = pair {
                        *dl = l;
                        *dr = r;
                    }
                }
            }
        }
    }
    Ok(())
}
