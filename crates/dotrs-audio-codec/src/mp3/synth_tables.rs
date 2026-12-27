//! ISO/IEC 11172-3 Annex B Table B.3 合成窓係数 `D[512]` および IMDCT / ポリフェーズ定数群です。

use alloc::boxed::Box;
use dotrs::System::MathF;

const D_NUMERATORS_HALF: [i32; 257] = [
    0, -1, -1, -1, -1, -1, -1, -2, -2, -2, -2, -3, -3, -4, -4, -5, -5, -6, -7, -7, -8, -9, -10,
    -11, -13, -14, -16, -17, -19, -21, -24, -26, -29, -31, -35, -38, -41, -45, -49, -53, -58, -63,
    -68, -73, -79, -85, -91, -97, -104, -111, -117, -125, -132, -139, -147, -154, -161, -169, -176,
    -183, -190, -196, -202, -208, 213, 218, 222, 225, 227, 228, 228, 227, 224, 221, 215, 208, 200,
    189, 177, 163, 146, 127, 106, 83, 57, 29, -2, -36, -72, -111, -153, -197, -244, -294, -347,
    -401, -459, -519, -581, -645, -711, -779, -848, -919, -991, -1064, -1137, -1210, -1283, -1356,
    -1428, -1498, -1567, -1634, -1698, -1759, -1817, -1870, -1919, -1962, -2001, -2032, -2057,
    -2075, -2085, -2087, -2080, -2063, 2037, 2000, 1952, 1893, 1822, 1739, 1644, 1535, 1414, 1280,
    1131, 970, 794, 605, 402, 185, -45, -288, -545, -814, -1095, -1388, -1692, -2006, -2330, -2663,
    -3004, -3351, -3705, -4063, -4425, -4788, -5153, -5517, -5879, -6237, -6589, -6935, -7271,
    -7597, -7910, -8209, -8491, -8755, -8998, -9219, -9416, -9585, -9727, -9838, -9916, -9959,
    -9966, -9935, -9863, -9750, -9592, -9389, -9139, -8840, -8492, -8092, -7640, -7134, 6574, 5959,
    5288, 4561, 3776, 2935, 2037, 1082, 70, -998, -2122, -3300, -4533, -5818, -7154, -8540, -9975,
    -11455, -12980, -14548, -16155, -17799, -19478, -21189, -22929, -24694, -26482, -28289, -30112,
    -31947, -33791, -35640, -37489, -39336, -41176, -43006, -44821, -46617, -48390, -50137, -51853,
    -53534, -55178, -56778, -58333, -59838, -61289, -62684, -64019, -65290, -66494, -67629, -68692,
    -69679, -70590, -71420, -72169, -72835, -73415, -73908, -74313, -74630, -74856, -74992, 75038,
];

/// ISO/IEC 11172-3 Annex B Table B.3 ポリフェーズ合成窓係数 `D`（512 要素）を生成します。
pub fn synth_window_d() -> [f32; 512] {
    let scale = 1.0f32 / 65_536.0f32;
    let mut d = [0.0f32; 512];
    for (i, &num) in D_NUMERATORS_HALF.iter().enumerate() {
        if let Some(dst) = d.get_mut(i) {
            *dst = (num as f32) * scale;
        }
    }
    for j in 1..=255usize {
        let src = *d.get(j).unwrap_or(&0.0f32);
        let mirrored = if (j & 63) == 0 { src } else { -src };
        if let Some(dst) = d.get_mut(512usize.saturating_sub(j)) {
            *dst = mirrored;
        }
    }
    d
}

/// `dotrs::System::MathF` で 0 ULP 決定論生成される IMDCT・窓・ポリフェーズ余弦テーブル群です。
pub struct Mp3SynthTables {
    /// 36 点 IMDCT 余弦行列 `[i][k]`（`i = 0..36, k = 0..18`）。
    pub cos36: [[f32; 18]; 36],
    /// 12 点 IMDCT 余弦行列 `[i][k]`（`i = 0..12, k = 0..6`）。
    pub cos12: [[f32; 6]; 12],
    /// ブロックタイプ 0/1/3 用 36 サンプル窓（`[0]=Long, [1]=Start, [2]=Stop`）。
    pub win_long: [[f32; 36]; 3],
    /// ショートブロック（Type 2）用 12 サンプル正弦窓。
    pub win_short: [f32; 12],
    /// 64×32 ポリフェーズ合成コサイン行列 `[i][k]`。
    pub poly_cos: [[f32; 32]; 64],
    /// Table B.3 ポリフェーズ合成窓係数 `D`（512 要素）。
    pub synth_d: [f32; 512],
}

impl Mp3SynthTables {
    /// `MathF::sin` / `MathF::cos` のみを用いてテーブル群を決定論的に構築します。
    pub fn build() -> Box<Self> {
        let pi = core::f32::consts::PI;
        let mut tables = Box::new(Self {
            cos36: [[0.0f32; 18]; 36],
            cos12: [[0.0f32; 6]; 12],
            win_long: [[0.0f32; 36]; 3],
            win_short: [0.0f32; 12],
            poly_cos: [[0.0f32; 32]; 64],
            synth_d: synth_window_d(),
        });

        for (i, row) in tables.cos36.iter_mut().enumerate() {
            let term_i = (2.0f32 * (i as f32)) + 19.0f32;
            for (k, slot) in row.iter_mut().enumerate() {
                let term_k = (2.0f32 * (k as f32)) + 1.0f32;
                *slot = MathF::cos((pi / 72.0f32) * term_i * term_k);
            }
        }

        for (i, row) in tables.cos12.iter_mut().enumerate() {
            let term_i = (2.0f32 * (i as f32)) + 7.0f32;
            for (k, slot) in row.iter_mut().enumerate() {
                let term_k = (2.0f32 * (k as f32)) + 1.0f32;
                *slot = MathF::cos((pi / 24.0f32) * term_i * term_k);
            }
        }

        for (i, slot) in tables.win_short.iter_mut().enumerate() {
            *slot = MathF::sin((pi / 12.0f32) * ((i as f32) + 0.5f32));
        }

        let [w_normal, w_start, w_stop] = &mut tables.win_long;
        for (i, slot) in w_normal.iter_mut().enumerate() {
            *slot = MathF::sin((pi / 36.0f32) * ((i as f32) + 0.5f32));
        }
        for (i, slot) in w_start.iter_mut().enumerate() {
            *slot = if i < 18 {
                MathF::sin((pi / 36.0f32) * ((i as f32) + 0.5f32))
            } else if i < 24 {
                1.0f32
            } else if i < 30 {
                MathF::sin((pi / 12.0f32) * (((i - 18) as f32) + 0.5f32))
            } else {
                0.0f32
            };
        }
        for (i, slot) in w_stop.iter_mut().enumerate() {
            *slot = if i < 6 {
                0.0f32
            } else if i < 12 {
                MathF::sin((pi / 12.0f32) * (((i - 6) as f32) + 0.5f32))
            } else if i < 18 {
                1.0f32
            } else {
                MathF::sin((pi / 36.0f32) * ((i as f32) + 0.5f32))
            };
        }

        for (i, row) in tables.poly_cos.iter_mut().enumerate() {
            let fi = (16 + (i as i32)) as f32;
            for (k, slot) in row.iter_mut().enumerate() {
                let fk = (2 * (k as i32) + 1) as f32;
                *slot = MathF::cos((pi / 64.0f32) * fi * fk);
            }
        }

        tables
    }
}
