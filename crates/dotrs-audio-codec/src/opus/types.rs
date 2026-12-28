//! RFC 6716 / RFC 7845 Opus 共通定数および基本型定義です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};

/// Opus 標準デコード出力サンプルレート（Hz、RFC 7845 固定）。
pub const OPUS_DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// 1 Opus パケット内の最大フレーム数（RFC 6716 §3.2.5）。
pub const OPUS_MAX_FRAMES_PER_PACKET: usize = 48;

/// 1 Opus フレームの最大サンプル数（48 kHz 基準 60 ms = 2,880）。
pub const OPUS_MAX_FRAME_SAMPLES_48K: usize = 2_880;

/// 1 Opus パケットの最大総再生サンプル数（48 kHz 基準 120 ms = 5,760）。
pub const OPUS_MAX_PACKET_SAMPLES_48K: usize = 5_760;

/// RFC 7845 §4.6 シーク時プリロール推奨サンプル数（48 kHz 基準 80 ms = 3,840）。
pub const OPUS_PREROLL_SAMPLES_48K: u64 = 3_840;

/// Opus がサポートする出力サンプルレート種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpusSampleRate {
    Hz8000,
    Hz12000,
    Hz16000,
    Hz24000,
    Hz48000,
}

impl OpusSampleRate {
    /// 整数サンプルレート（Hz）から列挙値へ変換します。
    pub const fn from_hz(hz: u32) -> Option<Self> {
        match hz {
            8_000 => Some(Self::Hz8000),
            12_000 => Some(Self::Hz12000),
            16_000 => Some(Self::Hz16000),
            24_000 => Some(Self::Hz24000),
            48_000 => Some(Self::Hz48000),
            _ => None,
        }
    }

    /// 整数サンプルレート（Hz）を返します。
    pub const fn as_hz(self) -> u32 {
        match self {
            Self::Hz8000 => 8_000,
            Self::Hz12000 => 12_000,
            Self::Hz16000 => 16_000,
            Self::Hz24000 => 24_000,
            Self::Hz48000 => 48_000,
        }
    }

    /// 48 kHz 基準からの CELT ダウンサンプル除数 `D`（1, 2, 3, 4, 6）を返します。
    pub const fn celt_downsample_factor(self) -> usize {
        match self {
            Self::Hz48000 => 1,
            Self::Hz24000 => 2,
            Self::Hz16000 => 3,
            Self::Hz12000 => 4,
            Self::Hz8000 => 6,
        }
    }

    /// 2.5 ms あたりのサンプルフレーム数を返します。
    pub const fn samples_per_2_5ms(self) -> usize {
        match self {
            Self::Hz8000 => 20,
            Self::Hz12000 => 30,
            Self::Hz16000 => 40,
            Self::Hz24000 => 60,
            Self::Hz48000 => 120,
        }
    }

    /// 指定したフレームサンプル数が有効な Opus フレーム長（2.5/5/10/20/40/60 ms）かを検証します。
    pub const fn is_valid_frame_samples(self, samples: usize) -> bool {
        let base = self.samples_per_2_5ms();
        samples == base
            || samples == base * 2
            || samples == base * 4
            || samples == base * 8
            || samples == base * 16
            || samples == base * 24
    }

    /// 指定サンプル数が有効なパケット長（2.5〜120 ms、最大 5,760@48k）かを検証します。
    pub const fn is_valid_packet_samples(self, samples: usize) -> bool {
        let base = self.samples_per_2_5ms();
        samples >= base && samples <= base * 48 && samples % base == 0
    }
}

/// Opus 音声帯域幅種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpusBandwidth {
    Narrowband,
    Mediumband,
    Wideband,
    SuperWideband,
    Fullband,
}

impl OpusBandwidth {
    /// SILK 内部サンプルレート（kHz）を返します（NB=8, MB=12, WB/SWB/FB=16）。
    pub const fn silk_internal_khz(self) -> usize {
        match self {
            Self::Narrowband => 8,
            Self::Mediumband => 12,
            Self::Wideband | Self::SuperWideband | Self::Fullband => 16,
        }
    }

    /// CELT 終了バンドインデックス（NB=13, MB/WB=17, SWB=19, FB=21）を返します。
    pub const fn celt_end_band(self) -> usize {
        match self {
            Self::Narrowband => 13,
            Self::Mediumband | Self::Wideband => 17,
            Self::SuperWideband => 19,
            Self::Fullband => 21,
        }
    }

    /// 帯域幅の順序インデックス（0..=4）を返します。
    pub const fn rank(self) -> u8 {
        match self {
            Self::Narrowband => 0,
            Self::Mediumband => 1,
            Self::Wideband => 2,
            Self::SuperWideband => 3,
            Self::Fullband => 4,
        }
    }
}

/// Opus 動作モード（RFC 6716 Table 2）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpusMode {
    SilkOnly,
    Hybrid,
    CeltOnly,
}

/// Opus 単一フレーム長種別です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OpusFrameDuration {
    Ms2_5,
    Ms5,
    Ms10,
    #[default]
    Ms20,
    Ms40,
    Ms60,
}

impl OpusFrameDuration {
    /// 48 kHz 換算の 1 フレームサンプル数を返します。
    pub const fn samples_at_48k(self) -> usize {
        match self {
            Self::Ms2_5 => 120,
            Self::Ms5 => 240,
            Self::Ms10 => 480,
            Self::Ms20 => 960,
            Self::Ms40 => 1_920,
            Self::Ms60 => 2_880,
        }
    }

    /// 指定出力サンプルレートでの 1 フレームサンプル数を返します。
    pub const fn samples_at(self, rate: OpusSampleRate) -> usize {
        self.samples_at_48k() / rate.celt_downsample_factor()
    }

    /// CELT 層フレームサイズ指数 `LM`（0=2.5ms, 1=5ms, 2=10ms, 3=20ms）を返します。
    pub const fn celt_lm(self) -> Option<usize> {
        match self {
            Self::Ms2_5 => Some(0),
            Self::Ms5 => Some(1),
            Self::Ms10 => Some(2),
            Self::Ms20 => Some(3),
            Self::Ms40 | Self::Ms60 => None,
        }
    }

    /// SILK 層の内部フレーム個数と 1 フレームあたりサブフレーム数（2=10ms, 4=20ms）を返します。
    pub const fn silk_frames_and_subframes(self) -> Option<(usize, usize)> {
        match self {
            Self::Ms10 => Some((1, 2)),
            Self::Ms20 => Some((1, 4)),
            Self::Ms40 => Some((2, 4)),
            Self::Ms60 => Some((3, 4)),
            Self::Ms2_5 | Self::Ms5 => None,
        }
    }
}

/// RFC 6716 §3.1 パケット先頭 TOC（Table of Contents）バイト解析結果です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusPacketToc {
    pub raw: u8,
    pub config: u8,
    pub mode: OpusMode,
    pub bandwidth: OpusBandwidth,
    pub frame_duration: OpusFrameDuration,
    pub stereo: bool,
    pub frame_code: u8,
}

impl OpusPacketToc {
    /// 先頭 TOC バイト（全 32 `config` 構成）を分解します。
    pub const fn from_byte(raw: u8) -> Self {
        let config = (raw >> 3) & 0x1F;
        let stereo = ((raw >> 2) & 0x01) != 0;
        let frame_code = raw & 0x03;
        let (mode, bandwidth, frame_duration) = match config {
            0 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Narrowband,
                OpusFrameDuration::Ms10,
            ),
            1 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Narrowband,
                OpusFrameDuration::Ms20,
            ),
            2 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Narrowband,
                OpusFrameDuration::Ms40,
            ),
            3 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Narrowband,
                OpusFrameDuration::Ms60,
            ),
            4 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Mediumband,
                OpusFrameDuration::Ms10,
            ),
            5 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Mediumband,
                OpusFrameDuration::Ms20,
            ),
            6 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Mediumband,
                OpusFrameDuration::Ms40,
            ),
            7 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Mediumband,
                OpusFrameDuration::Ms60,
            ),
            8 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Wideband,
                OpusFrameDuration::Ms10,
            ),
            9 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Wideband,
                OpusFrameDuration::Ms20,
            ),
            10 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Wideband,
                OpusFrameDuration::Ms40,
            ),
            11 => (
                OpusMode::SilkOnly,
                OpusBandwidth::Wideband,
                OpusFrameDuration::Ms60,
            ),
            12 => (
                OpusMode::Hybrid,
                OpusBandwidth::SuperWideband,
                OpusFrameDuration::Ms10,
            ),
            13 => (
                OpusMode::Hybrid,
                OpusBandwidth::SuperWideband,
                OpusFrameDuration::Ms20,
            ),
            14 => (
                OpusMode::Hybrid,
                OpusBandwidth::Fullband,
                OpusFrameDuration::Ms10,
            ),
            15 => (
                OpusMode::Hybrid,
                OpusBandwidth::Fullband,
                OpusFrameDuration::Ms20,
            ),
            16 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Narrowband,
                OpusFrameDuration::Ms2_5,
            ),
            17 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Narrowband,
                OpusFrameDuration::Ms5,
            ),
            18 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Narrowband,
                OpusFrameDuration::Ms10,
            ),
            19 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Narrowband,
                OpusFrameDuration::Ms20,
            ),
            20 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Wideband,
                OpusFrameDuration::Ms2_5,
            ),
            21 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Wideband,
                OpusFrameDuration::Ms5,
            ),
            22 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Wideband,
                OpusFrameDuration::Ms10,
            ),
            23 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Wideband,
                OpusFrameDuration::Ms20,
            ),
            24 => (
                OpusMode::CeltOnly,
                OpusBandwidth::SuperWideband,
                OpusFrameDuration::Ms2_5,
            ),
            25 => (
                OpusMode::CeltOnly,
                OpusBandwidth::SuperWideband,
                OpusFrameDuration::Ms5,
            ),
            26 => (
                OpusMode::CeltOnly,
                OpusBandwidth::SuperWideband,
                OpusFrameDuration::Ms10,
            ),
            27 => (
                OpusMode::CeltOnly,
                OpusBandwidth::SuperWideband,
                OpusFrameDuration::Ms20,
            ),
            28 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Fullband,
                OpusFrameDuration::Ms2_5,
            ),
            29 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Fullband,
                OpusFrameDuration::Ms5,
            ),
            30 => (
                OpusMode::CeltOnly,
                OpusBandwidth::Fullband,
                OpusFrameDuration::Ms10,
            ),
            _ => (
                OpusMode::CeltOnly,
                OpusBandwidth::Fullband,
                OpusFrameDuration::Ms20,
            ),
        };
        Self {
            raw,
            config,
            mode,
            bandwidth,
            frame_duration,
            stereo,
            frame_code,
        }
    }

    /// 元の TOC バイト値を返します。
    pub const fn to_byte(&self) -> u8 {
        self.raw
    }

    /// 構成要素から TOC バイトを組み立てます。
    pub const fn encode(config: u8, stereo: bool, frame_code: u8) -> CodecResult<u8> {
        if config > 31 || frame_code > 3 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "Opus TOC の config または frame_code が範囲外です",
            ));
        }
        let s = if stereo { 1u8 } else { 0u8 };
        Ok((config << 3) | (s << 2) | frame_code)
    }

    /// モード・帯域幅・フレーム長から RFC 6716 Table 2 の `config`（0..=31）を逆引きします。
    pub const fn config_from_parts(
        mode: OpusMode,
        bandwidth: OpusBandwidth,
        frame_duration: OpusFrameDuration,
    ) -> Option<u8> {
        match (mode, bandwidth, frame_duration) {
            (OpusMode::SilkOnly, OpusBandwidth::Narrowband, OpusFrameDuration::Ms10) => Some(0),
            (OpusMode::SilkOnly, OpusBandwidth::Narrowband, OpusFrameDuration::Ms20) => Some(1),
            (OpusMode::SilkOnly, OpusBandwidth::Narrowband, OpusFrameDuration::Ms40) => Some(2),
            (OpusMode::SilkOnly, OpusBandwidth::Narrowband, OpusFrameDuration::Ms60) => Some(3),
            (OpusMode::SilkOnly, OpusBandwidth::Mediumband, OpusFrameDuration::Ms10) => Some(4),
            (OpusMode::SilkOnly, OpusBandwidth::Mediumband, OpusFrameDuration::Ms20) => Some(5),
            (OpusMode::SilkOnly, OpusBandwidth::Mediumband, OpusFrameDuration::Ms40) => Some(6),
            (OpusMode::SilkOnly, OpusBandwidth::Mediumband, OpusFrameDuration::Ms60) => Some(7),
            (OpusMode::SilkOnly, OpusBandwidth::Wideband, OpusFrameDuration::Ms10) => Some(8),
            (OpusMode::SilkOnly, OpusBandwidth::Wideband, OpusFrameDuration::Ms20) => Some(9),
            (OpusMode::SilkOnly, OpusBandwidth::Wideband, OpusFrameDuration::Ms40) => Some(10),
            (OpusMode::SilkOnly, OpusBandwidth::Wideband, OpusFrameDuration::Ms60) => Some(11),
            (OpusMode::Hybrid, OpusBandwidth::SuperWideband, OpusFrameDuration::Ms10) => Some(12),
            (OpusMode::Hybrid, OpusBandwidth::SuperWideband, OpusFrameDuration::Ms20) => Some(13),
            (OpusMode::Hybrid, OpusBandwidth::Fullband, OpusFrameDuration::Ms10) => Some(14),
            (OpusMode::Hybrid, OpusBandwidth::Fullband, OpusFrameDuration::Ms20) => Some(15),
            (OpusMode::CeltOnly, OpusBandwidth::Narrowband, OpusFrameDuration::Ms2_5) => Some(16),
            (OpusMode::CeltOnly, OpusBandwidth::Narrowband, OpusFrameDuration::Ms5) => Some(17),
            (OpusMode::CeltOnly, OpusBandwidth::Narrowband, OpusFrameDuration::Ms10) => Some(18),
            (OpusMode::CeltOnly, OpusBandwidth::Narrowband, OpusFrameDuration::Ms20) => Some(19),
            (OpusMode::CeltOnly, OpusBandwidth::Wideband, OpusFrameDuration::Ms2_5) => Some(20),
            (OpusMode::CeltOnly, OpusBandwidth::Wideband, OpusFrameDuration::Ms5) => Some(21),
            (OpusMode::CeltOnly, OpusBandwidth::Wideband, OpusFrameDuration::Ms10) => Some(22),
            (OpusMode::CeltOnly, OpusBandwidth::Wideband, OpusFrameDuration::Ms20) => Some(23),
            (OpusMode::CeltOnly, OpusBandwidth::SuperWideband, OpusFrameDuration::Ms2_5) => {
                Some(24)
            }
            (OpusMode::CeltOnly, OpusBandwidth::SuperWideband, OpusFrameDuration::Ms5) => Some(25),
            (OpusMode::CeltOnly, OpusBandwidth::SuperWideband, OpusFrameDuration::Ms10) => Some(26),
            (OpusMode::CeltOnly, OpusBandwidth::SuperWideband, OpusFrameDuration::Ms20) => Some(27),
            (OpusMode::CeltOnly, OpusBandwidth::Fullband, OpusFrameDuration::Ms2_5) => Some(28),
            (OpusMode::CeltOnly, OpusBandwidth::Fullband, OpusFrameDuration::Ms5) => Some(29),
            (OpusMode::CeltOnly, OpusBandwidth::Fullband, OpusFrameDuration::Ms10) => Some(30),
            (OpusMode::CeltOnly, OpusBandwidth::Fullband, OpusFrameDuration::Ms20) => Some(31),
            _ => None,
        }
    }

    /// TOC が示すチャネル数（1 または 2）を返します。
    pub const fn channels(&self) -> usize {
        if self.stereo { 2 } else { 1 }
    }
}

/// 解析済み Opus パケットのフレーム切片情報です。
pub struct OpusParsedPacket<'a> {
    pub toc: OpusPacketToc,
    frames: Vec<&'a [u8]>,
    pub vbr: bool,
    pub padding_bytes: usize,
    pub packet_bytes_consumed: usize,
}

impl<'a> OpusParsedPacket<'a> {
    pub(crate) fn from_parts(
        toc: OpusPacketToc,
        frames: Vec<&'a [u8]>,
        vbr: bool,
        padding_bytes: usize,
        packet_bytes_consumed: usize,
    ) -> Self {
        Self {
            toc,
            frames,
            vbr,
            padding_bytes,
            packet_bytes_consumed,
        }
    }

    /// パケット内のフレーム切片一覧を返します。
    pub fn frames(&self) -> &[&'a [u8]] {
        &self.frames
    }

    /// フレーム数を返します（1..=48）。
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// 48 kHz 換算のパケット総再生サンプル数を返します。
    pub fn total_samples_at_48k(&self) -> usize {
        self.frames
            .len()
            .saturating_mul(self.toc.frame_duration.samples_at_48k())
    }

    /// 指定出力サンプルレートでのパケット総再生サンプル数を返します。
    pub fn total_samples_at(&self, rate: OpusSampleRate) -> usize {
        self.frames
            .len()
            .saturating_mul(self.toc.frame_duration.samples_at(rate))
    }
}

/// 解析済み単一 Opus フレーム情報（TOC + 生ペイロード参照）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusFrameInfo<'a> {
    pub toc: OpusPacketToc,
    pub data: &'a [u8],
}

/// RFC 7845 Ogg Opus のギャップレス再生メタ情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusGaplessInfo {
    pub pre_skip: u16,
    pub end_trim_frames: u64,
    pub valid_pcm_frames: Option<u64>,
}

impl OpusGaplessInfo {
    /// 既定の空ギャップレス情報を返します。
    pub const fn empty() -> Self {
        Self {
            pre_skip: 0,
            end_trim_frames: 0,
            valid_pcm_frames: None,
        }
    }

    /// エンコーダ先頭遅延サンプルフレーム数（`pre_skip`）を返します。
    pub const fn encoder_delay(&self) -> u16 {
        self.pre_skip
    }
}

/// ゲーム用ループタグから抽出された 48 kHz フレーム単位ループ情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusLoopInfo {
    pub start_frame: u64,
    pub end_frame: Option<u64>,
    pub length_frames: Option<u64>,
}

impl OpusLoopInfo {
    /// 総フレーム数に対して有効なループ区間 `(start, end)` を解決します。
    pub const fn resolve_for_total_frames(&self, total_frames: u64) -> Option<(u64, u64)> {
        if self.start_frame >= total_frames {
            return None;
        }
        let raw_end = match self.end_frame {
            Some(end) => end,
            None => total_frames,
        };
        let clamped_end = if raw_end < total_frames {
            raw_end
        } else {
            total_frames
        };
        if clamped_end <= self.start_frame {
            None
        } else {
            Some((self.start_frame, clamped_end))
        }
    }
}
