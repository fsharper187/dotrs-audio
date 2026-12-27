use alloc::vec;
use alloc::vec::Vec;

use crate::backend::PalSampleFormat;

pub(crate) const PSTREAM_HEADER_BYTES: usize = 20;
pub(crate) const CHANNEL_CONTROL: u32 = 0xFFFF_FFFF;
pub(crate) const MAX_RECORD_PAYLOAD_BYTES: usize = 262_144;
pub(crate) const MAX_CAPTURE_FRAME_BYTES: usize = 128;
pub(crate) const OP_PLAYBACK_STREAM_KILLED: u32 = 64;
pub(crate) const OP_RECORD_STREAM_KILLED: u32 = 65;

const TAG_U32: u8 = b'L';
const CTRL_CAPTURE_BYTES: usize = 64;
const PSTREAM_FLAG_MASK: u32 = 0xFF00_0000;

/// 録音入力 PCM ワイヤ形式種別です（決定論的 6 形式）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PcmCaptureEncoding {
    Float32Le,
    S16Le,
    S32Le,
    S24Packed3Le,
    S24In32Le,
    U8,
}

impl PcmCaptureEncoding {
    /// 1 サンプルあたりのバイト数を返します。
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Float32Le => 4,
            Self::S16Le => 2,
            Self::S32Le => 4,
            Self::S24Packed3Le => 3,
            Self::S24In32Le => 4,
            Self::U8 => 1,
        }
    }

    /// 対応する `PalSampleFormat` を返します。
    pub const fn to_pal_sample_format(self) -> PalSampleFormat {
        match self {
            Self::Float32Le => PalSampleFormat::F32,
            Self::S16Le => PalSampleFormat::I16,
            Self::S32Le => PalSampleFormat::I32,
            Self::S24Packed3Le | Self::S24In32Le => PalSampleFormat::I24,
            Self::U8 => PalSampleFormat::I16,
        }
    }

    /// PulseAudio サンプル仕様コードから対応する録音形式を返します。
    pub const fn from_pulse_wire_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::U8),
            3 => Some(Self::S16Le),
            5 => Some(Self::Float32Le),
            7 => Some(Self::S32Le),
            9 => Some(Self::S24Packed3Le),
            11 => Some(Self::S24In32Le),
            _ => None,
        }
    }
}

/// パケットフレーミング処理で検出されたエラー種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PulseFramingError {
    PayloadTooLarge,
    InvalidConfig,
}

const fn clamp_unit_f32(sample: f32) -> f32 {
    if !sample.is_finite() || sample == 0.0 {
        return f32::from_bits(0);
    }
    if sample > 1.0 {
        1.0
    } else if sample < -1.0 {
        -1.0
    } else {
        sample
    }
}

const fn decode_s24_triplet_to_f32(b0: u8, b1: u8, b2: u8) -> f32 {
    let packed = (b0 as i32) | ((b1 as i32) << 8) | ((b2 as i32) << 16);
    let signed = (packed << 8) >> 8;
    if signed == 0 {
        f32::from_bits(0)
    } else {
        clamp_unit_f32(((signed as f64) * (1.0f64 / 8_388_608.0f64)) as f32)
    }
}

/// インターリーブ LE PCM バイト列を決定論的演算で `f32` サンプル列へ変換します。
pub fn decode_le_pcm_to_f32(
    encoding: PcmCaptureEncoding,
    in_bytes: &[u8],
    out_samples: &mut [f32],
) -> usize {
    let mut written = 0usize;
    match encoding {
        PcmCaptureEncoding::Float32Le => {
            for (src, dst) in in_bytes.chunks_exact(4).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2, b3] = *src {
                    *dst = clamp_unit_f32(f32::from_le_bytes([b0, b1, b2, b3]));
                    written = written.saturating_add(1);
                }
            }
        }
        PcmCaptureEncoding::S16Le => {
            for (src, dst) in in_bytes.chunks_exact(2).zip(out_samples.iter_mut()) {
                if let [b0, b1] = *src {
                    let raw = i16::from_le_bytes([b0, b1]);
                    *dst = if raw == 0 {
                        f32::from_bits(0)
                    } else {
                        clamp_unit_f32((raw as f32) * (1.0f32 / 32_768.0f32))
                    };
                    written = written.saturating_add(1);
                }
            }
        }
        PcmCaptureEncoding::S32Le => {
            for (src, dst) in in_bytes.chunks_exact(4).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2, b3] = *src {
                    let raw = i32::from_le_bytes([b0, b1, b2, b3]);
                    *dst = if raw == 0 {
                        f32::from_bits(0)
                    } else {
                        clamp_unit_f32(((raw as f64) * (1.0f64 / 2_147_483_648.0f64)) as f32)
                    };
                    written = written.saturating_add(1);
                }
            }
        }
        PcmCaptureEncoding::S24Packed3Le => {
            for (src, dst) in in_bytes.chunks_exact(3).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2] = *src {
                    *dst = decode_s24_triplet_to_f32(b0, b1, b2);
                    written = written.saturating_add(1);
                }
            }
        }
        PcmCaptureEncoding::S24In32Le => {
            for (src, dst) in in_bytes.chunks_exact(4).zip(out_samples.iter_mut()) {
                if let [b0, b1, b2, _pad] = *src {
                    *dst = decode_s24_triplet_to_f32(b0, b1, b2);
                    written = written.saturating_add(1);
                }
            }
        }
        PcmCaptureEncoding::U8 => {
            for (&byte, dst) in in_bytes.iter().zip(out_samples.iter_mut()) {
                let centered = (byte as i32).saturating_sub(128);
                *dst = if centered == 0 {
                    f32::from_bits(0)
                } else {
                    clamp_unit_f32((centered as f32) * (1.0f32 / 128.0f32))
                };
                written = written.saturating_add(1);
            }
        }
    }
    written
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    let arr = <[u8; 4]>::try_from(slice).ok()?;
    Some(u32::from_be_bytes(arr))
}

fn read_tag_u32(bytes: &[u8], offset: usize) -> Option<(u32, usize)> {
    let tag = *bytes.get(offset)?;
    if tag != TAG_U32 {
        return None;
    }
    let val = read_u32_be(bytes, offset.checked_add(1)?)?;
    Some((val, offset.checked_add(5)?))
}

/// 分割受信と制御パケット混在に耐える PulseAudio 録音パケットフレーマーです。
pub struct PulseRecordFramer {
    record_channel_id: u32,
    encoding: PcmCaptureEncoding,
    channels: usize,
    frame_bytes: usize,
    hdr_buf: [u8; PSTREAM_HEADER_BYTES],
    hdr_filled: usize,
    payload_len: usize,
    payload_read: usize,
    pkt_channel: u32,
    pkt_flags: u32,
    carry_buf: [u8; MAX_CAPTURE_FRAME_BYTES],
    carry_len: usize,
    ctrl_buf: [u8; CTRL_CAPTURE_BYTES],
    ctrl_filled: usize,
}

impl PulseRecordFramer {
    /// 指定チャンネル ID・エンコーディング・チャンネル数でフレーマーを構築します。
    pub fn create(
        record_channel_id: u32,
        encoding: PcmCaptureEncoding,
        channels: usize,
    ) -> Result<Self, PulseFramingError> {
        let frame_bytes = channels
            .checked_mul(encoding.bytes_per_sample())
            .ok_or(PulseFramingError::InvalidConfig)?;
        if channels == 0 || frame_bytes == 0 || frame_bytes > MAX_CAPTURE_FRAME_BYTES {
            return Err(PulseFramingError::InvalidConfig);
        }
        Ok(Self {
            record_channel_id,
            encoding,
            channels,
            frame_bytes,
            hdr_buf: [0u8; PSTREAM_HEADER_BYTES],
            hdr_filled: 0,
            payload_len: 0,
            payload_read: 0,
            pkt_channel: 0,
            pkt_flags: 0,
            carry_buf: [0u8; MAX_CAPTURE_FRAME_BYTES],
            carry_len: 0,
            ctrl_buf: [0u8; CTRL_CAPTURE_BYTES],
            ctrl_filled: 0,
        })
    }

    fn reset_packet(&mut self) {
        self.hdr_filled = 0;
        self.payload_len = 0;
        self.payload_read = 0;
        self.pkt_channel = 0;
        self.pkt_flags = 0;
        self.ctrl_filled = 0;
    }

    fn is_record_killed_control(&self) -> bool {
        let Some(ctrl) = self.ctrl_buf.get(..self.ctrl_filled) else {
            return false;
        };
        let Some((opcode, next)) = read_tag_u32(ctrl, 0) else {
            return false;
        };
        let Some((_tag_id, next2)) = read_tag_u32(ctrl, next) else {
            return false;
        };
        if opcode != OP_RECORD_STREAM_KILLED && opcode != OP_PLAYBACK_STREAM_KILLED {
            return false;
        }
        let Some((stream_idx, _)) = read_tag_u32(ctrl, next2) else {
            return false;
        };
        stream_idx == self.record_channel_id
    }

    fn consume_pcm_chunk(
        &mut self,
        chunk: &[u8],
        decode_scratch: &mut [f32],
        on_frames: &mut impl FnMut(&[f32], usize),
    ) -> Result<(), PulseFramingError> {
        let frame_bytes = self.frame_bytes;
        let channels = self.channels;
        if frame_bytes == 0 || channels == 0 || decode_scratch.len() < channels {
            return Err(PulseFramingError::InvalidConfig);
        }
        let mut rest = chunk;

        // 前回パケット境界または recv 境界から持ち越した端数バイトを優先的に補完する
        if self.carry_len > 0 {
            let need = frame_bytes.saturating_sub(self.carry_len);
            let take = rest.len().min(need);
            let end = self.carry_len.saturating_add(take);
            if let (Some(src), Some(dst)) = (
                rest.get(..take),
                self.carry_buf.get_mut(self.carry_len..end),
            ) {
                dst.copy_from_slice(src);
                self.carry_len = end;
            }
            rest = rest.get(take..).unwrap_or(&[]);
            if self.carry_len < frame_bytes {
                return Ok(());
            }
            if let (Some(frame_src), Some(frame_dst)) = (
                self.carry_buf.get(..frame_bytes),
                decode_scratch.get_mut(..channels),
            ) {
                let decoded = decode_le_pcm_to_f32(self.encoding, frame_src, frame_dst);
                if decoded == channels {
                    on_frames(frame_dst, 1);
                }
            }
            self.carry_len = 0;
        }

        let max_batch_frames = decode_scratch.len() / channels;
        let mut offset = 0usize;
        while rest.len().saturating_sub(offset) >= frame_bytes {
            let avail_frames = rest.len().saturating_sub(offset) / frame_bytes;
            let batch_frames = avail_frames.min(max_batch_frames);
            if batch_frames == 0 {
                break;
            }
            let batch_bytes = batch_frames.saturating_mul(frame_bytes);
            let batch_samples = batch_frames.saturating_mul(channels);
            let end = offset.saturating_add(batch_bytes);
            if let (Some(src), Some(dst)) = (
                rest.get(offset..end),
                decode_scratch.get_mut(..batch_samples),
            ) {
                let decoded = decode_le_pcm_to_f32(self.encoding, src, dst);
                if decoded == batch_samples {
                    on_frames(dst, batch_frames);
                }
            }
            offset = end;
        }

        if offset < rest.len()
            && let Some(rem) = rest.get(offset..)
        {
            let rem_len = rem.len();
            if let Some(dst) = self.carry_buf.get_mut(..rem_len) {
                dst.copy_from_slice(rem);
                self.carry_len = rem_len;
            }
        }
        Ok(())
    }

    /// 受信済みバイト列を投入し、復元された PCM フレームとストリーム終了通知を返します。
    pub fn push_rx_bytes(
        &mut self,
        incoming: &[u8],
        decode_scratch: &mut [f32],
        mut on_frames: impl FnMut(&[f32], usize),
        on_killed: &mut bool,
    ) -> Result<(), PulseFramingError> {
        let mut pos = 0usize;
        while pos < incoming.len() {
            if self.hdr_filled < PSTREAM_HEADER_BYTES {
                let need = PSTREAM_HEADER_BYTES.saturating_sub(self.hdr_filled);
                let avail = incoming.len().saturating_sub(pos);
                let take = need.min(avail);
                let src_end = pos.saturating_add(take);
                let dst_end = self.hdr_filled.saturating_add(take);
                if let (Some(src), Some(dst)) = (
                    incoming.get(pos..src_end),
                    self.hdr_buf.get_mut(self.hdr_filled..dst_end),
                ) {
                    dst.copy_from_slice(src);
                }
                pos = src_end;
                self.hdr_filled = dst_end;

                if self.hdr_filled == PSTREAM_HEADER_BYTES {
                    let len_u32 =
                        read_u32_be(&self.hdr_buf, 0).ok_or(PulseFramingError::InvalidConfig)?;
                    let ch_u32 =
                        read_u32_be(&self.hdr_buf, 4).ok_or(PulseFramingError::InvalidConfig)?;
                    let flags_u32 =
                        read_u32_be(&self.hdr_buf, 16).ok_or(PulseFramingError::InvalidConfig)?;
                    let payload_len = len_u32 as usize;
                    if payload_len > MAX_RECORD_PAYLOAD_BYTES {
                        return Err(PulseFramingError::PayloadTooLarge);
                    }
                    self.payload_len = payload_len;
                    self.payload_read = 0;
                    self.pkt_channel = ch_u32;
                    self.pkt_flags = flags_u32;
                    self.ctrl_filled = 0;
                    if payload_len == 0 {
                        self.reset_packet();
                    }
                }
            } else {
                let remain = self.payload_len.saturating_sub(self.payload_read);
                let avail = incoming.len().saturating_sub(pos);
                let take = remain.min(avail);
                let src_end = pos.saturating_add(take);
                let Some(chunk) = incoming.get(pos..src_end) else {
                    break;
                };
                pos = src_end;

                if self.pkt_channel == self.record_channel_id
                    && (self.pkt_flags & PSTREAM_FLAG_MASK) == 0
                {
                    self.consume_pcm_chunk(chunk, decode_scratch, &mut on_frames)?;
                } else if self.pkt_channel == CHANNEL_CONTROL
                    && self.ctrl_filled < CTRL_CAPTURE_BYTES
                {
                    let copy_len = chunk
                        .len()
                        .min(CTRL_CAPTURE_BYTES.saturating_sub(self.ctrl_filled));
                    let dst_end = self.ctrl_filled.saturating_add(copy_len);
                    if let (Some(src), Some(dst)) = (
                        chunk.get(..copy_len),
                        self.ctrl_buf.get_mut(self.ctrl_filled..dst_end),
                    ) {
                        dst.copy_from_slice(src);
                        self.ctrl_filled = dst_end;
                    }
                }

                self.payload_read = self.payload_read.saturating_add(take);
                if self.payload_read >= self.payload_len {
                    if self.pkt_channel == CHANNEL_CONTROL && self.is_record_killed_control() {
                        *on_killed = true;
                    }
                    self.reset_packet();
                }
            }
        }
        Ok(())
    }
}

fn check_decoded_bits(
    encoding: PcmCaptureEncoding,
    raw: &[u8],
    expected: &[f32],
) -> Result<(), &'static str> {
    let mut out = vec![0.0f32; expected.len()];
    let got = decode_le_pcm_to_f32(encoding, raw, &mut out);
    if got != expected.len() {
        return Err("PCM デコード出力サンプル数が一致しません");
    }
    for (&actual, &exp) in out.iter().zip(expected.iter()) {
        if actual.to_bits() != exp.to_bits() {
            return Err("PCM デコード結果が期待値と 0 ULP 一致しません");
        }
    }
    Ok(())
}

fn append_test_packet(dst: &mut Vec<u8>, channel: u32, payload: &[u8]) {
    dst.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    dst.extend_from_slice(&channel.to_be_bytes());
    dst.extend_from_slice(&[0u8; 12]);
    dst.extend_from_slice(payload);
}

fn make_control_u32_3(opcode: u32, tag_id: u32, stream_idx: u32) -> [u8; 15] {
    let mut out = [0u8; 15];
    if let Some(s) = out.get_mut(0..1) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(1..5) {
        s.copy_from_slice(&opcode.to_be_bytes());
    }
    if let Some(s) = out.get_mut(5..6) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(6..10) {
        s.copy_from_slice(&tag_id.to_be_bytes());
    }
    if let Some(s) = out.get_mut(10..11) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(11..15) {
        s.copy_from_slice(&stream_idx.to_be_bytes());
    }
    out
}

/// 全 3 環境共通で 6 形式 PCM デコーダ（0 ULP）と Pulse パケットフレーマーを自己検証します。
pub fn verify_linux_capture_codecs_and_framing() -> Result<(), &'static str> {
    let mut f32_bytes = Vec::new();
    for val in [
        0.0f32,
        -0.0f32,
        0.25f32,
        -0.5f32,
        1.75f32,
        -2.5f32,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        f32_bytes.extend_from_slice(&val.to_bits().to_le_bytes());
    }
    check_decoded_bits(
        PcmCaptureEncoding::Float32Le,
        &f32_bytes,
        &[0.0, 0.0, 0.25, -0.5, 1.0, -1.0, 0.0, 0.0, 0.0],
    )?;

    let mut s16_bytes = Vec::new();
    for val in [0i16, i16::MIN, 16_384i16, -8_192i16, i16::MAX] {
        s16_bytes.extend_from_slice(&val.to_le_bytes());
    }
    check_decoded_bits(
        PcmCaptureEncoding::S16Le,
        &s16_bytes,
        &[
            0.0,
            -1.0,
            0.5,
            -0.25,
            (i16::MAX as f32) * (1.0f32 / 32_768.0f32),
        ],
    )?;

    let mut s32_bytes = Vec::new();
    for val in [0i32, i32::MIN, 1_073_741_824i32, -536_870_912i32] {
        s32_bytes.extend_from_slice(&val.to_le_bytes());
    }
    check_decoded_bits(
        PcmCaptureEncoding::S32Le,
        &s32_bytes,
        &[0.0, -1.0, 0.5, -0.25],
    )?;

    let s24_3_bytes: [u8; 12] = [
        0x00, 0x00, 0x00, // 0
        0x00, 0x00, 0x80, // -8_388_608 -> -1.0
        0x00, 0x00, 0x40, // +4_194_304 -> +0.5
        0x00, 0x00, 0xE0, // -2_097_152 -> -0.25
    ];
    check_decoded_bits(
        PcmCaptureEncoding::S24Packed3Le,
        &s24_3_bytes,
        &[0.0, -1.0, 0.5, -0.25],
    )?;

    let s24_32_bytes: [u8; 16] = [
        0x00, 0x00, 0x00, 0xAA, // 0
        0x00, 0x00, 0x80, 0xFF, // -1.0
        0x00, 0x00, 0x40, 0x00, // +0.5
        0x00, 0x00, 0xE0, 0xFF, // -0.25
    ];
    check_decoded_bits(
        PcmCaptureEncoding::S24In32Le,
        &s24_32_bytes,
        &[0.0, -1.0, 0.5, -0.25],
    )?;

    check_decoded_bits(
        PcmCaptureEncoding::U8,
        &[128u8, 0u8, 192u8, 96u8],
        &[0.0, -1.0, 0.5, -0.25],
    )?;

    // ステレオ Float32Le（1フレーム=8B）を 13B + 制御パケット + 11B のフレーム境界跨ぎで組む
    let expected_samples: [f32; 6] = [0.125, -0.125, 0.25, -0.25, 0.5, -0.5];
    let mut pcm_stream = Vec::with_capacity(24);
    for &s in &expected_samples {
        pcm_stream.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    let Some(part1) = pcm_stream.get(..13) else {
        return Err("フレーミング検証用前半データ生成に失敗しました");
    };
    let Some(part2) = pcm_stream.get(13..) else {
        return Err("フレーミング検証用後半データ生成に失敗しました");
    };
    let mut wire = Vec::new();
    let benign_ctrl = make_control_u32_3(62, 1, 9);
    let kill_ctrl = make_control_u32_3(OP_RECORD_STREAM_KILLED, 2, 7);
    append_test_packet(&mut wire, 7, part1);
    append_test_packet(&mut wire, CHANNEL_CONTROL, &benign_ctrl);
    append_test_packet(&mut wire, 7, part2);
    append_test_packet(&mut wire, CHANNEL_CONTROL, &kill_ctrl);

    for step in [1usize, 2, 3, 4, 5, 6, 7, wire.len()] {
        let mut framer = PulseRecordFramer::create(7, PcmCaptureEncoding::Float32Le, 2)
            .map_err(|_| "PulseRecordFramer 生成に失敗しました")?;
        let mut scratch = [0.0f32; 8];
        let mut collected: Vec<f32> = Vec::new();
        let mut killed = false;
        for chunk in wire.chunks(step) {
            framer
                .push_rx_bytes(
                    chunk,
                    &mut scratch,
                    |samples, _frames| {
                        collected.extend_from_slice(samples);
                    },
                    &mut killed,
                )
                .map_err(|_| "PulseRecordFramer 分割受信処理に失敗しました")?;
        }
        if !killed {
            return Err("OP_RECORD_STREAM_KILLED 制御パケットが検知されませんでした");
        }
        if collected.len() != expected_samples.len() {
            return Err("分割受信復元サンプル数が一致しません");
        }
        for (&got, &exp) in collected.iter().zip(expected_samples.iter()) {
            if got.to_bits() != exp.to_bits() {
                return Err("分割受信復元サンプルが 0 ULP 一致しません");
            }
        }
    }

    // 上限超過パケット長（262,145B）を OOM 前に拒否すること
    let mut bad_hdr = [0u8; PSTREAM_HEADER_BYTES];
    if let Some(s) = bad_hdr.get_mut(0..4) {
        s.copy_from_slice(&((MAX_RECORD_PAYLOAD_BYTES as u32).saturating_add(1)).to_be_bytes());
    }
    if let Some(s) = bad_hdr.get_mut(4..8) {
        s.copy_from_slice(&7u32.to_be_bytes());
    }
    let mut framer = PulseRecordFramer::create(7, PcmCaptureEncoding::Float32Le, 2)
        .map_err(|_| "上限検証用 PulseRecordFramer 生成に失敗しました")?;
    let mut scratch = [0.0f32; 8];
    let mut killed = false;
    match framer.push_rx_bytes(&bad_hdr, &mut scratch, |_, _| {}, &mut killed) {
        Err(PulseFramingError::PayloadTooLarge) => Ok(()),
        _ => Err("上限超過不正パケット長が拒否されませんでした"),
    }
}

/// Linux 環境で模擬 PulseAudio サーバーとのソケット往復自己検証を実行します。
pub fn verify_linux_pulse_capture_mock_session() -> Result<(), &'static str> {
    #[cfg(target_os = "linux")]
    {
        crate::linux_pulse_capture_mock::run_pulse_capture_mock_self_test()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
}

/// Linux 環境で模擬 PulseAudio サーバーのデバイス列挙・明示選択・切断後再接続を自己検証します。
pub fn verify_linux_pulse_device_enum_and_reconnect() -> Result<(), &'static str> {
    #[cfg(target_os = "linux")]
    {
        crate::linux_pulse_reconnect_mock::run_pulse_device_enum_and_reconnect_self_test()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
}
