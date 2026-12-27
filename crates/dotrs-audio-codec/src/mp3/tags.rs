//! ID3v2 / ID3v1 / APEv1・v2 / Lyrics3v2 タグスキップおよび Xing / Info / LAME / VBRI 解析です。

use crate::error::CodecResult;
use crate::io::CodecReadSeek;
use crate::mp3::header::Mp3FrameHeader;
use crate::quota::CodecQuota;

/// MP3 Layer III デコーダ固有の合成遅延（サンプルフレーム数）です。
pub const MP3_DECODER_DELAY: u16 = 529;

const ITUN_SMPB_STACK_LIMIT: usize = 512;
const MAX_LEADING_ZERO_SCAN: usize = 16_384;

/// 検出された VBR / ギャップレスメタデータヘッダの種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mp3VbrHeaderKind {
    Info,
    None,
    Vbri,
    Xing,
}

/// MP3 のギャップレス再生情報および VBR メタデータ情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mp3GaplessInfo {
    pub vbr_header: Mp3VbrHeaderKind,
    pub has_gapless_tag: bool,
    pub encoder_delay: u16,
    pub encoder_padding: u16,
    pub decoder_delay: u16,
    pub lead_in_trim_frames: u32,
    pub tail_trim_frames: u32,
    pub vbr_frames: Option<u32>,
    pub vbr_bytes: Option<u32>,
    pub valid_pcm_frames: Option<u64>,
}

impl Mp3GaplessInfo {
    /// 既定の空ギャップレス情報を返します。
    pub const fn empty() -> Self {
        Self {
            vbr_header: Mp3VbrHeaderKind::None,
            has_gapless_tag: false,
            encoder_delay: 0,
            encoder_padding: 0,
            decoder_delay: MP3_DECODER_DELAY,
            lead_in_trim_frames: 0,
            tail_trim_frames: 0,
            vbr_frames: None,
            vbr_bytes: None,
            valid_pcm_frames: None,
        }
    }

    /// 検出済みの遅延・パディング値からデコーダ補正込みトリム量を再計算します。
    pub fn compute_trim(&mut self) {
        self.decoder_delay = MP3_DECODER_DELAY;
        if self.has_gapless_tag {
            self.lead_in_trim_frames =
                u32::from(self.encoder_delay).saturating_add(u32::from(MP3_DECODER_DELAY));
            self.tail_trim_frames =
                u32::from(self.encoder_padding).saturating_sub(u32::from(MP3_DECODER_DELAY));
        } else {
            self.lead_in_trim_frames = 0;
            self.tail_trim_frames = 0;
        }
    }

    /// 生オーディオフレーム数とトリム設定から論理出力フレーム数を算出します。
    pub fn effective_total_frames(&self, raw_pcm_frames: u64, apply_trim: bool) -> u64 {
        if !apply_trim || !self.has_gapless_tag {
            return raw_pcm_frames;
        }
        let max_after_lead = raw_pcm_frames.saturating_sub(u64::from(self.lead_in_trim_frames));
        let computed = max_after_lead.saturating_sub(u64::from(self.tail_trim_frames));
        if let Some(valid) = self.valid_pcm_frames {
            valid.min(max_after_lead)
        } else {
            computed
        }
    }
}

/// ID3v2 `iTunSMPB` コメントフレームから抽出したギャップレス情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItunSmpbInfo {
    pub encoder_delay: u16,
    pub encoder_padding: u16,
    pub valid_pcm_frames: Option<u64>,
}

/// 先頭 ID3v2 タグ群スキップ処理の結果です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Id3v2SkipResult {
    pub audio_start_offset: u64,
    pub itun_smpb: Option<ItunSmpbInfo>,
    pub tag_count: usize,
}

/// Xing / Info / LAME / VBRI フレーム解析結果です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VbrTagParseResult {
    pub kind: Mp3VbrHeaderKind,
    pub vbr_frames: Option<u32>,
    pub vbr_bytes: Option<u32>,
    pub quality: Option<u32>,
    pub has_lame_tag: bool,
    pub encoder_delay: u16,
    pub encoder_padding: u16,
    pub toc: Option<[u8; 100]>,
}

/// 4 バイト Synchsafe 整数（各バイト最上位ビット 0）を復号します。
pub fn decode_synchsafe_u32(bytes: [u8; 4]) -> Option<u32> {
    let [b0, b1, b2, b3] = bytes;
    if (b0 | b1 | b2 | b3) >= 0x80 {
        return None;
    }
    Some(((b0 as u32) << 21) | ((b1 as u32) << 14) | ((b2 as u32) << 7) | (b3 as u32))
}

/// 先頭バイト列が有効な ID3v2 ヘッダ接頭辞かを厳密判定します。
pub fn is_valid_id3v2_header(header: &[u8]) -> bool {
    if header.len() < 3 || header.get(0..3) != Some(b"ID3") {
        return false;
    }
    if let Some(&ver_major) = header.get(3)
        && ver_major == 0xFF
    {
        return false;
    }
    if let Some(&ver_rev) = header.get(4)
        && ver_rev == 0xFF
    {
        return false;
    }
    let check_end = header.len().min(10);
    let mut i = 6usize;
    while i < check_end {
        let Some(&b) = header.get(i) else {
            break;
        };
        if b >= 0x80 {
            return false;
        }
        i = i.saturating_add(1);
    }
    true
}

fn read_u16_be(bytes: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let arr: [u8; 2] = bytes.get(off..end)?.try_into().ok()?;
    Some(u16::from_be_bytes(arr))
}

fn read_u24_be(bytes: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(3)?;
    let [b0, b1, b2]: [u8; 3] = bytes.get(off..end)?.try_into().ok()?;
    Some(((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32))
}

fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let arr: [u8; 4] = bytes.get(off..end)?.try_into().ok()?;
    Some(u32::from_be_bytes(arr))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let arr: [u8; 4] = bytes.get(off..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

fn read_exact_at(reader: &mut dyn CodecReadSeek, offset: u64, dst: &mut [u8]) -> CodecResult<bool> {
    let _ = reader.seek_abs(offset)?;
    let mut filled = 0usize;
    while filled < dst.len() {
        let Some(rem) = dst.get_mut(filled..) else {
            break;
        };
        let n = reader.read_up_to(rem)?;
        if n == 0 {
            return Ok(false);
        }
        filled = filled.saturating_add(n);
    }
    Ok(true)
}

fn decode_ascii_text(encoding: u8, payload: &[u8], out: &mut [u8; ITUN_SMPB_STACK_LIMIT]) -> usize {
    let mut n = 0usize;
    match encoding {
        0 | 3 => {
            for &b in payload {
                if b == 0 {
                    if let Some(slot) = out.get_mut(n) {
                        *slot = 0;
                        n = n.saturating_add(1);
                    }
                    continue;
                }
                if let Some(slot) = out.get_mut(n) {
                    *slot = b;
                    n = n.saturating_add(1);
                } else {
                    break;
                }
            }
        }
        1 | 2 => {
            let mut pos = 0usize;
            let mut big_endian = encoding == 2;
            if encoding == 1
                && let Some(bom) = payload.get(0..2)
            {
                if bom == [0xFF, 0xFE] {
                    big_endian = false;
                    pos = 2;
                } else if bom == [0xFE, 0xFF] {
                    big_endian = true;
                    pos = 2;
                }
            }
            while let Some(pair) = payload.get(pos..pos.saturating_add(2)) {
                pos = pos.saturating_add(2);
                let Ok([a, b]) = <[u8; 2]>::try_from(pair) else {
                    break;
                };
                let code = if big_endian {
                    u16::from_be_bytes([a, b])
                } else {
                    u16::from_le_bytes([a, b])
                };
                if code == 0xFEFF {
                    continue;
                }
                let ch = if code < 0x80 { code as u8 } else { b'?' };
                if let Some(slot) = out.get_mut(n) {
                    *slot = ch;
                    n = n.saturating_add(1);
                } else {
                    break;
                }
            }
        }
        _ => {}
    }
    n
}

fn parse_hex_u64(token: &[u8]) -> Option<u64> {
    if token.is_empty() {
        return None;
    }
    let mut val = 0u64;
    for &b in token {
        let d = match b {
            b'0'..=b'9' => u64::from(b - b'0'),
            b'a'..=b'f' => u64::from(b - b'a' + 10),
            b'A'..=b'F' => u64::from(b - b'A' + 10),
            _ => return None,
        };
        val = val.checked_mul(16)?.checked_add(d)?;
    }
    Some(val)
}

fn parse_itun_smpb_comm(payload: &[u8]) -> Option<ItunSmpbInfo> {
    if payload.len() < 6 {
        return None;
    }
    let encoding = *payload.first()?;
    let body = payload.get(4..)?;
    let mut decoded = [0u8; ITUN_SMPB_STACK_LIMIT];
    let len = decode_ascii_text(encoding, body, &mut decoded);
    let text = decoded.get(..len)?;
    let nul_pos = text.iter().position(|&b| b == 0)?;
    let desc = text.get(..nul_pos)?;
    if desc != b"iTunSMPB" {
        return None;
    }
    let val_bytes = text.get(nul_pos.saturating_add(1)..)?;
    let mut fields = [0u64; 4];
    let mut count = 0usize;
    for part in val_bytes.split(|&b| b == b' ' || b == b'\t' || b == 0) {
        if part.is_empty() {
            continue;
        }
        let parsed = parse_hex_u64(part)?;
        if let Some(slot) = fields.get_mut(count) {
            *slot = parsed;
        }
        count = count.saturating_add(1);
        if count >= 4 {
            break;
        }
    }
    if count < 3 {
        return None;
    }
    let [_f0, f1, f2, f3] = fields;
    let delay = u16::try_from(f1).ok()?;
    let padding = u16::try_from(f2).ok()?;
    let valid_pcm_frames = if count >= 4 && f3 > 0 { Some(f3) } else { None };
    Some(ItunSmpbInfo {
        encoder_delay: delay,
        encoder_padding: padding,
        valid_pcm_frames,
    })
}

fn scan_id3v2_for_itun_smpb(
    reader: &mut dyn CodecReadSeek,
    ver_major: u8,
    flags: u8,
    body_start: u64,
    body_len: u64,
) -> CodecResult<Option<ItunSmpbInfo>> {
    let body_end = body_start.saturating_add(body_len);
    let mut pos = body_start;

    if (flags & 0x40) != 0 && (ver_major == 3 || ver_major == 4) {
        let mut ext_hdr = [0u8; 4];
        if !read_exact_at(reader, pos, &mut ext_hdr)? {
            return Ok(None);
        }
        let ext_len = if ver_major == 4 {
            let Some(s) = decode_synchsafe_u32(ext_hdr) else {
                return Ok(None);
            };
            u64::from(s)
        } else {
            u64::from(u32::from_be_bytes(ext_hdr)).saturating_add(4)
        };
        if ext_len == 0 || pos.saturating_add(ext_len) > body_end {
            return Ok(None);
        }
        pos = pos.saturating_add(ext_len);
    }

    let hdr_size: usize = if ver_major == 2 { 6 } else { 10 };
    let mut hdr_buf = [0u8; 10];
    let mut comm_buf = [0u8; ITUN_SMPB_STACK_LIMIT];

    while pos.saturating_add(hdr_size as u64) <= body_end {
        let Some(hdr_slice) = hdr_buf.get_mut(..hdr_size) else {
            break;
        };
        if !read_exact_at(reader, pos, hdr_slice)? {
            break;
        }
        if hdr_slice.first() == Some(&0) {
            break;
        }
        let (is_comm, frame_size, compressed_or_encrypted) = if ver_major == 2 {
            let is_c = hdr_slice.get(0..3) == Some(b"COM");
            let sz = read_u24_be(hdr_slice, 3).unwrap_or(0) as u64;
            (is_c, sz, false)
        } else {
            let is_c = hdr_slice.get(0..4) == Some(b"COMM");
            let sz = if ver_major == 4 {
                let Ok(arr) = <[u8; 4]>::try_from(hdr_slice.get(4..8).unwrap_or(&[])) else {
                    break;
                };
                match decode_synchsafe_u32(arr) {
                    Some(v) => u64::from(v),
                    None => break,
                }
            } else {
                u64::from(read_u32_be(hdr_slice, 4).unwrap_or(0))
            };
            let f_flags = read_u16_be(hdr_slice, 8).unwrap_or(0);
            let skip_flag = if ver_major == 3 {
                (f_flags & 0x00C0) != 0
            } else {
                (f_flags & 0x000C) != 0
            };
            (is_c, sz, skip_flag)
        };

        if frame_size == 0 {
            break;
        }
        let payload_start = pos.saturating_add(hdr_size as u64);
        let next_pos = payload_start.saturating_add(frame_size);
        if next_pos > body_end {
            break;
        }
        if is_comm && !compressed_or_encrypted && frame_size <= (ITUN_SMPB_STACK_LIMIT as u64) {
            let sz = frame_size as usize;
            if let Some(dst) = comm_buf.get_mut(..sz)
                && read_exact_at(reader, payload_start, dst)?
                && let Some(info) = parse_itun_smpb_comm(dst)
            {
                return Ok(Some(info));
            }
        }
        pos = next_pos;
    }

    Ok(None)
}

/// 先頭の連続 ID3v2 タグとゼロパディングをクォータ内でスキップします。
pub fn skip_leading_id3v2(
    reader: &mut dyn CodecReadSeek,
    stream_len: u64,
    quota: &CodecQuota,
) -> CodecResult<Id3v2SkipResult> {
    let mut pos = 0u64;
    let mut total_meta = 0u64;
    let mut tag_count = 0usize;
    let mut itun_smpb: Option<ItunSmpbInfo> = None;

    while pos.saturating_add(10) <= stream_len {
        let mut hdr = [0u8; 10];
        if !read_exact_at(reader, pos, &mut hdr)? {
            break;
        }
        if !is_valid_id3v2_header(&hdr) {
            break;
        }
        let Ok(size_arr) = <[u8; 4]>::try_from(hdr.get(6..10).unwrap_or(&[])) else {
            break;
        };
        let Some(body_len_u32) = decode_synchsafe_u32(size_arr) else {
            break;
        };
        let ver_major = *hdr.get(3).unwrap_or(&0);
        let flags = *hdr.get(5).unwrap_or(&0);
        let footer_len = if (flags & 0x10) != 0 { 10u64 } else { 0u64 };
        let body_len = u64::from(body_len_u32);
        let tag_total = 10u64.saturating_add(body_len).saturating_add(footer_len);

        total_meta = total_meta.saturating_add(tag_total);
        quota.validate_metadata_bytes(total_meta)?;

        let body_start = pos.saturating_add(10);
        let body_limit = body_len.min(stream_len.saturating_sub(body_start));
        if itun_smpb.is_none() && (flags & 0x80) == 0 && ver_major <= 4 {
            itun_smpb = scan_id3v2_for_itun_smpb(reader, ver_major, flags, body_start, body_limit)?;
        }

        pos = pos.saturating_add(tag_total).min(stream_len);
        tag_count = tag_count.saturating_add(1);
    }

    let zero_limit = MAX_LEADING_ZERO_SCAN.min(quota.max_metadata_bytes());
    let mut zero_skipped = 0usize;
    let mut zbuf = [0u8; 128];
    while pos < stream_len && zero_skipped < zero_limit {
        let rem = (stream_len.saturating_sub(pos)) as usize;
        let to_read = rem
            .min(zbuf.len())
            .min(zero_limit.saturating_sub(zero_skipped));
        let Some(dst) = zbuf.get_mut(..to_read) else {
            break;
        };
        if !read_exact_at(reader, pos, dst)? {
            break;
        }
        let non_zero = dst.iter().position(|&b| b != 0);
        match non_zero {
            Some(off) => {
                pos = pos.saturating_add(off as u64);
                break;
            }
            None => {
                pos = pos.saturating_add(to_read as u64);
                zero_skipped = zero_skipped.saturating_add(to_read);
            }
        }
    }

    Ok(Id3v2SkipResult {
        audio_start_offset: pos,
        itun_smpb,
        tag_count,
    })
}

/// ストリーム末尾の ID3v1 / ID3v1+ / APEv1-2 / Lyrics3v2 を除いた有効終端位置を返します。
pub fn find_trailing_tag_end(
    reader: &mut dyn CodecReadSeek,
    start_offset: u64,
    stream_len: u64,
) -> CodecResult<u64> {
    let mut end = stream_len;
    let mut stripped_any = true;
    while stripped_any && end > start_offset {
        stripped_any = false;
        // ID3v1 (128 bytes)
        if end.saturating_sub(start_offset) >= 128 {
            let mut magic = [0u8; 3];
            let pos = end.saturating_sub(128);
            if read_exact_at(reader, pos, &mut magic)? && &magic == b"TAG" {
                end = pos;
                stripped_any = true;
                // ID3v1+ (227 bytes immediately before ID3v1)
                if end.saturating_sub(start_offset) >= 227 {
                    let mut ext_magic = [0u8; 4];
                    let ext_pos = end.saturating_sub(227);
                    if read_exact_at(reader, ext_pos, &mut ext_magic)? && &ext_magic == b"TAG+" {
                        end = ext_pos;
                    }
                }
                continue;
            }
        }
        // APEv1 / APEv2 (32-byte footer)
        if end.saturating_sub(start_offset) >= 32 {
            let mut footer = [0u8; 32];
            let fpos = end.saturating_sub(32);
            if read_exact_at(reader, fpos, &mut footer)? && footer.get(0..8) == Some(b"APETAGEX") {
                let tag_size = u64::from(read_u32_le(&footer, 12).unwrap_or(0));
                let flags = read_u32_le(&footer, 20).unwrap_or(0);
                let has_header = (flags & (1u32 << 31)) != 0;
                let total_ape = tag_size.saturating_add(if has_header { 32 } else { 0 });
                if tag_size >= 32 && total_ape <= end.saturating_sub(start_offset) {
                    end = end.saturating_sub(total_ape);
                    stripped_any = true;
                    continue;
                }
            }
        }
        // Lyrics3v2
        if end.saturating_sub(start_offset) >= 15 {
            let mut ly_end = [0u8; 15];
            let lpos = end.saturating_sub(15);
            if read_exact_at(reader, lpos, &mut ly_end)? && ly_end.get(6..15) == Some(b"LYRICS200")
            {
                let mut len_val = 0u64;
                let mut ok = true;
                for &d in ly_end.get(0..6).unwrap_or(&[]) {
                    if !d.is_ascii_digit() {
                        ok = false;
                        break;
                    }
                    len_val = len_val
                        .saturating_mul(10)
                        .saturating_add(u64::from(d - b'0'));
                }
                let total_ly = len_val.saturating_add(15);
                if ok && len_val >= 11 && total_ly <= end.saturating_sub(start_offset) {
                    let begin_pos = end.saturating_sub(total_ly);
                    let mut begin_tag = [0u8; 11];
                    if read_exact_at(reader, begin_pos, &mut begin_tag)?
                        && &begin_tag == b"LYRICSBEGIN"
                    {
                        end = begin_pos;
                        stripped_any = true;
                    }
                }
            }
        }
    }
    Ok(end)
}

fn is_known_lame_encoder(tag: &[u8]) -> bool {
    tag.starts_with(b"LAME")
        || tag.starts_with(b"Lavc")
        || tag.starts_with(b"Lavf")
        || tag.starts_with(b"GOGO")
}

/// 第 1 MP3 フレーム内の Xing / Info / LAME Info Tag / VBRI ヘッダを解析します。
pub fn parse_vbr_header_frame(
    header: &Mp3FrameHeader,
    frame_bytes: &[u8],
) -> Option<VbrTagParseResult> {
    let xing_off = header.main_data_offset();
    if let Some(tag) = frame_bytes.get(xing_off..xing_off.saturating_add(4))
        && (tag == b"Xing" || tag == b"Info")
    {
        let kind = if tag == b"Xing" {
            Mp3VbrHeaderKind::Xing
        } else {
            Mp3VbrHeaderKind::Info
        };
        let mut cursor = xing_off.saturating_add(4);
        let flags = read_u32_be(frame_bytes, cursor)?;
        cursor = cursor.saturating_add(4);

        let vbr_frames = if (flags & 0x01) != 0 {
            let v = read_u32_be(frame_bytes, cursor)?;
            cursor = cursor.saturating_add(4);
            Some(v)
        } else {
            None
        };
        let vbr_bytes = if (flags & 0x02) != 0 {
            let v = read_u32_be(frame_bytes, cursor)?;
            cursor = cursor.saturating_add(4);
            Some(v)
        } else {
            None
        };
        let toc = if (flags & 0x04) != 0 {
            let slice = frame_bytes.get(cursor..cursor.saturating_add(100))?;
            cursor = cursor.saturating_add(100);
            slice.try_into().ok()
        } else {
            None
        };
        let quality = if (flags & 0x08) != 0 {
            let v = read_u32_be(frame_bytes, cursor)?;
            cursor = cursor.saturating_add(4);
            Some(v)
        } else {
            None
        };

        let mut has_lame_tag = false;
        let mut encoder_delay = 0u16;
        let mut encoder_padding = 0u16;
        if let Some(enc_slice) = frame_bytes.get(cursor..cursor.saturating_add(24))
            && is_known_lame_encoder(enc_slice)
            && let (Some(&g0), Some(&g1), Some(&g2)) =
                (enc_slice.get(21), enc_slice.get(22), enc_slice.get(23))
        {
            has_lame_tag = true;
            encoder_delay = ((g0 as u16) << 4) | ((g1 as u16) >> 4);
            encoder_padding = (((g1 as u16) & 0x0F) << 8) | (g2 as u16);
        }

        return Some(VbrTagParseResult {
            kind,
            vbr_frames,
            vbr_bytes,
            quality,
            has_lame_tag,
            encoder_delay,
            encoder_padding,
            toc,
        });
    }

    if let Some(vbri) = frame_bytes.get(36..40)
        && vbri == b"VBRI"
    {
        let _version = read_u16_be(frame_bytes, 40)?;
        let _delay = read_u16_be(frame_bytes, 42)?;
        let quality = read_u16_be(frame_bytes, 44).map(u32::from);
        let vbr_bytes = read_u32_be(frame_bytes, 46);
        let vbr_frames = read_u32_be(frame_bytes, 50);
        return Some(VbrTagParseResult {
            kind: Mp3VbrHeaderKind::Vbri,
            vbr_frames,
            vbr_bytes,
            quality,
            has_lame_tag: false,
            encoder_delay: 0,
            encoder_padding: 0,
            toc: None,
        });
    }

    None
}
