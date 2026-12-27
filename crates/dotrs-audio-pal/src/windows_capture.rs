use alloc::boxed::Box;
use alloc::sync::Arc;
use core::ffi::c_void;
use core::sync::atomic::Ordering;

use crate::backend::{PalBackendStatus, PalError, PalStreamFormat};
use crate::capture::{PalCaptureConfig, PalCaptureSinkFactory};
use crate::device::PalOpenedMeta;
use crate::windows_capture_worker::{CaptureWorkerStartPayload, capture_worker_thread_entry};
use crate::windows_com::{CreateThread, WorkerThreadGuard};
use crate::windows_worker::{
    CMD_PAUSE, CMD_RUN, CMD_STOP, STATUS_CLOSED, STATUS_DISCONNECTED, STATUS_PAUSED,
    WindowsSharedState,
};

const CONTROL_ACK_TIMEOUT_MS: u32 = 200;
const INIT_TIMEOUT_MS: u32 = 5_000;
const CLOSE_JOIN_TIMEOUT_MS: u32 = 5_000;

/// Windows WASAPI 共有・排他モード録音バックエンドです（専用 MTA ワーカースレッドを RAII 管理）。
pub struct WindowsCaptureBackend {
    format: PalStreamFormat,
    opened_meta: PalOpenedMeta,
    shared: Arc<WindowsSharedState>,
    thread: Option<WorkerThreadGuard>,
}

impl WindowsCaptureBackend {
    /// デバイス側で確定したストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// オープン時に確定したデバイス・共有モードメタ情報を返します。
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

    /// WASAPI 録音を一時停止します。
    pub fn pause(&mut self) {
        let cur = self.shared.worker_status.load(Ordering::Acquire);
        if cur == STATUS_CLOSED || cur == STATUS_DISCONNECTED {
            return;
        }
        self.shared
            .desired_command
            .store(CMD_PAUSE, Ordering::Release);
        self.shared.control_event.set();
        let _ = self.shared.ack_event.wait(CONTROL_ACK_TIMEOUT_MS);
    }

    /// 一時停止中の WASAPI 録音を再開します。
    pub fn resume(&mut self) {
        let cur = self.shared.worker_status.load(Ordering::Acquire);
        if cur == STATUS_CLOSED || cur == STATUS_DISCONNECTED || cur != STATUS_PAUSED {
            return;
        }
        self.shared
            .desired_command
            .store(CMD_RUN, Ordering::Release);
        self.shared.control_event.set();
        let _ = self.shared.ack_event.wait(CONTROL_ACK_TIMEOUT_MS);
    }

    /// ワーカースレッドを上限タイムアウト付きで停止・待機し、全 OS リソースを解放します。
    pub fn close(&mut self) {
        self.shared
            .desired_command
            .store(CMD_STOP, Ordering::Release);
        self.shared.control_event.set();
        if let Some(mut thread) = self.thread.take() {
            thread.join_and_close_timeout(CLOSE_JOIN_TIMEOUT_MS);
        }
        self.shared
            .worker_status
            .store(STATUS_CLOSED, Ordering::Release);
    }
}

impl Drop for WindowsCaptureBackend {
    fn drop(&mut self) {
        self.close();
    }
}

/// Windows WASAPI ハードウェア録音を開きます（共有・排他モード・明示デバイス対応）。
pub fn open_hardware_capture_with_sink(
    config: &PalCaptureConfig,
    build_sink: PalCaptureSinkFactory,
) -> Result<WindowsCaptureBackend, PalError> {
    let fmt = config.format();
    if fmt.sample_rate() == 0 || fmt.channels() == 0 || config.buffer_frames() == 0 {
        return Err(PalError::InvalidConfig);
    }
    if fmt.sample_rate() > config.max_sample_rate() || fmt.channels() > config.max_channels() {
        return Err(PalError::QuotaExceeded);
    }

    let shared = Arc::new(WindowsSharedState::create()?);
    let payload = Box::new(CaptureWorkerStartPayload {
        shared: Arc::clone(&shared),
        config: config.clone(),
        build_sink,
    });
    let raw_payload = Box::into_raw(payload).cast::<c_void>();

    let raw_thread = unsafe {
        CreateThread(
            core::ptr::null_mut(),
            0,
            capture_worker_thread_entry,
            raw_payload,
            0,
            core::ptr::null_mut(),
        )
    };
    let Some(mut thread) = WorkerThreadGuard::from_raw(raw_thread) else {
        unsafe {
            drop(Box::from_raw(
                raw_payload.cast::<CaptureWorkerStartPayload>(),
            ));
        }
        return Err(PalError::DeviceUnavailable);
    };

    match shared.wait_init_result_timeout(INIT_TIMEOUT_MS) {
        Ok((actual_format, opened_meta)) => Ok(WindowsCaptureBackend {
            format: actual_format,
            opened_meta,
            shared,
            thread: Some(thread),
        }),
        Err(err) => {
            shared.desired_command.store(CMD_STOP, Ordering::Release);
            shared.control_event.set();
            thread.join_and_close_timeout(CLOSE_JOIN_TIMEOUT_MS);
            Err(err)
        }
    }
}
