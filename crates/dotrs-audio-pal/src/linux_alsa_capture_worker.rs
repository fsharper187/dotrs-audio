use alloc::boxed::Box;
use alloc::vec;
use core::ffi::c_long;
use core::sync::atomic::Ordering;

use crate::backend::{PalActiveBackend, PalDriveMode, PalError, PalStreamFormat};
use crate::capture::{PalCaptureConfig, PalCaptureSink};
use crate::capture_codec::{PcmCaptureEncoding, decode_le_pcm_to_f32};
use crate::linux_alsa_capture_dl::{AlsaCaptureDlDevice, open_alsa_capture_dl_device};
use crate::linux_alsa_capture_ioctl::{AlsaCaptureIoctlDevice, open_alsa_capture_ioctl_device};
use crate::linux_pulse_worker::{
    CMD_PAUSE, CMD_RUN, CMD_STOP, LinuxSharedState, STATUS_CLOSED, STATUS_DISCONNECTED,
    STATUS_PAUSED, STATUS_RUNNING,
};
use crate::linux_sys::{
    EAGAIN, EBADFD, EINTR, EIO, ENODEV, EPIPE, ESTRPIPE, EWOULDBLOCK, POLLERR, POLLHUP, POLLIN,
    POLLNVAL, PollFd, last_errno, poll_fds,
};

const EVENT_WAIT_TIMEOUT_MS: i32 = 20;
const MAX_CHUNK_FRAMES: usize = 1_024;

/// Tier 1（`libasound.so.2` `dlopen`）または Tier 2（`/dev/snd/pcmC*D*c` `ioctl`）録音バックエンドです。
pub enum AlsaCaptureBackend {
    Dl(AlsaCaptureDlDevice),
    Ioctl(AlsaCaptureIoctlDevice),
}

impl AlsaCaptureBackend {
    pub const fn active_backend(&self) -> PalActiveBackend {
        match self {
            Self::Dl(_) => PalActiveBackend::AlsaLib,
            Self::Ioctl(_) => PalActiveBackend::AlsaIoctl,
        }
    }

    pub const fn stream_format(&self) -> PalStreamFormat {
        match self {
            Self::Dl(d) => d.stream_format,
            Self::Ioctl(d) => d.stream_format,
        }
    }

    pub const fn encoding(&self) -> PcmCaptureEncoding {
        match self {
            Self::Dl(d) => d.encoding,
            Self::Ioctl(d) => d.encoding,
        }
    }

    pub const fn frame_bytes(&self) -> usize {
        match self {
            Self::Dl(d) => d.frame_bytes,
            Self::Ioctl(d) => d.frame_bytes,
        }
    }

    pub const fn period_frames(&self) -> usize {
        match self {
            Self::Dl(d) => d.period_frames,
            Self::Ioctl(d) => d.period_frames,
        }
    }

    fn avail_frames_hint(&self, max_chunk: usize) -> Result<usize, c_long> {
        match self {
            Self::Dl(d) => {
                let avail = d.avail_update();
                if avail < 0 {
                    Err(avail)
                } else {
                    Ok((avail as usize).min(max_chunk))
                }
            }
            Self::Ioctl(_) => Ok(max_chunk),
        }
    }

    fn readi(&self, dst_bytes: &mut [u8], frames: usize) -> c_long {
        match self {
            Self::Dl(d) => d.readi(dst_bytes, frames),
            Self::Ioctl(d) => d.readi(dst_bytes, frames),
        }
    }

    fn recover_and_restart(&self, err: c_long) -> bool {
        let code = err as i32;
        if code == -ENODEV || code == -EIO {
            return false;
        }
        match self {
            Self::Dl(d) => {
                if d.recover(code) >= 0 {
                    let rc = d.start();
                    return rc >= 0 || rc == -EBADFD;
                }
                d.prepare() >= 0 && {
                    let rc = d.start();
                    rc >= 0 || rc == -EBADFD
                }
            }
            Self::Ioctl(d) => {
                if code == -ESTRPIPE && d.resume_hw() >= 0 {
                    return true;
                }
                if code == -EPIPE || code == -ESTRPIPE || code == -EBADFD {
                    return d.prepare() >= 0 && {
                        let rc = d.start();
                        rc >= 0 || rc == -EBADFD
                    };
                }
                false
            }
        }
    }

    fn pause_hw(&self) -> bool {
        let rc = match self {
            Self::Dl(d) => d.pause(true),
            Self::Ioctl(d) => d.pause(true),
        };
        if rc >= 0 {
            return true;
        }
        match self {
            Self::Dl(d) => d.drop_stream() >= 0,
            Self::Ioctl(d) => d.drop_stream() >= 0,
        }
    }

    fn resume_hw(&self) -> bool {
        let rc = match self {
            Self::Dl(d) => d.pause(false),
            Self::Ioctl(d) => d.pause(false),
        };
        if rc >= 0 {
            return true;
        }
        match self {
            Self::Dl(d) => d.prepare() >= 0 && (d.start() >= 0 || d.start() == -EBADFD),
            Self::Ioctl(d) => d.prepare() >= 0 && (d.start() >= 0 || d.start() == -EBADFD),
        }
    }
}

/// ALSA 2 段録音バックエンドを開きます（Tier 1 `dlopen` → 不在/失敗時 Tier 2 `ioctl`）。
pub fn open_alsa_capture_backend(
    config: &PalCaptureConfig,
) -> Result<AlsaCaptureBackend, PalError> {
    match open_alsa_capture_dl_device(config) {
        Ok(dl) => Ok(AlsaCaptureBackend::Dl(dl)),
        Err(PalError::QuotaExceeded) => Err(PalError::QuotaExceeded),
        Err(_) => match open_alsa_capture_ioctl_device(config) {
            Ok(ioctl) => Ok(AlsaCaptureBackend::Ioctl(ioctl)),
            Err(err) => Err(err),
        },
    }
}

fn compute_poll_ms(period_frames: usize, sample_rate: u32) -> i32 {
    if period_frames == 0 || sample_rate == 0 {
        return 5;
    }
    let period_ms = (period_frames as u64).saturating_mul(1_000) / (sample_rate as u64);
    (period_ms / 2).clamp(2, 10) as i32
}

fn drain_alsa_capture(
    backend: &AlsaCaptureBackend,
    shared: &LinuxSharedState,
    sink: &mut Box<dyn PalCaptureSink>,
    pcm_buf: &mut [u8],
    scratch_f32: &mut [f32],
    chunk_max_frames: usize,
) -> bool {
    let ch = backend.stream_format().channels() as usize;
    let frame_bytes = backend.frame_bytes();
    let enc = backend.encoding();
    let mut iterations = 0usize;
    while iterations < 8 {
        if shared.desired_command.load(Ordering::Acquire) != CMD_RUN {
            return true;
        }
        let hint = match backend.avail_frames_hint(chunk_max_frames) {
            Ok(n) => n,
            Err(err) => {
                if backend.recover_and_restart(err) {
                    return true;
                }
                return false;
            }
        };
        if hint == 0 {
            return true;
        }
        let byte_len = match hint.checked_mul(frame_bytes) {
            Some(v) => v,
            None => return false,
        };
        let Some(dst_bytes) = pcm_buf.get_mut(..byte_len) else {
            return false;
        };
        let got = backend.readi(dst_bytes, hint);
        if got < 0 {
            let code = got as i32;
            if code == -EINTR {
                continue;
            }
            if code == -EAGAIN || code == -EWOULDBLOCK {
                return true;
            }
            if backend.recover_and_restart(got) {
                return true;
            }
            return false;
        }
        if got == 0 {
            return true;
        }
        let frames = (got as usize).min(hint);
        let valid_bytes = frames.saturating_mul(frame_bytes);
        let valid_samples = frames.saturating_mul(ch);
        if let (Some(src), Some(out)) = (
            dst_bytes.get(..valid_bytes),
            scratch_f32.get_mut(..valid_samples),
        ) {
            let decoded = decode_le_pcm_to_f32(enc, src, out);
            if decoded == valid_samples {
                sink.push_frames_f32(out);
                shared
                    .rendered_frames
                    .fetch_add(frames as u64, Ordering::Release);
            }
        }
        iterations = iterations.saturating_add(1);
    }
    true
}

/// 既にオープン済みの ALSA 録音バックエンドでワーカースレッドループを実行します。
pub fn run_alsa_capture_worker_session(
    shared: &LinuxSharedState,
    config: &PalCaptureConfig,
    backend: AlsaCaptureBackend,
    mut sink: Box<dyn PalCaptureSink>,
) {
    let fmt = backend.stream_format();
    let active_backend = backend.active_backend();
    let frame_bytes = backend.frame_bytes();
    let period_frames = backend.period_frames();
    let chunk_max_frames = period_frames.clamp(64, MAX_CHUNK_FRAMES);
    let ch = fmt.channels() as usize;

    let (Some(scratch_len), Some(pcm_cap)) = (
        chunk_max_frames.checked_mul(ch),
        chunk_max_frames.checked_mul(frame_bytes),
    ) else {
        shared.publish_init_err(PalError::QuotaExceeded);
        return;
    };

    let mut pcm_buf = vec![0u8; pcm_cap];
    let mut scratch_f32 = vec![f32::from_bits(0); scratch_len];
    let drive_mode = config.linux_drive_mode();
    let poll_ms = compute_poll_ms(period_frames, fmt.sample_rate());
    let mut paused = false;

    shared.publish_init_ok(fmt, active_backend);

    loop {
        let cmd = shared.desired_command.load(Ordering::Acquire);
        if cmd == CMD_STOP {
            shared.worker_status.store(STATUS_CLOSED, Ordering::Release);
            shared.ack_efd.signal();
            break;
        }
        if cmd == CMD_PAUSE {
            if !paused {
                if !backend.pause_hw() {
                    shared
                        .worker_status
                        .store(STATUS_DISCONNECTED, Ordering::Release);
                    shared.ack_efd.signal();
                    break;
                }
                paused = true;
            }
            shared.worker_status.store(STATUS_PAUSED, Ordering::Release);
            shared.ack_efd.signal();
            let _ = shared.control_efd.wait(EVENT_WAIT_TIMEOUT_MS);
            continue;
        }
        if paused {
            if !backend.resume_hw() {
                shared
                    .worker_status
                    .store(STATUS_DISCONNECTED, Ordering::Release);
                shared.ack_efd.signal();
                break;
            }
            paused = false;
            shared
                .worker_status
                .store(STATUS_RUNNING, Ordering::Release);
            shared.ack_efd.signal();
        } else {
            shared
                .worker_status
                .store(STATUS_RUNNING, Ordering::Release);
        }

        if !drain_alsa_capture(
            &backend,
            shared,
            &mut sink,
            &mut pcm_buf,
            &mut scratch_f32,
            chunk_max_frames,
        ) {
            shared
                .worker_status
                .store(STATUS_DISCONNECTED, Ordering::Release);
            shared.ack_efd.signal();
            break;
        }

        if shared.desired_command.load(Ordering::Acquire) != CMD_RUN {
            continue;
        }

        match drive_mode {
            PalDriveMode::EventAsync => match &backend {
                AlsaCaptureBackend::Dl(dl) => {
                    let rc = dl.wait(EVENT_WAIT_TIMEOUT_MS);
                    if rc < 0 {
                        let code = rc as i32;
                        if code != -EINTR && !backend.recover_and_restart(rc as c_long) {
                            shared
                                .worker_status
                                .store(STATUS_DISCONNECTED, Ordering::Release);
                            shared.ack_efd.signal();
                            break;
                        }
                    }
                }
                AlsaCaptureBackend::Ioctl(ioctl) => {
                    let mut pfds = [
                        PollFd {
                            fd: shared.control_efd.raw(),
                            events: POLLIN,
                            revents: 0,
                        },
                        PollFd {
                            fd: ioctl.raw_fd(),
                            events: POLLIN,
                            revents: 0,
                        },
                    ];
                    let rc = poll_fds(&mut pfds, EVENT_WAIT_TIMEOUT_MS);
                    if rc < 0 && last_errno() != EINTR {
                        shared
                            .worker_status
                            .store(STATUS_DISCONNECTED, Ordering::Release);
                        shared.ack_efd.signal();
                        break;
                    }
                    if let Some(ctl) = pfds.first()
                        && (ctl.revents & POLLIN) != 0
                    {
                        shared.control_efd.drain();
                    }
                    if let Some(p) = pfds.get(1)
                        && (p.revents & (POLLERR | POLLHUP | POLLNVAL)) != 0
                        && (p.revents & POLLIN) == 0
                    {
                        shared
                            .worker_status
                            .store(STATUS_DISCONNECTED, Ordering::Release);
                        shared.ack_efd.signal();
                        break;
                    }
                }
            },
            PalDriveMode::Polling => {
                let _ = shared.control_efd.wait(poll_ms);
            }
        }
    }
}
