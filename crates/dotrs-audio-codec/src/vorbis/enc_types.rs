//! Xiph.Org Vorbis I エンコーダ公開オプションおよびバリデーション定義です。

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::ogg::{DEFAULT_OGG_MAX_PAGE_PAYLOAD_BYTES, DEFAULT_OGG_STREAM_SERIAL};
use crate::quota::CodecQuota;

/// Ogg Vorbis Comment の既定ベンダ文字列です。
pub const VORBIS_DEFAULT_VENDOR_STRING: &str = "dotrs-audio-codec";

/// Vorbis エンコード既定品質（`-0.1..=1.0` の中間）。
pub const VORBIS_DEFAULT_QUALITY: f32 = 0.5;

/// Vorbis エンコード品質の下限値です。
pub const VORBIS_MIN_QUALITY: f32 = -0.1;

/// Vorbis エンコード品質の上限値です。
pub const VORBIS_MAX_QUALITY: f32 = 1.0;

/// 既定短ブロックサイズ（`exp0 = 8`）。
pub const VORBIS_DEFAULT_BLOCKSIZE_0: u16 = 256;

/// 既定長ブロックサイズ（`exp1 = 11`）。
pub const VORBIS_DEFAULT_BLOCKSIZE_1: u16 = 2_048;

/// Vorbis I エンコーダが標準対応する最大チャンネル数です。
pub const VORBIS_MAX_ENCODE_CHANNELS: u16 = 8;

/// Vorbis I エンコーダが受け付ける最大サンプルレート（Hz）です。
pub const VORBIS_MAX_ENCODE_SAMPLE_RATE: u32 = 200_000;

/// Vorbis エンコーダのブロックサイズ制御モードです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VorbisBlockMode {
    /// 自動ハイブリッド短長ブロック切替（短 256 / 長 2048、過渡検出有効）。
    #[default]
    Auto,
    /// 短・長ブロック長を明示指定したハイブリッド短長ブロック切替。
    Hybrid { blocksize_0: u16, blocksize_1: u16 },
    /// 単一の固定ブロック長（短長切替なし）。
    Fixed(u16),
}

impl VorbisBlockMode {
    /// 実効 `(blocksize_0, blocksize_1, is_hybrid)` を解決・検証します。
    pub const fn resolve(self) -> CodecResult<(u16, u16, bool)> {
        let (bs0, bs1, hybrid) = match self {
            Self::Auto => (VORBIS_DEFAULT_BLOCKSIZE_0, VORBIS_DEFAULT_BLOCKSIZE_1, true),
            Self::Hybrid {
                blocksize_0,
                blocksize_1,
            } => (blocksize_0, blocksize_1, blocksize_0 != blocksize_1),
            Self::Fixed(bs) => (bs, bs, false),
        };
        if !is_valid_vorbis_blocksize(bs0) || !is_valid_vorbis_blocksize(bs1) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis ブロックサイズは 64..=8192 の 2 のべき乗である必要があります",
            ));
        }
        if bs0 > bs1 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis blocksize_0 は blocksize_1 以下である必要があります",
            ));
        }
        Ok((bs0, bs1, hybrid))
    }
}

const fn is_valid_vorbis_blocksize(bs: u16) -> bool {
    bs >= 64 && bs <= 8_192 && bs.is_power_of_two()
}

/// `OggVorbisEncoder` / `encode_vorbis_*` の設定オプションです。
#[derive(Clone, Debug, PartialEq)]
pub struct VorbisEncodeOptions {
    quality: f32,
    nominal_bitrate_hint: Option<u32>,
    block_mode: VorbisBlockMode,
    serial_number: u32,
    vendor: Option<String>,
    comments: Vec<(String, String)>,
    loop_start: Option<u64>,
    loop_length: Option<u64>,
    loop_end: Option<u64>,
    max_page_payload_bytes: usize,
    quota: CodecQuota,
}

impl Default for VorbisEncodeOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl VorbisEncodeOptions {
    /// 既定の Vorbis エンコード設定を構築します（失敗しない `new`）。
    pub const fn new() -> Self {
        Self {
            quality: VORBIS_DEFAULT_QUALITY,
            nominal_bitrate_hint: None,
            block_mode: VorbisBlockMode::Auto,
            serial_number: DEFAULT_OGG_STREAM_SERIAL,
            vendor: None,
            comments: Vec::new(),
            loop_start: None,
            loop_length: None,
            loop_end: None,
            max_page_payload_bytes: DEFAULT_OGG_MAX_PAGE_PAYLOAD_BYTES,
            quota: CodecQuota::new(),
        }
    }

    /// 品質パラメータ（`-0.1..=1.0`、既定 `0.5`）を設定します。
    pub const fn with_quality(mut self, quality: f32) -> Self {
        self.quality = quality;
        self
    }

    /// Identification ヘッダに記録する公称ビットレート（bps）ヒントを設定します。
    pub const fn with_nominal_bitrate_hint(mut self, bitrate_bps: u32) -> Self {
        self.nominal_bitrate_hint = Some(bitrate_bps);
        self
    }

    /// ブロックサイズ制御モードを設定します。
    pub const fn with_block_mode(mut self, block_mode: VorbisBlockMode) -> Self {
        self.block_mode = block_mode;
        self
    }

    /// 固定ブロック長モードを設定します。
    pub const fn with_fixed_blocksize(mut self, blocksize: u16) -> Self {
        self.block_mode = VorbisBlockMode::Fixed(blocksize);
        self
    }

    /// ハイブリッド短長ブロック長を設定します。
    pub const fn with_hybrid_blocksizes(mut self, blocksize_0: u16, blocksize_1: u16) -> Self {
        self.block_mode = VorbisBlockMode::Hybrid {
            blocksize_0,
            blocksize_1,
        };
        self
    }

    /// Ogg 論理ストリームシリアル番号を設定します。
    pub const fn with_serial_number(mut self, serial_number: u32) -> Self {
        self.serial_number = serial_number;
        self
    }

    /// Vorbis Comment のベンダ文字列を設定します。
    pub fn with_vendor(mut self, vendor: impl Into<String>) -> Self {
        self.vendor = Some(vendor.into());
        self
    }

    /// Vorbis Comment のユーザーエントリ（`KEY=VALUE`）を 1 件追加します。
    pub fn with_comment(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.comments.push((key.into(), value.into()));
        self
    }

    /// ゲーム用ループ開始フレーム（`LOOPSTART`）を設定します。
    pub const fn with_loop_start(mut self, start_frame: u64) -> Self {
        self.loop_start = Some(start_frame);
        self
    }

    /// ゲーム用ループ長（`LOOPLENGTH`）を設定します。
    pub const fn with_loop_length(mut self, length_frames: u64) -> Self {
        self.loop_length = Some(length_frames);
        self
    }

    /// ゲーム用ループ終端フレーム（`LOOPEND`）を設定します。
    pub const fn with_loop_end(mut self, end_frame: u64) -> Self {
        self.loop_end = Some(end_frame);
        self
    }

    /// ゲーム用ループ区間（`LOOPSTART` ＋ `LOOPLENGTH`）を一括設定します。
    pub const fn with_loop_region(mut self, start_frame: u64, length_frames: u64) -> Self {
        self.loop_start = Some(start_frame);
        self.loop_length = Some(length_frames);
        self.loop_end = None;
        self
    }

    /// ゲーム用ループ区間（`LOOPSTART` ＋ `LOOPEND`）を一括設定します。
    pub const fn with_loop_points(mut self, start_frame: u64, end_frame: u64) -> Self {
        self.loop_start = Some(start_frame);
        self.loop_end = Some(end_frame);
        self.loop_length = None;
        self
    }

    /// Ogg 1 ページあたりの最大ペイロード長（バイト）を設定します。
    pub const fn with_max_page_payload_bytes(mut self, max_bytes: usize) -> Self {
        self.max_page_payload_bytes = max_bytes;
        self
    }

    /// 共通コーデッククォータを設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// 設定品質（`-0.1..=1.0`）を返します。
    pub const fn quality(&self) -> f32 {
        self.quality
    }

    /// 明示指定された公称ビットレートヒントを返します。
    pub const fn nominal_bitrate_hint(&self) -> Option<u32> {
        self.nominal_bitrate_hint
    }

    /// ブロックサイズ制御モードを返します。
    pub const fn block_mode(&self) -> VorbisBlockMode {
        self.block_mode
    }

    /// Ogg 論理ストリームシリアル番号を返します。
    pub const fn serial_number(&self) -> u32 {
        self.serial_number
    }

    /// 明示指定されたベンダ文字列を返します。
    pub fn vendor(&self) -> Option<&str> {
        self.vendor.as_deref()
    }

    /// 追加済みのコメントエントリ一覧を返します。
    pub fn comments(&self) -> &[(String, String)] {
        &self.comments
    }

    /// ゲーム用ループ開始フレームを返します。
    pub const fn loop_start(&self) -> Option<u64> {
        self.loop_start
    }

    /// ゲーム用ループ長（フレーム）を返します。
    pub const fn loop_length(&self) -> Option<u64> {
        self.loop_length
    }

    /// ゲーム用ループ終端フレームを返します。
    pub const fn loop_end(&self) -> Option<u64> {
        self.loop_end
    }

    /// Ogg 1 ページあたりの最大ペイロード長を返します。
    pub const fn max_page_payload_bytes(&self) -> usize {
        self.max_page_payload_bytes
    }

    /// 適用中のクォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }

    /// 品質・ブロック長・コメント・ループ・クォータを包括検証し、解決済み設定値を返します。
    pub(crate) fn validate_and_resolve(
        &self,
        sample_rate: u32,
        channels: u16,
    ) -> CodecResult<(u16, u16, bool, i32)> {
        self.quota.validate_sample_rate(sample_rate)?;
        if sample_rate > VORBIS_MAX_ENCODE_SAMPLE_RATE {
            return Err(CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "Vorbis エンコードのサンプルレートは 1..=200000 Hz の範囲である必要があります",
            ));
        }
        self.quota.validate_channels(channels)?;
        if channels > VORBIS_MAX_ENCODE_CHANNELS {
            return Err(CodecError::new(
                CodecErrorKind::InvalidChannelCount,
                "Vorbis エンコードのチャンネル数は 1..=8 の範囲である必要があります",
            ));
        }
        if !self.quality.is_finite()
            || self.quality < VORBIS_MIN_QUALITY
            || self.quality > VORBIS_MAX_QUALITY
        {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Vorbis エンコード品質は -0.1..=1.0 の有限値である必要があります",
            ));
        }
        if let Some(start) = self.loop_start {
            if let Some(len) = self.loop_length
                && (len == 0 || start.checked_add(len).is_none())
            {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "Vorbis ループ長は 1 以上かつ加算オーバーフローしない値である必要があります",
                ));
            }
            if let Some(end) = self.loop_end
                && end <= start
            {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "Vorbis ループ終端はループ開始より大きい必要があります",
                ));
            }
        }
        for (k, _) in &self.comments {
            if k.is_empty() || !k.bytes().all(|b| (0x20..=0x7D).contains(&b) && b != b'=') {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "Vorbis Comment のキー名が空または不正文字を含んでいます",
                ));
            }
        }

        let (bs0, bs1, is_hybrid) = self.block_mode.resolve()?;
        let nominal = match self.nominal_bitrate_hint {
            Some(bps) => bps.min(i32::MAX as u32) as i32,
            None => estimate_nominal_bitrate(sample_rate, channels, self.quality),
        };
        Ok((bs0, bs1, is_hybrid, nominal))
    }
}

fn estimate_nominal_bitrate(sample_rate: u32, channels: u16, quality: f32) -> i32 {
    let q_norm = ((quality + 0.1f32) / 1.1f32).clamp(0.0f32, 1.0f32);
    let per_ch_48k = 24_000.0f32 + q_norm * 160_000.0f32;
    let sr_scale = (sample_rate as f32) / 48_000.0f32;
    let ch_scale = if channels <= 2 {
        (channels as f32) * 0.9f32
    } else {
        (channels as f32) * 0.85f32
    };
    let est = per_ch_48k * sr_scale * ch_scale;
    est.clamp(8_000.0f32, 2_000_000.0f32) as i32
}
