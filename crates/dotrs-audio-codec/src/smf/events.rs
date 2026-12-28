//! Standard MIDI File（SMF 1.0）のイベント・データ構造・デコード設定です。

use alloc::vec::Vec;

use crate::quota::CodecQuota;

/// SMF ヘッダチャンクマジック（`b"MThd"`）。
pub const SMF_HEADER_MAGIC: [u8; 4] = *b"MThd";

/// SMF トラックチャンクマジック（`b"MTrk"`）。
pub const SMF_TRACK_MAGIC: [u8; 4] = *b"MTrk";

/// 既定テンポ（500,000 マイクロ秒 / 四分音符 = 120 BPM）。
pub const SMF_DEFAULT_TEMPO_US_PER_QN: u32 = 500_000;

/// 28-bit 可変長数値（VLQ）の最大値。
pub const SMF_VLQ_MAX: u32 = 0x0FFF_FFFF;

/// SMF フォーマット種別です（Format 0 / Format 1）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SmfFormat {
    /// 単一トラック形式（Format 0）。
    Format0,
    /// 同時演奏マルチトラック形式（Format 1）。
    Format1,
}

/// SMF タイムディビジョン定義です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SmfTimeDivision {
    /// 四分音符あたり tick 数（PPQN / TPQN）。
    TicksPerQuarter(u16),
    /// SMPTE タイムコード（`fps_neg` は `-24`, `-25`, `-29`, `-30` のいずれか）。
    Smpte { fps_neg: i8, ticks_per_frame: u8 },
}

/// MIDI チャンネルボイスイベントです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MidiChannelEvent {
    NoteOff {
        channel: u8,
        note: u8,
        velocity: u8,
    },
    NoteOn {
        channel: u8,
        note: u8,
        velocity: u8,
    },
    PolyPressure {
        channel: u8,
        note: u8,
        pressure: u8,
    },
    ControlChange {
        channel: u8,
        controller: u8,
        value: u8,
    },
    ProgramChange {
        channel: u8,
        program: u8,
    },
    ChannelPressure {
        channel: u8,
        pressure: u8,
    },
    /// 14-bit ピッチベンド値（`0..=16383`、中央値 `8192`）。
    PitchBend {
        channel: u8,
        value: u16,
    },
}

impl MidiChannelEvent {
    /// 対象 MIDI チャンネル番号（`0..=15`）を返します。
    pub const fn channel(&self) -> u8 {
        match *self {
            Self::NoteOff { channel, .. }
            | Self::NoteOn { channel, .. }
            | Self::PolyPressure { channel, .. }
            | Self::ControlChange { channel, .. }
            | Self::ProgramChange { channel, .. }
            | Self::ChannelPressure { channel, .. }
            | Self::PitchBend { channel, .. } => channel & 0x0F,
        }
    }
}

/// SMF メタイベント（`0xFF`）です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SmfMetaEvent {
    SetTempo(u32),
    TimeSignature {
        numerator: u8,
        denominator_pow2: u8,
        clocks_per_click: u8,
        thirty_seconds_per_quarter: u8,
    },
    KeySignature {
        sharps_flats: i8,
        is_minor: bool,
    },
    Text(Vec<u8>),
    TrackName(Vec<u8>),
    Marker(Vec<u8>),
    CuePoint(Vec<u8>),
    EndOfTrack,
    Other {
        meta_type: u8,
        data: Vec<u8>,
    },
}

/// SMF イベント種別です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SmfEventKind {
    Channel(MidiChannelEvent),
    Meta(SmfMetaEvent),
    /// SysEx ペイロード（`0xF0` / `0xF7` 以降の生バイト列）。
    SysEx(Vec<u8>),
}

impl SmfEventKind {
    /// GM System On リセット（`7E 7F 09 01 F7`）かどうかを判定します。
    pub fn is_gm_system_on(&self) -> bool {
        match self {
            Self::SysEx(bytes) => {
                bytes.len() >= 5
                    && bytes.first() == Some(&0x7E)
                    && bytes.get(2) == Some(&0x09)
                    && bytes.get(3) == Some(&0x01)
                    && bytes.get(4) == Some(&0xF7)
            }
            _ => false,
        }
    }
}

/// デルタタイム付きの SMF トラックイベントです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SmfTrackEvent {
    pub delta_ticks: u32,
    pub kind: SmfEventKind,
}

impl SmfTrackEvent {
    /// チャネルイベントを生成します。
    pub const fn channel(delta_ticks: u32, event: MidiChannelEvent) -> Self {
        Self {
            delta_ticks,
            kind: SmfEventKind::Channel(event),
        }
    }

    /// メタイベントを生成します。
    pub const fn meta(delta_ticks: u32, event: SmfMetaEvent) -> Self {
        Self {
            delta_ticks,
            kind: SmfEventKind::Meta(event),
        }
    }
}

/// SMF トラックです。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SmfTrack {
    pub events: Vec<SmfTrackEvent>,
}

impl SmfTrack {
    /// 空トラックを構築します。
    pub const fn new() -> Self {
        Self { events: Vec::new() }
    }

    /// イベントを末尾へ追加します。
    pub fn push(&mut self, event: SmfTrackEvent) {
        self.events.push(event);
    }
}

/// 解析済み／構築済みの SMF ファイル全体です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SmfFile {
    pub format: SmfFormat,
    pub division: SmfTimeDivision,
    pub tracks: Vec<SmfTrack>,
}

impl SmfFile {
    /// 指定フォーマット・タイムディビジョンで空の SMF を構築します。
    pub const fn new(format: SmfFormat, division: SmfTimeDivision) -> Self {
        Self {
            format,
            division,
            tracks: Vec::new(),
        }
    }
}

/// SMF 内のゲーム BGM ループタグ（`CC 111` または `"loopStart"` / `"loopEnd"` マーカー）情報です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SmfLoopInfo {
    pub loop_start_tick: Option<u64>,
    pub loop_end_tick: Option<u64>,
    pub loop_start_frame: Option<u64>,
    pub loop_end_frame: Option<u64>,
}

impl SmfLoopInfo {
    /// 有効なループ開始点が検出されたかを返します。
    pub const fn has_loop(&self) -> bool {
        self.loop_start_frame.is_some()
    }
}

/// 内蔵シンセサイザの音色プロファイルです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SmfTimbreProfile {
    /// General MIDI Level 1 準拠の汎用シンセサイザ 128 プログラム＋Ch.10 ドラム（既定）。
    #[default]
    GeneralSynth,
    /// 2A03 ファミコン風 8-bit チップチューンアレンジモード。
    ChiptuneNes,
}

/// SMF 内蔵シンセレンダリング設定です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmfDecodeOptions {
    sample_rate: u32,
    timbre_profile: SmfTimbreProfile,
    max_voices: usize,
    master_gain: f32,
    quota: CodecQuota,
}

impl Default for SmfDecodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl SmfDecodeOptions {
    /// 既定設定（48 kHz / `GeneralSynth` / 最大 32 ボイス / gain 0.85）を構築します。
    pub const fn new() -> Self {
        Self {
            sample_rate: 48_000,
            timbre_profile: SmfTimbreProfile::GeneralSynth,
            max_voices: 32,
            master_gain: 0.85f32,
            quota: CodecQuota::new(),
        }
    }

    /// 出力サンプルレート（Hz、`8_000..=192_000`）を設定します。
    pub const fn with_sample_rate(mut self, sample_rate: u32) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// 音色プロファイル（`GeneralSynth` / `ChiptuneNes`）を設定します。
    pub const fn with_timbre_profile(mut self, profile: SmfTimbreProfile) -> Self {
        self.timbre_profile = profile;
        self
    }

    /// 最大同時発音数（`1..=128`）を設定します。
    pub const fn with_max_voices(mut self, max_voices: usize) -> Self {
        self.max_voices = max_voices;
        self
    }

    /// マスターゲイン（`[0.0, 2.0]` クランプ）を設定します。
    pub const fn with_master_gain(mut self, master_gain: f32) -> Self {
        if master_gain.is_finite() && master_gain >= 0.0f32 {
            self.master_gain = if master_gain > 2.0f32 {
                2.0f32
            } else {
                master_gain
            };
        }
        self
    }

    /// コーデッククォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// 出力サンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 音色プロファイルを返します。
    pub const fn timbre_profile(&self) -> SmfTimbreProfile {
        self.timbre_profile
    }

    /// 最大同時発音数を返します。
    pub const fn max_voices(&self) -> usize {
        self.max_voices
    }

    /// マスターゲインを返します。
    pub const fn master_gain(&self) -> f32 {
        self.master_gain
    }

    /// クォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}
