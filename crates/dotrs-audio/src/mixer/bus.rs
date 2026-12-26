use dotrs::System::MathF;

const MIN_BUS_GAIN: f32 = 0.0f32;
const MAX_BUS_GAIN: f32 = 2.0f32;
const MIN_BUS_PITCH: f32 = 0.125f32;
const MAX_BUS_PITCH: f32 = 4.0f32;

/// 非有限値および `-0.0` を正規化します。
pub(crate) const fn normalize_zero_f32(v: f32) -> f32 {
    if !v.is_finite() || v == 0.0f32 {
        f32::from_bits(0)
    } else {
        v
    }
}

/// パン値を `[-1.0, 1.0]`（非有限値・`-0.0` は `+0.0`）へ安全クランプします。
pub(crate) fn clamp_pan_f32(pan: f32) -> f32 {
    if !pan.is_finite() || pan == 0.0f32 {
        f32::from_bits(0)
    } else {
        MathF::clamp(pan, -1.0f32, 1.0f32)
    }
}

/// バス／ボイスゲインを `[0.0, 2.0]`（非有限値・負値は `+0.0`）へ安全クランプします。
pub(crate) const fn clamp_bus_gain_f32(gain: f32) -> f32 {
    if !gain.is_finite() || gain <= MIN_BUS_GAIN {
        f32::from_bits(0)
    } else if gain >= MAX_BUS_GAIN {
        MAX_BUS_GAIN
    } else {
        gain
    }
}

/// バス／ボイスピッチ倍率を `[0.125, 4.0]`（非有限値・非正値は `1.0`）へ安全クランプします。
pub(crate) const fn clamp_pitch_scale_f32(scale: f32) -> f32 {
    if !scale.is_finite() || scale <= 0.0f32 {
        1.0f32
    } else if scale < MIN_BUS_PITCH {
        MIN_BUS_PITCH
    } else if scale > MAX_BUS_PITCH {
        MAX_BUS_PITCH
    } else {
        scale
    }
}

/// リアルタイムミキサーの 4 バス識別子です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MixerBus {
    /// 全サブバスの合流後・マスター保護段の直前に適用されるマスターバスです。
    Master,
    /// BGM 音源向けのサブバスです。
    Bgm,
    /// 効果音向けの既定サブバスです。
    #[default]
    Sfx,
    /// UI 通知音向けのサブバスです。
    Ui,
}

impl MixerBus {
    /// 全 4 バス一覧です。
    pub const ALL: [Self; 4] = [Self::Master, Self::Bgm, Self::Sfx, Self::Ui];

    /// 内部配列インデックス（`0..=3`）を返します。
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Master => 0,
            Self::Bgm => 1,
            Self::Sfx => 2,
            Self::Ui => 3,
        }
    }

    /// 数値タグ（`0..=3`）へ変換します。
    pub(crate) const fn to_u8(self) -> u8 {
        match self {
            Self::Master => 0,
            Self::Bgm => 1,
            Self::Sfx => 2,
            Self::Ui => 3,
        }
    }

    /// 数値タグ（`0..=3`）から復元します。
    pub(crate) const fn from_u8(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Master),
            1 => Some(Self::Bgm),
            2 => Some(Self::Sfx),
            3 => Some(Self::Ui),
            _ => None,
        }
    }
}

/// ステレオ定位パン則です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PanLaw {
    /// `L^2 + R^2 ≈ 1.0` を保つ定電力パンです（既定）。
    #[default]
    ConstantPower,
    /// 端 `(1.0, 0.0)` / `(0.0, 1.0)`、中央 `(0.5, 0.5)` の線形パンです。
    Linear,
}

/// モノラル音源をステレオ L/R へ定位する 3 環境 0 ULP パンゲイン `(left, right)` を算出します。
pub fn stereo_pan_gains(pan: f32, law: PanLaw) -> (f32, f32) {
    let p = clamp_pan_f32(pan);
    if p <= -1.0f32 {
        return (1.0f32, f32::from_bits(0));
    }
    if p >= 1.0f32 {
        return (f32::from_bits(0), 1.0f32);
    }
    match law {
        PanLaw::ConstantPower => {
            if p == 0.0f32 {
                let c = core::f32::consts::FRAC_1_SQRT_2;
                return (c, c);
            }
            let theta = (p + 1.0f32) * core::f32::consts::FRAC_PI_4;
            let left = MathF::clamp(normalize_zero_f32(MathF::cos(theta)), 0.0f32, 1.0f32);
            let right = MathF::clamp(normalize_zero_f32(MathF::sin(theta)), 0.0f32, 1.0f32);
            (left, right)
        }
        PanLaw::Linear => {
            if p == 0.0f32 {
                return (0.5f32, 0.5f32);
            }
            let left = MathF::clamp(normalize_zero_f32(0.5f32 * (1.0f32 - p)), 0.0f32, 1.0f32);
            let right = MathF::clamp(normalize_zero_f32(0.5f32 * (1.0f32 + p)), 0.0f32, 1.0f32);
            (left, right)
        }
    }
}

/// ステレオ音源・バス用のバランスゲイン（中央 `(1.0, 1.0)`、端で反対側 `0.0`）を算出します。
pub(crate) fn stereo_balance_gains(pan: f32, law: PanLaw) -> (f32, f32) {
    let p = clamp_pan_f32(pan);
    if p == 0.0f32 {
        return (1.0f32, 1.0f32);
    }
    if p <= -1.0f32 {
        return (1.0f32, f32::from_bits(0));
    }
    if p >= 1.0f32 {
        return (f32::from_bits(0), 1.0f32);
    }
    match law {
        PanLaw::ConstantPower => {
            if p < 0.0f32 {
                let right =
                    normalize_zero_f32(MathF::sin((1.0f32 + p) * core::f32::consts::FRAC_PI_2));
                (1.0f32, MathF::clamp(right, 0.0f32, 1.0f32))
            } else {
                let left =
                    normalize_zero_f32(MathF::sin((1.0f32 - p) * core::f32::consts::FRAC_PI_2));
                (MathF::clamp(left, 0.0f32, 1.0f32), 1.0f32)
            }
        }
        PanLaw::Linear => {
            if p < 0.0f32 {
                (
                    1.0f32,
                    MathF::clamp(normalize_zero_f32(1.0f32 + p), 0.0f32, 1.0f32),
                )
            } else {
                (
                    MathF::clamp(normalize_zero_f32(1.0f32 - p), 0.0f32, 1.0f32),
                    1.0f32,
                )
            }
        }
    }
}

/// バス単位の設定値です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusConfig {
    gain: f32,
    pan: f32,
    muted: bool,
    pitch_scale: f32,
}

impl Default for BusConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl BusConfig {
    /// 既定バス設定（`gain = 1.0`, `pan = 0.0`, `muted = false`, `pitch_scale = 1.0`）を構築します。
    pub const fn new() -> Self {
        Self {
            gain: 1.0f32,
            pan: f32::from_bits(0),
            muted: false,
            pitch_scale: 1.0f32,
        }
    }

    /// バスゲイン（`[0.0, 2.0]` クランプ）を設定します。
    pub const fn with_gain(mut self, gain: f32) -> Self {
        self.gain = clamp_bus_gain_f32(gain);
        self
    }

    /// バスパン（`[-1.0, 1.0]` クランプ）を設定します。
    pub fn with_pan(mut self, pan: f32) -> Self {
        self.pan = clamp_pan_f32(pan);
        self
    }

    /// ミュート状態を設定します。
    pub const fn with_muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    /// バス共通ピッチ倍率（`[0.125, 4.0]` クランプ）を設定します。
    pub const fn with_pitch_scale(mut self, pitch_scale: f32) -> Self {
        self.pitch_scale = clamp_pitch_scale_f32(pitch_scale);
        self
    }

    /// 現在のバスゲインを返します。
    pub const fn gain(&self) -> f32 {
        self.gain
    }

    /// 現在のバスパンを返します。
    pub const fn pan(&self) -> f32 {
        self.pan
    }

    /// ミュート中かどうかを返します。
    pub const fn is_muted(&self) -> bool {
        self.muted
    }

    /// ミュート状態を返します。
    pub const fn muted(&self) -> bool {
        self.muted
    }

    /// 現在のバス共通ピッチ倍率を返します。
    pub const fn pitch_scale(&self) -> f32 {
        self.pitch_scale
    }
}

/// ステップ段差によるクリックノイズを防ぐフレーム単位の線形補間スムーザーです。
#[derive(Clone, Copy, Debug)]
pub(crate) struct GainPairSmoother {
    start_l: f32,
    start_r: f32,
    curr_l: f32,
    curr_r: f32,
    target_l: f32,
    target_r: f32,
    elapsed_frames: u32,
    total_frames: u32,
}

impl GainPairSmoother {
    /// 目標値そのもので初期化し、冒頭フェードイン遅延を防ぎます。
    pub(crate) const fn new(initial_l: f32, initial_r: f32) -> Self {
        let l = normalize_zero_f32(initial_l);
        let r = normalize_zero_f32(initial_r);
        Self {
            start_l: l,
            start_r: r,
            curr_l: l,
            curr_r: r,
            target_l: l,
            target_r: r,
            elapsed_frames: 0,
            total_frames: 0,
        }
    }

    /// 新しい目標値へ `smoothing_frames` かけて線形遷移する設定を反映します。
    pub(crate) fn set_target(&mut self, target_l: f32, target_r: f32, smoothing_frames: u32) {
        let nl = normalize_zero_f32(target_l);
        let nr = normalize_zero_f32(target_r);
        if nl.to_bits() == self.target_l.to_bits() && nr.to_bits() == self.target_r.to_bits() {
            return;
        }
        self.target_l = nl;
        self.target_r = nr;
        if smoothing_frames == 0 {
            self.start_l = nl;
            self.start_r = nr;
            self.curr_l = nl;
            self.curr_r = nr;
            self.elapsed_frames = 0;
            self.total_frames = 0;
        } else {
            self.start_l = self.curr_l;
            self.start_r = self.curr_r;
            self.elapsed_frames = 0;
            self.total_frames = smoothing_frames;
        }
    }

    /// 1 フレーム進めて現在の `(left_gain, right_gain)` を返します。
    pub(crate) fn next_pair(&mut self) -> (f32, f32) {
        if self.total_frames == 0 {
            self.curr_l = self.target_l;
            self.curr_r = self.target_r;
            return (self.curr_l, self.curr_r);
        }
        let next_step = self.elapsed_frames.saturating_add(1);
        if next_step >= self.total_frames {
            self.curr_l = self.target_l;
            self.curr_r = self.target_r;
            self.start_l = self.target_l;
            self.start_r = self.target_r;
            self.elapsed_frames = 0;
            self.total_frames = 0;
            return (self.curr_l, self.curr_r);
        }
        let t = (next_step as f32) / (self.total_frames as f32);
        self.curr_l = normalize_zero_f32(self.start_l + (self.target_l - self.start_l) * t);
        self.curr_r = normalize_zero_f32(self.start_r + (self.target_r - self.start_r) * t);
        self.elapsed_frames = next_step;
        (self.curr_l, self.curr_r)
    }
}

/// 内部の 1 バス実行状態です。
#[derive(Clone, Copy, Debug)]
pub(crate) struct BusState {
    config: BusConfig,
    pan_law: PanLaw,
    smoothing_frames: u32,
    gains: GainPairSmoother,
}

impl BusState {
    pub(crate) fn new(pan_law: PanLaw, smoothing_frames: u32) -> Self {
        let cfg = BusConfig::new();
        let (tl, tr) = Self::compute_target(&cfg, pan_law);
        Self {
            config: cfg,
            pan_law,
            smoothing_frames,
            gains: GainPairSmoother::new(tl, tr),
        }
    }

    fn compute_target(config: &BusConfig, pan_law: PanLaw) -> (f32, f32) {
        if config.muted || config.gain <= 0.0f32 {
            return (f32::from_bits(0), f32::from_bits(0));
        }
        let (bl, br) = stereo_balance_gains(config.pan, pan_law);
        (config.gain * bl, config.gain * br)
    }

    fn sync_target(&mut self) {
        let (tl, tr) = Self::compute_target(&self.config, self.pan_law);
        self.gains.set_target(tl, tr, self.smoothing_frames);
    }

    pub(crate) const fn config(&self) -> BusConfig {
        self.config
    }

    pub(crate) fn set_gain(&mut self, gain: f32) {
        self.config.gain = clamp_bus_gain_f32(gain);
        self.sync_target();
    }

    pub(crate) fn set_pan(&mut self, pan: f32) {
        self.config.pan = clamp_pan_f32(pan);
        self.sync_target();
    }

    pub(crate) fn set_muted(&mut self, muted: bool) {
        self.config.muted = muted;
        self.sync_target();
    }

    pub(crate) fn set_pitch_scale(&mut self, pitch_scale: f32) {
        self.config.pitch_scale = clamp_pitch_scale_f32(pitch_scale);
    }

    pub(crate) fn next_gains(&mut self) -> (f32, f32) {
        self.gains.next_pair()
    }
}
