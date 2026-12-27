/// QOA 4-tap Sign-Sign LMS 適応予測フィルタ状態です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QoaLms {
    pub history: [i32; 4],
    pub weights: [i32; 4],
}

/// エンコーダ・リセット時の既定重みベクトルです。
pub const QOA_INITIAL_WEIGHTS: [i32; 4] = [0, 0, -(1 << 13), 1 << 14];

/// フレーム境界で重みリセットを行う二乗和上限です。
pub const QOA_WEIGHTS_SQ_LIMIT: i64 = 0x2FFF_FFFF;

impl Default for QoaLms {
    fn default() -> Self {
        Self::new()
    }
}

impl QoaLms {
    /// QOA 既定の初期 LMS 状態（履歴ゼロ、重み `[0, 0, -8192, 16384]`）を構築します。
    pub const fn new() -> Self {
        Self {
            history: [0, 0, 0, 0],
            weights: QOA_INITIAL_WEIGHTS,
        }
    }

    /// フレームヘッダの 16-bit 符号付き整数配列から LMS 状態を復元します。
    pub const fn from_i16_arrays(history: [i16; 4], weights: [i16; 4]) -> Self {
        let [h0, h1, h2, h3] = history;
        let [w0, w1, w2, w3] = weights;
        Self {
            history: [h0 as i32, h1 as i32, h2 as i32, h3 as i32],
            weights: [w0 as i32, w1 as i32, w2 as i32, w3 as i32],
        }
    }

    /// 次のサンプル値を予測します（`i64` 昇格で桁あふれを防止）。
    pub const fn predict(&self) -> i32 {
        let [h0, h1, h2, h3] = self.history;
        let [w0, w1, w2, w3] = self.weights;
        let sum = (h0 as i64) * (w0 as i64)
            + (h1 as i64) * (w1 as i64)
            + (h2 as i64) * (w2 as i64)
            + (h3 as i64) * (w3 as i64);
        let shifted = sum >> 13;
        if shifted < (i32::MIN as i64) {
            i32::MIN
        } else if shifted > (i32::MAX as i64) {
            i32::MAX
        } else {
            shifted as i32
        }
    }

    /// 予測値と逆量子化残差から 16-bit 符号付きサンプルを再構成します。
    pub const fn reconstruct(predicted: i32, dequantized_residual: i32) -> i16 {
        let v = (predicted as i64) + (dequantized_residual as i64);
        if v < -32_768 {
            -32_768
        } else if v > 32_767 {
            32_767
        } else {
            v as i16
        }
    }

    /// 再構成サンプルと逆量子化残差で履歴・重みを更新します。
    pub const fn update(&mut self, reconstructed_sample: i16, dequantized_residual: i32) {
        let delta = dequantized_residual >> 4;
        let [h0, h1, h2, h3] = self.history;
        let [w0, w1, w2, w3] = self.weights;
        let w0_new = if h0 < 0 {
            w0.saturating_sub(delta)
        } else {
            w0.saturating_add(delta)
        };
        let w1_new = if h1 < 0 {
            w1.saturating_sub(delta)
        } else {
            w1.saturating_add(delta)
        };
        let w2_new = if h2 < 0 {
            w2.saturating_sub(delta)
        } else {
            w2.saturating_add(delta)
        };
        let w3_new = if h3 < 0 {
            w3.saturating_sub(delta)
        } else {
            w3.saturating_add(delta)
        };
        self.history = [h1, h2, h3, reconstructed_sample as i32];
        self.weights = [w0_new, w1_new, w2_new, w3_new];
    }

    /// 重みベクトルの二乗和を `i64` で返します。
    pub const fn weights_sq_sum(&self) -> i64 {
        let [w0, w1, w2, w3] = self.weights;
        (w0 as i64) * (w0 as i64)
            + (w1 as i64) * (w1 as i64)
            + (w2 as i64) * (w2 as i64)
            + (w3 as i64) * (w3 as i64)
    }

    /// 重み発散を抑止するためのエンコーダ探索ペナルティを返します。
    pub const fn weights_penalty(&self) -> u64 {
        let raw = (self.weights_sq_sum() >> 18) - 0x8FF;
        let wp = if raw > 0 { raw as u64 } else { 0 };
        wp.saturating_mul(wp)
    }

    /// フレームヘッダ書き出し用に重み発散・`i16` 範囲逸脱を検査し、書き出し値と内部状態を完全同期します。
    pub fn prepare_for_frame_header(&mut self) -> ([i16; 4], [i16; 4]) {
        let [w0, w1, w2, w3] = self.weights;
        let weights_out_of_range = w0 < (i16::MIN as i32)
            || w0 > (i16::MAX as i32)
            || w1 < (i16::MIN as i32)
            || w1 > (i16::MAX as i32)
            || w2 < (i16::MIN as i32)
            || w2 > (i16::MAX as i32)
            || w3 < (i16::MIN as i32)
            || w3 > (i16::MAX as i32);
        if self.weights_sq_sum() > QOA_WEIGHTS_SQ_LIMIT || weights_out_of_range {
            self.weights = QOA_INITIAL_WEIGHTS;
        }
        let [h0, h1, h2, h3] = self.history;
        let h_i16 = [
            h0.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            h1.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            h2.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            h3.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        ];
        let [nw0, nw1, nw2, nw3] = self.weights;
        let w_i16 = [
            nw0.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            nw1.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            nw2.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            nw3.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        ];
        *self = Self::from_i16_arrays(h_i16, w_i16);
        (h_i16, w_i16)
    }

    /// 16 バイトの Big-Endian LMS ブロックを解析して状態を復元します。
    pub fn from_be_bytes(bytes: &[u8]) -> Option<Self> {
        let h0 = i16::from_be_bytes([*bytes.first()?, *bytes.get(1)?]);
        let h1 = i16::from_be_bytes([*bytes.get(2)?, *bytes.get(3)?]);
        let h2 = i16::from_be_bytes([*bytes.get(4)?, *bytes.get(5)?]);
        let h3 = i16::from_be_bytes([*bytes.get(6)?, *bytes.get(7)?]);
        let w0 = i16::from_be_bytes([*bytes.get(8)?, *bytes.get(9)?]);
        let w1 = i16::from_be_bytes([*bytes.get(10)?, *bytes.get(11)?]);
        let w2 = i16::from_be_bytes([*bytes.get(12)?, *bytes.get(13)?]);
        let w3 = i16::from_be_bytes([*bytes.get(14)?, *bytes.get(15)?]);
        Some(Self::from_i16_arrays([h0, h1, h2, h3], [w0, w1, w2, w3]))
    }

    /// 16 バイトの Big-Endian LMS ブロックへ変換します（呼び出し前に `prepare_for_frame_header` 推奨）。
    pub fn to_be_bytes_from_arrays(history: [i16; 4], weights: [i16; 4]) -> [u8; 16] {
        let [h0, h1, h2, h3] = history;
        let [w0, w1, w2, w3] = weights;
        let [h0a, h0b] = h0.to_be_bytes();
        let [h1a, h1b] = h1.to_be_bytes();
        let [h2a, h2b] = h2.to_be_bytes();
        let [h3a, h3b] = h3.to_be_bytes();
        let [w0a, w0b] = w0.to_be_bytes();
        let [w1a, w1b] = w1.to_be_bytes();
        let [w2a, w2b] = w2.to_be_bytes();
        let [w3a, w3b] = w3.to_be_bytes();
        [
            h0a, h0b, h1a, h1b, h2a, h2b, h3a, h3b, w0a, w0b, w1a, w1b, w2a, w2b, w3a, w3b,
        ]
    }
}
