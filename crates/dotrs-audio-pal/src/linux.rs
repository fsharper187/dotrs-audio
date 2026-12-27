use alloc::boxed::Box;
use alloc::sync::Arc;
use core::ffi::c_void;
use core::sync::atomic::Ordering;

use crate::backend::{
    PalActiveBackend, PalBackendStatus, PalError, PalHardwareConfig, PalLinuxBackendPolicy,
    PalSourceFactory, PalStreamFormat,
};
use crate::device::PalOpenedMeta;
use crate::linux_alsa_worker::{AlsaBackend, open_alsa_backend, run_alsa_worker_session};
use crate::linux_pulse_proto::NegotiatedPulseStream;
use crate::linux_pulse_worker::{
    CMD_PAUSE, CMD_RUN, CMD_STOP, LinuxSharedState, LinuxWorkerPayload, STATUS_CLOSED,
    STATUS_DISCONNECTED, STATUS_PAUSED, connect_and_negotiate_pulse, run_pulse_worker_session,
};
use crate::linux_sys::{FdGuard, PthreadGuard};

const CONTROL_ACK_TIMEOUT_MS: i32 = 500;

/// Linux 再生シンクです（PulseAudio UNIX ソケット直結 / ALSA 2 段バックエンド非リンク統合）。
pub struct LinuxPalSink {
    format: PalStreamFormat,
    active_backend: PalActiveBackend,
    opened_meta: PalOpenedMeta,
    shared: Arc<LinuxSharedState>,
    thread: Option<PthreadGuard>,
}

impl LinuxPalSink {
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

    /// 非同期レンダー駆動のため、直接書き込み呼び出しには状態に応じたエラーまたは `0` を返します。
    pub fn write_interleaved_f32(&mut self, _samples: &[f32]) -> Result<usize, PalError> {
        match self.shared.status() {
            PalBackendStatus::Disconnected | PalBackendStatus::Closed => {
                Err(PalError::StreamDisconnected)
            }
            PalBackendStatus::Running | PalBackendStatus::Paused => Ok(0),
        }
    }

    /// 累計レンダリング済みデバイスフレーム数を返します。
    pub fn rendered_frames(&self) -> u64 {
        self.shared.rendered_frames.load(Ordering::Acquire)
    }

    /// 再生を一時停止します。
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

    /// 一時停止中の再生を再開します。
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

impl Drop for LinuxPalSink {
    fn drop(&mut self) {
        self.close();
    }
}

enum SelectedLinuxBackend {
    Pulse(FdGuard, NegotiatedPulseStream),
    Alsa(AlsaBackend),
}

impl SelectedLinuxBackend {
    const fn stream_format(&self) -> PalStreamFormat {
        match self {
            Self::Pulse(_, stream) => stream.stream_format,
            Self::Alsa(alsa) => alsa.stream_format(),
        }
    }
}

fn select_linux_backend(config: &PalHardwareConfig) -> Result<SelectedLinuxBackend, PalError> {
    match config.linux_backend_policy() {
        PalLinuxBackendPolicy::PulseSocketOnly => {
            let (sock, stream) = connect_and_negotiate_pulse(config)?;
            Ok(SelectedLinuxBackend::Pulse(sock, stream))
        }
        PalLinuxBackendPolicy::AlsaOnly => {
            let alsa = open_alsa_backend(config)?;
            Ok(SelectedLinuxBackend::Alsa(alsa))
        }
        PalLinuxBackendPolicy::PulseThenAlsa => match connect_and_negotiate_pulse(config) {
            Ok((sock, stream)) => Ok(SelectedLinuxBackend::Pulse(sock, stream)),
            Err(PalError::DeviceUnavailable) => {
                let alsa = open_alsa_backend(config)?;
                Ok(SelectedLinuxBackend::Alsa(alsa))
            }
            Err(err) => Err(err),
        },
        PalLinuxBackendPolicy::AlsaThenPulse => match open_alsa_backend(config) {
            Ok(alsa) => Ok(SelectedLinuxBackend::Alsa(alsa)),
            Err(PalError::DeviceUnavailable) => {
                let (sock, stream) = connect_and_negotiate_pulse(config)?;
                Ok(SelectedLinuxBackend::Pulse(sock, stream))
            }
            Err(err) => Err(err),
        },
    }
}

unsafe extern "C" fn linux_worker_entry(param: *mut c_void) -> *mut c_void {
    if param.is_null() {
        return core::ptr::null_mut();
    }
    let payload = unsafe { Box::from_raw(param.cast::<LinuxWorkerPayload>()) };
    let LinuxWorkerPayload {
        shared,
        config,
        build_source,
    } = *payload;

    let selected = match select_linux_backend(&config) {
        Ok(backend) => backend,
        Err(err) => {
            shared.publish_init_err(err);
            return core::ptr::null_mut();
        }
    };

    let source = match build_source(selected.stream_format()) {
        Ok(src) => src,
        Err(err) => {
            shared.publish_init_err(err);
            return core::ptr::null_mut();
        }
    };

    match selected {
        SelectedLinuxBackend::Pulse(sock, stream) => {
            run_pulse_worker_session(&shared, &config, sock, stream, source);
        }
        SelectedLinuxBackend::Alsa(alsa) => {
            run_alsa_worker_session(&shared, &config, alsa, source);
        }
    }
    core::ptr::null_mut()
}

/// Linux ハードウェア出力を開きます（`LinuxBackendPolicy` 全 4 モード・PulseAudio & ALSA 2 段対応）。
pub fn open_hardware_sink_with_source(
    config: &PalHardwareConfig,
    build_source: PalSourceFactory,
) -> Result<LinuxPalSink, PalError> {
    let fmt = config.format();
    if fmt.sample_rate() == 0 || fmt.channels() == 0 || config.buffer_frames() == 0 {
        return Err(PalError::InvalidConfig);
    }

    let shared = Arc::new(LinuxSharedState::create()?);
    let payload = Box::new(LinuxWorkerPayload {
        shared: Arc::clone(&shared),
        config: config.clone(),
        build_source,
    });
    let raw_payload = Box::into_raw(payload).cast::<c_void>();

    let Some(mut thread) = PthreadGuard::spawn(linux_worker_entry, raw_payload) else {
        unsafe {
            drop(Box::from_raw(raw_payload.cast::<LinuxWorkerPayload>()));
        }
        return Err(PalError::DeviceUnavailable);
    };

    match shared.wait_init_result() {
        Ok((actual_format, active_backend)) => Ok(LinuxPalSink {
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
