use alloc::boxed::Box;
use alloc::sync::Arc;
use core::ffi::c_void;
use core::sync::atomic::Ordering;

use crate::backend::{
    PalBackendStatus, PalError, PalHardwareConfig, PalLinuxBackendPolicy, PalSourceFactory,
    PalStreamFormat,
};
use crate::linux_pulse_worker::{
    CMD_PAUSE, CMD_RUN, CMD_STOP, LinuxSharedState, LinuxWorkerPayload, STATUS_CLOSED,
    STATUS_DISCONNECTED, STATUS_PAUSED, pulse_worker_entry,
};
use crate::linux_sys::PthreadGuard;

const CONTROL_ACK_TIMEOUT_MS: i32 = 500;

/// Linux PulseAudio UNIX ソケット直結再生シンクです（`-lpulse` 非リンク・専用スレッド RAII 管理）。
pub struct LinuxPalSink {
    format: PalStreamFormat,
    shared: Arc<LinuxSharedState>,
    thread: Option<PthreadGuard>,
}

impl LinuxPalSink {
    /// サーバ側で確定したストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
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

    /// 再生を一時停止（Cork）します。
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

    /// 一時停止中の再生を再開（Uncork）します。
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

/// Linux ハードウェア出力を開きます（v0.0.3 では PulseAudio UNIX ソケット直結再生に対応）。
pub fn open_hardware_sink_with_source(
    config: &PalHardwareConfig,
    build_source: PalSourceFactory,
) -> Result<LinuxPalSink, PalError> {
    let fmt = config.format();
    if fmt.sample_rate() == 0 || fmt.channels() == 0 || config.buffer_frames() == 0 {
        return Err(PalError::InvalidConfig);
    }
    match config.linux_backend_policy() {
        PalLinuxBackendPolicy::AlsaOnly => return Err(PalError::BackendUnavailable),
        PalLinuxBackendPolicy::PulseSocketOnly
        | PalLinuxBackendPolicy::PulseThenAlsa
        | PalLinuxBackendPolicy::AlsaThenPulse => {}
    }

    let shared = Arc::new(LinuxSharedState::create()?);
    let payload = Box::new(LinuxWorkerPayload {
        shared: Arc::clone(&shared),
        config: *config,
        build_source,
    });
    let raw_payload = Box::into_raw(payload).cast::<c_void>();

    let Some(mut thread) = PthreadGuard::spawn(pulse_worker_entry, raw_payload) else {
        unsafe {
            drop(Box::from_raw(raw_payload.cast::<LinuxWorkerPayload>()));
        }
        return Err(PalError::DeviceUnavailable);
    };

    match shared.wait_init_result() {
        Ok(actual_format) => Ok(LinuxPalSink {
            format: actual_format,
            shared,
            thread: Some(thread),
        }),
        Err(err) => {
            thread.join();
            Err(err)
        }
    }
}
