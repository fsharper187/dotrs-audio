//! ISO/IEC 11172-3 Annex B Table B.7 ハフマン復号器（Big-values ＆ Count1 A/B）です。

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::mp3::bitreader::Mp3BitReader;
use crate::mp3::header::MpegVersion;
use crate::mp3::huffman_tables::{COUNT1_A_LUT, HUFF_LINBITS, HUFF_TAB_INDEX, HUFF_TABS};
use crate::mp3::side_info::GranuleInfo;
use crate::mp3::tables::{SFB_LONG_BOUNDS, SFB_SHORT_BOUNDS};

/// 指定 Big-values テーブルで 1 ペア `(x, y)` を復号します。
pub fn decode_big_values_pair(
    br: &mut Mp3BitReader<'_>,
    table_num: usize,
    end_bit: usize,
) -> CodecResult<(i32, i32)> {
    if table_num == 0 || table_num >= 32 {
        return Ok((0, 0));
    }
    let Some(&base_u16) = HUFF_TAB_INDEX.get(table_num) else {
        return Ok((0, 0));
    };
    let table_base = base_u16 as usize;
    if table_base == 0 {
        return Ok((0, 0));
    }
    let linbits = *HUFF_LINBITS.get(table_num).unwrap_or(&0) as usize;

    let mut w = 5usize;
    let mut node_idx = table_base.saturating_add(br.peek_bits_zero_padded(w, end_bit) as usize);
    let mut guard = 0usize;
    let leaf = loop {
        guard = guard.saturating_add(1);
        if guard > 32 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "MP3 ハフマン木の走査深度が上限を超過しました",
            ));
        }
        let Some(&entry) = HUFF_TABS.get(node_idx) else {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "MP3 ハフマンテーブル参照が範囲外です",
            ));
        };
        if entry >= 0 {
            break entry;
        }
        br.advance_bits(w);
        let e = entry as i32;
        w = (e & 7) as usize;
        // 負値の 2 の補数算術右シフト結果を符号反転して相対オフセットを得る
        let sub_rel = (-(e >> 3)) as usize;
        node_idx = table_base
            .saturating_add(sub_rel)
            .saturating_add(br.peek_bits_zero_padded(w, end_bit) as usize);
    };

    let step_len = ((leaf as u16) >> 8) as usize;
    br.advance_bits(step_len);
    if br.bit_pos() > end_bit {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "MP3 ハフマン復号が part2_3_length 境界を超過しました",
        ));
    }

    let mut x = (leaf & 0x0F) as i32;
    let mut y = ((leaf >> 4) & 0x0F) as i32;

    if x == 15 && linbits > 0 {
        x = x.saturating_add(br.read_bits_clamped(linbits, end_bit) as i32);
    }
    if x != 0 && br.bit_pos() < end_bit && br.read_bit() == Some(1) {
        x = -x;
    }
    if y == 15 && linbits > 0 {
        y = y.saturating_add(br.read_bits_clamped(linbits, end_bit) as i32);
    }
    if y != 0 && br.bit_pos() < end_bit && br.read_bit() == Some(1) {
        y = -y;
    }

    Ok((x, y))
}

/// Count1 領域の 4 値組 `(v, w, x, y)` を 1 組復号します。
pub fn decode_count1_quad(
    br: &mut Mp3BitReader<'_>,
    use_table_b: bool,
    end_bit: usize,
) -> Option<[i32; 4]> {
    if br.bit_pos() >= end_bit {
        return None;
    }
    let (sym, code_len) = if use_table_b {
        let bits = br.peek_bits_zero_padded(4, end_bit) as usize;
        ((bits ^ 0x0F) & 0x0F, 4usize)
    } else {
        let bits = br.peek_bits_zero_padded(6, end_bit) as usize;
        let packed = *COUNT1_A_LUT.get(bits)?;
        let len = (packed >> 4) as usize;
        let s = (packed & 0x0F) as usize;
        (s, len)
    };
    if br.bit_pos().saturating_add(code_len) > end_bit {
        return None;
    }
    br.advance_bits(code_len);

    let mut out = [0i32; 4];
    for (idx, dst) in out.iter_mut().enumerate() {
        let shift = 3usize.saturating_sub(idx);
        let mag = ((sym >> shift) & 1) as i32;
        if mag != 0 {
            if br.bit_pos() >= end_bit {
                return None;
            }
            let sign = br.read_bit().unwrap_or(0);
            *dst = if sign != 0 { -1 } else { 1 };
        }
    }
    Some(out)
}

/// グラニュール情報の Big-values Region 境界 `(r1, r2)` を全 9 サンプルレートで算出します。
pub fn compute_region_bounds(
    gr: &GranuleInfo,
    sr_idx: usize,
    version: MpegVersion,
) -> (usize, usize) {
    let (Some(long_tab), Some(short_tab)) =
        (SFB_LONG_BOUNDS.get(sr_idx), SFB_SHORT_BOUNDS.get(sr_idx))
    else {
        return (576, 576);
    };

    if !gr.window_switching_flag {
        let i1 = (gr.region0_count as usize).saturating_add(1).min(22);
        let i2 = i1
            .saturating_add(gr.region1_count as usize)
            .saturating_add(1)
            .min(22);
        let r1 = *long_tab.get(i1).unwrap_or(&576) as usize;
        let r2 = *long_tab.get(i2).unwrap_or(&576) as usize;
        return (r1, r2);
    }

    if gr.block_type == 2 && !gr.mixed_block_flag {
        let s3 = *short_tab.get(3).unwrap_or(&12) as usize;
        let r1 = s3.saturating_mul(3).min(576);
        return (r1, 576);
    }

    if gr.block_type == 2 && gr.mixed_block_flag {
        let r1 = if version.is_lsf() {
            let l6 = *long_tab.get(6).unwrap_or(&36) as usize;
            let s3 = *short_tab.get(3).unwrap_or(&12) as usize;
            let s4 = *short_tab.get(4).unwrap_or(&18) as usize;
            l6.saturating_add(s4.saturating_sub(s3).saturating_mul(2))
                .min(576)
        } else {
            (*long_tab.get(8).unwrap_or(&36) as usize).min(576)
        };
        return (r1, 576);
    }

    let r1 = (*long_tab.get(8).unwrap_or(&36) as usize).min(576);
    (r1, 576)
}

/// 1 グラニュール／1 チャンネルの 576 量子化スペクトルを復号し、`rzero` 上限を返します。
pub fn decode_huffman_spectrum(
    br: &mut Mp3BitReader<'_>,
    gr: &GranuleInfo,
    sr_idx: usize,
    version: MpegVersion,
    end_bit: usize,
    out_is: &mut [i32; 576],
) -> CodecResult<usize> {
    out_is.fill(0);
    let big_end = (gr.big_values as usize).saturating_mul(2).min(576);
    let (r1, r2) = compute_region_bounds(gr, sr_idx, version);
    let [t0, t1, t2] = gr.table_select;

    let mut pos = 0usize;
    let mut rzero = 0usize;

    while pos < big_end && br.bit_pos() < end_bit {
        let tab = if pos < r1 {
            t0 as usize
        } else if pos < r2 {
            t1 as usize
        } else {
            t2 as usize
        };
        let (x, y) = match decode_big_values_pair(br, tab, end_bit) {
            Ok(pair) => pair,
            Err(_) => break,
        };
        if let Some(slot) = out_is.get_mut(pos) {
            *slot = x;
            if x != 0 {
                rzero = pos.saturating_add(1);
            }
        }
        if let Some(slot) = out_is.get_mut(pos.saturating_add(1)) {
            *slot = y;
            if y != 0 {
                rzero = pos.saturating_add(2);
            }
        }
        pos = pos.saturating_add(2);
    }

    while pos.saturating_add(4) <= 576 && br.bit_pos() < end_bit {
        let Some(quad) = decode_count1_quad(br, gr.count1table_select, end_bit) else {
            break;
        };
        for (i, &val) in quad.iter().enumerate() {
            let idx = pos.saturating_add(i);
            if let Some(slot) = out_is.get_mut(idx) {
                *slot = val;
                if val != 0 {
                    rzero = idx.saturating_add(1);
                }
            }
        }
        pos = pos.saturating_add(4);
    }

    br.seek_bit(end_bit);
    Ok(rzero)
}
