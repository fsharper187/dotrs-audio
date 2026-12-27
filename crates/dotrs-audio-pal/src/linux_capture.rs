use alloc::boxed::Box;
use alloc::sync::Arc;
use core::ffi::c_void;
use core::sync::atomic::Ordering;

use crate::backend::{
    PalActiveBackend, PalBackendStatus, PalError, PalLinuxBackendPolicy, PalStreamFormat,
};
use crate::capture::{PalCaptureConfig, PalCaptureSinkFactory};
use crate::device::PalOpenedMeta;
use crate::linux_alsa_capture_worker::{
    AlsaCaptureBackend, open_alsa_capture_backend, run_alsa_capture_worker_session,
};
use crate::linux_pulse_capture::{
    NegotiatedPulseCapture, connect_and_negotiate_pulse_capture, run_pulse_capture_worker_session,
};
use crate::linux_pulse_worker::{
    CMD_PAUSE, CMD_RUN, CMD_STOP, LinuxSharedState, STATUS_CLOSED, STATUS_DISCONNECTED,
    STATUS_PAUSED,
};
use crate::linux_sys::{FdGuard, PthreadGuard};

const CONTROL_ACK_TIMEOUT_MS: i32 = 500;

/// Linux 録音バックエンドです（PulseAudio UNIX ソケット直結 / ALSA `dlopen`・`ioctl` 非リンク統合）。
pub struct LinuxCaptureBackend {
    format: PalStreamFormat,
    active_backend: PalActiveBackend,
    opened_meta: PalOpenedMeta,
    shared: Arc<LinuxSharedState>,
    thread: Option<PthreadGuard>,
}

impl LinuxCaptureBackend {
    /// 確定したストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// 実際に選択・稼働しているバックエンド種別を返します。
    pub const fn active_backend(&self) -> PalActiveBackend {
        self.active_backend
    }

    /// オープン時に確定したメタ情報を返します。
    pub const fn opened_meta(&self) -> &PalOpenedMeta {
        &self.opened_meta
    }

    /// 現在のバックエンド稼働状態を返します。
    pub fn status(&self) -> PalBackendStatus {
        self.shared.status()
    }

    /// 累計キャプチャ済みデバイスフレーム数を返します。
    pub fn captured_frames(&self) -> u64 {
        self.shared.rendered_frames.load(Ordering::Acquire)
    }

    /// 非同期キャプチャ駆動のため、直接読み出し呼び出しには状態に応じたエラーまたは `0` を返します。
    pub fn read_interleaved_f32(&mut self, _out_samples: &mut [f32]) -> Result<usize, PalError> {
        match self.shared.status() {
            PalBackendStatus::Disconnected | PalBackendStatus::Closed => {
                Err(PalError::StreamDisconnected)
            }
            PalBackendStatus::Running | PalBackendStatus::Paused => Ok(0),
        }
    }

    /// 録音を一時停止します。
    pub fn pause(&mut self) {
        let cur = self.shared.worker_status.load(Ordering::Acquire);
        if cur == STATUS_CLOSED || cur == STATUS_DISCONNECTED {
            return;
        }
        self.shared.ack_efd.drain();
        self.shared
            .desired_command
            .store(CMD_PAUSE, Ordering::Release);
        self.shared.control_efd.signal();
        let _ = self.shared.ack_efd.wait(CONTROL_ACK_TIMEOUT_MS);
    }

    /// 一時停止中の録音を再開します。
    pub fn resume(&mut self) {
        let cur = self.shared.worker_status.load(Ordering::Acquire);
        if cur == STATUS_CLOSED || cur == STATUS_DISCONNECTED || cur != STATUS_PAUSED {
            return;
        }
        self.shared.ack_efd.drain();
        self.shared
            .desired_command
            .store(CMD_RUN, Ordering::Release);
        self.shared.control_efd.signal();
        let _ = self.shared.ack_efd.wait(CONTROL_ACK_TIMEOUT_MS);
    }

    /// ワーカースレッドを停止・待機して全 FD およびスレッド資源を解放します。
    pub fn close(&mut self) {
        self.shared
            .desired_command
            .store(CMD_STOP, Ordering::Release);
        self.shared.control_efd.signal();
        if let Some(mut thread) = self.thread.take() {
            thread.join();
        }
        self.shared
            .worker_status
            .store(STATUS_CLOSED, Ordering::Release);
    }
}

impl Drop for LinuxCaptureBackend {
    fn drop(&mut self) {
        self.close();
    }
}

struct LinuxCaptureWorkerPayload {
    shared: Arc<LinuxSharedState>,
    config: PalCaptureConfig,
    build_sink: PalCaptureSinkFactory,
}

enum SelectedLinuxCapture {
    Pulse(FdGuard, NegotiatedPulseCapture),
    Alsa(AlsaCaptureBackend),
}

impl SelectedLinuxCapture {
    const fn stream_format(&self) -> PalStreamFormat {
        match self {
            Self::Pulse(_, stream) => stream.stream_format,
            Self::Alsa(alsa) => alsa.stream_format(),
        }
    }
}

fn is_non_fallback_err(err: PalError) -> bool {
    matches!(err, PalError::InvalidConfig | PalError::QuotaExceeded)
}

fn select_linux_capture_backend(
    config: &PalCaptureConfig,
) -> Result<SelectedLinuxCapture, PalError> {
    match config.linux_backend_policy() {
        PalLinuxBackendPolicy::PulseSocketOnly => {
            let (sock, stream) = connect_and_negotiate_pulse_capture(config)?;
            Ok(SelectedLinuxCapture::Pulse(sock, stream))
        }
        PalLinuxBackendPolicy::AlsaOnly => {
            let alsa = open_alsa_capture_backend(config)?;
            Ok(SelectedLinuxCapture::Alsa(alsa))
        }
        PalLinuxBackendPolicy::PulseThenAlsa => match connect_and_negotiate_pulse_capture(config) {
            Ok((sock, stream)) => Ok(SelectedLinuxCapture::Pulse(sock, stream)),
            Err(err) if is_non_fallback_err(err) => Err(err),
            Err(_) => {
                let alsa = open_alsa_capture_backend(config)?;
                Ok(SelectedLinuxCapture::Alsa(alsa))
            }
        },
        PalLinuxBackendPolicy::AlsaThenPulse => match open_alsa_capture_backend(config) {
            Ok(alsa) => Ok(SelectedLinuxCapture::Alsa(alsa)),
            Err(err) if is_non_fallback_err(err) => Err(err),
            Err(_) => {
                let (sock, stream) = connect_and_negotiate_pulse_capture(config)?;
                Ok(SelectedLinuxCapture::Pulse(sock, stream))
            }
        },
    }
}

unsafe extern "C" fn linux_capture_worker_entry(param: *mut c_void) -> *mut c_void {
    if param.is_null() {
        return core::ptr::null_mut();
    }
    let payload = unsafe { Box::from_raw(param.cast::<LinuxCaptureWorkerPayload>()) };
    let LinuxCaptureWorkerPayload {
        shared,
        config,
        build_sink,
    } = *payload;

    let selected = match select_linux_capture_backend(&config) {
        Ok(backend) => backend,
        Err(err) => {
            shared.publish_init_err(err);
            return core::ptr::null_mut();
        }
    };

    let sink = match build_sink(selected.stream_format()) {
        Ok(s) => s,
        Err(err) => {
            shared.publish_init_err(err);
            return core::ptr::null_mut();
        }
    };

    match selected {
        SelectedLinuxCapture::Pulse(sock, stream) => {
            run_pulse_capture_worker_session(&shared, &config, sock, stream, sink);
        }
        SelectedLinuxCapture::Alsa(alsa) => {
            run_alsa_capture_worker_session(&shared, &config, alsa, sink);
        }
    }
    core::ptr::null_mut()
}

/// Linux ハードウェア録音を開きます（`LinuxBackendPolicy` 全 4 モード・PulseAudio & ALSA 2 段対応）。
pub fn open_hardware_capture_with_sink(
    config: &PalCaptureConfig,
    build_sink: PalCaptureSinkFactory,
) -> Result<LinuxCaptureBackend, PalError> {
    let fmt = config.format();
    if fmt.sample_rate() == 0 || fmt.channels() == 0 || config.buffer_frames() == 0 {
        return Err(PalError::InvalidConfig);
    }
    if fmt.sample_rate() > config.max_sample_rate() || fmt.channels() > config.max_channels() {
        return Err(PalError::QuotaExceeded);
    }

    let shared = Arc::new(LinuxSharedState::create()?);
    let payload = Box::new(LinuxCaptureWorkerPayload {
        shared: Arc::clone(&shared),
        config: config.clone(),
        build_sink,
    });
    let raw_payload = Box::into_raw(payload).cast::<c_void>();

    let Some(mut thread) = PthreadGuard::spawn(linux_capture_worker_entry, raw_payload) else {
        unsafe {
            drop(Box::from_raw(
                raw_payload.cast::<LinuxCaptureWorkerPayload>(),
            ));
        }
        return Err(PalError::DeviceUnavailable);
    };

    match shared.wait_init_result() {
        Ok((actual_format, active_backend)) => Ok(LinuxCaptureBackend {
            format: actual_format,
            active_backend,
            opened_meta: PalOpenedMeta::new(),
            shared,
            thread: Some(thread),
        }),
        Err(err) => {
            thread.join();
            Err(err)
        }
    }
}
