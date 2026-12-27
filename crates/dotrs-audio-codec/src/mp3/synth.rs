//! 36/12 点 IMDCT・Overlap-Add・周波数反転・ISO Figure A.2 32 帯域ポリフェーズ合成です。

use alloc::boxed::Box;

use crate::mp3::synth_tables::Mp3SynthTables;
use crate::pcm::sanitize_f32;

/// 1 チャンネル分のハイブリッド合成状態（`prev_blck` ＆ `v_fifo`）です。
pub struct Mp3ChannelSynthState {
    pub prev_blck: [[f32; 18]; 32],
    pub v_fifo: [f32; 1_024],
}

impl Default for Mp3ChannelSynthState {
    fn default() -> Self {
        Self::new()
    }
}

impl Mp3ChannelSynthState {
    /// ゼロ初期化された合成状態を生成します。
    pub const fn new() -> Self {
        Self {
            prev_blck: [[0.0f32; 18]; 32],
            v_fifo: [0.0f32; 1_024],
        }
    }

    /// 内部履歴をゼロクリアします（シークウォームアップ用）。
    pub fn reset(&mut self) {
        self.prev_blck = [[0.0f32; 18]; 32];
        self.v_fifo.fill(0.0f32);
    }
}

/// 36 点 IMDCT ＋ 窓掛けを実行します（Type 0: Normal, 1: Start, 3: Stop）。
pub fn imdct_36_windowed(
    tables: &Mp3SynthTables,
    input: &[f32; 18],
    win_kind: usize,
    out: &mut [f32; 36],
) {
    let Some(win) = tables
        .win_long
        .get(win_kind)
        .or_else(|| tables.win_long.first())
    else {
        return;
    };
    for ((dst, cos_row), &w) in out.iter_mut().zip(tables.cos36.iter()).zip(win.iter()) {
        let mut sum = 0.0f32;
        for (&x, &c) in input.iter().zip(cos_row.iter()) {
            sum += x * c;
        }
        *dst = sum * w;
    }
}

/// 3×12 点 IMDCT（Short Block / Type 2）を 36 サンプル枠へ合成します。
pub fn imdct_short_windowed(tables: &Mp3SynthTables, input: &[f32; 18], out: &mut [f32; 36]) {
    out.fill(0.0f32);
    let mut win_in = [0.0f32; 6];
    for w in 0..3usize {
        for (k, slot) in win_in.iter_mut().enumerate() {
            let idx = k.saturating_mul(3).saturating_add(w);
            *slot = *input.get(idx).unwrap_or(&0.0f32);
        }
        let base_off = 6usize.saturating_add(w.saturating_mul(6));
        for (i, (cos_row, &ws)) in tables.cos12.iter().zip(tables.win_short.iter()).enumerate() {
            let mut sum = 0.0f32;
            for (&x, &c) in win_in.iter().zip(cos_row.iter()) {
                sum += x * c;
            }
            if let Some(dst) = out.get_mut(base_off.saturating_add(i)) {
                *dst += sum * ws;
            }
        }
    }
}

/// 1 サブバンド × 1 グラニュールのハイブリッド IMDCT + OLA + 周波数反転を実行します。
pub fn hybrid_synthesize_channel(
    tables: &Mp3SynthTables,
    state: &mut Mp3ChannelSynthState,
    spectrum: &[f32; 576],
    block_type: u8,
    mixed_block_flag: bool,
    mixed_long_subbands: usize,
    out_subbands: &mut [[f32; 32]; 18],
) {
    let mut raw = [0.0f32; 36];
    let mut sb_in = [0.0f32; 18];

    for (sb, prev) in state.prev_blck.iter_mut().enumerate() {
        let base = sb.saturating_mul(18);
        if let Some(src) = spectrum.get(base..base.saturating_add(18)) {
            sb_in.copy_from_slice(src);
        } else {
            sb_in.fill(0.0f32);
        }

        let is_short = block_type == 2 && (!mixed_block_flag || sb >= mixed_long_subbands);
        if is_short {
            imdct_short_windowed(tables, &sb_in, &mut raw);
        } else {
            let win_kind = match block_type {
                1 => 1usize,
                3 => 2usize,
                _ => 0usize,
            };
            imdct_36_windowed(tables, &sb_in, win_kind, &mut raw);
        }

        let odd_sb = (sb & 1) == 1;
        for ss in 0..18usize {
            let first = *raw.get(ss).unwrap_or(&0.0f32);
            let p = *prev.get(ss).unwrap_or(&0.0f32);
            let mut val = first + p;
            if odd_sb && (ss & 1) == 1 {
                val = -val;
            }
            if let Some(row) = out_subbands.get_mut(ss)
                && let Some(slot) = row.get_mut(sb)
            {
                *slot = val;
            }
        }
        if let Some(tail) = raw.get(18..36) {
            prev.copy_from_slice(tail);
        }
    }
}

/// ISO/IEC 11172-3 Figure A.2 32 帯域ポリフェーズ合成フィルタバンク（1 ステップ＝32 サンプル）です。
pub fn polyphase_synth_step(
    tables: &Mp3SynthTables,
    v_fifo: &mut [f32; 1_024],
    subband_samples: &[f32; 32],
    out_pcm: &mut [f32; 32],
) {
    v_fifo.copy_within(0..960, 64);

    for (i, cos_row) in tables.poly_cos.iter().enumerate() {
        let mut sum = 0.0f32;
        for (&c, &s) in cos_row.iter().zip(subband_samples.iter()) {
            sum += c * s;
        }
        if let Some(dst) = v_fifo.get_mut(i) {
            *dst = sum;
        }
    }

    let mut u = [0.0f32; 512];
    for m in 0..8usize {
        let u_base = m.saturating_mul(64);
        let v_base = m.saturating_mul(128);
        if let (Some(dst), Some(src)) = (
            u.get_mut(u_base..u_base.saturating_add(32)),
            v_fifo.get(v_base..v_base.saturating_add(32)),
        ) {
            dst.copy_from_slice(src);
        }
        let u_hi = u_base.saturating_add(32);
        let v_hi = v_base.saturating_add(96);
        if let (Some(dst), Some(src)) = (
            u.get_mut(u_hi..u_hi.saturating_add(32)),
            v_fifo.get(v_hi..v_hi.saturating_add(32)),
        ) {
            dst.copy_from_slice(src);
        }
    }

    for (j, out_slot) in out_pcm.iter_mut().enumerate() {
        let mut sum = 0.0f32;
        for p in 0..16usize {
            let idx = j.saturating_add(p.saturating_mul(32));
            let uv = *u.get(idx).unwrap_or(&0.0f32);
            let dv = *tables.synth_d.get(idx).unwrap_or(&0.0f32);
            sum += uv * dv;
        }
        *out_slot = sanitize_f32(sum);
    }
}

/// 1 チャンネル分の 1 グラニュール（576 PCM サンプル）を合成します。
pub fn synthesize_granule_channel(
    tables: &Mp3SynthTables,
    state: &mut Mp3ChannelSynthState,
    spectrum: &[f32; 576],
    block_type: u8,
    mixed_block_flag: bool,
    mixed_long_subbands: usize,
    out_pcm: &mut [f32; 576],
    scratch_subbands: &mut Box<[[f32; 32]; 18]>,
) {
    hybrid_synthesize_channel(
        tables,
        state,
        spectrum,
        block_type,
        mixed_block_flag,
        mixed_long_subbands,
        scratch_subbands.as_mut(),
    );
    let mut step_out = [0.0f32; 32];
    for (ss, sb_row) in scratch_subbands.iter().enumerate() {
        polyphase_synth_step(tables, &mut state.v_fifo, sb_row, &mut step_out);
        let dst_off = ss.saturating_mul(32);
        if let Some(dst) = out_pcm.get_mut(dst_off..dst_off.saturating_add(32)) {
            dst.copy_from_slice(&step_out);
        }
    }
}
