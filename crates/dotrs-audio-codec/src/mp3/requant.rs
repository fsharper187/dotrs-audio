//! 0 ULP 逆量子化・Short/Mixed 並べ替え・MS/IS Joint Stereo・Alias Reduction です。

use dotrs::System::MathF;

use crate::mp3::header::{Mp3FrameHeader, MpegVersion};
use crate::mp3::side_info::{GranuleInfo, ScaleFactors};
use crate::mp3::tables::{
    PRETAB, alias_cs_ca, mixed_long_lines, mixed_long_sfb_count, mixed_long_subbands,
    mpeg1_is_ratios, sfb_long_table, sfb_short_table,
};

/// 量子化スペクトル値 `v` を `dotrs::System::MathF` のみで 0 ULP 逆量子化します。
pub fn requantize_sample(v: i32, exp_q: i32) -> f32 {
    if v == 0 {
        return 0.0f32;
    }
    let abs_v = v.unsigned_abs() as f32;
    let mag = (abs_v * MathF::cbrt(abs_v)) * MathF::exp2((exp_q as f32) * 0.25f32);
    if v < 0 { -mag } else { mag }
}

/// 1 グラニュール／1 チャンネルの 576 量子化値を逆量子化します。
pub fn requantize_channel(
    gr: &GranuleInfo,
    sf: &ScaleFactors,
    is_spec: &[i32; 576],
    sr_idx: usize,
    version: MpegVersion,
    out_xr: &mut [f32; 576],
) {
    out_xr.fill(0.0f32);
    let Some(long_tab) = sfb_long_table(sr_idx) else {
        return;
    };
    let Some(short_tab) = sfb_short_table(sr_idx) else {
        return;
    };
    let sf_shift = if gr.scalefac_scale { 4i32 } else { 2i32 };
    let use_preflag = gr.preflag || sf.implicit_preflag;
    let base_gain = (gr.global_gain as i32) - 210;

    if gr.block_type == 2 {
        let long_sfb_end = if gr.mixed_block_flag {
            mixed_long_sfb_count(version)
        } else {
            0usize
        };
        for sfb in 0..long_sfb_end {
            let start = *long_tab.get(sfb).unwrap_or(&0) as usize;
            let end = *long_tab.get(sfb.saturating_add(1)).unwrap_or(&0) as usize;
            let sf_val = *sf.long.get(sfb).unwrap_or(&0) as i32;
            let pre_val = if use_preflag {
                *PRETAB.get(sfb).unwrap_or(&0) as i32
            } else {
                0i32
            };
            let exp_q = base_gain - sf_shift * (sf_val + pre_val);
            for idx in start..end {
                if let (Some(&v), Some(dst)) = (is_spec.get(idx), out_xr.get_mut(idx)) {
                    *dst = requantize_sample(v, exp_q);
                }
            }
        }

        let short_start_sfb = if gr.mixed_block_flag { 3usize } else { 0usize };
        let mut cursor = if gr.mixed_block_flag {
            mixed_long_lines(sr_idx, version)
        } else {
            0usize
        };
        for sfb in short_start_sfb..13usize {
            let b0 = *short_tab.get(sfb).unwrap_or(&0) as usize;
            let b1 = *short_tab.get(sfb.saturating_add(1)).unwrap_or(&0) as usize;
            let width = b1.saturating_sub(b0);
            for win in 0..3usize {
                let sbg = *gr.subblock_gain.get(win).unwrap_or(&0) as i32;
                let sf_val = sf
                    .short
                    .get(sfb)
                    .and_then(|r| r.get(win))
                    .copied()
                    .unwrap_or(0) as i32;
                let exp_q = base_gain - 8 * sbg - sf_shift * sf_val;
                for _ in 0..width {
                    if let (Some(&v), Some(dst)) = (is_spec.get(cursor), out_xr.get_mut(cursor)) {
                        *dst = requantize_sample(v, exp_q);
                    }
                    cursor = cursor.saturating_add(1);
                }
            }
        }
    } else {
        for sfb in 0..22usize {
            let start = *long_tab.get(sfb).unwrap_or(&0) as usize;
            let end = *long_tab.get(sfb.saturating_add(1)).unwrap_or(&0) as usize;
            let sf_val = *sf.long.get(sfb).unwrap_or(&0) as i32;
            let pre_val = if use_preflag {
                *PRETAB.get(sfb).unwrap_or(&0) as i32
            } else {
                0i32
            };
            let exp_q = base_gain - sf_shift * (sf_val + pre_val);
            for idx in start..end {
                if let (Some(&v), Some(dst)) = (is_spec.get(idx), out_xr.get_mut(idx)) {
                    *dst = requantize_sample(v, exp_q);
                }
            }
        }
    }
}

/// Short / Mixed ブロックのスペクトルを `(sfb, win, i)` から 3 窓インターリーブ順へ並べ替えます。
pub fn reorder_short_block(
    xr: &mut [f32; 576],
    mixed_block_flag: bool,
    sr_idx: usize,
    version: MpegVersion,
) {
    let Some(short_tab) = sfb_short_table(sr_idx) else {
        return;
    };
    let mut tmp = *xr;
    let (short_start_sfb, mut src_cursor, dst_base) = if mixed_block_flag {
        let lines = mixed_long_lines(sr_idx, version);
        (3usize, lines, lines)
    } else {
        (0usize, 0usize, 0usize)
    };
    let _ = dst_base;
    let mut sfb_dst = if mixed_block_flag {
        mixed_long_lines(sr_idx, version)
    } else {
        0usize
    };

    for sfb in short_start_sfb..13usize {
        let b0 = *short_tab.get(sfb).unwrap_or(&0) as usize;
        let b1 = *short_tab.get(sfb.saturating_add(1)).unwrap_or(&0) as usize;
        let width = b1.saturating_sub(b0);
        for i in 0..width {
            for win in 0..3usize {
                let src_idx = src_cursor
                    .saturating_add(win.saturating_mul(width))
                    .saturating_add(i);
                let dst_idx = sfb_dst
                    .saturating_add(i.saturating_mul(3))
                    .saturating_add(win);
                if let (Some(&v), Some(dst)) = (xr.get(src_idx), tmp.get_mut(dst_idx)) {
                    *dst = v;
                }
            }
        }
        let band_lines = width.saturating_mul(3);
        src_cursor = src_cursor.saturating_add(band_lines);
        sfb_dst = sfb_dst.saturating_add(band_lines);
    }

    *xr = tmp;
}

fn apply_ms_pair(left: &mut [f32; 576], right: &mut [f32; 576], idx: usize) {
    let inv_sqrt2 = core::f32::consts::FRAC_1_SQRT_2;
    let (Some(l_slot), Some(r_slot)) = (left.get_mut(idx), right.get_mut(idx)) else {
        return;
    };
    let m = *l_slot;
    let s = *r_slot;
    *l_slot = (m + s) * inv_sqrt2;
    *r_slot = (m - s) * inv_sqrt2;
}

fn apply_is_pair_mpeg1(
    left: &mut [f32; 576],
    right: &mut [f32; 576],
    idx: usize,
    is_pos: usize,
    ratios: &[(f32, f32); 7],
) {
    let Some(&(cl, cr)) = ratios.get(is_pos) else {
        return;
    };
    if let (Some(l_slot), Some(r_slot)) = (left.get_mut(idx), right.get_mut(idx)) {
        let base = *l_slot;
        *l_slot = base * cl;
        *r_slot = base * cr;
    }
}

fn apply_is_pair_lsf(
    left: &mut [f32; 576],
    right: &mut [f32; 576],
    idx: usize,
    is_pos: u8,
    is_scale: bool,
) {
    let (Some(l_slot), Some(r_slot)) = (left.get_mut(idx), right.get_mut(idx)) else {
        return;
    };
    let base = *l_slot;
    if is_pos == 0 {
        *l_slot = base;
        *r_slot = base;
        return;
    }
    let scale = if is_scale { 0.5f32 } else { 0.25f32 };
    if (is_pos & 1) == 1 {
        let k = ((is_pos as u32) + 1) / 2;
        *l_slot = base;
        *r_slot = base * MathF::exp2(-((k as f32) * scale));
    } else {
        let k = (is_pos as u32) / 2;
        *l_slot = base * MathF::exp2(-((k as f32) * scale));
        *r_slot = base;
    }
}

/// MS Stereo および Intensity Stereo（MPEG-1 / MPEG-2・2.5 LSF）を適用します。
///
/// ここでは Reordering 前の左右スペクトル配列に対して実行します。
pub fn apply_joint_stereo(
    header: &Mp3FrameHeader,
    gr_right: &GranuleInfo,
    sf_right: &ScaleFactors,
    rzero_right: usize,
    sr_idx: usize,
    left: &mut [f32; 576],
    right: &mut [f32; 576],
) {
    let ms = header.ms_stereo();
    let is_on = header.intensity_stereo();
    if !ms && !is_on {
        return;
    }
    let is_lsf = header.version.is_lsf();
    let ratios = mpeg1_is_ratios();

    if !is_on {
        for idx in 0..576usize {
            apply_ms_pair(left, right, idx);
        }
        return;
    }

    let Some(long_tab) = sfb_long_table(sr_idx) else {
        return;
    };
    let Some(short_tab) = sfb_short_table(sr_idx) else {
        return;
    };

    if gr_right.block_type == 2 {
        let long_sfb_end = if gr_right.mixed_block_flag {
            mixed_long_sfb_count(header.version)
        } else {
            0usize
        };
        for sfb in 0..long_sfb_end {
            let start = *long_tab.get(sfb).unwrap_or(&0) as usize;
            let end = *long_tab.get(sfb.saturating_add(1)).unwrap_or(&0) as usize;
            let is_pos = *sf_right.long.get(sfb).unwrap_or(&7);
            let illegal = if is_lsf {
                *sf_right.illegal_is_long.get(sfb).unwrap_or(&0)
            } else {
                7u8
            };
            let is_band = start >= rzero_right && is_pos != illegal;
            for idx in start..end {
                if is_band {
                    if is_lsf {
                        apply_is_pair_lsf(left, right, idx, is_pos, sf_right.is_scale);
                    } else {
                        apply_is_pair_mpeg1(left, right, idx, is_pos as usize, &ratios);
                    }
                } else if ms {
                    apply_ms_pair(left, right, idx);
                }
            }
        }

        let short_start_sfb = if gr_right.mixed_block_flag {
            3usize
        } else {
            0usize
        };
        let mut cursor = if gr_right.mixed_block_flag {
            mixed_long_lines(sr_idx, header.version)
        } else {
            0usize
        };
        for sfb in short_start_sfb..13usize {
            let b0 = *short_tab.get(sfb).unwrap_or(&0) as usize;
            let b1 = *short_tab.get(sfb.saturating_add(1)).unwrap_or(&0) as usize;
            let width = b1.saturating_sub(b0);
            for win in 0..3usize {
                let win_end = cursor.saturating_add(width);
                let is_pos = sf_right
                    .short
                    .get(sfb)
                    .and_then(|r| r.get(win))
                    .copied()
                    .unwrap_or(7);
                let illegal = if is_lsf {
                    sf_right
                        .illegal_is_short
                        .get(sfb)
                        .and_then(|r| r.get(win))
                        .copied()
                        .unwrap_or(0)
                } else {
                    7u8
                };
                let is_band = cursor >= rzero_right && is_pos != illegal;
                for idx in cursor..win_end {
                    if is_band {
                        if is_lsf {
                            apply_is_pair_lsf(left, right, idx, is_pos, sf_right.is_scale);
                        } else {
                            apply_is_pair_mpeg1(left, right, idx, is_pos as usize, &ratios);
                        }
                    } else if ms {
                        apply_ms_pair(left, right, idx);
                    }
                }
                cursor = win_end;
            }
        }
    } else {
        for sfb in 0..22usize {
            let start = *long_tab.get(sfb).unwrap_or(&0) as usize;
            let end = *long_tab.get(sfb.saturating_add(1)).unwrap_or(&0) as usize;
            let is_pos = *sf_right.long.get(sfb).unwrap_or(&7);
            let illegal = if is_lsf {
                *sf_right.illegal_is_long.get(sfb).unwrap_or(&0)
            } else {
                7u8
            };
            let is_band = start >= rzero_right && is_pos != illegal;
            for idx in start..end {
                if is_band {
                    if is_lsf {
                        apply_is_pair_lsf(left, right, idx, is_pos, sf_right.is_scale);
                    } else {
                        apply_is_pair_mpeg1(left, right, idx, is_pos as usize, &ratios);
                    }
                } else if ms {
                    apply_ms_pair(left, right, idx);
                }
            }
        }
    }
}

/// ISO/IEC 11172-3 Annex B Table B.9 アンチエイリアスバタフライを適用します。
pub fn apply_alias_reduction(
    xr: &mut [f32; 576],
    block_type: u8,
    mixed_block_flag: bool,
    sr_idx: usize,
    version: MpegVersion,
) {
    let boundaries = if block_type != 2 {
        31usize
    } else if mixed_block_flag {
        mixed_long_subbands(sr_idx, version).saturating_sub(1)
    } else {
        return;
    };
    let coeffs = alias_cs_ca();
    for sb in 1..=boundaries {
        let base = sb.saturating_mul(18);
        for (k, &(cs, ca)) in coeffs.iter().enumerate() {
            let lo_idx = base.saturating_sub(1).saturating_sub(k);
            let hi_idx = base.saturating_add(k);
            let (Some(&bu), Some(&bd)) = (xr.get(lo_idx), xr.get(hi_idx)) else {
                continue;
            };
            if let Some(slot) = xr.get_mut(lo_idx) {
                *slot = bu * cs - bd * ca;
            }
            if let Some(slot) = xr.get_mut(hi_idx) {
                *slot = bd * cs + bu * ca;
            }
        }
    }
}
