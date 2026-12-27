use core::fmt;

use crate::error::{SynthError, SynthErrorKind};

/// MML パーサおよびシーケンサのリソース上限設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SequencerQuota {
    max_mml_source_bytes: usize,
    max_sequencer_tracks: usize,
    max_events_per_track: usize,
    max_mml_loop_depth: usize,
    max_mml_loop_iterations: u32,
}

impl Default for SequencerQuota {
    fn default() -> Self {
        Self::new()
    }
}

impl SequencerQuota {
    /// 既定の上限値（256 KiB / 16 トラック / 65,536 イベント / 深さ 8 / 反復 256）で構築します。
    pub const fn new() -> Self {
        Self {
            max_mml_source_bytes: 262_144,
            max_sequencer_tracks: 16,
            max_events_per_track: 65_536,
            max_mml_loop_depth: 8,
            max_mml_loop_iterations: 256,
        }
    }

    /// MML ソースの最大バイト数を設定します。
    pub const fn with_max_mml_source_bytes(mut self, max_mml_source_bytes: usize) -> Self {
        self.max_mml_source_bytes = max_mml_source_bytes;
        self
    }

    /// シーケンサの最大トラック数を設定します。
    pub const fn with_max_sequencer_tracks(mut self, max_sequencer_tracks: usize) -> Self {
        self.max_sequencer_tracks = max_sequencer_tracks;
        self
    }

    /// 単一トラックあたりの最大イベント数を設定します。
    pub const fn with_max_events_per_track(mut self, max_events_per_track: usize) -> Self {
        self.max_events_per_track = max_events_per_track;
        self
    }

    /// MML リピート構文の最大ネスト深さを設定します。
    pub const fn with_max_mml_loop_depth(mut self, max_mml_loop_depth: usize) -> Self {
        self.max_mml_loop_depth = max_mml_loop_depth;
        self
    }

    /// 単一 MML リピート構文の最大反復回数を設定します。
    pub const fn with_max_mml_loop_iterations(mut self, max_mml_loop_iterations: u32) -> Self {
        self.max_mml_loop_iterations = max_mml_loop_iterations;
        self
    }

    /// MML ソースの最大バイト数を返します。
    pub const fn max_mml_source_bytes(&self) -> usize {
        self.max_mml_source_bytes
    }

    /// シーケンサの最大トラック数を返します。
    pub const fn max_sequencer_tracks(&self) -> usize {
        self.max_sequencer_tracks
    }

    /// 単一トラックあたりの最大イベント数を返します。
    pub const fn max_events_per_track(&self) -> usize {
        self.max_events_per_track
    }

    /// MML リピート構文の最大ネスト深さを返します。
    pub const fn max_mml_loop_depth(&self) -> usize {
        self.max_mml_loop_depth
    }

    /// 単一 MML リピート構文の最大反復回数を返します。
    pub const fn max_mml_loop_iterations(&self) -> u32 {
        self.max_mml_loop_iterations
    }
}

/// MML 構文解析およびスコア構築時のエラー種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MmlErrorKind {
    ArithmeticOverflow,
    DuplicateMasterLoopPoint,
    EmptySource,
    EmptyTuplet,
    InvalidNoteLength,
    InvalidNumber,
    InvalidOctave,
    InvalidParameter,
    InvalidTempo,
    LoopDepthExceeded,
    LoopIterationsExceeded,
    SourceTooLarge,
    TooManyEvents,
    TooManyTracks,
    UnclosedRepeatBracket,
    UnclosedTuplet,
    UnexpectedByte,
    UnknownTrackHeader,
    UnmatchedRepeatEnd,
}

impl MmlErrorKind {
    /// エラー種別の既定の日本語メッセージを返します。
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::ArithmeticOverflow => "MML コンパイル時の数値計算で桁あふれが発生しました",
            Self::DuplicateMasterLoopPoint => {
                "同一トラック内にマスターループ記号が複数指定されました"
            }
            Self::EmptySource => "MML ソースまたは楽曲イベントが空です",
            Self::EmptyTuplet => "空の連符ブロックは指定できません",
            Self::InvalidNoteLength => "音長指定が不正です",
            Self::InvalidNumber => "数値リテラルが不正です",
            Self::InvalidOctave => "オクターブ指定が有効範囲（0〜8）外です",
            Self::InvalidParameter => "MML コマンドのパラメータが不正です",
            Self::InvalidTempo => "テンポ指定が有効範囲（20〜600 BPM）外です",
            Self::LoopDepthExceeded => "リピート構文のネスト深さがクォータ上限を超過しました",
            Self::LoopIterationsExceeded => "リピート反復回数がクォータ上限を超過しました",
            Self::SourceTooLarge => "MML ソースサイズがクォータ上限を超過しました",
            Self::TooManyEvents => "トラックあたりのイベント数がクォータ上限を超過しました",
            Self::TooManyTracks => "トラック数がクォータ上限を超過しました",
            Self::UnclosedRepeatBracket => "リピート括弧が閉じられていません",
            Self::UnclosedTuplet => "連符括弧が閉じられていません",
            Self::UnexpectedByte => "予期しない文字が検出されました",
            Self::UnknownTrackHeader => "未知のトラックヘッダが指定されました",
            Self::UnmatchedRepeatEnd => "対応する開始括弧のないリピート終端記号があります",
        }
    }

    /// クォータ上限超過系のエラーかどうかを返します。
    pub const fn is_limit_exceeded(self) -> bool {
        matches!(
            self,
            Self::SourceTooLarge
                | Self::TooManyTracks
                | Self::TooManyEvents
                | Self::LoopDepthExceeded
                | Self::LoopIterationsExceeded
        )
    }
}

impl fmt::Display for MmlErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.default_message())
    }
}

/// 位置情報付きの MML 構文解析・コンパイルエラーです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MmlParseError {
    pub kind: MmlErrorKind,
    pub track_index: usize,
    pub line: u32,
    pub column: u32,
    pub byte_offset: usize,
}

impl MmlParseError {
    /// 位置情報付きエラー値を構築します。
    pub const fn new(
        kind: MmlErrorKind,
        track_index: usize,
        line: u32,
        column: u32,
        byte_offset: usize,
    ) -> Self {
        Self {
            kind,
            track_index,
            line,
            column,
            byte_offset,
        }
    }

    /// エラー種別を返します。
    pub const fn kind(&self) -> MmlErrorKind {
        self.kind
    }

    /// 発生トラック番号を返します。
    pub const fn track_index(&self) -> usize {
        self.track_index
    }

    /// 1 始まりの行番号を返します。
    pub const fn line(&self) -> u32 {
        self.line
    }

    /// 1 始まりの列番号を返します。
    pub const fn column(&self) -> u32 {
        self.column
    }

    /// 0 始まりのバイトオフセットを返します。
    pub const fn byte_offset(&self) -> usize {
        self.byte_offset
    }

    /// クォータ上限超過エラーかどうかを返します。
    pub const fn is_limit_exceeded(&self) -> bool {
        self.kind.is_limit_exceeded()
    }

    /// `SynthError` へ変換します。
    pub const fn to_synth_error(self) -> SynthError {
        let sk = if self.kind.is_limit_exceeded() {
            SynthErrorKind::SequencerLimitExceeded
        } else {
            SynthErrorKind::MmlSyntaxError
        };
        SynthError::new(sk, self.kind.default_message())
    }
}

impl fmt::Display for MmlParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (track={}, line={}, column={}, offset={})",
            self.kind.default_message(),
            self.track_index,
            self.line,
            self.column,
            self.byte_offset
        )
    }
}
