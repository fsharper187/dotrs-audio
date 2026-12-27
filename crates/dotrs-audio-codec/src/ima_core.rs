const IMA_INDEX_TABLE: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1_060, 1_166, 1_282, 1_411, 1_552, 1_707, 1_878, 2_066,
    2_272, 2_499, 2_749, 3_024, 3_327, 3_660, 4_026, 4_428, 4_871, 5_358, 5_894, 6_484, 7_132,
    7_845, 8_630, 9_493, 10_442, 11_487, 12_635, 13_899, 15_289, 16_818, 18_500, 20_350, 22_385,
    24_623, 27_086, 29_794, 32_767,
];

fn ima_step(index: u8) -> i32 {
    let clamped = (index as usize).min(88);
    IMA_STEP_TABLE.get(clamped).copied().unwrap_or(7)
}

fn ima_next_index(index: u8, nibble: u8) -> u8 {
    let delta = IMA_INDEX_TABLE
        .get((nibble & 0x0F) as usize)
        .copied()
        .unwrap_or(-1) as i32;
    let next = (index as i32).saturating_add(delta);
    if next < 0 {
        0
    } else if next > 88 {
        88
    } else {
        next as u8
    }
}

pub(crate) fn ima_decode_nibble(predictor: &mut i32, step_index: &mut u8, nibble: u8) -> i16 {
    let step = ima_step(*step_index);
    let mut diff = step >> 3;
    if (nibble & 0x04) != 0 {
        diff = diff.saturating_add(step);
    }
    if (nibble & 0x02) != 0 {
        diff = diff.saturating_add(step >> 1);
    }
    if (nibble & 0x01) != 0 {
        diff = diff.saturating_add(step >> 2);
    }
    let next_pred = if (nibble & 0x08) != 0 {
        predictor.saturating_sub(diff)
    } else {
        predictor.saturating_add(diff)
    };
    *predictor = next_pred.clamp(-32_768, 32_767);
    *step_index = ima_next_index(*step_index, nibble);
    *predictor as i16
}

pub(crate) fn ima_encode_sample(predictor: &mut i32, step_index: &mut u8, sample: i16) -> u8 {
    let step = ima_step(*step_index);
    let diff = (sample as i32).saturating_sub(*predictor);
    let mut nibble = 0u8;
    let mut mag = if diff < 0 {
        nibble = 0x08;
        diff.saturating_neg()
    } else {
        diff
    };

    let mut delta_q = step >> 3;
    if mag >= step {
        nibble |= 0x04;
        mag = mag.saturating_sub(step);
        delta_q = delta_q.saturating_add(step);
    }
    let half = step >> 1;
    if mag >= half {
        nibble |= 0x02;
        mag = mag.saturating_sub(half);
        delta_q = delta_q.saturating_add(half);
    }
    let quarter = step >> 2;
    if mag >= quarter {
        nibble |= 0x01;
        delta_q = delta_q.saturating_add(quarter);
    }

    let next_pred = if (nibble & 0x08) != 0 {
        predictor.saturating_sub(delta_q)
    } else {
        predictor.saturating_add(delta_q)
    };
    *predictor = next_pred.clamp(-32_768, 32_767);
    *step_index = ima_next_index(*step_index, nibble);
    nibble
}

pub(crate) fn estimate_initial_ima_step_index(
    frames_i16: &[i16],
    channels: usize,
    samples_per_block: usize,
    ch: usize,
) -> u8 {
    let mut prev = frames_i16.get(ch).copied().unwrap_or(0) as i32;
    let probe_end = samples_per_block.min(9);
    let mut max_diff = 0i32;
    for frame in 1..probe_end {
        let cur = frames_i16
            .get(frame.saturating_mul(channels).saturating_add(ch))
            .copied()
            .unwrap_or(0) as i32;
        let diff = cur.saturating_sub(prev).abs();
        if diff > max_diff {
            max_diff = diff;
        }
        prev = cur;
    }
    let target_step = max_diff / 3;
    let mut best = 0u8;
    for (idx, &step) in IMA_STEP_TABLE.iter().enumerate() {
        best = idx as u8;
        if step >= target_step {
            break;
        }
    }
    best.min(88)
}
