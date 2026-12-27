use core::fmt;

/// コーデック処理で発生するエラー種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodecErrorKind {
    AlreadyFinalized,
    ArithmeticOverflow,
    ChecksumMismatch,
    ContainerSizeOverflow,
    CorruptData,
    CorruptHeader,
    InvalidBitsPerSample,
    InvalidBlockAlign,
    InvalidChannelCount,
    InvalidDataLength,
    InvalidMagic,
    InvalidParameter,
    InvalidSampleRate,
    IoError,
    NotFinalized,
    QuotaExceeded,
    SeekOutOfRange,
    SeekUnsupported,
    UnexpectedEof,
    UnsupportedContainer,
    UnsupportedEncoding,
}

impl CodecErrorKind {
    /// エラー種別に対応する既定の日本語メッセージを返します。
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::AlreadyFinalized => "エンコーダはすでに確定済みです",
            Self::ArithmeticOverflow => "コーデックのサイズ計算で桁あふれが発生しました",
            Self::ChecksumMismatch => {
                "オーディオストリームのチェックサムまたは整合性ハッシュが一致しません"
            }
            Self::ContainerSizeOverflow => "コンテナ形式が表現できるサイズ上限を超過しました",
            Self::CorruptData => "オーディオストリームのデータ部が破損しています",
            Self::CorruptHeader => "オーディオコンテナのヘッダが破損しています",
            Self::InvalidBitsPerSample => "ビット深度の指定が不正です",
            Self::InvalidBlockAlign => "ブロック境界サイズ（block_align）が不正です",
            Self::InvalidChannelCount => "チャンネル数が不正です",
            Self::InvalidDataLength => "サンプルデータ長がチャンネル数の倍数ではありません",
            Self::InvalidMagic => "コンテナのマジックバイトが認識できません",
            Self::InvalidParameter => "コーデックパラメータが不正です",
            Self::InvalidSampleRate => "サンプルレートが不正です",
            Self::IoError => "コーデック入出力処理に失敗しました",
            Self::NotFinalized => "エンコーダはまだ確定されていません",
            Self::QuotaExceeded => "コーデックのリソース上限クォータを超過しました",
            Self::SeekOutOfRange => "シーク位置がストリーム範囲外です",
            Self::SeekUnsupported => "このストリームはシークに対応していません",
            Self::UnexpectedEof => "必要なデータを読み取る前に終端へ到達しました",
            Self::UnsupportedContainer => "このコンテナ形式のデコード・エンコードは未対応です",
            Self::UnsupportedEncoding => "このサンプル符号化形式は未対応です",
        }
    }
}

impl fmt::Display for CodecErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.default_message())
    }
}

/// コーデック処理が返すエラー値です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CodecError {
    kind: CodecErrorKind,
    message: &'static str,
}

impl CodecError {
    /// 種別と詳細メッセージからエラー値を構築します。
    pub const fn new(kind: CodecErrorKind, message: &'static str) -> Self {
        Self { kind, message }
    }

    /// 種別の既定メッセージでエラー値を構築します。
    pub const fn from_kind(kind: CodecErrorKind) -> Self {
        Self {
            kind,
            message: kind.default_message(),
        }
    }

    /// エラー種別を返します。
    pub const fn kind(&self) -> CodecErrorKind {
        self.kind
    }

    /// 日本語エラーメッセージを返します。
    pub const fn message(&self) -> &'static str {
        self.message
    }
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

/// コーデック処理の結果型です。
pub type CodecResult<T> = Result<T, CodecError>;
