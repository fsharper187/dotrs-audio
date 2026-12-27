//! RFC 9639 標準準拠 FLAC テストスイート（後半：メタデータ・シーク・異常系・3環境ダイジェスト）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs_audio::codec::{
    AudioDecoder, CodecError, CodecErrorKind, CodecQuota, CodecRead, CodecSeek, ContainerFormat,
    FlacDecodeOptions, FlacDecoder, FlacSeekPoint, FlacStreamInfo, SliceReader,
    decode_bytes_to_f32, decode_bytes_to_i16, decode_flac_bytes_to_f32, decode_flac_bytes_to_i32,
    decode_flac_i32, decode_flac_i32_with_options, flac_crc8, flac_crc16, open_decoder_from_bytes,
    probe_bytes, probe_container, pump_decoder_to_stream,
};
use dotrs_audio::{AudioOutputOptions, AudioOutputStream, AudioQuota, OutputTarget};

use crate::test_codec_flac::make_lcg_samples;
use crate::test_codec_flac_vectors::{
    BitWriter, SubframeSpec, assemble_flac, build_flac_frame, build_seektable_payload,
    build_vorbis_comment_payload, push_meta_block, split_stereo_correlated,
};

struct UnknownLenReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> UnknownLenReader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
}

impl CodecRead for UnknownLenReader<'_> {
    fn read_up_to(&mut self, out: &mut [u8]) -> Result<usize, CodecError> {
        if out.is_empty() || self.pos >= self.data.len() {
            return Ok(0);
        }
        let avail = self.data.len().saturating_sub(self.pos);
        let n = avail.min(out.len());
        let end = self.pos.saturating_add(n);
        if let (Some(src), Some(dst)) = (self.data.get(self.pos..end), out.get_mut(..n)) {
            dst.copy_from_slice(src);
            self.pos = end;
            Ok(n)
        } else {
            Ok(0)
        }
    }
}

impl CodecSeek for UnknownLenReader<'_> {
    fn position(&mut self) -> Result<u64, CodecError> {
        Ok(self.pos as u64)
    }

    fn seek_abs(&mut self, pos: u64) -> Result<u64, CodecError> {
        let next = usize::try_from(pos)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::SeekOutOfRange))?;
        if next > self.data.len() {
            return Err(CodecError::from_kind(CodecErrorKind::SeekOutOfRange));
        }
        self.pos = next;
        Ok(pos)
    }

    fn stream_len(&mut self) -> Result<Option<u64>, CodecError> {
        Ok(None)
    }
}

fn hash_i32_xxh64(samples: &[i32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_le_bytes());
    }
    h.finalize()
}

fn hash_i16_xxh64(samples: &[i16]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_le_bytes());
    }
    h.finalize()
}

fn hash_f32_xxh64(samples: &[f32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_bits().to_le_bytes());
    }
    h.finalize()
}

pub fn test_flac_metadata_seek_probe_and_stream_bridge() -> Result<(), String> {
    let quota = CodecQuota::new();
    let mut frames_vec = Vec::new();
    let mut full_pcm = Vec::with_capacity(192);
    let mut frame_offsets = Vec::new();
    let mut cur_off = 0u64;
    for f_idx in 0..3u64 {
        let l = make_lcg_samples(32, 16, 0x2000 + f_idx);
        let r = make_lcg_samples(32, 16, 0x3000 + f_idx);
        for (&lv, &rv) in l.iter().zip(r.iter()) {
            full_pcm.push(lv as i32);
            full_pcm.push(rv as i32);
        }
        let (c0, c1) = split_stereo_correlated(&l, &r, 0b1010);
        let fb = build_flac_frame(
            false,
            32,
            44_100,
            0b1010,
            16,
            f_idx,
            &[
                SubframeSpec::Verbatim {
                    samples: &c0,
                    wasted: 0,
                },
                SubframeSpec::Verbatim {
                    samples: &c1,
                    wasted: 0,
                },
            ],
        );
        frame_offsets.push(cur_off);
        cur_off = cur_off.saturating_add(fb.len() as u64);
        frames_vec.push(fb);
    }

    let seek_payload = build_seektable_payload(&[
        Some(FlacSeekPoint {
            sample_number: 0,
            stream_offset: frame_offsets.first().copied().unwrap_or(0),
            frame_samples: 32,
        }),
        None,
        Some(FlacSeekPoint {
            sample_number: 64,
            stream_offset: frame_offsets.get(2).copied().unwrap_or(0),
            frame_samples: 32,
        }),
    ]);
    let vorbis_payload = build_vorbis_comment_payload(
        "dotrs-audio-test",
        &["TITLE=テスト楽曲", "LOOPSTART=32", "ARTIST=dotrs"],
    );
    let extra = [
        (1u8, vec![0u8; 16]),
        (3u8, seek_payload),
        (4u8, vorbis_payload),
        (6u8, vec![0xAAu8; 64]),
    ];
    let flac_with_seek = assemble_flac(
        44_100,
        2,
        16,
        32,
        32,
        96,
        Some(&full_pcm),
        &extra,
        &frames_vec,
    );
    let flac_no_seek = assemble_flac(44_100, 2, 16, 32, 32, 96, Some(&full_pcm), &[], &frames_vec);
    let flac_unknown = assemble_flac(44_100, 2, 16, 32, 32, 0, Some(&full_pcm), &[], &frames_vec);

    if probe_container(&flac_with_seek) != ContainerFormat::Flac {
        return Err(String::from("b\"fLaC\" マジック判別失敗"));
    }
    let pinfo = probe_bytes(&flac_with_seek, &quota)
        .map_err(|e| format!("probe_bytes FLAC 失敗: {}", e.message()))?;
    if pinfo.container != ContainerFormat::Flac || pinfo.total_frames != Some(96) {
        return Err(String::from("probe_bytes FLAC メタ情報不正"));
    }

    let opts = FlacDecodeOptions::new().with_quota(quota);
    let dec = FlacDecoder::open_seekable(SliceReader::new(&flac_with_seek), &opts)
        .map_err(|e| format!("SEEKTABLE 付きオープン失敗: {}", e.message()))?;
    if dec.seek_points().len() != 2 {
        return Err(format!("SEEKTABLE 件数不一致: {}", dec.seek_points().len()));
    }
    let vc = dec
        .vorbis_comments()
        .ok_or_else(|| String::from("VORBIS_COMMENT が取得できません"))?;
    if vc.vendor != "dotrs-audio-test"
        || vc.get_first("title") != Some("テスト楽曲")
        || vc.get_first("LOOPSTART") != Some("32")
    {
        return Err(String::from("VORBIS_COMMENT 内容不一致"));
    }

    let targets: [u64; 7] = [64, 33, 0, 95, 31, 32, 77];
    let expected_i16: Vec<i16> = full_pcm.iter().map(|&v| v as i16).collect();
    for (label, bytes) in [
        ("seektable", flac_with_seek.as_slice()),
        ("noseek", flac_no_seek.as_slice()),
    ] {
        let mut sdec = FlacDecoder::open_seekable(SliceReader::new(bytes), &opts)
            .map_err(|_| format!("{label} オープン失敗"))?;
        let mut out_buf = [0i16; 16];
        for target in targets {
            let moved = sdec
                .seek_to_frame(target)
                .map_err(|_| format!("{label} seek({target}) 失敗"))?;
            if moved != target {
                return Err(format!("{label} seek 位置不一致: got={moved} exp={target}"));
            }
            let got = sdec
                .decode_frames_i16(&mut out_buf)
                .map_err(|_| format!("{label} seek({target}) 後復号失敗"))?;
            let exp_frames = 96u64.saturating_sub(target).min(8) as usize;
            let start = (target as usize).saturating_mul(2);
            let end = start.saturating_add(exp_frames.saturating_mul(2));
            if got != exp_frames
                || out_buf.get(..exp_frames.saturating_mul(2)) != expected_i16.get(start..end)
            {
                return Err(format!("{label} seek({target}) 波形不一致"));
            }
        }
        let _ = sdec
            .seek_to_frame(0)
            .map_err(|_| format!("{label} seek(0) 失敗"))?;
        let mut all_i16 = vec![0i16; 192];
        let n = sdec
            .decode_frames_i16(&mut all_i16)
            .map_err(|e| format!("{label} seek(0) 後通し復号失敗: {}", e.message()))?;
        if n != 96 || all_i16 != expected_i16 {
            return Err(format!("{label} seek(0) 後 MD5 再検証または波形不一致"));
        }
    }

    let mut udec = FlacDecoder::open(UnknownLenReader::new(&flac_unknown), &quota)
        .map_err(|_| String::from("UnknownLenReader FLAC オープン失敗"))?;
    let mut uout = vec![0i32; 192];
    let un = udec
        .decode_i32(&mut uout)
        .map_err(|_| String::from("UnknownLenReader FLAC 復号失敗"))?;
    let mut tail = [0i32; 2];
    let tn = udec
        .decode_i32(&mut tail)
        .map_err(|e| format!("UnknownLenReader FLAC EOF MD5 失敗: {}", e.message()))?;
    if un != 96 || tn != 0 || uout != full_pcm {
        return Err(String::from("UnknownLenReader FLAC 結果不一致"));
    }

    let temp = TempDirectory::create().map_err(|_| String::from("一時ディレクトリ作成失敗"))?;
    let path = temp.path().join("sample.flac");
    dotrs::System::IO::File::write_all_bytes(&path, &flac_with_seek)
        .map_err(|_| String::from("FLAC ファイル書込失敗"))?;
    let (_, file_i32) = dotrs_audio::codec::decode_flac_file_to_i32(&path, &AudioQuota::new())
        .map_err(|_| String::from("FLAC ファイル i32 復号失敗"))?;
    if file_i32 != full_pcm {
        return Err(String::from("FLAC ファイル復号結果不一致"));
    }
    let _ = dotrs_audio::codec::decode_flac_file_to_f32(&path, &AudioQuota::new())
        .map_err(|_| String::from("FLAC ファイル f32 復号失敗"))?;
    let _ = decode_flac_bytes_to_f32(&flac_with_seek, &AudioQuota::new())
        .map_err(|_| String::from("decode_flac_bytes_to_f32 失敗"))?;
    let _ = decode_flac_bytes_to_i32(&flac_with_seek, &AudioQuota::new())
        .map_err(|_| String::from("decode_flac_bytes_to_i32 失敗"))?;

    let stream_opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(2)
        .with_target(OutputTarget::Memory);
    let mut stream = AudioOutputStream::create(&stream_opts)
        .map_err(|_| String::from("出力ストリーム作成失敗"))?;
    let mut bdec = open_decoder_from_bytes(&flac_with_seek, &quota)
        .map_err(|_| String::from("open_decoder_from_bytes FLAC 失敗"))?;
    let pumped = pump_decoder_to_stream(bdec.as_mut(), &mut stream, 32)
        .map_err(|_| String::from("pump_decoder_to_stream FLAC 失敗"))?;
    if pumped != 32 {
        return Err(format!("pump_decoder_to_stream 件数不一致: {pumped}"));
    }
    stream.close();
    Ok(())
}

pub fn test_flac_forbidden_patterns_tamper_and_quota() -> Result<(), String> {
    let quota = CodecQuota::new();

    if decode_flac_i32(b"NOPE\x80\x00\x00\x22", &quota).is_ok() {
        return Err(String::from("不正マジックが拒否されません"));
    }
    let mut bad_first = Vec::from(b"fLaC".as_slice());
    push_meta_block(&mut bad_first, true, 1, &[0u8; 4]);
    if decode_flac_i32(&bad_first, &quota).is_ok() {
        return Err(String::from("先頭非 STREAMINFO が拒否されません"));
    }

    let valid_si = FlacStreamInfo {
        min_block_size: 16,
        max_block_size: 16,
        min_frame_size: 0,
        max_frame_size: 0,
        sample_rate: 44_100,
        channels: 1,
        bits_per_sample: 16,
        total_samples: 16,
        md5_signature: [0u8; 16],
    };
    let mut dup_si = Vec::from(b"fLaC".as_slice());
    push_meta_block(&mut dup_si, false, 0, &valid_si.encode_bytes());
    push_meta_block(&mut dup_si, true, 0, &valid_si.encode_bytes());
    if decode_flac_i32(&dup_si, &quota).is_ok() {
        return Err(String::from("重複 STREAMINFO が拒否されません"));
    }

    let mut forbid_127 = Vec::from(b"fLaC".as_slice());
    push_meta_block(&mut forbid_127, false, 0, &valid_si.encode_bytes());
    push_meta_block(&mut forbid_127, true, 127, &[]);
    if decode_flac_i32(&forbid_127, &quota).is_ok() {
        return Err(String::from("block_type == 127 が拒否されません"));
    }

    let mut bad_bs = valid_si;
    bad_bs.min_block_size = 15;
    let mut b_bs = Vec::from(b"fLaC".as_slice());
    push_meta_block(&mut b_bs, true, 0, &bad_bs.encode_bytes());
    if decode_flac_i32(&b_bs, &quota).is_ok() {
        return Err(String::from("min_block_size < 16 が拒否されません"));
    }

    let mut bad_bps = valid_si;
    bad_bps.bits_per_sample = 3;
    let mut b_bps = Vec::from(b"fLaC".as_slice());
    push_meta_block(&mut b_bps, true, 0, &bad_bps.encode_bytes());
    if decode_flac_i32(&b_bps, &quota).is_ok() {
        return Err(String::from("bits_per_sample < 4 が拒否されません"));
    }

    let bad_seek = build_seektable_payload(&[
        Some(FlacSeekPoint {
            sample_number: 64,
            stream_offset: 0,
            frame_samples: 16,
        }),
        Some(FlacSeekPoint {
            sample_number: 32,
            stream_offset: 0,
            frame_samples: 16,
        }),
    ]);
    let mut b_seek = Vec::from(b"fLaC".as_slice());
    push_meta_block(&mut b_seek, false, 0, &valid_si.encode_bytes());
    push_meta_block(&mut b_seek, true, 3, &bad_seek);
    if decode_flac_i32(&b_seek, &quota).is_ok() {
        return Err(String::from("逆順 SEEKTABLE が拒否されません"));
    }

    let mut b_vc = Vec::from(b"fLaC".as_slice());
    push_meta_block(&mut b_vc, false, 0, &valid_si.encode_bytes());
    push_meta_block(&mut b_vc, true, 4, &[0xFF, 0x00, 0x00, 0x00]);
    if decode_flac_i32(&b_vc, &quota).is_ok() {
        return Err(String::from("破損 VORBIS_COMMENT 長が拒否されません"));
    }

    let wrap = |frame: Vec<u8>, si: FlacStreamInfo| -> Vec<u8> {
        let mut v = Vec::from(b"fLaC".as_slice());
        push_meta_block(&mut v, true, 0, &si.encode_bytes());
        v.extend_from_slice(&frame);
        v
    };

    let bad_headers: [(&str, Vec<u8>); 5] = [
        ("0xFA予約", vec![0xFF, 0xFA, 0x69, 0x08, 0x00, 0x0F]),
        (
            "block_size=65536",
            vec![0xFF, 0xF8, 0x79, 0x08, 0x00, 0xFF, 0xFF],
        ),
        ("sr=0b1111", vec![0xFF, 0xF8, 0x6F, 0x08, 0x00, 0x0F]),
        ("bps=0b011", vec![0xFF, 0xF8, 0x69, 0x06, 0x00, 0x0F]),
        ("冗長UTF8", vec![0xFF, 0xF8, 0x69, 0x08, 0xC0, 0x80, 0x0F]),
    ];
    for (label, mut h) in bad_headers {
        h.push(flac_crc8(&h));
        if decode_flac_i32(&wrap(h, valid_si), &quota).is_ok() {
            return Err(format!("{label} が拒否されません"));
        }
    }

    for (prec_nibble, shift_bits) in [(0xFu64, 0u64), (0x0u64, 0x1Fu64)] {
        let mut bw = BitWriter::new();
        let hdr = [0xFFu8, 0xF8, 0x69, 0x08, 0x00, 0x0F];
        bw.write_bytes(&hdr);
        bw.write_byte(flac_crc8(&hdr));
        bw.write_bits_u64(0, 1);
        bw.write_bits_u64(32, 6);
        bw.write_bits_u64(0, 1);
        bw.write_bits_i64(0, 16);
        bw.write_bits_u64(prec_nibble, 4);
        bw.write_bits_u64(shift_bits, 5);
        bw.align_zero();
        let c16 = flac_crc16(bw.as_slice());
        bw.write_bytes(&c16.to_be_bytes());
        if decode_flac_i32(&wrap(bw.into_bytes(), valid_si), &quota).is_ok() {
            return Err(String::from("LPC 禁止パラメータが拒否されません"));
        }
    }

    let mut bad_pad_si = valid_si;
    bad_pad_si.bits_per_sample = 12;
    let mut bad_pad = BitWriter::new();
    let hdr_12 = [0xFFu8, 0xF8, 0x69, 0x04, 0x00, 0x0F];
    bad_pad.write_bytes(&hdr_12);
    bad_pad.write_byte(flac_crc8(&hdr_12));
    bad_pad.write_bits_u64(0, 1);
    bad_pad.write_bits_u64(0, 6);
    bad_pad.write_bits_u64(0, 1);
    bad_pad.write_bits_i64(0, 12);
    bad_pad.align_with_one_bit();
    let c16 = flac_crc16(bad_pad.as_slice());
    bad_pad.write_bytes(&c16.to_be_bytes());
    if decode_flac_i32(&wrap(bad_pad.into_bytes(), bad_pad_si), &quota).is_ok() {
        return Err(String::from("非ゼロ終端パディングビットが拒否されません"));
    }

    let pcm = vec![0i32; 16];
    let frame = build_flac_frame(
        false,
        16,
        44_100,
        0,
        16,
        0,
        &[SubframeSpec::Constant { val: 0, wasted: 0 }],
    );
    let good = assemble_flac(44_100, 1, 16, 16, 16, 16, Some(&pcm), &[], &[frame]);

    let mut bad_crc8 = good.clone();
    if let Some(b) = bad_crc8.get_mut(48) {
        *b ^= 0x01;
    }
    if decode_flac_i32(&bad_crc8, &quota).err().map(|e| e.kind())
        != Some(CodecErrorKind::ChecksumMismatch)
    {
        return Err(String::from(
            "CRC-8 1bit 改ざんが ChecksumMismatch で拒否されません",
        ));
    }

    let mut bad_crc16 = good.clone();
    if let Some(b) = bad_crc16.last_mut() {
        *b ^= 0x01;
    }
    if decode_flac_i32(&bad_crc16, &quota).err().map(|e| e.kind())
        != Some(CodecErrorKind::ChecksumMismatch)
    {
        return Err(String::from(
            "CRC-16 1bit 改ざんが ChecksumMismatch で拒否されません",
        ));
    }

    let mut bad_md5 = good.clone();
    if let Some(b) = bad_md5.get_mut(41) {
        *b ^= 0x01;
    }
    if decode_flac_i32(&bad_md5, &quota).err().map(|e| e.kind())
        != Some(CodecErrorKind::ChecksumMismatch)
    {
        return Err(String::from(
            "MD5 1bit 改ざんが ChecksumMismatch で拒否されません",
        ));
    }
    let no_md5_opts = FlacDecodeOptions::new()
        .with_verify_md5(false)
        .with_quota(quota);
    if decode_flac_i32_with_options(&bad_md5, &no_md5_opts).is_err() {
        return Err(String::from(
            "verify_md5=false 時に MD5 不一致で失敗しました",
        ));
    }

    let mismatch_total = assemble_flac(
        44_100,
        1,
        16,
        16,
        16,
        32,
        None,
        &[],
        &[build_flac_frame(
            false,
            16,
            44_100,
            0,
            16,
            0,
            &[SubframeSpec::Constant { val: 0, wasted: 0 }],
        )],
    );
    if decode_flac_i32(&mismatch_total, &quota).is_ok() {
        return Err(String::from("total_samples 不一致が拒否されません"));
    }

    if decode_flac_i32(&good, &CodecQuota::new().with_max_sample_rate(8_000)).is_ok() {
        return Err(String::from("max_sample_rate クォータ超過が拒否されません"));
    }
    Ok(())
}

pub fn test_flac_three_env_deterministic_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let mut frames = Vec::new();
    let mut expected_i32 = Vec::new();

    let l0 = make_lcg_samples(32, 16, 0xF1AC_0001);
    let r0 = make_lcg_samples(32, 16, 0xF1AC_0002);
    for (&l, &r) in l0.iter().zip(r0.iter()) {
        expected_i32.push(l as i32);
        expected_i32.push(r as i32);
    }
    let (m0, s0) = split_stereo_correlated(&l0, &r0, 0b1010);
    let coeffs = [24i32, -8];
    frames.push(build_flac_frame(
        false,
        32,
        48_000,
        0b1010,
        16,
        0,
        &[
            SubframeSpec::Lpc {
                order: 2,
                qlp_prec: 10,
                qlp_shift: 6,
                coeffs: &coeffs,
                samples: &m0,
                rice2: false,
                partition_order: 1,
                wasted: 0,
            },
            SubframeSpec::Lpc {
                order: 2,
                qlp_prec: 10,
                qlp_shift: 6,
                coeffs: &coeffs,
                samples: &s0,
                rice2: true,
                partition_order: 1,
                wasted: 0,
            },
        ],
    ));

    let l1: Vec<i64> = (0..32i64).map(|i| ((i * 37) - 500) << 2).collect();
    let r1: Vec<i64> = (0..32i64).map(|i| ((i * 29) - 400) << 2).collect();
    for (&l, &r) in l1.iter().zip(r1.iter()) {
        expected_i32.push(l as i32);
        expected_i32.push(r as i32);
    }
    let (a1, b1) = split_stereo_correlated(&l1, &r1, 0b1000);
    frames.push(build_flac_frame(
        false,
        32,
        48_000,
        0b1000,
        16,
        1,
        &[
            SubframeSpec::Fixed {
                order: 3,
                samples: &a1,
                rice2: false,
                partition_order: 0,
                wasted: 2,
                escape_raw_bps: None,
            },
            SubframeSpec::Fixed {
                order: 2,
                samples: &b1,
                rice2: true,
                partition_order: 1,
                wasted: 2,
                escape_raw_bps: None,
            },
        ],
    ));

    let flac_bytes = assemble_flac(48_000, 2, 16, 32, 32, 64, Some(&expected_i32), &[], &frames);
    let (_, dec_i32) = decode_flac_i32(&flac_bytes, &quota)
        .map_err(|e| format!("FLAC ダイジェスト i32 復号失敗: {}", e.message()))?;
    let (_, dec_i16) = decode_bytes_to_i16(&flac_bytes, &quota)
        .map_err(|e| format!("FLAC ダイジェスト i16 復号失敗: {}", e.message()))?;
    let (_, dec_f32) = decode_bytes_to_f32(&flac_bytes, &quota)
        .map_err(|e| format!("FLAC ダイジェスト f32 復号失敗: {}", e.message()))?;

    if dec_i32 != expected_i32 {
        return Err(String::from(
            "FLAC ダイジェスト用ストリームが完全一致しません",
        ));
    }

    let crc = Crc32::hash_to_u32(&flac_bytes);
    let xxh_b = XxHash64::hash_to_u64(&flac_bytes);
    let xxh_i32 = hash_i32_xxh64(&dec_i32);
    let xxh_i16 = hash_i16_xxh64(&dec_i16);
    let xxh_f32 = hash_f32_xxh64(&dec_f32);

    Console::write_line(&format!(
        "  INFO: FLAC bytes_xxh64=0x{xxh_b:016X} crc32=0x{crc:08X} i32_xxh64=0x{xxh_i32:016X} i16_xxh64=0x{xxh_i16:016X} f32_xxh64=0x{xxh_f32:016X} len={}",
        flac_bytes.len()
    ));
    const EXP_LEN: usize = 234;
    const EXP_CRC32: u32 = 0xED24_4451;
    const EXP_BYTES_XXH64: u64 = 0xCF9A_5593_2D3C_3B19;
    const EXP_I32_XXH64: u64 = 0xDCDD_74DD_5144_38D0;
    const EXP_I16_XXH64: u64 = 0xA2BA_53B4_D40A_E07B;
    const EXP_F32_XXH64: u64 = 0xB486_4057_B361_86E5;
    if flac_bytes.len() != EXP_LEN
        || crc != EXP_CRC32
        || xxh_b != EXP_BYTES_XXH64
        || xxh_i32 != EXP_I32_XXH64
        || xxh_i16 != EXP_I16_XXH64
        || xxh_f32 != EXP_F32_XXH64
    {
        return Err(format!(
            "FLAC ダイジェスト不一致: got=(len={}, crc=0x{crc:08X}, b=0x{xxh_b:016X}, i32=0x{xxh_i32:016X}, i16=0x{xxh_i16:016X}, f32=0x{xxh_f32:016X})",
            flac_bytes.len()
        ));
    }
    Ok(())
}
