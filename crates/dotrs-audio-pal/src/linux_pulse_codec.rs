use crate::backend::PalSampleFormat;
use crate::linux_pulse_proto::{
    CHANNEL_CONTROL, MAX_CONTROL_PAYLOAD_BYTES, OP_PLAYBACK_STREAM_KILLED, OP_REQUEST,
    PSTREAM_HEADER_BYTES, PulseSampleEncoding, TagReader, read_u32_be,
};
use crate::linux_sys::{EAGAIN, EINTR, EWOULDBLOCK, FdGuard, last_errno};

const RX_CAPTURE_BYTES: usize = 64;
const RX_DRAIN_BYTES: usize = 2_048;

const fn clamp_sample_f32(sample: f32) -> f32 {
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

const fn sample_f32_to_i16_le(sample: f32) -> [u8; 2] {
    let clean = clamp_sample_f32(sample);
    let val = if clean >= 1.0 {
        i16::MAX
    } else if clean <= -1.0 {
        i16::MIN
    } else {
        let scaled = clean * 32_768.0f32;
        let rounded = if scaled >= 0.0 {
            scaled + 0.5f32
        } else {
            scaled - 0.5f32
        };
        if rounded >= 32_767.0f32 {
            i16::MAX
        } else if rounded <= -32_768.0f32 {
            i16::MIN
        } else {
            rounded as i16
        }
    };
    val.to_le_bytes()
}

const fn sample_f32_to_i24_le(sample: f32) -> [u8; 3] {
    let clean = clamp_sample_f32(sample);
    let val: i32 = if clean >= 1.0 {
        8_388_607
    } else if clean <= -1.0 {
        -8_388_608
    } else {
        let scaled = (clean as f64) * 8_388_608.0f64;
        let rounded = if scaled >= 0.0 {
            scaled + 0.5f64
        } else {
            scaled - 0.5f64
        };
        if rounded >= 8_388_607.0f64 {
            8_388_607
        } else if rounded <= -8_388_608.0f64 {
            -8_388_608
        } else {
            rounded as i32
        }
    };
    let bits = val as u32;
    [
        (bits & 0xFF) as u8,
        ((bits >> 8) & 0xFF) as u8,
        ((bits >> 16) & 0xFF) as u8,
    ]
}

const fn sample_f32_to_i32_le(sample: f32) -> [u8; 4] {
    let clean = clamp_sample_f32(sample);
    let val: i32 = if clean >= 1.0 {
        i32::MAX
    } else if clean <= -1.0 {
        i32::MIN
    } else {
        let scaled = (clean as f64) * 2_147_483_648.0f64;
        let rounded = if scaled >= 0.0 {
            scaled + 0.5f64
        } else {
            scaled - 0.5f64
        };
        if rounded >= 2_147_483_647.0f64 {
            i32::MAX
        } else if rounded <= -2_147_483_648.0f64 {
            i32::MIN
        } else {
            rounded as i32
        }
    };
    val.to_le_bytes()
}

/// インターリーブ `f32` サンプル列を指定サンプル形式の Little-Endian PCM バイト列へ変換します。
pub fn encode_f32_to_le_pcm(format: PalSampleFormat, samples: &[f32], out_bytes: &mut [u8]) {
    match format {
        PalSampleFormat::F32 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(4).zip(samples.iter()) {
                dst.copy_from_slice(&clamp_sample_f32(sample).to_le_bytes());
            }
        }
        PalSampleFormat::I16 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(2).zip(samples.iter()) {
                dst.copy_from_slice(&sample_f32_to_i16_le(sample));
            }
        }
        PalSampleFormat::I24 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(3).zip(samples.iter()) {
                dst.copy_from_slice(&sample_f32_to_i24_le(sample));
            }
        }
        PalSampleFormat::I32 => {
            for (dst, &sample) in out_bytes.chunks_exact_mut(4).zip(samples.iter()) {
                dst.copy_from_slice(&sample_f32_to_i32_le(sample));
            }
        }
    }
}

/// インターリーブ `f32` サンプル列を PulseAudio 確定形式の LE バイト列へ変換します。
pub fn encode_f32_to_pulse_bytes(
    encoding: PulseSampleEncoding,
    samples: &[f32],
    out_bytes: &mut [u8],
) {
    encode_f32_to_le_pcm(encoding.to_pal_sample_format(), samples, out_bytes);
}

/// 稼働中の非同期通知（ヒープ確保ゼロ）イベントです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PulseRxEvent {
    RequestBytes(usize),
    StreamKilled,
}

/// ヒープ確保ゼロで任意分割 `recv` から PulseAudio 通知を解析するステートマシンです。
pub struct RxFrameDecoder {
    hdr_buf: [u8; PSTREAM_HEADER_BYTES],
    hdr_filled: usize,
    payload_len: usize,
    payload_read: usize,
    channel: u32,
    capture_buf: [u8; RX_CAPTURE_BYTES],
    capture_filled: usize,
}

impl RxFrameDecoder {
    /// 初期状態のデコーダを構築します。
    pub const fn new() -> Self {
        Self {
            hdr_buf: [0u8; PSTREAM_HEADER_BYTES],
            hdr_filled: 0,
            payload_len: 0,
            payload_read: 0,
            channel: 0,
            capture_buf: [0u8; RX_CAPTURE_BYTES],
            capture_filled: 0,
        }
    }

    fn reset_frame(&mut self) {
        self.hdr_filled = 0;
        self.payload_len = 0;
        self.payload_read = 0;
        self.channel = 0;
        self.capture_filled = 0;
    }

    fn decode_completed_frame(&self, target_stream: u32) -> Option<PulseRxEvent> {
        if self.channel != CHANNEL_CONTROL {
            return None;
        }
        let captured = self.capture_buf.get(..self.capture_filled)?;
        let mut reader = TagReader::new(captured);
        let opcode = reader.read_u32()?;
        let _tag = reader.read_u32()?;
        match opcode {
            OP_REQUEST => {
                let recv_stream = reader.read_u32()?;
                let length = reader.read_u32()?;
                if recv_stream == target_stream && length > 0 {
                    return Some(PulseRxEvent::RequestBytes(length as usize));
                }
                None
            }
            OP_PLAYBACK_STREAM_KILLED => {
                let recv_stream = reader.read_u32()?;
                if recv_stream == target_stream {
                    return Some(PulseRxEvent::StreamKilled);
                }
                None
            }
            _ => None,
        }
    }

    /// ソケットから受信可能な全バイトを読み取り、通知をコールバックへ引き渡します。
    /// 切断またはプロトコル異常時は `false` を返します。
    pub fn drain_socket(
        &mut self,
        sock: &FdGuard,
        target_stream: u32,
        mut on_event: impl FnMut(PulseRxEvent),
    ) -> bool {
        let mut scratch = [0u8; RX_DRAIN_BYTES];
        loop {
            let need = if self.hdr_filled < PSTREAM_HEADER_BYTES {
                PSTREAM_HEADER_BYTES.saturating_sub(self.hdr_filled)
            } else {
                self.payload_len
                    .saturating_sub(self.payload_read)
                    .min(scratch.len())
            };
            if need == 0 {
                let ev = self.decode_completed_frame(target_stream);
                self.reset_frame();
                if let Some(event) = ev {
                    on_event(event);
                }
                continue;
            }
            let Some(read_dst) = scratch.get_mut(..need) else {
                return false;
            };
            let n = sock.recv_nonblocking(read_dst);
            if n < 0 {
                let err = last_errno();
                if err == EINTR {
                    continue;
                }
                if err == EAGAIN || err == EWOULDBLOCK {
                    return true;
                }
                return false;
            }
            if n == 0 {
                return false;
            }
            let got = n as usize;
            let Some(chunk) = read_dst.get(..got) else {
                return false;
            };
            if self.hdr_filled < PSTREAM_HEADER_BYTES {
                let hdr_end = self.hdr_filled.saturating_add(got);
                let Some(dst) = self.hdr_buf.get_mut(self.hdr_filled..hdr_end) else {
                    return false;
                };
                dst.copy_from_slice(chunk);
                self.hdr_filled = hdr_end;
                if self.hdr_filled == PSTREAM_HEADER_BYTES {
                    let Some(len_u32) = read_u32_be(&self.hdr_buf, 0) else {
                        return false;
                    };
                    let Some(ch_u32) = read_u32_be(&self.hdr_buf, 4) else {
                        return false;
                    };
                    let payload_len = len_u32 as usize;
                    if payload_len > MAX_CONTROL_PAYLOAD_BYTES {
                        return false;
                    }
                    self.payload_len = payload_len;
                    self.payload_read = 0;
                    self.channel = ch_u32;
                    self.capture_filled = 0;
                    if payload_len == 0 {
                        self.reset_frame();
                    }
                }
            } else {
                if self.capture_filled < RX_CAPTURE_BYTES {
                    let take = got.min(RX_CAPTURE_BYTES.saturating_sub(self.capture_filled));
                    let cap_end = self.capture_filled.saturating_add(take);
                    if let (Some(src), Some(dst)) = (
                        chunk.get(..take),
                        self.capture_buf.get_mut(self.capture_filled..cap_end),
                    ) {
                        dst.copy_from_slice(src);
                        self.capture_filled = cap_end;
                    }
                }
                self.payload_read = self.payload_read.saturating_add(got);
                if self.payload_read >= self.payload_len {
                    let ev = self.decode_completed_frame(target_stream);
                    self.reset_frame();
                    if let Some(event) = ev {
                        on_event(event);
                    }
                }
            }
        }
    }
}
