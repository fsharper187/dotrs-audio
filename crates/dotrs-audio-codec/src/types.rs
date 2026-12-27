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
    /// このコンテナが現在のビルドでデコード・エンコード対象であるかを返します。
    pub const fn is_wave_family(self) -> bool {
        matches!(self, Self::Wav | Self::Rf64 | Self::Wave64)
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

/// WAV / RF64 / Wave64 で対応する全 10 サンプル符号化形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaveSampleEncoding {
    G711ALaw,
    G711MuLaw,
    IeeeFloat32Le,
    IeeeFloat64Le,
    ImaAdpcm,
    LpcmI16Le,
    LpcmI24Le,
    LpcmI32Le,
    LpcmU8,
    MsAdpcm,
}

impl WaveSampleEncoding {
    /// WAVE `wFormatTag` 値を返します。
    pub const fn format_tag(self) -> u16 {
        match self {
            Self::LpcmU8 | Self::LpcmI16Le | Self::LpcmI24Le | Self::LpcmI32Le => 0x0001,
            Self::MsAdpcm => 0x0002,
            Self::IeeeFloat32Le | Self::IeeeFloat64Le => 0x0003,
            Self::G711ALaw => 0x0006,
            Self::G711MuLaw => 0x0007,
            Self::ImaAdpcm => 0x0011,
        }
    }

    /// 既定の 1 サンプルあたりビット深度を返します。
    pub const fn bits_per_sample(self) -> u16 {
        match self {
            Self::LpcmU8 | Self::G711ALaw | Self::G711MuLaw => 8,
            Self::LpcmI16Le => 16,
            Self::LpcmI24Le => 24,
            Self::LpcmI32Le | Self::IeeeFloat32Le => 32,
            Self::IeeeFloat64Le => 64,
            Self::ImaAdpcm | Self::MsAdpcm => 4,
        }
    }

    /// 非圧縮 LPCM 形式かどうかを返します。
    pub const fn is_lpcm(self) -> bool {
        matches!(
            self,
            Self::LpcmU8 | Self::LpcmI16Le | Self::LpcmI24Le | Self::LpcmI32Le
        )
    }

    /// ブロック圧縮 ADPCM 形式かどうかを返します。
    pub const fn is_adpcm(self) -> bool {
        matches!(self, Self::ImaAdpcm | Self::MsAdpcm)
    }

    /// 標準で `fact` チャンクを付与すべき形式かを返します。
    pub const fn requires_fact_chunk(self) -> bool {
        !self.is_lpcm()
    }

    /// 非 ADPCM 形式の 1 サンプルあたりバイト数を返します（ADPCM は `None`）。
    pub const fn fixed_bytes_per_sample(self) -> Option<usize> {
        match self {
            Self::LpcmU8 | Self::G711ALaw | Self::G711MuLaw => Some(1),
            Self::LpcmI16Le => Some(2),
            Self::LpcmI24Le => Some(3),
            Self::LpcmI32Le | Self::IeeeFloat32Le => Some(4),
            Self::IeeeFloat64Le => Some(8),
            Self::ImaAdpcm | Self::MsAdpcm => None,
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
