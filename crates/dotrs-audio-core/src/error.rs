use core::fmt;

/// オーディオ処理のエラー種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioErrorKind {
    ArithmeticOverflow,
    BackendUnavailable,
    BufferFull,
    DeviceInUse,
    DeviceNotFound,
    DeviceUnavailable,
    ExclusiveModeUnavailable,
    InvalidBufferFrames,
    InvalidChannelCount,
    InvalidDataLength,
    InvalidFrequency,
    InvalidNote,
    InvalidParameter,
    InvalidSampleRate,
    IoError,
    MmlSyntaxError,
    QuotaExceeded,
    SequencerLimitExceeded,
    StreamClosed,
    StreamDisconnected,
    UnsupportedFormat,
}

impl AudioErrorKind {
    /// エラー種別の既定の日本語メッセージを返します。
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::ArithmeticOverflow => "オーディオサイズ計算で桁あふれが発生しました",
            Self::BackendUnavailable => "要求されたオーディオバックエンドは利用できません",
            Self::BufferFull => "リングバッファが満杯です",
            Self::DeviceInUse => "オーディオデバイスが他のプロセスまたは排他セッションで使用中です",
            Self::DeviceNotFound => "指定されたオーディオデバイスが見つかりません",
            Self::DeviceUnavailable => "オーディオ出力デバイスが利用できません",
            Self::ExclusiveModeUnavailable => {
                "排他モードでのオーディオデバイス利用が許可されていません"
            }
            Self::InvalidBufferFrames => "バッファフレーム数が不正です",
            Self::InvalidChannelCount => "チャンネル数が不正です",
            Self::InvalidDataLength => "サンプルデータ長がチャンネル数の倍数ではありません",
            Self::InvalidFrequency => "周波数が不正です",
            Self::InvalidNote => "音階ノート指定が不正です",
            Self::InvalidParameter => "パラメータ指定が不正です",
            Self::InvalidSampleRate => "サンプルレートが不正です",
            Self::IoError => "入出力処理に失敗しました",
            Self::MmlSyntaxError => "MML 構文解析エラーが発生しました",
            Self::QuotaExceeded => "設定されたリソース上限クォータを超過しました",
            Self::SequencerLimitExceeded => "シーケンサの上限設定を超過しました",
            Self::StreamClosed => "オーディオストリームは既に閉じられています",
            Self::StreamDisconnected => "オーディオストリームが切断されています",
            Self::UnsupportedFormat => "サポートされていないオーディオ形式です",
        }
    }
}

impl fmt::Display for AudioErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.default_message())
    }
}

/// オーディオ処理が返すエラー値です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioError {
    kind: AudioErrorKind,
    message: &'static str,
}

impl AudioError {
    /// 種別と詳細メッセージからエラー値を構築します。
    pub const fn new(kind: AudioErrorKind, message: &'static str) -> Self {
        Self { kind, message }
    }

    /// 種別に対応する既定メッセージでエラー値を構築します。
    pub const fn from_kind(kind: AudioErrorKind) -> Self {
        Self {
            kind,
            message: kind.default_message(),
        }
    }

    /// エラー種別を返します。
    pub const fn kind(&self) -> AudioErrorKind {
        self.kind
    }

    /// エラーメッセージを返します。
    pub const fn message(&self) -> &'static str {
        self.message
    }
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}
