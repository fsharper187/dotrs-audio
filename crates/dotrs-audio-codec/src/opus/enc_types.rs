//! RFC 6716 / RFC 7845 Opus および Ogg Opus エンコーダ共通型・オプション定義です。

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::ogg::{DEFAULT_OGG_MAX_PAGE_PAYLOAD_BYTES, DEFAULT_OGG_STREAM_SERIAL};
use crate::opus::types::{OpusBandwidth, OpusFrameDuration};

/// Ogg Opus `OpusTags` の既定ベンダ文字列です。
pub const OPUS_DEFAULT_VENDOR_STRING: &str = "dotrs-audio 0.1.9";

/// RFC 6716 準拠の最小ビットレート（bps）。
pub const OPUS_MIN_BITRATE_BPS: u32 = 6_000;

/// RFC 6716 準拠の最大ビットレート（bps）。
pub const OPUS_MAX_BITRATE_BPS: u32 = 510_000;

/// 標準モード（SILK / Hybrid / CELT）の既定 `pre_skip`（48 kHz 基準 6.5 ms = 312 サンプル）。
pub const OPUS_DEFAULT_PRESKIP_48K: u16 = 312;

/// `LowDelay` CELT モードの既定 `pre_skip`（48 kHz 基準 2.5 ms = 120 サンプル）。
pub const OPUS_LOWDELAY_PRESKIP_48K: u16 = 120;

/// モノラル既定ターゲットビットレート（bps）。
pub const OPUS_DEFAULT_MONO_BITRATE_BPS: u32 = 64_000;

/// ステレオ既定ターゲットビットレート（bps）。
pub const OPUS_DEFAULT_STEREO_BITRATE_BPS: u32 = 96_000;

/// Opus エンコーダの用途別プロファイルです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OpusApplication {
    /// 音声通話向け（SILK / Hybrid 優先）。
    Voip,
    /// 音楽・汎用オーディオ向け（既定）。
    #[default]
    Audio,
    /// 低遅延向け（CELT-only 強制）。
    LowDelay,
}

/// Opus エンコーダの動作モード選択ポリシーです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OpusModePolicy {
    /// 用途・フレーム長・サンプルレート・ビットレート・信号特性から自動選択（既定）。
    #[default]
    Auto,
    /// SILK-only モードを強制します（`2.5ms`/`5ms` 指定時はエラー）。
    ForceSilk,
    /// Hybrid モードを強制します（`SWB`/`FB` かつ `10ms`/`20ms` 以外はエラー）。
    ForceHybrid,
    /// CELT-only モードを強制します（`40ms`/`60ms` 単一フレーム指定時はエラーまたは分割）。
    ForceCelt,
}

/// Opus ビットレート制御方式です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OpusBitrateMode {
    /// 非制約可変ビットレート（無音／単純音を最小サイズへ圧縮）。
    Vbr,
    /// 制約付き可変ビットレート（リザーバで平均レートを収束、既定）。
    #[default]
    Cvbr,
    /// 厳密固定ビットレート（全パケット同一バイト数）。
    Cbr,
}

/// `OpusPacketEncoder` / `OpusMultistreamEncoder` の設定オプションです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusEncodeOptions {
    pub application: OpusApplication,
    pub mode_policy: OpusModePolicy,
    pub bitrate_mode: OpusBitrateMode,
    /// 目標ビットレート（bps、`0` はチャンネル数に応じた既定値）。
    pub bitrate_bps: u32,
    /// 最大（または目標）帯域幅。`None` 時はサンプルレートとビットレートから自動決定。
    pub max_bandwidth: Option<OpusBandwidth>,
    pub frame_duration: OpusFrameDuration,
    /// 探索計算量（`0..=10`、既定 `5`）。
    pub complexity: u8,
    /// SILK / Hybrid In-band FEC（LBRR）冗長フレーム付与の有無。
    pub enable_inband_fec: bool,
    /// 想定パケット損失率（`0..=100` %、LBRR 付与判定に使用）。
    pub packet_loss_perc: u8,
    /// 無音連続時の省ビット制御（DTX）の有無。
    pub enable_dtx: bool,
}

impl Default for OpusEncodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl OpusEncodeOptions {
    /// 既定の Opus エンコード設定を構築します（失敗しない `new`）。
    pub const fn new() -> Self {
        Self {
            application: OpusApplication::Audio,
            mode_policy: OpusModePolicy::Auto,
            bitrate_mode: OpusBitrateMode::Cvbr,
            bitrate_bps: 0,
            max_bandwidth: None,
            frame_duration: OpusFrameDuration::Ms20,
            complexity: 5,
            enable_inband_fec: false,
            packet_loss_perc: 0,
            enable_dtx: false,
        }
    }

    /// 用途プロファイルを設定します。
    pub const fn with_application(mut self, application: OpusApplication) -> Self {
        self.application = application;
        self
    }

    /// モード選択ポリシーを設定します。
    pub const fn with_mode_policy(mut self, mode_policy: OpusModePolicy) -> Self {
        self.mode_policy = mode_policy;
        self
    }

    /// ビットレート制御方式を設定します。
    pub const fn with_bitrate_mode(mut self, bitrate_mode: OpusBitrateMode) -> Self {
        self.bitrate_mode = bitrate_mode;
        self
    }

    /// 目標ビットレート（bps、`6_000..=510_000`、`0` は自動既定）を設定します。
    pub const fn with_bitrate_bps(mut self, bitrate_bps: u32) -> Self {
        self.bitrate_bps = bitrate_bps;
        self
    }

    /// 最大帯域幅を設定します。
    pub const fn with_max_bandwidth(mut self, max_bandwidth: Option<OpusBandwidth>) -> Self {
        self.max_bandwidth = max_bandwidth;
        self
    }

    /// フレーム長を設定します。
    pub const fn with_frame_duration(mut self, frame_duration: OpusFrameDuration) -> Self {
        self.frame_duration = frame_duration;
        self
    }

    /// 複雑度（`0..=10`）を設定します。
    pub const fn with_complexity(mut self, complexity: u8) -> Self {
        self.complexity = complexity;
        self
    }

    /// SILK / Hybrid In-band FEC（LBRR）の有効・無効を設定します。
    pub const fn with_inband_fec(mut self, enable_inband_fec: bool) -> Self {
        self.enable_inband_fec = enable_inband_fec;
        self
    }

    /// 想定パケット損失率（`0..=100` %）を設定します。
    pub const fn with_packet_loss_perc(mut self, packet_loss_perc: u8) -> Self {
        self.packet_loss_perc = packet_loss_perc;
        self
    }

    /// DTX（不連続送信）の有効・無効を設定します。
    pub const fn with_dtx(mut self, enable_dtx: bool) -> Self {
        self.enable_dtx = enable_dtx;
        self
    }

    /// 指定チャンネル数に対する実効ビットレート（bps）を解決・検証します。
    pub const fn resolve_bitrate_bps(&self, channels: u8) -> CodecResult<u32> {
        if self.complexity > 10 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Opus complexity は 0..=10 の範囲である必要があります",
            ));
        }
        if self.packet_loss_perc > 100 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Opus packet_loss_perc は 0..=100 の範囲である必要があります",
            ));
        }
        if self.bitrate_bps == 0 {
            let auto_bps = if channels <= 1 {
                OPUS_DEFAULT_MONO_BITRATE_BPS
            } else {
                OPUS_DEFAULT_STEREO_BITRATE_BPS
            };
            return Ok(auto_bps);
        }
        if self.bitrate_bps < OPUS_MIN_BITRATE_BPS || self.bitrate_bps > OPUS_MAX_BITRATE_BPS {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Opus bitrate_bps は 6000..=510000 bps の範囲である必要があります",
            ));
        }
        Ok(self.bitrate_bps)
    }

    /// 設定に応じた既定 `pre_skip`（48 kHz 基準サンプル数）を返します。
    pub const fn recommended_pre_skip_48k(&self) -> u16 {
        if matches!(self.application, OpusApplication::LowDelay)
            || matches!(self.mode_policy, OpusModePolicy::ForceCelt)
        {
            OPUS_LOWDELAY_PRESKIP_48K
        } else {
            OPUS_DEFAULT_PRESKIP_48K
        }
    }
}

/// `OggOpusEncoder` 用のエンコード・コンテナオプションです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OggOpusEncodeOptions {
    pub packet_options: OpusEncodeOptions,
    pub output_gain_q8: i16,
    pub serial_number: u32,
    pub vendor: Option<String>,
    pub comments: Vec<(String, String)>,
    pub loop_start: Option<u64>,
    pub loop_length: Option<u64>,
    pub loop_end: Option<u64>,
    pub mapping_family_override: Option<u8>,
    pub max_page_payload_bytes: usize,
}

impl Default for OggOpusEncodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl OggOpusEncodeOptions {
    /// 既定の Ogg Opus エンコードオプションを構築します（失敗しない `new`）。
    pub const fn new() -> Self {
        Self {
            packet_options: OpusEncodeOptions::new(),
            output_gain_q8: 0,
            serial_number: DEFAULT_OGG_STREAM_SERIAL,
            vendor: None,
            comments: Vec::new(),
            loop_start: None,
            loop_length: None,
            loop_end: None,
            mapping_family_override: None,
            max_page_payload_bytes: DEFAULT_OGG_MAX_PAGE_PAYLOAD_BYTES,
        }
    }

    /// パケットエンコーダオプションを設定します。
    pub const fn with_packet_options(mut self, packet_options: OpusEncodeOptions) -> Self {
        self.packet_options = packet_options;
        self
    }

    /// `OpusHead` Q7.8 出力ゲインを設定します。
    pub const fn with_output_gain_q8(mut self, output_gain_q8: i16) -> Self {
        self.output_gain_q8 = output_gain_q8;
        self
    }

    /// Ogg 論理ストリームシリアル番号を設定します。
    pub const fn with_serial_number(mut self, serial_number: u32) -> Self {
        self.serial_number = serial_number;
        self
    }

    /// `OpusTags` ベンダ文字列を設定します。
    pub fn with_vendor(mut self, vendor: impl Into<String>) -> Self {
        self.vendor = Some(vendor.into());
        self
    }

    /// `OpusTags` ユーザーコメント（`KEY=VALUE`）を 1 件追加します。
    pub fn with_comment(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.comments.push((key.into(), value.into()));
        self
    }

    /// ゲーム用ループ開始フレーム（48 kHz 基準）を設定します。
    pub const fn with_loop_start(mut self, loop_start: u64) -> Self {
        self.loop_start = Some(loop_start);
        self
    }

    /// ゲーム用ループ長（48 kHz 基準、`LOOPLENGTH`）を設定します。
    pub const fn with_loop_length(mut self, loop_length: u64) -> Self {
        self.loop_length = Some(loop_length);
        self
    }

    /// ゲーム用ループ終端フレーム（48 kHz 基準、`LOOPEND`）を設定します。
    pub const fn with_loop_end(mut self, loop_end: u64) -> Self {
        self.loop_end = Some(loop_end);
        self
    }

    /// `mapping_family` を明示指定します（`0` / `1` / `255`）。
    pub const fn with_mapping_family_override(mut self, family: u8) -> Self {
        self.mapping_family_override = Some(family);
        self
    }

    /// Ogg 1 ページあたりの最大ペイロード長（バイト）を設定します。
    pub const fn with_max_page_payload_bytes(mut self, max_bytes: usize) -> Self {
        self.max_page_payload_bytes = max_bytes;
        self
    }
}
