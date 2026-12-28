use alloc::boxed::Box;
use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::{CodecError, CodecErrorKind, CodecResult};
#[cfg(feature = "fs")]
use crate::io::FileReader;
use crate::io::{CodecReadSeek, SliceReader};
use crate::quota::CodecQuota;
use crate::traits::{AudioDecoder, decode_all_f32, decode_all_f64, decode_all_i16, decode_all_i32};
use crate::types::{AudioStreamInfo, ContainerFormat};

/// Sony Wave64 最上位 `riff` GUID。
pub const GUID_W64_RIFF: [u8; 16] = [
    0x72, 0x69, 0x66, 0x66, 0x2E, 0x91, 0xCF, 0x11, 0xA5, 0xD6, 0x28, 0xDB, 0x04, 0xC1, 0x00, 0x00,
];

/// Sony Wave64 `wave` GUID。
pub const GUID_W64_WAVE: [u8; 16] = [
    0x77, 0x61, 0x76, 0x65, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];

fn is_valid_id3v2_prefix(header: &[u8]) -> bool {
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

fn is_mp3_layer3_sync(header: &[u8]) -> bool {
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

fn is_mpeg_layer1_or_2_sync(header: &[u8]) -> bool {
    matches!(
        parse_mpeg_header_basic(header),
        Some((_, 0b11 | 0b10, _, _, _))
    )
}

/// 先頭マジックバイト列（最大 40 バイト推奨）からコンテナ種別を O(1) で判定します。
pub fn probe_container(header: &[u8]) -> ContainerFormat {
    if header.len() >= 40
        && header.get(0..16) == Some(GUID_W64_RIFF.as_slice())
        && header.get(24..40) == Some(GUID_W64_WAVE.as_slice())
    {
        return ContainerFormat::Wave64;
    }
    if header.len() >= 12 {
        let tag = header.get(0..4);
        let form = header.get(8..12);
        if tag == Some(b"RIFF") && form == Some(b"WAVE") {
            return ContainerFormat::Wav;
        }
        if (tag == Some(b"RF64") || tag == Some(b"BW64")) && form == Some(b"WAVE") {
            return ContainerFormat::Rf64;
        }
        if tag == Some(b"FORM") && form == Some(b"AIFF") {
            return ContainerFormat::Aiff;
        }
        if tag == Some(b"FORM") && form == Some(b"AIFC") {
            return ContainerFormat::Aifc;
        }
    }
    if header.len() >= 8 && header.get(4..8) == Some(b"ftyp") {
        return ContainerFormat::IsoBmff;
    }
    if header.len() >= 6
        && header.get(0..4) == Some(b"caff")
        && header.get(4..6) == Some(&[0x00, 0x01])
    {
        return ContainerFormat::Caf;
    }
    if header.len() >= 4 {
        match header.get(0..4) {
            Some(b".snd") => return ContainerFormat::Au,
            Some(b"qoaf") => return ContainerFormat::Qoa,
            Some(b"fLaC") => return ContainerFormat::Flac,
            Some(b"OggS") => return ContainerFormat::Ogg,
            Some(b"wvpk") => return ContainerFormat::WavPack,
            Some(b"MThd") => return ContainerFormat::Smf,
            _ => {}
        }
    }
    if is_valid_id3v2_prefix(header) {
        return ContainerFormat::Mp3;
    }
    if is_mp3_layer3_sync(header) {
        return ContainerFormat::Mp3;
    }
    ContainerFormat::Unknown
}

fn read_header_prefix(reader: &mut dyn CodecReadSeek) -> CodecResult<([u8; 40], usize)> {
    let start = reader.position()?;
    let mut buf = [0u8; 40];
    let mut filled = 0usize;
    while filled < buf.len() {
        let Some(dst) = buf.get_mut(filled..) else {
            break;
        };
        let n = reader.read_up_to(dst)?;
        if n == 0 {
            break;
        }
        filled = filled.saturating_add(n);
    }
    let _ = reader.seek_abs(start)?;
    Ok((buf, filled))
}

/// シーク可能なストリームをマジックバイト自動判別で開き、対応デコーダを返します。
pub fn open_decoder<'a>(
    mut reader: Box<dyn CodecReadSeek + 'a>,
    quota: &CodecQuota,
) -> CodecResult<Box<dyn AudioDecoder + 'a>> {
    let (prefix, len) = read_header_prefix(reader.as_mut())?;
    let slice = prefix.get(..len).unwrap_or(&[]);
    let fmt = probe_container(slice);
    match fmt {
        #[cfg(feature = "aiff")]
        ContainerFormat::Aiff | ContainerFormat::Aifc => {
            let dec = crate::aiff::AiffDecoder::open(reader, quota)?;
            Ok(Box::new(dec))
        }
        #[cfg(not(feature = "aiff"))]
        ContainerFormat::Aiff | ContainerFormat::Aifc => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "AIFF / AIFF-C 機能（aiff feature）が無効です",
            ))
        }
        #[cfg(feature = "au")]
        ContainerFormat::Au => {
            let dec = crate::au::AuDecoder::open(reader, quota)?;
            Ok(Box::new(dec))
        }
        #[cfg(not(feature = "au"))]
        ContainerFormat::Au => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "AU / SND 機能（au feature）が無効です",
            ))
        }
        #[cfg(feature = "alac")]
        ContainerFormat::Caf => {
            let dec = crate::caf::CafDecoder::open(reader, quota)?;
            Ok(Box::new(dec))
        }
        #[cfg(not(feature = "alac"))]
        ContainerFormat::Caf => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "ALAC / CAF 機能（alac feature）が無効です",
            ))
        }
        #[cfg(feature = "alac")]
        ContainerFormat::IsoBmff => {
            let dec = crate::m4a::M4aDecoder::open(reader, quota)?;
            Ok(Box::new(dec))
        }
        #[cfg(not(feature = "alac"))]
        ContainerFormat::IsoBmff => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "ALAC / M4A 機能（alac feature）が無効です",
            ))
        }
        #[cfg(feature = "flac")]
        ContainerFormat::Flac => {
            let dec = crate::flac::FlacDecoder::open(reader, quota)?;
            Ok(Box::new(dec))
        }
        #[cfg(not(feature = "flac"))]
        ContainerFormat::Flac => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "FLAC 機能（flac feature）が無効です",
            ))
        }
        #[cfg(feature = "mp3")]
        ContainerFormat::Mp3 => {
            let dec = crate::mp3::Mp3Decoder::open_with_quota(reader, *quota)?;
            Ok(Box::new(dec))
        }
        #[cfg(not(feature = "mp3"))]
        ContainerFormat::Mp3 => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "MP3 機能（mp3 feature）が無効です",
            ))
        }
        #[cfg(feature = "ogg")]
        ContainerFormat::Ogg => {
            if len < crate::ogg::OGG_PAGE_FIXED_HEADER_BYTES {
                return Err(CodecError::from_kind(CodecErrorKind::UnsupportedContainer));
            }
            let bos = probe_ogg_stream(reader.as_mut(), quota)?;
            match bos.codec {
                #[cfg(feature = "vorbis")]
                crate::ogg::OggStreamCodec::Vorbis => {
                    let dec = crate::vorbis::VorbisDecoder::open_with_quota(reader, *quota)?;
                    Ok(Box::new(dec))
                }
                #[cfg(feature = "opus")]
                crate::ogg::OggStreamCodec::Opus => {
                    let dec = crate::opus::OpusDecoder::open_with_quota(reader, *quota)?;
                    Ok(Box::new(dec))
                }
                _ => Err(CodecError::from_kind(CodecErrorKind::UnsupportedContainer)),
            }
        }
        #[cfg(not(feature = "ogg"))]
        ContainerFormat::Ogg => {
            let _ = quota;
            Err(CodecError::from_kind(CodecErrorKind::UnsupportedContainer))
        }
        #[cfg(feature = "qoa")]
        ContainerFormat::Qoa => {
            let dec = crate::qoa::QoaDecoder::open(reader, quota)?;
            Ok(Box::new(dec))
        }
        #[cfg(not(feature = "qoa"))]
        ContainerFormat::Qoa => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "QOA 機能（qoa feature）が無効です",
            ))
        }
        #[cfg(feature = "wav")]
        ContainerFormat::Wav | ContainerFormat::Rf64 | ContainerFormat::Wave64 => {
            let dec = crate::wav::WavDecoder::open(reader, quota)?;
            Ok(Box::new(dec))
        }
        #[cfg(not(feature = "wav"))]
        ContainerFormat::Wav | ContainerFormat::Rf64 | ContainerFormat::Wave64 => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "WAV / RF64 / Wave64 機能（wav feature）が無効です",
            ))
        }
        ContainerFormat::Unknown => {
            if is_mpeg_layer1_or_2_sync(slice) {
                Err(CodecError::new(
                    CodecErrorKind::UnsupportedEncoding,
                    "MPEG Layer I / II は未対応です（Layer III のみ対応）",
                ))
            } else {
                Err(CodecError::from_kind(CodecErrorKind::InvalidMagic))
            }
        }
        _ => Err(CodecError::from_kind(CodecErrorKind::UnsupportedContainer)),
    }
}

/// バイトスライスを自動判別で開き、対応デコーダを返します。
pub fn open_decoder_from_bytes<'a>(
    data: &'a [u8],
    quota: &CodecQuota,
) -> CodecResult<Box<dyn AudioDecoder + 'a>> {
    let reader: Box<dyn CodecReadSeek + 'a> = Box::new(SliceReader::new(data));
    open_decoder(reader, quota)
}

/// ストリームのコンテナ種別とフォーマット情報を解析して返します。
pub fn probe_stream(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<AudioStreamInfo> {
    let start = reader.position()?;
    let (prefix, len) = read_header_prefix(reader)?;
    let slice = prefix.get(..len).unwrap_or(&[]);
    let fmt = probe_container(slice);
    let result = match fmt {
        #[cfg(feature = "aiff")]
        ContainerFormat::Aiff | ContainerFormat::Aifc => {
            let parsed = crate::aiff::container::parse_aiff_container(reader, quota)?;
            Ok(parsed.info)
        }
        #[cfg(not(feature = "aiff"))]
        ContainerFormat::Aiff | ContainerFormat::Aifc => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "AIFF / AIFF-C 機能（aiff feature）が無効です",
            ))
        }
        #[cfg(feature = "au")]
        ContainerFormat::Au => {
            let parsed = crate::au::header::parse_au_header(reader, quota)?;
            Ok(parsed.info)
        }
        #[cfg(not(feature = "au"))]
        ContainerFormat::Au => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "AU / SND 機能（au feature）が無効です",
            ))
        }
        #[cfg(feature = "alac")]
        ContainerFormat::Caf => {
            let dec = crate::caf::CafDecoder::open(&mut *reader, quota)?;
            Ok(*dec.stream_info())
        }
        #[cfg(not(feature = "alac"))]
        ContainerFormat::Caf => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "ALAC / CAF 機能（alac feature）が無効です",
            ))
        }
        #[cfg(feature = "alac")]
        ContainerFormat::IsoBmff => {
            let dec = crate::m4a::M4aDecoder::open(&mut *reader, quota)?;
            Ok(*dec.stream_info())
        }
        #[cfg(not(feature = "alac"))]
        ContainerFormat::IsoBmff => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "ALAC / M4A 機能（alac feature）が無効です",
            ))
        }
        #[cfg(feature = "flac")]
        ContainerFormat::Flac => {
            let parsed = crate::flac::metadata::parse_flac_metadata(reader, quota)?;
            Ok(parsed.info)
        }
        #[cfg(not(feature = "flac"))]
        ContainerFormat::Flac => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "FLAC 機能（flac feature）が無効です",
            ))
        }
        #[cfg(feature = "mp3")]
        ContainerFormat::Mp3 => {
            let dec = crate::mp3::Mp3Decoder::open_with_quota(&mut *reader, *quota)?;
            Ok(*dec.stream_info())
        }
        #[cfg(not(feature = "mp3"))]
        ContainerFormat::Mp3 => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "MP3 機能（mp3 feature）が無効です",
            ))
        }
        #[cfg(feature = "ogg")]
        ContainerFormat::Ogg => {
            if len < crate::ogg::OGG_PAGE_FIXED_HEADER_BYTES {
                Err(CodecError::from_kind(CodecErrorKind::UnsupportedContainer))
            } else {
                let bos = probe_ogg_stream(&mut *reader, quota)?;
                match bos.codec {
                    #[cfg(feature = "vorbis")]
                    crate::ogg::OggStreamCodec::Vorbis => {
                        let dec =
                            crate::vorbis::VorbisDecoder::open_with_quota(&mut *reader, *quota)?;
                        Ok(*dec.stream_info())
                    }
                    #[cfg(feature = "opus")]
                    crate::ogg::OggStreamCodec::Opus => {
                        let dec = crate::opus::OpusDecoder::open_with_quota(&mut *reader, *quota)?;
                        Ok(*dec.stream_info())
                    }
                    _ => Err(CodecError::from_kind(CodecErrorKind::UnsupportedContainer)),
                }
            }
        }
        #[cfg(not(feature = "ogg"))]
        ContainerFormat::Ogg => {
            let _ = quota;
            Err(CodecError::from_kind(CodecErrorKind::UnsupportedContainer))
        }
        #[cfg(feature = "qoa")]
        ContainerFormat::Qoa => {
            let parsed = crate::qoa::header::parse_qoa_stream(reader, quota)?;
            Ok(parsed.info)
        }
        #[cfg(not(feature = "qoa"))]
        ContainerFormat::Qoa => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "QOA 機能（qoa feature）が無効です",
            ))
        }
        #[cfg(feature = "wav")]
        ContainerFormat::Wav | ContainerFormat::Rf64 | ContainerFormat::Wave64 => {
            let parsed = crate::wav::container::parse_wav_container(reader, quota)?;
            Ok(parsed.info)
        }
        #[cfg(not(feature = "wav"))]
        ContainerFormat::Wav | ContainerFormat::Rf64 | ContainerFormat::Wave64 => {
            let _ = quota;
            Err(CodecError::new(
                CodecErrorKind::UnsupportedContainer,
                "WAV / RF64 / Wave64 機能（wav feature）が無効です",
            ))
        }
        ContainerFormat::Unknown => {
            if is_mpeg_layer1_or_2_sync(slice) {
                Err(CodecError::new(
                    CodecErrorKind::UnsupportedEncoding,
                    "MPEG Layer I / II は未対応です（Layer III のみ対応）",
                ))
            } else {
                Err(CodecError::from_kind(CodecErrorKind::InvalidMagic))
            }
        }
        _ => Err(CodecError::from_kind(CodecErrorKind::UnsupportedContainer)),
    };
    let _ = reader.seek_abs(start);
    result
}

/// バイトスライスのコンテナ種別とフォーマット情報を解析して返します。
pub fn probe_bytes(data: &[u8], quota: &CodecQuota) -> CodecResult<AudioStreamInfo> {
    let mut reader = SliceReader::new(data);
    probe_stream(&mut reader, quota)
}

/// バイトスライスを自動判別し、全フレームを `f32` へ安全に一括復号します。
pub fn decode_bytes_to_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = open_decoder_from_bytes(data, quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(dec.as_mut(), quota)?;
    Ok((info, samples))
}

/// バイトスライスを自動判別し、全フレームを `i16` へ安全に一括復号します。
pub fn decode_bytes_to_i16(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let mut dec = open_decoder_from_bytes(data, quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i16(dec.as_mut(), quota)?;
    Ok((info, samples))
}

/// バイトスライスを自動判別し、全フレームを左詰め `i32` へ安全に一括復号します。
pub fn decode_bytes_to_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = open_decoder_from_bytes(data, quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i32(dec.as_mut(), quota)?;
    Ok((info, samples))
}

/// バイトスライスを自動判別し、全フレームを `f64` へ安全に一括復号します。
pub fn decode_bytes_to_f64(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f64>)> {
    let mut dec = open_decoder_from_bytes(data, quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f64(dec.as_mut(), quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn probe_file_path(path: Path<'_>, quota: &CodecQuota) -> CodecResult<AudioStreamInfo> {
    let mut reader = FileReader::open(path)?;
    probe_stream(&mut reader, quota)
}

#[cfg(feature = "fs")]
fn open_decoder_file_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<Box<dyn AudioDecoder>> {
    let reader: Box<dyn CodecReadSeek> = Box::new(FileReader::open(path)?);
    open_decoder(reader, quota)
}

#[cfg(feature = "fs")]
fn decode_file_to_f32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = open_decoder_file_path(path, quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(dec.as_mut(), quota)?;
    Ok((info, samples))
}

/// ファイルのコンテナ種別とフォーマット情報を解析して返します。
#[cfg(feature = "fs")]
pub fn probe_file(path: impl AsPath, quota: &CodecQuota) -> CodecResult<AudioStreamInfo> {
    probe_file_path(path.as_path(), quota)
}

/// ファイルを自動判別してストリーミングデコーダを開きます。
#[cfg(feature = "fs")]
pub fn open_decoder_from_file(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<Box<dyn AudioDecoder>> {
    open_decoder_file_path(path.as_path(), quota)
}

/// ファイルを自動判別し、全フレームを `f32` へ安全に一括復号します。
#[cfg(feature = "fs")]
pub fn decode_file_to_f32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_file_to_f32_path(path.as_path(), quota)
}

/// 短尺 Ogg 先頭スライスの BOS ページ内パケット先頭から格納コーデック種別を判別します。
#[cfg(feature = "ogg")]
pub fn probe_ogg_header_codec(header: &[u8]) -> crate::ogg::OggStreamCodec {
    if header.len() < crate::ogg::OGG_PAGE_FIXED_HEADER_BYTES
        || header.get(0..4) != Some(crate::ogg::OGG_CAPTURE_PATTERN.as_slice())
    {
        return crate::ogg::OggStreamCodec::Unknown;
    }
    let seg_count = header.get(26).copied().unwrap_or(0) as usize;
    let body_start = crate::ogg::OGG_PAGE_FIXED_HEADER_BYTES.saturating_add(seg_count);
    let Some(payload) = header.get(body_start..) else {
        return crate::ogg::OggStreamCodec::Unknown;
    };
    crate::ogg::identify_ogg_bos_payload(payload)
}

/// シーク可能な Ogg ストリームの初期 BOS ページ群を検査し、主論理ストリーム情報を返します。
#[cfg(feature = "ogg")]
pub fn probe_ogg_stream(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<crate::ogg::OggBosInfo> {
    let start = reader.position()?;
    let options = crate::ogg::OggDemuxOptions::new().with_quota(*quota);
    let result = match crate::ogg::OggDemuxer::open(&mut *reader, options) {
        Ok(demux) => demux.primary_bos_info().copied().ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Ogg ストリーム先頭に有効な BOS ページが存在しません",
            )
        }),
        Err(err) => Err(err),
    };
    let _ = reader.seek_abs(start);
    result
}

/// バイトスライスの Ogg BOS ページを検査し、主論理ストリーム情報を返します。
#[cfg(feature = "ogg")]
pub fn probe_ogg_bytes(data: &[u8], quota: &CodecQuota) -> CodecResult<crate::ogg::OggBosInfo> {
    let mut reader = SliceReader::new(data);
    probe_ogg_stream(&mut reader, quota)
}

#[cfg(all(feature = "ogg", feature = "fs"))]
fn probe_ogg_file_path(path: Path<'_>, quota: &CodecQuota) -> CodecResult<crate::ogg::OggBosInfo> {
    let mut reader = FileReader::open(path)?;
    probe_ogg_stream(&mut reader, quota)
}

/// Ogg ファイルの BOS ページを検査し、主論理ストリーム情報を返します。
#[cfg(all(feature = "ogg", feature = "fs"))]
pub fn probe_ogg_file(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<crate::ogg::OggBosInfo> {
    probe_ogg_file_path(path.as_path(), quota)
}
