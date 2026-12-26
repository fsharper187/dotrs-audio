use dotrs::System::MathF;

use crate::error::{SynthError, SynthErrorKind};

const MAX_MIDI_NOTE: u8 = 127;
const MAX_ABS_CENTS: i16 = 1200;
const MIN_PITCH_HZ: f32 = 0.5;
const MAX_PITCH_HZ: f32 = 1_000_000.0;

/// 12 平均律の音名（シャープ表記およびフラット別名定数）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum NoteName {
    C,
    Cs,
    D,
    Ds,
    E,
    F,
    Fs,
    G,
    Gs,
    A,
    As,
    B,
}

impl NoteName {
    /// D フラット（`Cs` の異名同音）です。
    pub const DF: Self = Self::Cs;
    /// E フラット（`Ds` の異名同音）です。
    pub const EF: Self = Self::Ds;
    /// G フラット（`Fs` の異名同音）です。
    pub const GF: Self = Self::Fs;
    /// A フラット（`Gs` の異名同音）です。
    pub const AF: Self = Self::Gs;
    /// B フラット（`As` の異名同音）です。
    pub const BF: Self = Self::As;

    /// `C` からの半音オフセット（`0..=11`）を返します。
    pub const fn semitone_offset(self) -> i32 {
        match self {
            Self::C => 0,
            Self::Cs => 1,
            Self::D => 2,
            Self::Ds => 3,
            Self::E => 4,
            Self::F => 5,
            Self::Fs => 6,
            Self::G => 7,
            Self::Gs => 8,
            Self::A => 9,
            Self::As => 10,
            Self::B => 11,
        }
    }

    const fn from_semitone(offset: u8) -> Self {
        match offset % 12 {
            0 => Self::C,
            1 => Self::Cs,
            2 => Self::D,
            3 => Self::Ds,
            4 => Self::E,
            5 => Self::F,
            6 => Self::Fs,
            7 => Self::G,
            8 => Self::Gs,
            9 => Self::A,
            10 => Self::As,
            _ => Self::B,
        }
    }
}

/// 検証済みの MIDI 音階ノート（`0..=127`、`C4` = 60、`A4` = 69 = 440.0 Hz）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Note {
    midi: u8,
}

impl Note {
    pub const C2: Self = Self { midi: 36 };
    pub const CS2: Self = Self { midi: 37 };
    pub const D2: Self = Self { midi: 38 };
    pub const DS2: Self = Self { midi: 39 };
    pub const E2: Self = Self { midi: 40 };
    pub const F2: Self = Self { midi: 41 };
    pub const FS2: Self = Self { midi: 42 };
    pub const G2: Self = Self { midi: 43 };
    pub const GS2: Self = Self { midi: 44 };
    pub const A2: Self = Self { midi: 45 };
    pub const AS2: Self = Self { midi: 46 };
    pub const B2: Self = Self { midi: 47 };

    pub const C3: Self = Self { midi: 48 };
    pub const CS3: Self = Self { midi: 49 };
    pub const D3: Self = Self { midi: 50 };
    pub const DS3: Self = Self { midi: 51 };
    pub const E3: Self = Self { midi: 52 };
    pub const F3: Self = Self { midi: 53 };
    pub const FS3: Self = Self { midi: 54 };
    pub const G3: Self = Self { midi: 55 };
    pub const GS3: Self = Self { midi: 56 };
    pub const A3: Self = Self { midi: 57 };
    pub const AS3: Self = Self { midi: 58 };
    pub const B3: Self = Self { midi: 59 };

    pub const C4: Self = Self { midi: 60 };
    pub const CS4: Self = Self { midi: 61 };
    pub const D4: Self = Self { midi: 62 };
    pub const DS4: Self = Self { midi: 63 };
    pub const E4: Self = Self { midi: 64 };
    pub const F4: Self = Self { midi: 65 };
    pub const FS4: Self = Self { midi: 66 };
    pub const G4: Self = Self { midi: 67 };
    pub const GS4: Self = Self { midi: 68 };
    pub const A4: Self = Self { midi: 69 };
    pub const AS4: Self = Self { midi: 70 };
    pub const B4: Self = Self { midi: 71 };

    pub const C5: Self = Self { midi: 72 };
    pub const CS5: Self = Self { midi: 73 };
    pub const D5: Self = Self { midi: 74 };
    pub const DS5: Self = Self { midi: 75 };
    pub const E5: Self = Self { midi: 76 };
    pub const F5: Self = Self { midi: 77 };
    pub const FS5: Self = Self { midi: 78 };
    pub const G5: Self = Self { midi: 79 };
    pub const GS5: Self = Self { midi: 80 };
    pub const A5: Self = Self { midi: 81 };
    pub const AS5: Self = Self { midi: 82 };
    pub const B5: Self = Self { midi: 83 };

    pub const C6: Self = Self { midi: 84 };
    pub const CS6: Self = Self { midi: 85 };
    pub const D6: Self = Self { midi: 86 };
    pub const DS6: Self = Self { midi: 87 };
    pub const E6: Self = Self { midi: 88 };
    pub const F6: Self = Self { midi: 89 };
    pub const FS6: Self = Self { midi: 90 };
    pub const G6: Self = Self { midi: 91 };
    pub const GS6: Self = Self { midi: 92 };
    pub const A6: Self = Self { midi: 93 };
    pub const AS6: Self = Self { midi: 94 };
    pub const B6: Self = Self { midi: 95 };

    pub const C7: Self = Self { midi: 96 };

    /// 音名とオクターブ番号（`C-1` = 0、`G9` = 127）からノートを構築します。
    pub const fn create(name: NoteName, octave: i8) -> Result<Self, SynthError> {
        let oct = (octave as i32).saturating_add(1);
        let midi = oct
            .saturating_mul(12)
            .saturating_add(name.semitone_offset());
        if midi < 0 || midi > (MAX_MIDI_NOTE as i32) {
            return Err(SynthError::from_kind(SynthErrorKind::InvalidNote));
        }
        Ok(Self { midi: midi as u8 })
    }

    /// MIDI ノート番号（`0..=127`）からノートを構築します。
    pub const fn from_midi(midi_note: u8) -> Result<Self, SynthError> {
        if midi_note > MAX_MIDI_NOTE {
            return Err(SynthError::from_kind(SynthErrorKind::InvalidNote));
        }
        Ok(Self { midi: midi_note })
    }

    /// MIDI ノート番号（`0..=127`）を返します。
    pub const fn midi_number(self) -> u8 {
        self.midi
    }

    /// オクターブ番号（`-1..=9`）を返します。
    pub const fn octave(self) -> i8 {
        ((self.midi / 12) as i8).saturating_sub(1)
    }

    /// 音名を返します。
    pub const fn name(self) -> NoteName {
        NoteName::from_semitone(self.midi)
    }

    /// 3 環境 0 ULP 決定論の周波数（Hz）を返します。
    pub fn to_hz(self) -> f32 {
        midi_to_hz_unchecked(self.midi)
    }
}

/// 音程を周波数（Hz）・MIDI ノート・セント付き MIDI・音階ノートで統一表現する型です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pitch {
    Hz(f32),
    Midi(u8),
    MidiCents { midi: u8, cents: i16 },
    Note(Note),
}

impl Pitch {
    /// 周波数（Hz）指定の音程を生成します（検証は `to_hz()` や発音時に実行）。
    pub const fn hz(freq_hz: f32) -> Self {
        Self::Hz(freq_hz)
    }

    /// MIDI ノート番号（`0..=127`）指定の音程を生成します。
    pub const fn midi(midi_note: u8) -> Self {
        Self::Midi(midi_note)
    }

    /// MIDI ノート番号とセント偏差（`-1200..=1200`）指定の音程を生成します。
    pub const fn midi_cents(midi_note: u8, cents: i16) -> Self {
        Self::MidiCents {
            midi: midi_note,
            cents,
        }
    }

    /// 検証済み `Note` 指定の音程を生成します。
    pub const fn note(note: Note) -> Self {
        Self::Note(note)
    }

    /// 音程を検証し、3 環境 0 ULP 決定論の周波数（Hz）へ変換します。
    pub fn to_hz(self) -> Result<f32, SynthError> {
        match self {
            Self::Hz(freq_hz) => {
                if !freq_hz.is_finite() || freq_hz < MIN_PITCH_HZ || freq_hz > MAX_PITCH_HZ {
                    return Err(SynthError::from_kind(SynthErrorKind::InvalidFrequency));
                }
                Ok(freq_hz)
            }
            Self::Midi(midi_note) => midi_to_hz(midi_note),
            Self::MidiCents { midi, cents } => midi_cents_to_hz(midi, cents),
            Self::Note(note) => Ok(note.to_hz()),
        }
    }
}

fn midi_to_hz_unchecked(midi_note: u8) -> f32 {
    let diff = (midi_note as i32).saturating_sub(69);
    440.0f32 * MathF::exp2((diff as f32) / 12.0f32)
}

/// MIDI ノート番号（`0..=127`）を周波数（Hz）へ決定論変換します（`A4` = 69 = 440.0 Hz）。
pub fn midi_to_hz(midi_note: u8) -> Result<f32, SynthError> {
    if midi_note > MAX_MIDI_NOTE {
        return Err(SynthError::from_kind(SynthErrorKind::InvalidNote));
    }
    Ok(midi_to_hz_unchecked(midi_note))
}

/// MIDI ノート番号とセント偏差（`-1200..=1200`）を周波数（Hz）へ決定論変換します。
pub fn midi_cents_to_hz(midi_note: u8, cents: i16) -> Result<f32, SynthError> {
    if midi_note > MAX_MIDI_NOTE {
        return Err(SynthError::from_kind(SynthErrorKind::InvalidNote));
    }
    if cents < -MAX_ABS_CENTS || cents > MAX_ABS_CENTS {
        return Err(SynthError::new(
            SynthErrorKind::InvalidParameter,
            "セント偏差は -1200〜1200 の範囲で指定してください",
        ));
    }
    if cents == 0 {
        return Ok(midi_to_hz_unchecked(midi_note));
    }
    let total_cents = (midi_note as i32)
        .saturating_sub(69)
        .saturating_mul(100)
        .saturating_add(cents as i32);
    Ok(440.0f32 * MathF::exp2((total_cents as f32) / 1200.0f32))
}
