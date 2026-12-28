//! RFC 7845 §5.1 / §5.2 Ogg Opus ヘッダ（`OpusHead` / `OpusTags`）解析モジュールです。

use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::opus::types::OpusLoopInfo;
use crate::quota::CodecQuota;

/// RFC 7845 `OpusHead` 識別マジック。
pub const OPUS_HEAD_MAGIC: [u8; 8] = *b"OpusHead";
/// RFC 7845 `OpusTags` 識別マジック。
pub const OPUS_TAGS_MAGIC: [u8; 8] = *b"OpusTags";
/// `OpusHead` 最小バイト長（Family 0）。
pub const OPUS_HEAD_MIN_BYTES: usize = 19;

const LOOP_START_KEYS: [&str; 3] = ["LOOPSTART", "LOOP_START", "LOOPPOINT"];
const LOOP_LENGTH_KEYS: [&str; 2] = ["LOOPLENGTH", "LOOP_LENGTH"];
const LOOP_END_KEYS: [&str; 2] = ["LOOPEND", "LOOP_END"];

/// Q7.8 dB ゲイン値を線形振幅倍率 `10^(gain_q8 / 5120.0)` へ変換します（`0` は厳密 `1.0`）。
pub fn opus_q8_gain_to_linear(gain_q8: i16) -> f32 {
    if gain_q8 == 0 {
        return 1.0f32;
    }
    // 20 * log10(gain) = gain_q8 / 256.0  =>  log10(gain) = gain_q8 / 5120.0
    MathF::exp10((gain_q8 as f32) / 5_120.0f32)
}

/// RFC 7845 §5.1 `OpusHead`（ID ヘッダ）解析結果です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpusHead {
    pub version: u8,
    pub channels: u8,
    pub pre_skip: u16,
    pub input_sample_rate: u32,
    pub output_gain_q8: i16,
    pub mapping_family: u8,
    pub stream_count: u8,
    pub coupled_count: u8,
    pub channel_mapping: Vec<u8>,
}

fn read_u16_le_at(data: &[u8], off: usize) -> Option<u16> {
    let slice = data.get(off..off.saturating_add(2))?;
    <[u8; 2]>::try_from(slice).ok().map(u16::from_le_bytes)
}

fn read_i16_le_at(data: &[u8], off: usize) -> Option<i16> {
    let slice = data.get(off..off.saturating_add(2))?;
    <[u8; 2]>::try_from(slice).ok().map(i16::from_le_bytes)
}

fn read_u32_le_at(data: &[u8], off: usize) -> Option<u32> {
    let slice = data.get(off..off.saturating_add(4))?;
    <[u8; 4]>::try_from(slice).ok().map(u32::from_le_bytes)
}

impl OpusHead {
    /// `OpusHead` パケットを RFC 7845 §5.1 に従い厳密検証・解析します。
    pub fn parse_packet(packet: &[u8], quota: &CodecQuota) -> CodecResult<Self> {
        if packet.len() < OPUS_HEAD_MIN_BYTES || packet.get(..8) != Some(OPUS_HEAD_MAGIC.as_slice())
        {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "OpusHead パケットのマジックまたは長さが不正です",
            ));
        }
        let version = packet.get(8).copied().unwrap_or(0);
        // RFC 7845 §5.1.1: 上位ニブルが 0 でないバージョン（>= 16）および 0 は拒否
        if version == 0 || (version >> 4) != 0 {
            return Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "未対応の OpusHead バージョン番号です（1..=15 のみ対応）",
            ));
        }
        let channels = packet.get(9).copied().unwrap_or(0);
        quota.validate_channels(channels as u16)?;

        let pre_skip = read_u16_le_at(packet, 10)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let input_sample_rate = read_u32_le_at(packet, 12)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let output_gain_q8 = read_i16_le_at(packet, 16)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let mapping_family = packet.get(18).copied().unwrap_or(0);

        let (stream_count, coupled_count, channel_mapping) = match mapping_family {
            0 => {
                if channels != 1 && channels != 2 {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "OpusHead Family 0 のチャネル数は 1 または 2 である必要があります",
                    ));
                }
                if packet.len() != 19 {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "OpusHead Family 0 のヘッダ長は 19 バイト固定である必要があります",
                    ));
                }
                let map = if channels == 1 {
                    alloc::vec![0u8]
                } else {
                    alloc::vec![0u8, 1u8]
                };
                (1u8, channels.saturating_sub(1), map)
            }
            1 | 255 => {
                if mapping_family == 1 && channels > 8 {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "OpusHead Family 1 のチャネル数は 1..=8 である必要があります",
                    ));
                }
                let min_len = 21usize.saturating_add(channels as usize);
                if packet.len() < min_len {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "OpusHead マッピングテーブル長が不足しています",
                    ));
                }
                let stream_count = packet.get(19).copied().unwrap_or(0);
                let coupled_count = packet.get(20).copied().unwrap_or(0);
                if stream_count == 0 {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "OpusHead の stream_count は 1 以上である必要があります",
                    ));
                }
                if coupled_count > stream_count {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "OpusHead の coupled_count が stream_count を超過しています",
                    ));
                }
                let total_coded = (stream_count as u16).saturating_add(coupled_count as u16);
                if total_coded > 255 {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "OpusHead の stream_count + coupled_count が 255 を超過しています",
                    ));
                }
                let map_slice = packet
                    .get(21..min_len)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
                for &m in map_slice {
                    if m != 255 && (m as u16) >= total_coded {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "OpusHead チャネルマッピング値が符号化チャネル数範囲外です",
                        ));
                    }
                }
                (stream_count, coupled_count, map_slice.to_vec())
            }
            _ => {
                return Err(CodecError::new(
                    CodecErrorKind::UnsupportedContainer,
                    "未対応の OpusHead channel mapping family です（0 / 1 / 255 のみ対応）",
                ));
            }
        };

        Ok(Self {
            version,
            channels,
            pre_skip,
            input_sample_rate,
            output_gain_q8,
            mapping_family,
            stream_count,
            coupled_count,
            channel_mapping,
        })
    }

    /// 出力ゲインの線形振幅倍率を返します（`output_gain_q8 == 0` 時は厳密 `1.0`）。
    pub fn output_gain_linear(&self) -> f32 {
        opus_q8_gain_to_linear(self.output_gain_q8)
    }

    /// `mapping_family` およびチャネル数に応じた標準チャネルマスクを返します。
    pub const fn channel_mask(&self) -> u32 {
        match (self.mapping_family, self.channels) {
            (1, 1) | (0, 1) => 0x0004,
            (1, 2) | (0, 2) => 0x0003,
            (1, 3) => 0x0007,
            (1, 4) => 0x0033,
            (1, 5) => 0x0037,
            (1, 6) => 0x003F,
            (1, 7) => 0x013F,
            (1, 8) => 0x063F,
            _ => 0,
        }
    }

    /// RFC 7845 §5.1 に従い `OpusHead` パケットをシリアライズします。
    pub fn encode_packet(&self, quota: &CodecQuota) -> CodecResult<Vec<u8>> {
        if self.version == 0 || (self.version >> 4) != 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "OpusHead バージョン番号は 1..=15 である必要があります",
            ));
        }
        quota.validate_channels(self.channels as u16)?;
        match self.mapping_family {
            0 => {
                if self.channels != 1 && self.channels != 2 {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidChannelCount,
                        "OpusHead Family 0 のチャネル数は 1 または 2 である必要があります",
                    ));
                }
                let mut out = Vec::with_capacity(OPUS_HEAD_MIN_BYTES);
                out.extend_from_slice(&OPUS_HEAD_MAGIC);
                out.push(self.version);
                out.push(self.channels);
                out.extend_from_slice(&self.pre_skip.to_le_bytes());
                out.extend_from_slice(&self.input_sample_rate.to_le_bytes());
                out.extend_from_slice(&self.output_gain_q8.to_le_bytes());
                out.push(0);
                Ok(out)
            }
            1 | 255 => {
                if self.mapping_family == 1 && self.channels > 8 {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidChannelCount,
                        "OpusHead Family 1 のチャネル数は 1..=8 である必要があります",
                    ));
                }
                if self.stream_count == 0 || self.coupled_count > self.stream_count {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidParameter,
                        "OpusHead の stream_count / coupled_count の関係が不正です",
                    ));
                }
                let total_coded =
                    (self.stream_count as u16).saturating_add(self.coupled_count as u16);
                if total_coded > 255 || self.channel_mapping.len() != (self.channels as usize) {
                    return Err(CodecError::new(
                        CodecErrorKind::InvalidParameter,
                        "OpusHead のマッピングテーブル長または総チャネル数が不正です",
                    ));
                }
                for &m in &self.channel_mapping {
                    if m != 255 && (m as u16) >= total_coded {
                        return Err(CodecError::new(
                            CodecErrorKind::InvalidParameter,
                            "OpusHead のマッピング値が符号化チャネル数範囲外です",
                        ));
                    }
                }
                let mut out = Vec::with_capacity(21usize.saturating_add(self.channels as usize));
                out.extend_from_slice(&OPUS_HEAD_MAGIC);
                out.push(self.version);
                out.push(self.channels);
                out.extend_from_slice(&self.pre_skip.to_le_bytes());
                out.extend_from_slice(&self.input_sample_rate.to_le_bytes());
                out.extend_from_slice(&self.output_gain_q8.to_le_bytes());
                out.push(self.mapping_family);
                out.push(self.stream_count);
                out.push(self.coupled_count);
                out.extend_from_slice(&self.channel_mapping);
                Ok(out)
            }
            _ => Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "未対応の OpusHead channel mapping family です（0 / 1 / 255 のみ対応）",
            )),
        }
    }
}

/// `OpusTags` の単一 `KEY=VALUE` エントリです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpusTagEntry {
    pub key: String,
    pub value: String,
}

/// RFC 7845 §5.2 `OpusTags`（コメントヘッダ）解析結果です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpusTags {
    vendor: String,
    entries: Vec<OpusTagEntry>,
    r128_track_gain_q8: Option<i16>,
    r128_album_gain_q8: Option<i16>,
    loop_info: Option<OpusLoopInfo>,
}

fn parse_ascii_u64(raw: &str) -> Option<u64> {
    let trimmed = raw.trim_ascii();
    if trimmed.is_empty() {
        return None;
    }
    let mut acc = 0u64;
    for &b in trimmed.as_bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    Some(acc)
}

fn parse_ascii_i16(raw: &str) -> Option<i16> {
    let trimmed = raw.trim_ascii();
    if trimmed.is_empty() {
        return None;
    }
    let (neg, digits) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    if digits.is_empty() {
        return None;
    }
    let mut acc = 0i32;
    for &b in digits.as_bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as i32)?;
        if acc > 32_768 {
            return None;
        }
    }
    let signed = if neg { -acc } else { acc };
    i16::try_from(signed).ok()
}

fn find_first_value<'a>(entries: &'a [OpusTagEntry], keys: &[&str]) -> Option<&'a str> {
    for &key in keys {
        for e in entries {
            if e.key.eq_ignore_ascii_case(key) {
                return Some(&e.value);
            }
        }
    }
    None
}

fn extract_loop_info(entries: &[OpusTagEntry]) -> Option<OpusLoopInfo> {
    let start_raw = find_first_value(entries, &LOOP_START_KEYS)?;
    let start_frame = parse_ascii_u64(start_raw)?;
    let end_tag = find_first_value(entries, &LOOP_END_KEYS);
    let len_tag = find_first_value(entries, &LOOP_LENGTH_KEYS);

    if end_tag.is_none() && len_tag.is_none() {
        return Some(OpusLoopInfo {
            start_frame,
            end_frame: None,
            length_frames: None,
        });
    }
    let valid_end = end_tag
        .and_then(parse_ascii_u64)
        .filter(|&e| e > start_frame);
    let valid_len = len_tag
        .and_then(parse_ascii_u64)
        .filter(|&l| l > 0 && start_frame.checked_add(l).is_some());

    match (valid_end, valid_len) {
        (Some(end), _) => Some(OpusLoopInfo {
            start_frame,
            end_frame: Some(end),
            length_frames: Some(end.saturating_sub(start_frame)),
        }),
        (None, Some(len)) => {
            let end = start_frame.checked_add(len)?;
            Some(OpusLoopInfo {
                start_frame,
                end_frame: Some(end),
                length_frames: Some(len),
            })
        }
        (None, None) => None,
    }
}

impl OpusTags {
    /// 空の `OpusTags` を構築します。
    pub fn empty() -> Self {
        Self {
            vendor: String::new(),
            entries: Vec::new(),
            r128_track_gain_q8: None,
            r128_album_gain_q8: None,
            loop_info: None,
        }
    }

    /// ベンダ文字列とコメントエントリ群を検証して `OpusTags` を構築します。
    pub fn create(
        vendor: &str,
        entries: Vec<OpusTagEntry>,
        quota: &CodecQuota,
    ) -> CodecResult<Self> {
        let mut total_meta = vendor.len() as u64;
        quota.validate_metadata_bytes(total_meta)?;
        if entries.len() > quota.max_chunks() {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "OpusTags のコメント件数がクォータ上限を超過しました",
            ));
        }
        for e in &entries {
            if e.key.is_empty() || e.key.contains('=') {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "OpusTags コメントのキー名は非空かつ '=' を含まない必要があります",
                ));
            }
            let item_len = (e.key.len() as u64)
                .saturating_add(1)
                .saturating_add(e.value.len() as u64);
            total_meta = total_meta
                .checked_add(item_len)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
            quota.validate_metadata_bytes(total_meta)?;
        }
        let r128_track_gain_q8 =
            find_first_value(&entries, &["R128_TRACK_GAIN"]).and_then(parse_ascii_i16);
        let r128_album_gain_q8 =
            find_first_value(&entries, &["R128_ALBUM_GAIN"]).and_then(parse_ascii_i16);
        let loop_info = extract_loop_info(&entries);
        Ok(Self {
            vendor: String::from(vendor),
            entries,
            r128_track_gain_q8,
            r128_album_gain_q8,
            loop_info,
        })
    }

    /// RFC 7845 §5.2 に従い `OpusTags` パケットをシリアライズします。
    pub fn encode_packet(&self, quota: &CodecQuota) -> CodecResult<Vec<u8>> {
        let mut total_meta = self.vendor.len() as u64;
        quota.validate_metadata_bytes(total_meta)?;
        if self.entries.len() > quota.max_chunks() {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "OpusTags のコメント件数がクォータ上限を超過しました",
            ));
        }
        let vendor_len_u32 = u32::try_from(self.vendor.len())
            .map_err(|_| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let count_u32 = u32::try_from(self.entries.len())
            .map_err(|_| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let mut out = Vec::with_capacity(16usize.saturating_add(self.vendor.len()));
        out.extend_from_slice(&OPUS_TAGS_MAGIC);
        out.extend_from_slice(&vendor_len_u32.to_le_bytes());
        out.extend_from_slice(self.vendor.as_bytes());
        out.extend_from_slice(&count_u32.to_le_bytes());
        for e in &self.entries {
            if e.key.is_empty() || e.key.contains('=') {
                return Err(CodecError::new(
                    CodecErrorKind::InvalidParameter,
                    "OpusTags コメントのキー名は非空かつ '=' を含まない必要があります",
                ));
            }
            let item_len = e
                .key
                .len()
                .checked_add(1)
                .and_then(|v| v.checked_add(e.value.len()))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            total_meta = total_meta
                .checked_add(item_len as u64)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
            quota.validate_metadata_bytes(total_meta)?;
            let item_len_u32 = u32::try_from(item_len)
                .map_err(|_| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            out.extend_from_slice(&item_len_u32.to_le_bytes());
            out.extend_from_slice(e.key.as_bytes());
            out.push(b'=');
            out.extend_from_slice(e.value.as_bytes());
        }
        Ok(out)
    }

    /// `OpusTags` パケットを `CodecQuota` 防御付きで解析します。
    pub fn parse_packet(packet: &[u8], quota: &CodecQuota) -> CodecResult<Self> {
        if packet.len() < 16 || packet.get(..8) != Some(OPUS_TAGS_MAGIC.as_slice()) {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "OpusTags パケットのマジックまたは長さが不正です",
            ));
        }
        let mut pos = 8usize;
        let vendor_len = read_u32_le_at(packet, pos)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
            as u64;
        pos = pos.saturating_add(4);
        let mut total_meta = vendor_len;
        quota.validate_metadata_bytes(total_meta)?;

        let rem_after_vendor_len = packet.len().saturating_sub(pos) as u64;
        if vendor_len.saturating_add(4) > rem_after_vendor_len {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "OpusTags の vendor 長がパケット長を超過しています",
            ));
        }
        let vendor_end = pos.saturating_add(vendor_len as usize);
        let vendor_bytes = packet
            .get(pos..vendor_end)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let vendor = core::str::from_utf8(vendor_bytes).map_err(|_| {
            CodecError::new(
                CodecErrorKind::CorruptHeader,
                "OpusTags の vendor 文字列が不正な UTF-8 です",
            )
        })?;
        pos = vendor_end;

        let count = read_u32_le_at(packet, pos)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        pos = pos.saturating_add(4);
        if (count as usize) > quota.max_chunks() {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "OpusTags のコメント件数がクォータ上限を超過しました",
            ));
        }
        let rem_bytes = packet.len().saturating_sub(pos) as u64;
        if (count as u64).saturating_mul(4) > rem_bytes {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "OpusTags のコメント件数がパケット残余サイズと矛盾しています",
            ));
        }

        let mut entries = Vec::with_capacity((count as usize).min(256));
        for _ in 0..count {
            let item_len = read_u32_le_at(packet, pos)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
                as u64;
            pos = pos.saturating_add(4);
            total_meta = total_meta
                .checked_add(item_len)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
            quota.validate_metadata_bytes(total_meta)?;

            let rem = packet.len().saturating_sub(pos) as u64;
            if item_len > rem {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "OpusTags コメントエントリ長がパケット残余サイズを超過しています",
                ));
            }
            let item_end = pos.saturating_add(item_len as usize);
            let item_bytes = packet
                .get(pos..item_end)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
            let item_str = core::str::from_utf8(item_bytes).map_err(|_| {
                CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "OpusTags コメントエントリが不正な UTF-8 です",
                )
            })?;
            pos = item_end;

            let Some(eq_pos) = item_str.find('=') else {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "OpusTags コメントエントリに区切り文字 '=' がありません",
                ));
            };
            let key = item_str.get(..eq_pos).unwrap_or("");
            let value = item_str.get(eq_pos.saturating_add(1)..).unwrap_or("");
            if key.is_empty() {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "OpusTags コメントのキー名が空です",
                ));
            }
            entries.push(OpusTagEntry {
                key: String::from(key),
                value: String::from(value),
            });
        }

        let r128_track_gain_q8 =
            find_first_value(&entries, &["R128_TRACK_GAIN"]).and_then(parse_ascii_i16);
        let r128_album_gain_q8 =
            find_first_value(&entries, &["R128_ALBUM_GAIN"]).and_then(parse_ascii_i16);
        let loop_info = extract_loop_info(&entries);

        Ok(Self {
            vendor: String::from(vendor),
            entries,
            r128_track_gain_q8,
            r128_album_gain_q8,
            loop_info,
        })
    }

    /// Vendor 文字列を返します。
    pub fn vendor(&self) -> &str {
        &self.vendor
    }

    /// 全タグエントリを返します。
    pub fn entries(&self) -> &[OpusTagEntry] {
        &self.entries
    }

    /// 大文字小文字非依存でキーに一致する最初の値を返します。
    pub fn get_first(&self, key: &str) -> Option<&str> {
        for e in &self.entries {
            if e.key.eq_ignore_ascii_case(key) {
                return Some(&e.value);
            }
        }
        None
    }

    /// `R128_TRACK_GAIN`（Q7.8 dB）を返します。
    pub const fn r128_track_gain_q8(&self) -> Option<i16> {
        self.r128_track_gain_q8
    }

    /// `R128_ALBUM_GAIN`（Q7.8 dB）を返します。
    pub const fn r128_album_gain_q8(&self) -> Option<i16> {
        self.r128_album_gain_q8
    }

    /// 抽出済みのゲーム用ループ情報を返します。
    pub const fn loop_info(&self) -> Option<OpusLoopInfo> {
        self.loop_info
    }
}
