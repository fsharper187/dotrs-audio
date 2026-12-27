//! Vorbis Comment ヘッダ（Packet 2）およびゲーム用ループタグ解析です。

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;

/// Vorbis Comment ヘッダパケット先頭識別子（`0x03` + `"vorbis"`）。
pub const VORBIS_PACKET_COMMENT: [u8; 7] = [0x03, b'v', b'o', b'r', b'b', b'i', b's'];

const LOOP_START_KEYS: [&str; 3] = ["LOOPSTART", "LOOP_START", "LOOPPOINT"];
const LOOP_LENGTH_KEYS: [&str; 2] = ["LOOPLENGTH", "LOOP_LENGTH"];
const LOOP_END_KEYS: [&str; 2] = ["LOOPEND", "LOOP_END"];

/// Vorbis Comment の単一 `KEY=VALUE` エントリです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VorbisCommentEntry {
    pub key: String,
    pub value: String,
}

impl VorbisCommentEntry {
    /// キー文字列を返します。
    pub fn key(&self) -> &str {
        &self.key
    }

    /// 値文字列を返します。
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// Vorbis Comment から抽出されたゲーム用サンプルフレーム単位ループ情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VorbisLoopInfo {
    pub start_frame: u64,
    pub end_frame: Option<u64>,
    pub length_frames: Option<u64>,
}

impl VorbisLoopInfo {
    /// 総フレーム数が判明している場合に有効なループ区間 `(start, end)` を解決します。
    ///
    /// `start_frame >= total_frames` または実効終端 `end <= start_frame` のときは `None` を返します。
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

/// 解析済み Vorbis Comment メタデータです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VorbisComment {
    vendor: String,
    entries: Vec<VorbisCommentEntry>,
    loop_info: Option<VorbisLoopInfo>,
}

fn read_u32_le_from(data: &[u8], pos: &mut usize) -> CodecResult<u32> {
    let end = pos
        .checked_add(4)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    let slice = data.get(*pos..end).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::UnexpectedEof,
            "Vorbis Comment の長さフィールドが不足しています",
        )
    })?;
    let arr = <[u8; 4]>::try_from(slice)
        .map_err(|_| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    *pos = end;
    Ok(u32::from_le_bytes(arr))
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

fn find_first_entry<'a>(entries: &'a [VorbisCommentEntry], keys: &[&str]) -> Option<&'a str> {
    for &key in keys {
        for entry in entries {
            if entry.key.eq_ignore_ascii_case(key) {
                return Some(&entry.value);
            }
        }
    }
    None
}

fn resolve_loop_info(entries: &[VorbisCommentEntry]) -> Option<VorbisLoopInfo> {
    let start_raw = find_first_entry(entries, &LOOP_START_KEYS)?;
    let start_frame = parse_ascii_u64(start_raw)?;

    let end_tag = find_first_entry(entries, &LOOP_END_KEYS);
    let len_tag = find_first_entry(entries, &LOOP_LENGTH_KEYS);

    if end_tag.is_none() && len_tag.is_none() {
        return Some(VorbisLoopInfo {
            start_frame,
            end_frame: None,
            length_frames: None,
        });
    }

    let valid_end = end_tag
        .and_then(parse_ascii_u64)
        .filter(|&end| end > start_frame);
    let valid_len = len_tag
        .and_then(parse_ascii_u64)
        .filter(|&len| len > 0 && start_frame.checked_add(len).is_some());

    match (valid_end, valid_len) {
        (Some(end), _) => Some(VorbisLoopInfo {
            start_frame,
            end_frame: Some(end),
            length_frames: Some(end.saturating_sub(start_frame)),
        }),
        (None, Some(len)) => {
            let end = start_frame.checked_add(len)?;
            Some(VorbisLoopInfo {
                start_frame,
                end_frame: Some(end),
                length_frames: Some(len),
            })
        }
        (None, None) => None,
    }
}

impl VorbisComment {
    /// Vendor 文字列とコメント一覧から構築し、ループタグ情報を自動抽出します。
    pub fn from_parts(vendor: String, entries: Vec<VorbisCommentEntry>) -> Self {
        let loop_info = resolve_loop_info(&entries);
        Self {
            vendor,
            entries,
            loop_info,
        }
    }

    /// 空の Vorbis Comment を構築します。
    pub fn empty() -> Self {
        Self {
            vendor: String::new(),
            entries: Vec::new(),
            loop_info: None,
        }
    }

    /// Vorbis Comment ヘッダパケット（Packet 2）をクォータ防御付きで解析します。
    pub fn parse_packet(packet: &[u8], quota: &CodecQuota) -> CodecResult<Self> {
        if packet.len() < 12 || packet.get(..7) != Some(VORBIS_PACKET_COMMENT.as_slice()) {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Comment パケットのヘッダ識別子が不正です",
            ));
        }
        let mut pos = 7usize;
        let vendor_len = read_u32_le_from(packet, &mut pos)? as u64;
        let mut total_meta_bytes = vendor_len;
        quota.validate_metadata_bytes(total_meta_bytes)?;

        let remain_after_vendor_len = packet.len().saturating_sub(pos) as u64;
        if vendor_len.saturating_add(5) > remain_after_vendor_len {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Comment の vendor 長がパケット長を超過しています",
            ));
        }
        let vendor_end = pos.saturating_add(vendor_len as usize);
        let vendor_bytes = packet
            .get(pos..vendor_end)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let vendor = core::str::from_utf8(vendor_bytes).map_err(|_| {
            CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Comment の vendor 文字列が不正な UTF-8 です",
            )
        })?;
        pos = vendor_end;

        let count = read_u32_le_from(packet, &mut pos)?;
        if (count as usize) > quota.max_chunks() {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "Vorbis Comment のエントリ件数がクォータ上限を超過しました",
            ));
        }
        let remain_bytes = packet.len().saturating_sub(pos) as u64;
        let min_needed = (count as u64).saturating_mul(4).saturating_add(1);
        if min_needed > remain_bytes {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Comment のエントリ件数がパケット残余サイズと矛盾しています",
            ));
        }

        let mut entries = Vec::with_capacity((count as usize).min(256));
        for _ in 0..count {
            let item_len = read_u32_le_from(packet, &mut pos)? as u64;
            total_meta_bytes = total_meta_bytes
                .checked_add(item_len)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
            quota.validate_metadata_bytes(total_meta_bytes)?;

            let rem = packet.len().saturating_sub(pos) as u64;
            if item_len.saturating_add(1) > rem {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Comment エントリ長がパケット残余サイズを超過しています",
                ));
            }
            let item_end = pos.saturating_add(item_len as usize);
            let item_bytes = packet
                .get(pos..item_end)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
            let item_str = core::str::from_utf8(item_bytes).map_err(|_| {
                CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Comment エントリが不正な UTF-8 です",
                )
            })?;
            pos = item_end;

            let Some(eq_pos) = item_str.find('=') else {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Comment エントリに区切り文字 '=' がありません",
                ));
            };
            let key = item_str.get(..eq_pos).unwrap_or("");
            let value = item_str.get(eq_pos.saturating_add(1)..).unwrap_or("");
            if key.is_empty() {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Comment のキー名が空です",
                ));
            }
            entries.push(VorbisCommentEntry {
                key: String::from(key),
                value: String::from(value),
            });
        }

        let &framing_byte = packet.get(pos).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::UnexpectedEof,
                "Vorbis Comment の framing_bit が欠落しています",
            )
        })?;
        if (framing_byte & 0x01) == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Comment の framing_bit が 1 ではありません",
            ));
        }

        Ok(Self::from_parts(String::from(vendor), entries))
    }

    /// Vendor 文字列を返します。
    pub fn vendor(&self) -> &str {
        &self.vendor
    }

    /// コメントエントリ一覧を返します。
    pub fn entries(&self) -> &[VorbisCommentEntry] {
        &self.entries
    }

    /// コメントエントリ件数を返します。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// コメントが空かどうかを返します。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// ASCII 大文字小文字非依存でキーに一致する最初の値を返します。
    pub fn get_first(&self, key: &str) -> Option<&str> {
        for entry in &self.entries {
            if entry.key.eq_ignore_ascii_case(key) {
                return Some(&entry.value);
            }
        }
        None
    }

    /// 抽出済みのゲーム用ループ情報を返します。
    pub const fn loop_info(&self) -> Option<VorbisLoopInfo> {
        self.loop_info
    }
}
