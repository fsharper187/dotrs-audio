use crate::quota::CodecQuota;

/// オーディオコンテナ形式の識別子です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContainerFormat {
    Aifc,
    Aiff,
    Au,
    Caf,
    Flac,
    IsoBmff,
    Mp3,
    Ogg,
    Qoa,
    Rf64,
    Smf,
    Unknown,
    Wav,
    WavPack,
    Wave64,
}

impl ContainerFormat {
    /// このコンテナが WAV 系（WAV / RF64 / Wave64）であるかを返します。
    pub const fn is_wave_family(self) -> bool {
        matches!(self, Self::Wav | Self::Rf64 | Self::Wave64)
    }

    /// このコンテナが AIFF 系（AIFF / AIFF-C）であるかを返します。
    pub const fn is_aiff_family(self) -> bool {
        matches!(self, Self::Aiff | Self::Aifc)
    }

    /// 形式名を返します。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aifc => "AIFF-C",
            Self::Aiff => "AIFF",
            Self::Au => "AU",
            Self::Caf => "CAF",
            Self::Flac => "FLAC",
            Self::IsoBmff => "ISO-BMFF",
            Self::Mp3 => "MP3",
            Self::Ogg => "Ogg",
            Self::Qoa => "QOA",
            Self::Rf64 => "RF64",
            Self::Smf => "SMF",
            Self::Unknown => "Unknown",
            Self::Wav => "WAV",
            Self::WavPack => "WavPack",
            Self::Wave64 => "Wave64",
        }
    }
}

/// ストリームで扱うサンプル符号化形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaveSampleEncoding {
    Alac,
    Flac,
    G711ALaw,
    G711MuLaw,
    IeeeFloat32Be,
    IeeeFloat32Le,
    IeeeFloat64Be,
    IeeeFloat64Le,
    Ima4Adpcm,
    ImaAdpcm,
    LpcmI8,
    LpcmI16Be,
    LpcmI16Le,
    LpcmI24Be,
    LpcmI24Le,
    LpcmI32Be,
    LpcmI32Le,
    LpcmU8,
    Mp3,
    MsAdpcm,
    Opus,
    Qoa,
    Smf,
    Vorbis,
    WavPack,
}

impl WaveSampleEncoding {
    /// WAV / RF64 / Wave64 コンテナでサポートされる符号化形式かどうかを返します。
    pub const fn is_wav_supported(self) -> bool {
        matches!(
            self,
            Self::LpcmU8
                | Self::LpcmI16Le
                | Self::LpcmI24Le
                | Self::LpcmI32Le
                | Self::IeeeFloat32Le
                | Self::IeeeFloat64Le
                | Self::G711ALaw
                | Self::G711MuLaw
                | Self::ImaAdpcm
                | Self::MsAdpcm
        )
    }

    /// WAVE `wFormatTag` 値を返します（非 WAV 固有形式は `0`）。
    pub const fn format_tag(self) -> u16 {
        match self {
            Self::LpcmU8 | Self::LpcmI16Le | Self::LpcmI24Le | Self::LpcmI32Le => 0x0001,
            Self::MsAdpcm => 0x0002,
            Self::IeeeFloat32Le | Self::IeeeFloat64Le => 0x0003,
            Self::G711ALaw => 0x0006,
            Self::G711MuLaw => 0x0007,
            Self::ImaAdpcm => 0x0011,
            Self::Alac
            | Self::LpcmI8
            | Self::LpcmI16Be
            | Self::LpcmI24Be
            | Self::LpcmI32Be
            | Self::IeeeFloat32Be
            | Self::IeeeFloat64Be
            | Self::Ima4Adpcm
            | Self::Flac
            | Self::Mp3
            | Self::Opus
            | Self::Qoa
            | Self::Smf
            | Self::Vorbis
            | Self::WavPack => 0,
        }
    }

    /// 既定の 1 サンプルあたりビット深度を返します。
    pub const fn bits_per_sample(self) -> u16 {
        match self {
            Self::LpcmU8 | Self::LpcmI8 | Self::G711ALaw | Self::G711MuLaw => 8,
            Self::Alac
            | Self::LpcmI16Le
            | Self::LpcmI16Be
            | Self::Flac
            | Self::Qoa
            | Self::WavPack => 16,
            Self::LpcmI24Le | Self::LpcmI24Be => 24,
            Self::LpcmI32Le
            | Self::LpcmI32Be
            | Self::IeeeFloat32Le
            | Self::IeeeFloat32Be
            | Self::Mp3
            | Self::Opus
            | Self::Smf
            | Self::Vorbis => 32,
            Self::IeeeFloat64Le | Self::IeeeFloat64Be => 64,
            Self::ImaAdpcm | Self::Ima4Adpcm | Self::MsAdpcm => 4,
        }
    }

    /// 非圧縮 LPCM 形式かどうかを返します。
    pub const fn is_lpcm(self) -> bool {
        matches!(
            self,
            Self::LpcmU8
                | Self::LpcmI8
                | Self::LpcmI16Le
                | Self::LpcmI16Be
                | Self::LpcmI24Le
                | Self::LpcmI24Be
                | Self::LpcmI32Le
                | Self::LpcmI32Be
        )
    }

    /// ブロック圧縮 ADPCM 形式かどうかを返します。
    pub const fn is_adpcm(self) -> bool {
        matches!(self, Self::ImaAdpcm | Self::Ima4Adpcm | Self::MsAdpcm)
    }

    /// 標準で `fact` チャンクを付与すべき形式かを返します。
    pub const fn requires_fact_chunk(self) -> bool {
        !self.is_lpcm()
    }

    /// 非 ADPCM 形式の 1 サンプルあたりバイト数を返します（ADPCM は `None`）。
    pub const fn fixed_bytes_per_sample(self) -> Option<usize> {
        match self {
            Self::LpcmU8 | Self::LpcmI8 | Self::G711ALaw | Self::G711MuLaw => Some(1),
            Self::LpcmI16Le | Self::LpcmI16Be => Some(2),
            Self::LpcmI24Le | Self::LpcmI24Be => Some(3),
            Self::LpcmI32Le | Self::LpcmI32Be | Self::IeeeFloat32Le | Self::IeeeFloat32Be => {
                Some(4)
            }
            Self::IeeeFloat64Le | Self::IeeeFloat64Be => Some(8),
            Self::Alac
            | Self::ImaAdpcm
            | Self::Ima4Adpcm
            | Self::MsAdpcm
            | Self::Flac
            | Self::Mp3
            | Self::Opus
            | Self::Qoa
            | Self::Smf
            | Self::Vorbis
            | Self::WavPack => None,
        }
    }
}

/// AIFF / AIFF-C エンコーダの出力コンテナモードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AiffContainerMode {
    /// 圧縮タイプ付きの `AIFC`（`FVER` チャンク付き）で出力します。
    Aifc,
    /// 標準非圧縮 `AIFF` で出力します（非圧縮 BE LPCM 以外は `Err`）。
    Aiff,
    /// 非圧縮 BE LPCM は `AIFF`、それ以外は自動的に `AIFC` で出力します。
    Auto,
}

/// AIFF / AIFF-C で対応する全サンプル符号化形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AiffSampleEncoding {
    G711ALaw,
    G711MuLaw,
    IeeeFloat32Be,
    IeeeFloat64Be,
    Ima4Adpcm,
    LpcmI8,
    LpcmI16Be,
    LpcmI16Le,
    LpcmI24Be,
    LpcmI24Le,
    LpcmI32Be,
    LpcmI32Le,
    LpcmU8,
}

impl AiffSampleEncoding {
    /// 共通 `WaveSampleEncoding` へ変換します。
    pub const fn to_wave_encoding(self) -> WaveSampleEncoding {
        match self {
            Self::G711ALaw => WaveSampleEncoding::G711ALaw,
            Self::G711MuLaw => WaveSampleEncoding::G711MuLaw,
            Self::IeeeFloat32Be => WaveSampleEncoding::IeeeFloat32Be,
            Self::IeeeFloat64Be => WaveSampleEncoding::IeeeFloat64Be,
            Self::Ima4Adpcm => WaveSampleEncoding::Ima4Adpcm,
            Self::LpcmI8 => WaveSampleEncoding::LpcmI8,
            Self::LpcmI16Be => WaveSampleEncoding::LpcmI16Be,
            Self::LpcmI16Le => WaveSampleEncoding::LpcmI16Le,
            Self::LpcmI24Be => WaveSampleEncoding::LpcmI24Be,
            Self::LpcmI24Le => WaveSampleEncoding::LpcmI24Le,
            Self::LpcmI32Be => WaveSampleEncoding::LpcmI32Be,
            Self::LpcmI32Le => WaveSampleEncoding::LpcmI32Le,
            Self::LpcmU8 => WaveSampleEncoding::LpcmU8,
        }
    }

    /// 共通 `WaveSampleEncoding` から AIFF 対応形式へ変換します。
    pub const fn from_wave_encoding(enc: WaveSampleEncoding) -> Option<Self> {
        match enc {
            WaveSampleEncoding::G711ALaw => Some(Self::G711ALaw),
            WaveSampleEncoding::G711MuLaw => Some(Self::G711MuLaw),
            WaveSampleEncoding::IeeeFloat32Be => Some(Self::IeeeFloat32Be),
            WaveSampleEncoding::IeeeFloat64Be => Some(Self::IeeeFloat64Be),
            WaveSampleEncoding::Ima4Adpcm => Some(Self::Ima4Adpcm),
            WaveSampleEncoding::LpcmI8 => Some(Self::LpcmI8),
            WaveSampleEncoding::LpcmI16Be => Some(Self::LpcmI16Be),
            WaveSampleEncoding::LpcmI16Le => Some(Self::LpcmI16Le),
            WaveSampleEncoding::LpcmI24Be => Some(Self::LpcmI24Be),
            WaveSampleEncoding::LpcmI24Le => Some(Self::LpcmI24Le),
            WaveSampleEncoding::LpcmI32Be => Some(Self::LpcmI32Be),
            WaveSampleEncoding::LpcmI32Le => Some(Self::LpcmI32Le),
            WaveSampleEncoding::LpcmU8 => Some(Self::LpcmU8),
            WaveSampleEncoding::Alac
            | WaveSampleEncoding::Flac
            | WaveSampleEncoding::Mp3
            | WaveSampleEncoding::IeeeFloat32Le
            | WaveSampleEncoding::IeeeFloat64Le
            | WaveSampleEncoding::ImaAdpcm
            | WaveSampleEncoding::MsAdpcm
            | WaveSampleEncoding::Opus
            | WaveSampleEncoding::Qoa
            | WaveSampleEncoding::Smf
            | WaveSampleEncoding::Vorbis
            | WaveSampleEncoding::WavPack => None,
        }
    }

    /// 標準 `AIFF` コンテナにそのまま格納できる非圧縮 BE LPCM かどうかを返します。
    pub const fn is_uncompressed_be_lpcm(self) -> bool {
        matches!(
            self,
            Self::LpcmI8 | Self::LpcmI16Be | Self::LpcmI24Be | Self::LpcmI32Be
        )
    }

    /// `AIFC` 書き出し時の既定 FourCC 圧縮識別子を返します。
    pub const fn default_aifc_fourcc(self) -> [u8; 4] {
        match self {
            Self::LpcmI8 | Self::LpcmI16Be | Self::LpcmI24Be | Self::LpcmI32Be => *b"NONE",
            Self::LpcmI16Le | Self::LpcmI24Le | Self::LpcmI32Le => *b"sowt",
            Self::LpcmU8 => *b"raw ",
            Self::IeeeFloat32Be => *b"fl32",
            Self::IeeeFloat64Be => *b"fl64",
            Self::G711MuLaw => *b"ulaw",
            Self::G711ALaw => *b"alaw",
            Self::Ima4Adpcm => *b"ima4",
        }
    }

    /// `COMM.sampleSize` に書き出すビット深度を返します。
    pub const fn comm_sample_size(self) -> i16 {
        match self {
            Self::LpcmI8 | Self::LpcmU8 | Self::G711ALaw | Self::G711MuLaw => 8,
            Self::LpcmI16Be | Self::LpcmI16Le | Self::Ima4Adpcm => 16,
            Self::LpcmI24Be | Self::LpcmI24Le => 24,
            Self::LpcmI32Be | Self::LpcmI32Le | Self::IeeeFloat32Be => 32,
            Self::IeeeFloat64Be => 64,
        }
    }

    /// `AIFC` の `COMM.compressionName` 既定 Pascal 文字列本文を返します。
    pub const fn default_compression_name(self) -> &'static [u8] {
        match self {
            Self::LpcmI8 | Self::LpcmI16Be | Self::LpcmI24Be | Self::LpcmI32Be => b"not compressed",
            Self::LpcmI16Le | Self::LpcmI24Le | Self::LpcmI32Le => b"Signed LE PCM",
            Self::LpcmU8 => b"Unsigned 8-bit PCM",
            Self::IeeeFloat32Be => b"32-bit floating point",
            Self::IeeeFloat64Be => b"64-bit floating point",
            Self::G711MuLaw => b"mu-Law 2:1",
            Self::G711ALaw => b"A-Law 2:1",
            Self::Ima4Adpcm => b"IMA 4:1",
        }
    }
}

/// Sun Microsystems / NeXT `.au` / `.snd` で対応する標準 8 符号化形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuSampleEncoding {
    G711ALaw,
    G711MuLaw,
    IeeeFloat32Be,
    IeeeFloat64Be,
    LpcmI8,
    LpcmI16Be,
    LpcmI24Be,
    LpcmI32Be,
}

impl AuSampleEncoding {
    /// AU ヘッダの `encoding` コード値を返します。
    pub const fn code(self) -> u32 {
        match self {
            Self::G711MuLaw => 1,
            Self::LpcmI8 => 2,
            Self::LpcmI16Be => 3,
            Self::LpcmI24Be => 4,
            Self::LpcmI32Be => 5,
            Self::IeeeFloat32Be => 6,
            Self::IeeeFloat64Be => 7,
            Self::G711ALaw => 27,
        }
    }

    /// AU ヘッダの `encoding` コード値から列挙値へ変換します。
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::G711MuLaw),
            2 => Some(Self::LpcmI8),
            3 => Some(Self::LpcmI16Be),
            4 => Some(Self::LpcmI24Be),
            5 => Some(Self::LpcmI32Be),
            6 => Some(Self::IeeeFloat32Be),
            7 => Some(Self::IeeeFloat64Be),
            27 => Some(Self::G711ALaw),
            _ => None,
        }
    }

    /// 1 サンプルあたりのバイト数を返します。
    pub const fn bytes_per_sample(self) -> u32 {
        match self {
            Self::G711MuLaw | Self::G711ALaw | Self::LpcmI8 => 1,
            Self::LpcmI16Be => 2,
            Self::LpcmI24Be => 3,
            Self::LpcmI32Be | Self::IeeeFloat32Be => 4,
            Self::IeeeFloat64Be => 8,
        }
    }

    /// 1 サンプルあたりのビット深度を返します。
    pub const fn bits_per_sample(self) -> u16 {
        (self.bytes_per_sample() * 8) as u16
    }

    /// 共通 `WaveSampleEncoding` へ変換します。
    pub const fn to_wave_encoding(self) -> WaveSampleEncoding {
        match self {
            Self::G711ALaw => WaveSampleEncoding::G711ALaw,
            Self::G711MuLaw => WaveSampleEncoding::G711MuLaw,
            Self::IeeeFloat32Be => WaveSampleEncoding::IeeeFloat32Be,
            Self::IeeeFloat64Be => WaveSampleEncoding::IeeeFloat64Be,
            Self::LpcmI8 => WaveSampleEncoding::LpcmI8,
            Self::LpcmI16Be => WaveSampleEncoding::LpcmI16Be,
            Self::LpcmI24Be => WaveSampleEncoding::LpcmI24Be,
            Self::LpcmI32Be => WaveSampleEncoding::LpcmI32Be,
        }
    }

    /// 共通 `WaveSampleEncoding` から AU 対応形式へ変換します。
    pub const fn from_wave_encoding(enc: WaveSampleEncoding) -> Option<Self> {
        match enc {
            WaveSampleEncoding::G711ALaw => Some(Self::G711ALaw),
            WaveSampleEncoding::G711MuLaw => Some(Self::G711MuLaw),
            WaveSampleEncoding::IeeeFloat32Be => Some(Self::IeeeFloat32Be),
            WaveSampleEncoding::IeeeFloat64Be => Some(Self::IeeeFloat64Be),
            WaveSampleEncoding::LpcmI8 => Some(Self::LpcmI8),
            WaveSampleEncoding::LpcmI16Be => Some(Self::LpcmI16Be),
            WaveSampleEncoding::LpcmI24Be => Some(Self::LpcmI24Be),
            WaveSampleEncoding::LpcmI32Be => Some(Self::LpcmI32Be),
            _ => None,
        }
    }
}

/// ストリームのフォーマット・フレーム数メタ情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioStreamInfo {
    pub container: ContainerFormat,
    pub encoding: WaveSampleEncoding,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub valid_bits_per_sample: u16,
    pub channel_mask: u32,
    pub block_align: u32,
    pub samples_per_block: u32,
    pub total_frames: Option<u64>,
    pub data_byte_len: u64,
    pub is_extensible: bool,
}

impl AudioStreamInfo {
    /// チャンネル数に応じた既定のスピーカー配置マスクを返します。
    pub const fn default_channel_mask(channels: u16) -> u32 {
        match channels {
            1 => 0x0000_0004,
            2 => 0x0000_0003,
            3 => 0x0000_0007,
            4 => 0x0000_0033,
            5 => 0x0000_0037,
            6 => 0x0000_003F,
            7 => 0x0000_013F,
            8 => 0x0000_063F,
            _ => 0,
        }
    }
}

/// WAV 系エンコーダの出力コンテナモードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WavContainerMode {
    /// 4 GiB 未満は標準 RIFF WAVE、以上到達時は RF64 + `ds64` へ自動昇格します。
    AutoRf64,
    /// 最初から RF64 + `ds64` 形式で出力します。
    Rf64,
    /// 標準 RIFF WAVE 固定（32-bit 上限超過時は `ContainerSizeOverflow`）。
    Wav,
    /// Sony Wave64（`.w64`）形式で出力します。
    Wave64,
}

/// WAV / RF64 / Wave64 エンコード設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WavEncodeOptions {
    container_mode: WavContainerMode,
    encoding: WaveSampleEncoding,
    sample_rate: u32,
    channels: u16,
    extensible: bool,
    valid_bits_per_sample: Option<u16>,
    channel_mask: Option<u32>,
    adpcm_samples_per_block: Option<u16>,
    quota: CodecQuota,
}

impl WavEncodeOptions {
    /// 指定のサンプルレート・チャンネル数・符号化形式で既定エンコード設定を構築します。
    pub const fn new(sample_rate: u32, channels: u16, encoding: WaveSampleEncoding) -> Self {
        Self {
            container_mode: WavContainerMode::Wav,
            encoding,
            sample_rate,
            channels,
            extensible: false,
            valid_bits_per_sample: None,
            channel_mask: None,
            adpcm_samples_per_block: None,
            quota: CodecQuota::new(),
        }
    }

    /// 出力コンテナモードを設定します。
    pub const fn with_container_mode(mut self, container_mode: WavContainerMode) -> Self {
        self.container_mode = container_mode;
        self
    }

    /// サンプル符号化形式を設定します。
    pub const fn with_encoding(mut self, encoding: WaveSampleEncoding) -> Self {
        self.encoding = encoding;
        self
    }

    /// サンプルレート（Hz）を設定します。
    pub const fn with_sample_rate(mut self, sample_rate: u32) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// チャンネル数を設定します。
    pub const fn with_channels(mut self, channels: u16) -> Self {
        self.channels = channels;
        self
    }

    /// `WAVEFORMATEXTENSIBLE`（`0xFFFE`）ヘッダ出力の有効／無効を設定します。
    pub const fn with_extensible(mut self, extensible: bool) -> Self {
        self.extensible = extensible;
        self
    }

    /// `WAVEFORMATEXTENSIBLE` の有効ビット深度を設定します。
    pub const fn with_valid_bits_per_sample(mut self, valid_bits: u16) -> Self {
        self.valid_bits_per_sample = Some(valid_bits);
        self
    }

    /// `WAVEFORMATEXTENSIBLE` のチャンネルマスクを設定します。
    pub const fn with_channel_mask(mut self, channel_mask: u32) -> Self {
        self.channel_mask = Some(channel_mask);
        self
    }

    /// ADPCM 形式の 1 ブロックあたりサンプルフレーム数を設定します。
    pub const fn with_adpcm_samples_per_block(mut self, samples_per_block: u16) -> Self {
        self.adpcm_samples_per_block = Some(samples_per_block);
        self
    }

    /// 検証・メモリ上限クォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// 出力コンテナモードを返します。
    pub const fn container_mode(&self) -> WavContainerMode {
        self.container_mode
    }

    /// サンプル符号化形式を返します。
    pub const fn encoding(&self) -> WaveSampleEncoding {
        self.encoding
    }

    /// サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// `WAVEFORMATEXTENSIBLE` 出力設定を返します。
    pub const fn is_extensible(&self) -> bool {
        self.extensible
    }

    /// 明示指定された有効ビット深度を返します。
    pub const fn valid_bits_per_sample(&self) -> Option<u16> {
        self.valid_bits_per_sample
    }

    /// 明示指定されたチャンネルマスクを返します。
    pub const fn channel_mask(&self) -> Option<u32> {
        self.channel_mask
    }

    /// 明示指定された ADPCM ブロックあたりサンプルフレーム数を返します。
    pub const fn adpcm_samples_per_block(&self) -> Option<u16> {
        self.adpcm_samples_per_block
    }

    /// 適用中のコーデッククォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}
