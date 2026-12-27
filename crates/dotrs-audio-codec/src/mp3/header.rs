//! MPEG-1 / MPEG-2 LSF / MPEG-2.5 Layer III フレームヘッダ解析と同期探索です。

use crate::error::{CodecError, CodecErrorKind, CodecResult};

/// MPEG オーディオフレームヘッダの固定バイト長です。
pub const MP3_HEADER_BYTES: usize = 4;

/// MPEG-1 Layer III の 1 フレームあたりサンプルフレーム数です。
pub const MPEG1_FRAME_SAMPLES: u32 = 1_152;

/// MPEG-2 / MPEG-2.5 Layer III の 1 フレームあたりサンプルフレーム数です。
pub const MPEG2_FRAME_SAMPLES: u32 = 576;

const BITRATES_MPEG1_L1: [u32; 16] = [
    0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, 0,
];
const BITRATES_MPEG1_L2: [u32; 16] = [
    0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0,
];
const BITRATES_MPEG1_L3: [u32; 16] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
];
const BITRATES_MPEG2_L1: [u32; 16] = [
    0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 0,
];
const BITRATES_MPEG2_L23: [u32; 16] = [
    0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
];

const SAMPLE_RATES_MPEG1: [u32; 3] = [44_100, 48_000, 32_000];
const SAMPLE_RATES_MPEG2: [u32; 3] = [22_050, 24_000, 16_000];
const SAMPLE_RATES_MPEG2_5: [u32; 3] = [11_025, 12_000, 8_000];

/// MPEG オーディオのバージョン識別子です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MpegVersion {
    Mpeg1,
    Mpeg2,
    Mpeg2_5,
}

impl MpegVersion {
    /// 低サンプルレート拡張（MPEG-2 / MPEG-2.5 LSF）かどうかを返します。
    pub const fn is_lsf(self) -> bool {
        matches!(self, Self::Mpeg2 | Self::Mpeg2_5)
    }

    /// 1 フレームあたりのグラニュール数を返します。
    pub const fn granules_per_frame(self) -> usize {
        match self {
            Self::Mpeg1 => 2,
            Self::Mpeg2 | Self::Mpeg2_5 => 1,
        }
    }

    /// 1 フレームあたりのサンプルフレーム数を返します。
    pub const fn samples_per_frame(self) -> u32 {
        match self {
            Self::Mpeg1 => MPEG1_FRAME_SAMPLES,
            Self::Mpeg2 | Self::Mpeg2_5 => MPEG2_FRAME_SAMPLES,
        }
    }

    /// サイド情報内の `main_data_begin` フィールドのビット幅を返します。
    pub const fn main_data_begin_bits(self) -> usize {
        match self {
            Self::Mpeg1 => 9,
            Self::Mpeg2 | Self::Mpeg2_5 => 8,
        }
    }

    /// 2-bit バージョン ID から列挙値へ変換します。
    pub const fn from_bits(bits: u8) -> Option<Self> {
        match bits & 0x03 {
            0b11 => Some(Self::Mpeg1),
            0b10 => Some(Self::Mpeg2),
            0b00 => Some(Self::Mpeg2_5),
            _ => None,
        }
    }
}

/// MP3 チャンネルモードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mp3ChannelMode {
    DualChannel,
    JointStereo,
    Mono,
    Stereo,
}

impl Mp3ChannelMode {
    /// 2-bit チャンネルモード値から列挙値へ変換します。
    pub const fn from_bits(bits: u8) -> Self {
        match bits & 0x03 {
            0b00 => Self::Stereo,
            0b01 => Self::JointStereo,
            0b10 => Self::DualChannel,
            _ => Self::Mono,
        }
    }

    /// 出力チャンネル数を返します。
    pub const fn channels(self) -> u16 {
        match self {
            Self::Mono => 1,
            Self::Stereo | Self::JointStereo | Self::DualChannel => 2,
        }
    }

    /// 指定 MPEG バージョンでのサイド情報バイト長を返します。
    pub const fn side_info_bytes(self, version: MpegVersion) -> usize {
        match (version, self) {
            (MpegVersion::Mpeg1, Self::Mono) => 17,
            (MpegVersion::Mpeg1, _) => 32,
            (MpegVersion::Mpeg2 | MpegVersion::Mpeg2_5, Self::Mono) => 9,
            (MpegVersion::Mpeg2 | MpegVersion::Mpeg2_5, _) => 17,
        }
    }
}

/// 解析済み MPEG オーディオフレームヘッダです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mp3FrameHeader {
    pub version: MpegVersion,
    pub layer: u8,
    pub has_crc: bool,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub padding: bool,
    pub private_bit: bool,
    pub channel_mode: Mp3ChannelMode,
    pub mode_extension: u8,
    pub copyright: bool,
    pub original: bool,
    pub emphasis: u8,
    pub frame_bytes: usize,
}

fn lookup_bitrate_kbps(version: MpegVersion, layer: u8, idx: usize) -> Option<u32> {
    if idx == 0 || idx >= 15 {
        return None;
    }
    let table = match (version, layer) {
        (MpegVersion::Mpeg1, 1) => &BITRATES_MPEG1_L1,
        (MpegVersion::Mpeg1, 2) => &BITRATES_MPEG1_L2,
        (MpegVersion::Mpeg1, 3) => &BITRATES_MPEG1_L3,
        (MpegVersion::Mpeg2 | MpegVersion::Mpeg2_5, 1) => &BITRATES_MPEG2_L1,
        (MpegVersion::Mpeg2 | MpegVersion::Mpeg2_5, 2 | 3) => &BITRATES_MPEG2_L23,
        _ => return None,
    };
    let kbps = *table.get(idx)?;
    if kbps == 0 { None } else { Some(kbps) }
}

fn lookup_sample_rate(version: MpegVersion, idx: usize) -> Option<u32> {
    if idx >= 3 {
        return None;
    }
    let table = match version {
        MpegVersion::Mpeg1 => &SAMPLE_RATES_MPEG1,
        MpegVersion::Mpeg2 => &SAMPLE_RATES_MPEG2,
        MpegVersion::Mpeg2_5 => &SAMPLE_RATES_MPEG2_5,
    };
    table.get(idx).copied()
}

fn compute_frame_bytes(
    version: MpegVersion,
    layer: u8,
    bitrate_kbps: u32,
    sample_rate: u32,
    padding: bool,
) -> Option<usize> {
    if sample_rate == 0 {
        return None;
    }
    let bps = bitrate_kbps.checked_mul(1_000)?;
    let pad = if padding { 1u32 } else { 0u32 };
    let len_u32 = match (version, layer) {
        (_, 1) => {
            let base = 12u32.checked_mul(bps)? / sample_rate;
            base.checked_add(pad)?.checked_mul(4)?
        }
        (MpegVersion::Mpeg1, 2 | 3) | (MpegVersion::Mpeg2 | MpegVersion::Mpeg2_5, 2) => {
            let base = 144u32.checked_mul(bps)? / sample_rate;
            base.checked_add(pad)?
        }
        (MpegVersion::Mpeg2 | MpegVersion::Mpeg2_5, 3) => {
            let base = 72u32.checked_mul(bps)? / sample_rate;
            base.checked_add(pad)?
        }
        _ => return None,
    };
    usize::try_from(len_u32).ok()
}

impl Mp3FrameHeader {
    /// 4 バイトヘッダを解析します（Layer I / II / III を受理）。
    pub fn parse_any_layer(bytes: &[u8; 4]) -> Option<Self> {
        let [b0, b1, b2, b3] = *bytes;
        if b0 != 0xFF || (b1 & 0xE0) != 0xE0 {
            return None;
        }
        let version = MpegVersion::from_bits((b1 >> 3) & 0x03)?;
        let layer_bits = (b1 >> 1) & 0x03;
        let layer = match layer_bits {
            0b11 => 1u8,
            0b10 => 2u8,
            0b01 => 3u8,
            _ => return None,
        };
        let has_crc = (b1 & 0x01) == 0;
        let bitrate_idx = ((b2 >> 4) & 0x0F) as usize;
        let sample_rate_idx = ((b2 >> 2) & 0x03) as usize;
        let padding = (b2 & 0x02) != 0;
        let private_bit = (b2 & 0x01) != 0;
        let channel_mode = Mp3ChannelMode::from_bits((b3 >> 6) & 0x03);
        let mode_extension = (b3 >> 4) & 0x03;
        let copyright = (b3 & 0x08) != 0;
        let original = (b3 & 0x04) != 0;
        let emphasis = b3 & 0x03;

        let bitrate_kbps = lookup_bitrate_kbps(version, layer, bitrate_idx)?;
        let sample_rate = lookup_sample_rate(version, sample_rate_idx)?;
        let frame_bytes = compute_frame_bytes(version, layer, bitrate_kbps, sample_rate, padding)?;

        let hdr = Self {
            version,
            layer,
            has_crc,
            bitrate_kbps,
            sample_rate,
            padding,
            private_bit,
            channel_mode,
            mode_extension,
            copyright,
            original,
            emphasis,
            frame_bytes,
        };
        if layer == 3 && hdr.frame_bytes < hdr.main_data_offset() {
            return None;
        }
        Some(hdr)
    }

    /// 4 バイトヘッダを解析します（Layer III のみ受理）。
    pub fn parse_layer3(bytes: &[u8; 4]) -> Option<Self> {
        let hdr = Self::parse_any_layer(bytes)?;
        if hdr.layer == 3 { Some(hdr) } else { None }
    }

    /// フレーム先頭からサイド情報先頭までのバイトオフセットを返します。
    pub const fn side_info_offset(&self) -> usize {
        if self.has_crc { 6 } else { 4 }
    }

    /// サイド情報のバイト長を返します。
    pub const fn side_info_bytes(&self) -> usize {
        self.channel_mode.side_info_bytes(self.version)
    }

    /// フレーム先頭からメインデータ部先頭までのバイトオフセットを返します。
    pub const fn main_data_offset(&self) -> usize {
        self.side_info_offset()
            .saturating_add(self.side_info_bytes())
    }

    /// 現フレーム内に格納されるメインデータバイト長を返します。
    pub const fn main_data_bytes(&self) -> usize {
        self.frame_bytes.saturating_sub(self.main_data_offset())
    }

    /// 1 フレームあたりのサンプルフレーム数を返します。
    pub const fn samples_per_frame(&self) -> u32 {
        self.version.samples_per_frame()
    }

    /// 出力チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channel_mode.channels()
    }

    /// MS Stereo が有効かどうかを返します。
    pub const fn ms_stereo(&self) -> bool {
        matches!(self.channel_mode, Mp3ChannelMode::JointStereo)
            && (self.mode_extension & 0x02) != 0
    }

    /// Intensity Stereo が有効かどうかを返します。
    pub const fn intensity_stereo(&self) -> bool {
        matches!(self.channel_mode, Mp3ChannelMode::JointStereo)
            && (self.mode_extension & 0x01) != 0
    }

    /// 2 フレーム連続同期検証に用いるストリーム互換性判定です。
    pub const fn is_compatible_stream(&self, other: &Self) -> bool {
        matches!(
            (self.version, other.version),
            (MpegVersion::Mpeg1, MpegVersion::Mpeg1)
                | (MpegVersion::Mpeg2, MpegVersion::Mpeg2)
                | (MpegVersion::Mpeg2_5, MpegVersion::Mpeg2_5)
        ) && self.layer == 3
            && other.layer == 3
            && self.sample_rate == other.sample_rate
    }

    /// オーディオ出力形式（バージョン・レート・チャンネル数）が一致するかを返します。
    pub const fn is_compatible_audio(&self, other: &Self) -> bool {
        self.is_compatible_stream(other) && self.channels() == other.channels()
    }
}

/// 4 バイト配列を安全に取り出します。
pub fn read_header_array(data: &[u8], offset: usize) -> Option<[u8; 4]> {
    let end = offset.checked_add(4)?;
    let slice = data.get(offset..end)?;
    slice.try_into().ok()
}

/// 末尾タグ（ID3v1 / APEv1-2 / Lyrics3v2）の先頭識別子かどうかを返します。
pub fn is_trailing_tag_prefix(bytes: &[u8]) -> bool {
    bytes.starts_with(b"TAG") || bytes.starts_with(b"APETAGEX") || bytes.starts_with(b"LYRICSBEGIN")
}

/// 指定オフセットのヘッダと次フレーム連続性（または正当な終端／末尾タグ）を検証します。
pub fn verify_sync_lock_in_slice(
    data: &[u8],
    pos: usize,
    end: usize,
    header: &Mp3FrameHeader,
) -> bool {
    let Some(next_pos) = pos.checked_add(header.frame_bytes) else {
        return false;
    };
    if next_pos > end {
        return false;
    }
    if next_pos == end {
        return true;
    }
    let rem = end.saturating_sub(next_pos);
    if let Some(tail) = data.get(next_pos..end)
        && is_trailing_tag_prefix(tail)
    {
        return true;
    }
    if rem < MP3_HEADER_BYTES {
        return false;
    }
    let Some(next_arr) = read_header_array(data, next_pos) else {
        return false;
    };
    let Some(next_hdr) = Mp3FrameHeader::parse_layer3(&next_arr) else {
        return false;
    };
    header.is_compatible_stream(&next_hdr)
}

/// スライス先頭から 2 フレーム同期ロックを満たす最初の Layer III フレームを探します。
pub fn find_first_sync_in_slice(
    data: &[u8],
    start: usize,
    end: usize,
    max_scan: usize,
) -> CodecResult<(usize, Mp3FrameHeader)> {
    if start >= end {
        return Err(CodecError::new(
            CodecErrorKind::UnexpectedEof,
            "MP3 フレーム同期ヘッダが見つかりません",
        ));
    }
    let scan_end = start.saturating_add(max_scan).min(end);
    let mut pos = start;
    let mut saw_other_layer = false;

    while pos.saturating_add(MP3_HEADER_BYTES) <= scan_end {
        let Some(arr) = read_header_array(data, pos) else {
            break;
        };
        if let Some(hdr) = Mp3FrameHeader::parse_any_layer(&arr) {
            if hdr.layer == 3 {
                if verify_sync_lock_in_slice(data, pos, end, &hdr) {
                    return Ok((pos, hdr));
                }
            } else if let Some(next_pos) = pos.checked_add(hdr.frame_bytes)
                && next_pos <= end
            {
                if next_pos == end {
                    saw_other_layer = true;
                } else if let Some(next_arr) = read_header_array(data, next_pos)
                    && let Some(next_hdr) = Mp3FrameHeader::parse_any_layer(&next_arr)
                    && next_hdr.layer == hdr.layer
                    && next_hdr.sample_rate == hdr.sample_rate
                {
                    saw_other_layer = true;
                }
            }
        }
        pos = pos.saturating_add(1);
    }

    if saw_other_layer {
        return Err(CodecError::new(
            CodecErrorKind::UnsupportedEncoding,
            "MPEG Layer I / II は未対応です（Layer III のみ対応）",
        ));
    }
    if scan_end < end {
        return Err(CodecError::new(
            CodecErrorKind::QuotaExceeded,
            "MP3 同期ヘッダ探索がクォータ上限を超過しました",
        ));
    }
    Err(CodecError::new(
        CodecErrorKind::CorruptHeader,
        "有効な MP3 Layer III 同期フレームが見つかりません",
    ))
}

/// ISO/IEC 11172-3 CRC-16（多項式 `0x8005`、初期値 `0xFFFF`）を計算します。
pub fn compute_frame_crc16(header_b2_b3: [u8; 2], side_info: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for b in header_b2_b3
        .iter()
        .copied()
        .chain(side_info.iter().copied())
    {
        let mut mask = 0x80u8;
        while mask != 0 {
            let msb_set = (crc & 0x8000) != 0;
            let bit_set = (b & mask) != 0;
            crc <<= 1;
            if msb_set ^ bit_set {
                crc ^= 0x8005;
            }
            mask >>= 1;
        }
    }
    crc
}
