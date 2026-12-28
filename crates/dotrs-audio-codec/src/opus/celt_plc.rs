//! CELT ピッチ周期推定ベース パケット損失隠蔽（PLC）および復帰クロスフェードです。

use crate::opus::celt_bands::celt_lcg_rand;
use crate::opus::celt_mdct::{CELT_POSTFILTER_MEM_LEN, CeltSynthChannelState};
use crate::pcm::sanitize_f32;

const CELT_PLC_DECAY_BASE: f32 = 0.88f32;
const CELT_PLC_MAX_LOSS: u32 = 24;

/// 履歴バッファの自己相関から最良ピッチ周期を推定します（非パニック・固定計算量）。
pub(crate) fn estimate_celt_plc_pitch(
    mem: &[f32; CELT_POSTFILTER_MEM_LEN],
    min_period: usize,
    max_period: usize,
) -> usize {
    let win = 120usize.min(CELT_POSTFILTER_MEM_LEN / 4);
    let safe_min = min_period.max(16);
    let safe_max = max_period.min(CELT_POSTFILTER_MEM_LEN.saturating_sub(win.saturating_add(1)));
    if safe_max <= safe_min {
        return safe_min;
    }

    let ref_start = CELT_POSTFILTER_MEM_LEN.saturating_sub(win);
    let mut best_lag = safe_min;
    let mut best_corr = -1.0f32;

    let mut lag = safe_min;
    while lag <= safe_max {
        let mut num = 0.0f32;
        let mut e0 = 0.0f32;
        let mut e1 = 0.0f32;
        let lag_start = ref_start.saturating_sub(lag);
        let mut i = 0usize;
        while i < win {
            let a = mem
                .get(ref_start.saturating_add(i))
                .copied()
                .unwrap_or(0.0f32);
            let b = mem
                .get(lag_start.saturating_add(i))
                .copied()
                .unwrap_or(0.0f32);
            num += a * b;
            e0 += a * a;
            e1 += b * b;
            i = i.saturating_add(2);
        }
        let denom = e0 * e1;
        let score = if denom > 1e-10f32 {
            num * num / denom
        } else {
            0.0f32
        };
        if score > best_corr {
            best_corr = score;
            best_lag = lag;
        }
        lag = lag.saturating_add(2);
    }
    best_lag
}

/// 1 チャネル分の CELT PLC 隠蔽波形を履歴バッファから周期反復＆指数減衰で合成します。
pub(crate) fn celt_plc_conceal_channel(
    ch: &mut CeltSynthChannelState,
    loss_cnt: u32,
    sample_rate_hz: u32,
    rng_seed: &mut u32,
    out_pcm: &mut [f32],
) {
    let n = out_pcm.len();
    if n == 0 {
        return;
    }
    let scale_div = (48_000 / sample_rate_hz.max(8_000)).max(1) as usize;
    let min_p = (96 / scale_div).max(16);
    let max_p = (720 / scale_div).min(CELT_POSTFILTER_MEM_LEN / 2);
    let pitch = estimate_celt_plc_pitch(&ch.postfilter_mem, min_p, max_p).max(16);

    let mut atten = 1.0f32;
    for _ in 0..loss_cnt.clamp(1, CELT_PLC_MAX_LOSS) {
        atten *= CELT_PLC_DECAY_BASE;
    }

    let base = CELT_POSTFILTER_MEM_LEN.saturating_sub(pitch);
    let crossfade = (n / 4).clamp(1, 60);
    for (i, dst) in out_pcm.iter_mut().enumerate() {
        let p_idx = base.saturating_add(i % pitch);
        let rep = ch.postfilter_mem.get(p_idx).copied().unwrap_or(0.0f32);
        *rng_seed = celt_lcg_rand(*rng_seed);
        let noise = ((*rng_seed >> 16) as i16 as f32) / 32_768.0f32 * 0.002f32;
        let ramp = if loss_cnt <= 1 && i < crossfade {
            1.0f32 - (1.0f32 - CELT_PLC_DECAY_BASE) * ((i as f32) / (crossfade as f32))
        } else {
            atten
        };
        let y = sanitize_f32((rep + noise) * ramp);
        *dst = y;
    }

    // 連続欠落に備えて履歴バッファへ隠蔽波形を押し込む
    if n >= CELT_POSTFILTER_MEM_LEN {
        let start = n.saturating_sub(CELT_POSTFILTER_MEM_LEN);
        for i in 0..CELT_POSTFILTER_MEM_LEN {
            if let Some(d) = ch.postfilter_mem.get_mut(i) {
                *d = out_pcm
                    .get(start.saturating_add(i))
                    .copied()
                    .unwrap_or(0.0f32);
            }
        }
    } else {
        let keep = CELT_POSTFILTER_MEM_LEN.saturating_sub(n);
        for i in 0..keep {
            let v = ch
                .postfilter_mem
                .get(n.saturating_add(i))
                .copied()
                .unwrap_or(0.0f32);
            if let Some(d) = ch.postfilter_mem.get_mut(i) {
                *d = v;
            }
        }
        for i in 0..n {
            let v = out_pcm.get(i).copied().unwrap_or(0.0f32);
            if let Some(d) = ch.postfilter_mem.get_mut(keep.saturating_add(i)) {
                *d = v;
            }
        }
    }
    ch.deemph_mem *= CELT_PLC_DECAY_BASE;
}
