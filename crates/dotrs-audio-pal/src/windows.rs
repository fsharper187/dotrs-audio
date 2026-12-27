use alloc::boxed::Box;
use alloc::sync::Arc;
use core::ffi::c_void;
use core::sync::atomic::Ordering;

use crate::backend::{
    PalBackendStatus, PalError, PalHardwareConfig, PalSourceFactory, PalStreamFormat,
};
use crate::device::PalOpenedMeta;
use crate::windows_com::{CreateThread, WorkerThreadGuard};
use crate::windows_worker::{
    CMD_PAUSE, CMD_RUN, CMD_STOP, STATUS_CLOSED, STATUS_DISCONNECTED, STATUS_PAUSED,
    WindowsSharedState, WorkerStartPayload, worker_thread_entry,
};

const CONTROL_ACK_TIMEOUT_MS: u32 = 200;

/// Windows WASAPI 共有・排他モード出力シンクです（専用ワーカースレッドを RAII 管理）。
pub struct WindowsPalSink {
    format: PalStreamFormat,
    opened_meta: PalOpenedMeta,
    shared: Arc<WindowsSharedState>,
    thread: Option<WorkerThreadGuard>,
}

impl WindowsPalSink {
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

    /// WASAPI 再生を一時停止します。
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

    /// 一時停止中の WASAPI 再生を再開します。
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

    /// ワーカースレッドを停止・待機して全 OS リソースを解放します。
    pub fn close(&mut self) {
        self.shared
            .desired_command
            .store(CMD_STOP, Ordering::Release);
        self.shared.control_event.set();
        if let Some(mut thread) = self.thread.take() {
            thread.join_and_close();
        }
        self.shared
            .worker_status
            .store(STATUS_CLOSED, Ordering::Release);
    }
}

impl Drop for WindowsPalSink {
    fn drop(&mut self) {
        self.close();
    }
}

/// Windows WASAPI ハードウェア出力を開きます（共有・排他モード・明示デバイス対応）。
pub fn open_hardware_sink_with_source(
    config: &PalHardwareConfig,
    build_source: PalSourceFactory,
) -> Result<WindowsPalSink, PalError> {
    let fmt = config.format();
    if fmt.sample_rate() == 0 || fmt.channels() == 0 || config.buffer_frames() == 0 {
        return Err(PalError::InvalidConfig);
    }

    let shared = Arc::new(WindowsSharedState::create()?);
    let payload = Box::new(WorkerStartPayload {
        shared: Arc::clone(&shared),
        config: config.clone(),
        build_source,
    });
    let raw_payload = Box::into_raw(payload).cast::<c_void>();

    let raw_thread = unsafe {
        CreateThread(
            core::ptr::null_mut(),
            0,
            worker_thread_entry,
            raw_payload,
            0,
            core::ptr::null_mut(),
        )
    };
    let Some(mut thread) = WorkerThreadGuard::from_raw(raw_thread) else {
        unsafe {
            drop(Box::from_raw(raw_payload.cast::<WorkerStartPayload>()));
        }
        return Err(PalError::DeviceUnavailable);
    };

    match shared.wait_init_result() {
        Ok((actual_format, opened_meta)) => Ok(WindowsPalSink {
            format: actual_format,
            opened_meta,
            shared,
            thread: Some(thread),
        }),
        Err(err) => {
            thread.join_and_close();
            Err(err)
        }
    }
}

/// Windows のリンク監査用 cdylib で標準エントリシンボルを提供します。
#[cfg(feature = "cdylib-probe")]
#[unsafe(no_mangle)]
pub extern "system" fn _DllMainCRTStartup(
    _instance: *const core::ffi::c_void,
    _reason: u32,
    _reserved: *const core::ffi::c_void,
) -> i32 {
    1
}
