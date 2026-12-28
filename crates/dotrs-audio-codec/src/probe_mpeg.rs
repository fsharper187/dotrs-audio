//! `probe.rs` から分離した MPEG ヘッダ・ID3v2 判定ヘルパーです。

pub(crate) fn is_valid_id3v2_prefix(header: &[u8]) -> bool {
    if header.len() < 5 || header.get(0..3) != Some(b"ID3") {
        return false;
    }
    let (Some(&ver_major), Some(&ver_rev)) = (header.get(3), header.get(4)) else {
        return false;
    };
    if ver_major == 0xFF || ver_rev == 0xFF {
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

fn parse_mpeg_header_basic(header: &[u8]) -> Option<(u8, u8, u8, u32, usize)> {
    let (Some(&b0), Some(&b1), Some(&b2), Some(&b3)) =
        (header.first(), header.get(1), header.get(2), header.get(3))
    else {
        return None;
    };
    if b0 != 0xFF || (b1 & 0xE0) != 0xE0 {
        return None;
    }
    let version = (b1 >> 3) & 0x03;
    let layer = (b1 >> 1) & 0x03;
    if version == 0x01 || layer == 0x00 {
        return None;
    }
    let has_crc = (b1 & 0x01) == 0;
    let bitrate_idx = ((b2 >> 4) & 0x0F) as usize;
    let sr_idx = ((b2 >> 2) & 0x03) as usize;
    let padding = u32::from((b2 & 0x02) != 0);
    if bitrate_idx == 0 || bitrate_idx >= 15 || sr_idx >= 3 {
        return None;
    }
    let sample_rate = match (version, sr_idx) {
        (0b11, 0) => 44_100u32,
        (0b11, 1) => 48_000u32,
        (0b11, 2) => 32_000u32,
        (0b10, 0) => 22_050u32,
        (0b10, 1) => 24_000u32,
        (0b10, 2) => 16_000u32,
        (0b00, 0) => 11_025u32,
        (0b00, 1) => 12_000u32,
        (0b00, 2) => 8_000u32,
        _ => return None,
    };
    let bitrate_kbps = match (version, layer, bitrate_idx) {
        (0b11, 0b01, 1) => 32u32,
        (0b11, 0b01, 2) => 40,
        (0b11, 0b01, 3) => 48,
        (0b11, 0b01, 4) => 56,
        (0b11, 0b01, 5) => 64,
        (0b11, 0b01, 6) => 80,
        (0b11, 0b01, 7) => 96,
        (0b11, 0b01, 8) => 112,
        (0b11, 0b01, 9) => 128,
        (0b11, 0b01, 10) => 160,
        (0b11, 0b01, 11) => 192,
        (0b11, 0b01, 12) => 224,
        (0b11, 0b01, 13) => 256,
        (0b11, 0b01, 14) => 320,
        (0b10 | 0b00, 0b01, 1) => 8,
        (0b10 | 0b00, 0b01, 2) => 16,
        (0b10 | 0b00, 0b01, 3) => 24,
        (0b10 | 0b00, 0b01, 4) => 32,
        (0b10 | 0b00, 0b01, 5) => 40,
        (0b10 | 0b00, 0b01, 6) => 48,
        (0b10 | 0b00, 0b01, 7) => 56,
        (0b10 | 0b00, 0b01, 8) => 64,
        (0b10 | 0b00, 0b01, 9) => 80,
        (0b10 | 0b00, 0b01, 10) => 96,
        (0b10 | 0b00, 0b01, 11) => 112,
        (0b10 | 0b00, 0b01, 12) => 128,
        (0b10 | 0b00, 0b01, 13) => 144,
        (0b10 | 0b00, 0b01, 14) => 160,
        _ => return Some((version, layer, b3, sample_rate, 0)),
    };
    let mult = if version == 0b11 { 144u32 } else { 72u32 };
    let frame_bytes = ((mult.saturating_mul(bitrate_kbps.saturating_mul(1_000))) / sample_rate)
        .saturating_add(padding) as usize;
    let is_mono = ((b3 >> 6) & 0x03) == 0b11;
    let side_bytes = match (version == 0b11, is_mono) {
        (true, true) => 17usize,
        (true, false) => 32usize,
        (false, true) => 9usize,
        (false, false) => 17usize,
    };
    let min_bytes = (if has_crc { 6usize } else { 4usize }).saturating_add(side_bytes);
    if frame_bytes < min_bytes {
        return None;
    }
    Some((version, layer, b3, sample_rate, frame_bytes))
}

pub(crate) fn is_mp3_layer3_sync(header: &[u8]) -> bool {
    let Some((version, layer, _b3, sample_rate, frame_bytes)) = parse_mpeg_header_basic(header)
    else {
        return false;
    };
    if layer != 0b01 || frame_bytes == 0 {
        return false;
    }
    if header.len() >= frame_bytes.saturating_add(4) {
        let Some(tail) = header.get(frame_bytes..) else {
            return false;
        };
        if tail.starts_with(b"TAG")
            || tail.starts_with(b"APETAGEX")
            || tail.starts_with(b"LYRICSBEGIN")
        {
            return true;
        }
        let Some((v2, l2, _b32, sr2, _fb2)) = parse_mpeg_header_basic(tail) else {
            return false;
        };
        return v2 == version && l2 == 0b01 && sr2 == sample_rate;
    }
    true
}

pub(crate) fn is_mpeg_layer1_or_2_sync(header: &[u8]) -> bool {
    matches!(
        parse_mpeg_header_basic(header),
        Some((_, 0b11 | 0b10, _, _, _))
    )
}
