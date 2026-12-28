//! 非ジェネリック M4A（ALAC）ストリーミングエンコーダコアです。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Math;

use crate::alac::cookie::validate_alac_config;
use crate::alac::packet_enc::AlacPacketEncoder;
use crate::alac::types::{AlacConfig, AlacEncodeOptions};
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecWriteSeek, write_u32_be, write_u64_be};
use crate::pcm::{sanitize_f32, sanitize_f64};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// M4A エンコードオプションです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct M4aEncodeOptions {
    sample_rate: u32,
    channels: u16,
    bit_depth: u8,
    alac_options: AlacEncodeOptions,
    quota: CodecQuota,
}

impl M4aEncodeOptions {
    /// 指定のレート・チャンネル数で既定 ALAC 16-bit オプションを構築します。
    pub const fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
            bit_depth: 16,
            alac_options: AlacEncodeOptions::new(),
            quota: CodecQuota::new(),
        }
    }

    /// ALAC ビット深度（16 / 20 / 24 / 32-bit）を設定します。
    pub const fn with_bit_depth(mut self, bit_depth: u8) -> Self {
        self.bit_depth = bit_depth;
        self
    }

    /// ALAC 詳細エンコードオプションを設定します。
    pub const fn with_alac_options(mut self, opts: AlacEncodeOptions) -> Self {
        self.alac_options = opts;
        self
    }

    /// クォータ上限を設定します。
    pub const fn with_quota(mut self, quota: CodecQuota) -> Self {
        self.quota = quota;
        self
    }

    /// サンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// ビット深度を返します。
    pub const fn bit_depth(&self) -> u8 {
        self.bit_depth
    }

    /// ALAC エンコードオプションを返します。
    pub const fn alac_options(&self) -> AlacEncodeOptions {
        self.alac_options
    }

    /// クォータを返します。
    pub const fn quota(&self) -> CodecQuota {
        self.quota
    }
}

fn signed_range_i64(bps: u8) -> (i64, i64) {
    if bps >= 32 {
        (i32::MIN as i64, i32::MAX as i64)
    } else {
        let half = 1i64 << (bps.saturating_sub(1) as u32);
        (-half, half.saturating_sub(1))
    }
}

fn f64_to_raw_bps(sample: f64, bps: u8) -> i32 {
    let clean = sanitize_f64(sample);
    let (min_v, max_v) = signed_range_i64(bps);
    if clean >= 1.0 {
        return max_v as i32;
    }
    if clean <= -1.0 {
        return min_v as i32;
    }
    let scale = (1u64 << (bps.saturating_sub(1) as u32)) as f64;
    let scaled = Math::round(clean * scale);
    if scaled >= (max_v as f64) {
        max_v as i32
    } else if scaled <= (min_v as f64) {
        min_v as i32
    } else {
        scaled as i32
    }
}

fn make_box(box_type: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let total = 8usize.saturating_add(payload.len());
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(total as u32).to_be_bytes());
    out.extend_from_slice(&box_type);
    out.extend_from_slice(payload);
    out
}

fn make_full_box(box_type: [u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(4usize.saturating_add(body.len()));
    let vf = (u32::from(version) << 24) | (flags & 0x00FF_FFFF);
    payload.extend_from_slice(&vf.to_be_bytes());
    payload.extend_from_slice(body);
    make_box(box_type, &payload)
}

fn build_moov_bytes(
    config: &AlacConfig,
    total_frames: u64,
    pkt_sizes: &[u32],
    pkt_frames: &[u32],
    mdat_payload_pos: u64,
) -> Vec<u8> {
    let sr = config.sample_rate;
    let dur_u32 = total_frames.min(u64::from(u32::MAX)) as u32;

    // mvhd (v0)
    let mut mvhd_body = Vec::with_capacity(96);
    mvhd_body.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    mvhd_body.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    mvhd_body.extend_from_slice(&sr.to_be_bytes());
    mvhd_body.extend_from_slice(&dur_u32.to_be_bytes());
    mvhd_body.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    mvhd_body.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    mvhd_body.extend_from_slice(&[0u8; 10]); // reserved
    // unity matrix
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        mvhd_body.extend_from_slice(&v.to_be_bytes());
    }
    mvhd_body.extend_from_slice(&[0u8; 24]); // pre_defined
    mvhd_body.extend_from_slice(&2u32.to_be_bytes()); // next_track_id
    let mvhd = make_full_box(*b"mvhd", 0, 0, &mvhd_body);

    // tkhd (v0, flags = 3)
    let mut tkhd_body = Vec::with_capacity(80);
    tkhd_body.extend_from_slice(&0u32.to_be_bytes()); // creation
    tkhd_body.extend_from_slice(&0u32.to_be_bytes()); // mod
    tkhd_body.extend_from_slice(&1u32.to_be_bytes()); // track_id
    tkhd_body.extend_from_slice(&0u32.to_be_bytes()); // reserved
    tkhd_body.extend_from_slice(&dur_u32.to_be_bytes());
    tkhd_body.extend_from_slice(&[0u8; 8]); // reserved
    tkhd_body.extend_from_slice(&0u16.to_be_bytes()); // layer
    tkhd_body.extend_from_slice(&0u16.to_be_bytes()); // alternate_group
    tkhd_body.extend_from_slice(&0x0100u16.to_be_bytes()); // volume
    tkhd_body.extend_from_slice(&0u16.to_be_bytes()); // reserved
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        tkhd_body.extend_from_slice(&v.to_be_bytes());
    }
    tkhd_body.extend_from_slice(&0u32.to_be_bytes()); // width
    tkhd_body.extend_from_slice(&0u32.to_be_bytes()); // height
    let tkhd = make_full_box(*b"tkhd", 0, 3, &tkhd_body);

    // mdhd (v0)
    let mut mdhd_body = Vec::with_capacity(20);
    mdhd_body.extend_from_slice(&0u32.to_be_bytes());
    mdhd_body.extend_from_slice(&0u32.to_be_bytes());
    mdhd_body.extend_from_slice(&sr.to_be_bytes());
    mdhd_body.extend_from_slice(&dur_u32.to_be_bytes());
    mdhd_body.extend_from_slice(&0x55C4u16.to_be_bytes()); // und
    mdhd_body.extend_from_slice(&0u16.to_be_bytes());
    let mdhd = make_full_box(*b"mdhd", 0, 0, &mdhd_body);

    // hdlr
    let mut hdlr_body = Vec::with_capacity(32);
    hdlr_body.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
    hdlr_body.extend_from_slice(b"soun");
    hdlr_body.extend_from_slice(&[0u8; 12]); // reserved
    hdlr_body.extend_from_slice(b"SoundHandler\0");
    let hdlr = make_full_box(*b"hdlr", 0, 0, &hdlr_body);

    // smhd + dinf/dref
    let smhd = make_full_box(*b"smhd", 0, 0, &[0u8; 4]);
    let url_box = make_full_box(*b"url ", 0, 1, &[]);
    let mut dref_body = Vec::with_capacity(4 + url_box.len());
    dref_body.extend_from_slice(&1u32.to_be_bytes());
    dref_body.extend_from_slice(&url_box);
    let dref = make_full_box(*b"dref", 0, 0, &dref_body);
    let dinf = make_box(*b"dinf", &dref);

    // stsd -> alac AudioSampleEntry -> alac FullBox
    let alac_box = config.encode_mp4_alac_box();
    let mut entry_body = Vec::with_capacity(28 + alac_box.len());
    entry_body.extend_from_slice(&[0u8; 6]); // reserved
    entry_body.extend_from_slice(&1u16.to_be_bytes()); // data_ref_index
    entry_body.extend_from_slice(&[0u8; 8]); // version/rev/vendor
    entry_body.extend_from_slice(&u16::from(config.num_channels).to_be_bytes());
    entry_body.extend_from_slice(&u16::from(config.bit_depth).to_be_bytes());
    entry_body.extend_from_slice(&0u32.to_be_bytes()); // pre_defined/reserved
    entry_body.extend_from_slice(&(sr << 16).to_be_bytes());
    entry_body.extend_from_slice(&alac_box);
    let alac_entry = make_box(*b"alac", &entry_body);
    let mut stsd_body = Vec::with_capacity(4 + alac_entry.len());
    stsd_body.extend_from_slice(&1u32.to_be_bytes());
    stsd_body.extend_from_slice(&alac_entry);
    let stsd = make_full_box(*b"stsd", 0, 0, &stsd_body);

    // stts (run-length encoded)
    let mut stts_entries: Vec<(u32, u32)> = Vec::new();
    for &pf in pkt_frames {
        if let Some(last) = stts_entries.last_mut()
            && last.1 == pf
        {
            last.0 = last.0.saturating_add(1);
        } else {
            stts_entries.push((1, pf));
        }
    }
    let mut stts_body = Vec::with_capacity(4 + stts_entries.len().saturating_mul(8));
    stts_body.extend_from_slice(&(stts_entries.len() as u32).to_be_bytes());
    for &(cnt, delta) in &stts_entries {
        stts_body.extend_from_slice(&cnt.to_be_bytes());
        stts_body.extend_from_slice(&delta.to_be_bytes());
    }
    let stts = make_full_box(*b"stts", 0, 0, &stts_body);

    // stsc (全サンプル 1 チャンク格納)
    let mut stsc_body = Vec::with_capacity(16);
    if pkt_sizes.is_empty() {
        stsc_body.extend_from_slice(&0u32.to_be_bytes());
    } else {
        stsc_body.extend_from_slice(&1u32.to_be_bytes());
        stsc_body.extend_from_slice(&1u32.to_be_bytes()); // first_chunk
        stsc_body.extend_from_slice(&(pkt_sizes.len() as u32).to_be_bytes());
        stsc_body.extend_from_slice(&1u32.to_be_bytes()); // sample_desc_idx
    }
    let stsc = make_full_box(*b"stsc", 0, 0, &stsc_body);

    // stsz
    let mut stsz_body = Vec::with_capacity(8 + pkt_sizes.len().saturating_mul(4));
    stsz_body.extend_from_slice(&0u32.to_be_bytes()); // variable sizes
    stsz_body.extend_from_slice(&(pkt_sizes.len() as u32).to_be_bytes());
    for &sz in pkt_sizes {
        stsz_body.extend_from_slice(&sz.to_be_bytes());
    }
    let stsz = make_full_box(*b"stsz", 0, 0, &stsz_body);

    // stco または co64
    let chunk_tbl = if mdat_payload_pos > u64::from(u32::MAX) {
        let mut b = Vec::with_capacity(12);
        if pkt_sizes.is_empty() {
            b.extend_from_slice(&0u32.to_be_bytes());
        } else {
            b.extend_from_slice(&1u32.to_be_bytes());
            b.extend_from_slice(&mdat_payload_pos.to_be_bytes());
        }
        make_full_box(*b"co64", 0, 0, &b)
    } else {
        let mut b = Vec::with_capacity(8);
        if pkt_sizes.is_empty() {
            b.extend_from_slice(&0u32.to_be_bytes());
        } else {
            b.extend_from_slice(&1u32.to_be_bytes());
            b.extend_from_slice(&(mdat_payload_pos as u32).to_be_bytes());
        }
        make_full_box(*b"stco", 0, 0, &b)
    };

    let mut stbl_pay = Vec::new();
    stbl_pay.extend_from_slice(&stsd);
    stbl_pay.extend_from_slice(&stts);
    stbl_pay.extend_from_slice(&stsc);
    stbl_pay.extend_from_slice(&stsz);
    stbl_pay.extend_from_slice(&chunk_tbl);
    let stbl = make_box(*b"stbl", &stbl_pay);

    let mut minf_pay = Vec::new();
    minf_pay.extend_from_slice(&smhd);
    minf_pay.extend_from_slice(&dinf);
    minf_pay.extend_from_slice(&stbl);
    let minf = make_box(*b"minf", &minf_pay);

    let mut mdia_pay = Vec::new();
    mdia_pay.extend_from_slice(&mdhd);
    mdia_pay.extend_from_slice(&hdlr);
    mdia_pay.extend_from_slice(&minf);
    let mdia = make_box(*b"mdia", &mdia_pay);

    let mut trak_pay = Vec::new();
    trak_pay.extend_from_slice(&tkhd);
    trak_pay.extend_from_slice(&mdia);
    let trak = make_box(*b"trak", &trak_pay);

    let mut moov_pay = Vec::new();
    moov_pay.extend_from_slice(&mvhd);
    moov_pay.extend_from_slice(&trak);
    make_box(*b"moov", &moov_pay)
}

/// 非ジェネリック M4A（ALAC）ストリーミングエンコーダコアです。
pub struct M4aEncoderCore {
    pub info: AudioStreamInfo,
    config: AlacConfig,
    encoder: AlacPacketEncoder,
    free_box_pos: u64,
    mdat_payload_pos: u64,
    mdat_payload_bytes: u64,
    written_frames: u64,
    max_frames: u64,
    finalized: bool,
    pending: Vec<i32>,
    pending_frames: usize,
    pkt_sizes: Vec<u32>,
    pkt_frames: Vec<u32>,
    max_pkt_bytes: u32,
    pkt_scratch: Vec<u8>,
}

impl M4aEncoderCore {
    /// 先頭に `ftyp` + 8B `free` + 8B `mdat` ヘッダを出力して M4A エンコーダコアを構築します。
    pub fn create(
        writer: &mut dyn CodecWriteSeek,
        options: &M4aEncodeOptions,
    ) -> CodecResult<Self> {
        let quota = options.quota();
        quota.validate_sample_rate(options.sample_rate)?;
        quota.validate_channels(options.channels)?;
        let ch_u8 = u8::try_from(options.channels)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::InvalidChannelCount))?;
        let config = AlacConfig::new(options.sample_rate, ch_u8, options.bit_depth)
            .with_frame_length(options.alac_options.frame_length());
        validate_alac_config(&config, &quota)?;
        let alac_opts = options.alac_options.with_quota(quota);
        let encoder = AlacPacketEncoder::create(config, &alac_opts)?;

        // ftyp (28 bytes)
        let mut ftyp_pay = [0u8; 20];
        if let Some(d) = ftyp_pay.get_mut(0..4) {
            d.copy_from_slice(b"M4A ");
        }
        if let Some(d) = ftyp_pay.get_mut(8..12) {
            d.copy_from_slice(b"M4A ");
        }
        if let Some(d) = ftyp_pay.get_mut(12..16) {
            d.copy_from_slice(b"mp42");
        }
        if let Some(d) = ftyp_pay.get_mut(16..20) {
            d.copy_from_slice(b"isom");
        }
        let ftyp = make_box(*b"ftyp", &ftyp_pay);
        writer.write_all_bytes(&ftyp)?;

        // 4 GiB 超時に 64-bit largesize mdat ヘッダへ昇格させるための 8B free 予約領域
        let free_box_pos = writer.position()?;
        writer.write_all_bytes(&8u32.to_be_bytes())?;
        writer.write_all_bytes(b"free")?;
        writer.write_all_bytes(&8u32.to_be_bytes())?;
        writer.write_all_bytes(b"mdat")?;
        let mdat_payload_pos = writer.position()?;

        let fl = config.frame_length as usize;
        let pending_cap = fl
            .checked_mul(options.channels as usize)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        let info = AudioStreamInfo {
            container: ContainerFormat::IsoBmff,
            encoding: WaveSampleEncoding::Alac,
            sample_rate: options.sample_rate,
            channels: options.channels,
            bits_per_sample: u16::from(options.bit_depth),
            valid_bits_per_sample: u16::from(options.bit_depth),
            channel_mask: AudioStreamInfo::default_channel_mask(options.channels),
            block_align: 0,
            samples_per_block: config.frame_length,
            total_frames: Some(0),
            data_byte_len: 0,
            is_extensible: false,
        };
        Ok(Self {
            info,
            config,
            encoder,
            free_box_pos,
            mdat_payload_pos,
            mdat_payload_bytes: 0,
            written_frames: 0,
            max_frames: quota.max_frames(),
            finalized: false,
            pending: vec![0i32; pending_cap],
            pending_frames: 0,
            pkt_sizes: Vec::new(),
            pkt_frames: Vec::new(),
            max_pkt_bytes: 0,
            pkt_scratch: Vec::with_capacity(config.max_uncompressed_bytes()),
        })
    }

    pub const fn written_frames(&self) -> u64 {
        self.written_frames
    }

    pub const fn is_finalized(&self) -> bool {
        self.finalized
    }

    fn flush_packet(&mut self, writer: &mut dyn CodecWriteSeek) -> CodecResult<()> {
        if self.pending_frames == 0 {
            return Ok(());
        }
        let ch = self.info.channels as usize;
        let samples = self.pending_frames.saturating_mul(ch);
        let src = self
            .pending
            .get(..samples)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.encoder.encode_packet_i32(src, &mut self.pkt_scratch)?;
        let pkt_len = u32::try_from(self.pkt_scratch.len())
            .map_err(|_| CodecError::from_kind(CodecErrorKind::ContainerSizeOverflow))?;
        writer.write_all_bytes(&self.pkt_scratch)?;
        self.pkt_sizes.push(pkt_len);
        self.pkt_frames.push(self.pending_frames as u32);
        if pkt_len > self.max_pkt_bytes {
            self.max_pkt_bytes = pkt_len;
        }
        self.mdat_payload_bytes = self
            .mdat_payload_bytes
            .checked_add(u64::from(pkt_len))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        self.pending_frames = 0;
        Ok(())
    }

    /// 宣言ビット深度の右詰め符号付き生 `i32` を直接可逆書き込みします。
    pub fn encode_raw_i32(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[i32],
    ) -> CodecResult<usize> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        let ch = self.info.channels as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let frames = interleaved.len() / ch;
        let next = self
            .written_frames
            .checked_add(frames as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if next > self.max_frames {
            return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
        }
        let fl = self.config.frame_length as usize;
        let mut consumed = 0usize;
        while consumed < frames {
            let take = fl
                .saturating_sub(self.pending_frames)
                .min(frames.saturating_sub(consumed));
            let src_s = consumed.saturating_mul(ch);
            let src_e = src_s.saturating_add(take.saturating_mul(ch));
            let dst_s = self.pending_frames.saturating_mul(ch);
            let dst_e = dst_s.saturating_add(take.saturating_mul(ch));
            if let (Some(src), Some(dst)) = (
                interleaved.get(src_s..src_e),
                self.pending.get_mut(dst_s..dst_e),
            ) {
                dst.copy_from_slice(src);
            }
            self.pending_frames = self.pending_frames.saturating_add(take);
            consumed = consumed.saturating_add(take);
            if self.pending_frames == fl {
                self.flush_packet(writer)?;
            }
        }
        self.written_frames = next;
        Ok(frames)
    }

    pub fn encode_frames_i32(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[i32],
    ) -> CodecResult<usize> {
        let shift = 32u32.saturating_sub(u32::from(self.config.bit_depth));
        if shift == 0 {
            return self.encode_raw_i32(writer, interleaved);
        }
        let raw: Vec<i32> = interleaved.iter().map(|&s| s >> shift).collect();
        self.encode_raw_i32(writer, &raw)
    }

    pub fn encode_frames_i16(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[i16],
    ) -> CodecResult<usize> {
        let bps = self.config.bit_depth;
        let raw: Vec<i32> = interleaved
            .iter()
            .map(|&s| {
                if bps == 16 {
                    i32::from(s)
                } else {
                    i32::from(s) << u32::from(bps.saturating_sub(16))
                }
            })
            .collect();
        self.encode_raw_i32(writer, &raw)
    }

    pub fn encode_frames_f32(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[f32],
    ) -> CodecResult<usize> {
        let bps = self.config.bit_depth;
        let raw: Vec<i32> = interleaved
            .iter()
            .map(|&s| f64_to_raw_bps(f64::from(sanitize_f32(s)), bps))
            .collect();
        self.encode_raw_i32(writer, &raw)
    }

    pub fn encode_frames_f64(
        &mut self,
        writer: &mut dyn CodecWriteSeek,
        interleaved: &[f64],
    ) -> CodecResult<usize> {
        let bps = self.config.bit_depth;
        let raw: Vec<i32> = interleaved
            .iter()
            .map(|&s| f64_to_raw_bps(s, bps))
            .collect();
        self.encode_raw_i32(writer, &raw)
    }

    /// `mdat` サイズ確定更新（必要時 64-bit `largesize` 昇格）と `moov` 書き出しを行って確定します。
    pub fn finalize(&mut self, writer: &mut dyn CodecWriteSeek) -> CodecResult<AudioStreamInfo> {
        if self.finalized {
            return Err(CodecError::from_kind(CodecErrorKind::AlreadyFinalized));
        }
        self.flush_packet(writer)?;

        let end_of_mdat_pos = writer.position()?;
        let mdat_size_8 = self
            .mdat_payload_bytes
            .checked_add(8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if mdat_size_8 <= u64::from(u32::MAX) {
            let _ = writer.seek_abs(self.free_box_pos.saturating_add(8))?;
            write_u32_be(writer, mdat_size_8 as u32)?;
            writer.write_all_bytes(b"mdat")?;
        } else {
            let mdat_size_16 = self
                .mdat_payload_bytes
                .checked_add(16)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            let _ = writer.seek_abs(self.free_box_pos)?;
            write_u32_be(writer, 1)?;
            writer.write_all_bytes(b"mdat")?;
            write_u64_be(writer, mdat_size_16)?;
        }

        let avg_bps = if self.written_frames > 0 {
            let bits = u128::from(self.mdat_payload_bytes).saturating_mul(8);
            let num = bits.saturating_mul(u128::from(self.config.sample_rate));
            (num / u128::from(self.written_frames)).min(u128::from(u32::MAX)) as u32
        } else {
            0
        };
        self.config.max_frame_bytes = self.max_pkt_bytes;
        self.config.avg_bit_rate = avg_bps;

        let _ = writer.seek_abs(end_of_mdat_pos)?;
        let moov = build_moov_bytes(
            &self.config,
            self.written_frames,
            &self.pkt_sizes,
            &self.pkt_frames,
            self.mdat_payload_pos,
        );
        writer.write_all_bytes(&moov)?;
        writer.flush_bytes()?;

        self.info.total_frames = Some(self.written_frames);
        self.info.data_byte_len = self.mdat_payload_bytes;
        self.finalized = true;
        Ok(self.info)
    }
}
