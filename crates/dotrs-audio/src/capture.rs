use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Diagnostics::Stopwatch;
use dotrs_audio_core::{
    ActiveBackend, AudioCaptureOptions, AudioDeviceId, AudioError, AudioErrorKind, AudioQuota,
    CaptureMode, CaptureOverflowPolicy, CaptureRingBuffer, CaptureTarget, DeviceFallbackPolicy,
    PcmFormat, ReconnectPolicy, SampleFormat, ShareMode, VirtualDeviceBus,
};
use dotrs_audio_pal::{PalBackendStatus, PalCaptureBackend, PalError};

use crate::capture_open::{
    OpenedCaptureEndpoint, open_capture_endpoint_by_reconnect_mode,
    open_capture_endpoint_for_selector,
};
use crate::capture_pipeline::{
    CapturePipeline, is_non_fallback_config_error, map_pal_error, to_pal_format,
};
use crate::stream::StreamState;

const CAPTURE_PUMP_CHUNK_FRAMES: usize = 512;

/// 録音安全弁 4 点・明示デバイス選択・自動再接続・排他モードを統合した低水準録音ストリームです。
pub struct AudioCaptureStream {
    options: AudioCaptureOptions,
    app_format: PcmFormat,
    device_format: PcmFormat,
    quota: AudioQuota,
    declick_frames: usize,
    input_gain: f32,
    overflow_policy: CaptureOverflowPolicy,
    active_target: CaptureTarget,
    active_device_id: Option<AudioDeviceId>,
    active_device_name: Option<String>,
    effective_share_mode: ShareMode,
    hardware_buffer_frames: Option<u32>,
    capture_mode: CaptureMode,
    fallback_policy: DeviceFallbackPolicy,
    reconnect_policy: ReconnectPolicy,
    fallback_active: bool,
    state: StreamState,
    ring_capacity_frames: usize,
    ring: Arc<CaptureRingBuffer>,
    local_pipeline: Option<CapturePipeline>,
    backend: PalCaptureBackend,
    virtual_bus: Option<VirtualDeviceBus>,
    virtual_epoch: Option<u64>,
    virtual_captured_frames: u64,
    reconnect_count: u64,
    reconnect_attempts: u32,
    reconnect_timer: Option<Stopwatch>,
    device_chunk_buf: Vec<f32>,
}

impl AudioCaptureStream {
    /// 指定オプションで録音ストリームを構築します（録音安全弁 4 統合）。
    pub fn create(options: &AudioCaptureOptions) -> Result<Self, AudioError> {
        let quota = *options.quota();
        let input_gain = options.validate_input_gain()?;
        let app_format = PcmFormat::create_with_quota(
            options.sample_rate(),
            options.channels(),
            SampleFormat::F32,
            &quota,
        )?;
        let (dev_rate, dev_channels) = options
            .simulated_device_format()
            .unwrap_or((app_format.sample_rate(), app_format.channels()));
        let initial_device_format =
            PcmFormat::create_with_quota(dev_rate, dev_channels, SampleFormat::F32, &quota)?;
        let ring = Arc::new(CaptureRingBuffer::create_with_quota(
            app_format.channels(),
            options.buffer_frames(),
            &quota,
        )?);
        let ring_capacity_frames = ring.capacity_frames();
        let declick_frames = options.declick_frames();
        let overflow_policy = options.overflow_policy();
        let fallback_policy = options.fallback_policy();
        let reconnect_policy = *options.reconnect_policy();
        let capture_mode = options.capture_mode();
        let virtual_bus = options.virtual_bus().cloned();

        let (ep, fallback_active) = match open_capture_endpoint_for_selector(
            options,
            options.device(),
            app_format,
            initial_device_format,
            &quota,
            declick_frames,
            input_gain,
            overflow_policy,
            &ring,
            None,
        ) {
            Ok(ep) => (ep, false),
            Err(err) => {
                if is_non_fallback_config_error(err) {
                    return Err(map_pal_error(err));
                }
                match fallback_policy {
                    DeviceFallbackPolicy::ReturnError => return Err(map_pal_error(err)),
                    DeviceFallbackPolicy::FallbackToNull => {
                        let pipe = CapturePipeline::create(
                            initial_device_format,
                            app_format,
                            &quota,
                            declick_frames,
                            input_gain,
                            overflow_policy,
                            Arc::clone(&ring),
                        )?;
                        let ep = OpenedCaptureEndpoint {
                            backend: PalCaptureBackend::new_null(to_pal_format(
                                initial_device_format,
                            )),
                            device_format: initial_device_format,
                            local_pipeline: Some(pipe),
                            active_target: CaptureTarget::Null,
                            active_device_id: AudioDeviceId::create("null:capture").ok(),
                            active_device_name: Some(String::from("Virtual Null Capture")),
                            effective_share_mode: ShareMode::Shared,
                            hardware_buffer_frames: None,
                            virtual_epoch: None,
                        };
                        (ep, true)
                    }
                }
            }
        };

        let dev_ch = ep.device_format.channels() as usize;
        let chunk_samples = CAPTURE_PUMP_CHUNK_FRAMES
            .checked_mul(dev_ch)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;

        Ok(Self {
            options: options.clone(),
            app_format,
            device_format: ep.device_format,
            quota,
            declick_frames,
            input_gain,
            overflow_policy,
            active_target: ep.active_target,
            active_device_id: ep.active_device_id,
            active_device_name: ep.active_device_name,
            effective_share_mode: ep.effective_share_mode,
            hardware_buffer_frames: ep.hardware_buffer_frames,
            capture_mode,
            fallback_policy,
            reconnect_policy,
            fallback_active,
            state: StreamState::Running,
            ring_capacity_frames,
            ring,
            local_pipeline: ep.local_pipeline,
            backend: ep.backend,
            virtual_bus,
            virtual_epoch: ep.virtual_epoch,
            virtual_captured_frames: 0,
            reconnect_count: 0,
            reconnect_attempts: 0,
            reconnect_timer: None,
            device_chunk_buf: vec![f32::from_bits(0); chunk_samples],
        })
    }

    fn fallback_to_null_internal(&mut self) {
        let prev_captured = self.backend.captured_frames();
        let was_paused = self.state == StreamState::Paused;
        self.backend.close();
        let pal_fmt = to_pal_format(self.device_format);
        let mut null_backend = PalCaptureBackend::new_null_with_captured(pal_fmt, prev_captured);
        if was_paused {
            null_backend.pause();
        }
        self.backend = null_backend;
        if self.local_pipeline.is_none() {
            self.local_pipeline = CapturePipeline::create(
                self.device_format,
                self.app_format,
                &self.quota,
                self.declick_frames,
                self.input_gain,
                self.overflow_policy,
                Arc::clone(&self.ring),
            )
            .ok();
        }
        self.active_target = CaptureTarget::Null;
        self.active_device_id = AudioDeviceId::create("null:capture").ok();
        self.active_device_name = Some(String::from("Virtual Null Capture"));
        self.effective_share_mode = ShareMode::Shared;
        self.hardware_buffer_frames = None;
        self.virtual_epoch = None;
        self.fallback_active = true;
        self.reconnect_timer = None;
        self.state = StreamState::Running;
    }

    fn enter_disconnect_or_reconnect(&mut self) {
        if self.state == StreamState::Closed {
            return;
        }
        if self.reconnect_policy.is_enabled() {
            self.backend.close();
            self.virtual_epoch = None;
            self.state = StreamState::Reconnecting;
            self.reconnect_attempts = 0;
            self.reconnect_timer = Some(Stopwatch::start_new());
            return;
        }
        match self.fallback_policy {
            DeviceFallbackPolicy::ReturnError => {
                self.state = StreamState::Disconnected;
                self.backend.close();
            }
            DeviceFallbackPolicy::FallbackToNull => {
                self.fallback_to_null_internal();
            }
        }
    }

    fn is_virtual_disconnected(&self) -> bool {
        if let (Some(bus), Some(id), Some(epoch)) = (
            self.virtual_bus.as_ref(),
            self.active_device_id.as_ref(),
            self.virtual_epoch,
        ) {
            return !bus.is_session_alive(id, epoch);
        }
        false
    }

    fn sync_hardware_disconnect(&mut self, auto_retry: bool) {
        if self.state == StreamState::Closed {
            return;
        }
        let hw_lost = self.active_target == CaptureTarget::Hardware
            && self.state != StreamState::Reconnecting
            && self.backend.status() == PalBackendStatus::Disconnected;
        let virt_lost = self.state != StreamState::Reconnecting && self.is_virtual_disconnected();
        if hw_lost || virt_lost {
            self.enter_disconnect_or_reconnect();
            if auto_retry && self.state == StreamState::Reconnecting {
                let _ = self.try_reconnect_now();
            }
            return;
        }
        if auto_retry && self.state == StreamState::Reconnecting {
            let interval_ms = self.reconnect_policy.retry_interval_ms() as i64;
            let due = match self.reconnect_timer.as_ref() {
                None => true,
                Some(sw) => interval_ms == 0 || sw.elapsed_millis() >= interval_ms,
            };
            if due {
                let _ = self.try_reconnect_now();
            }
        }
    }

    fn attempt_open_by_policy(&mut self) -> Result<OpenedCaptureEndpoint, PalError> {
        let existing_pipe = self.local_pipeline.take();
        open_capture_endpoint_by_reconnect_mode(
            self.reconnect_policy.mode(),
            &self.options,
            self.app_format,
            &self.quota,
            self.declick_frames,
            self.input_gain,
            self.overflow_policy,
            &self.ring,
            existing_pipe,
        )
    }

    /// クールダウン待機をスキップし、再接続試行を即時 1 回実行します。
    pub fn try_reconnect_now(&mut self) -> Result<bool, AudioError> {
        match self.state {
            StreamState::Closed => return Err(AudioError::from_kind(AudioErrorKind::StreamClosed)),
            StreamState::Disconnected => {
                return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
            }
            StreamState::Running | StreamState::Paused => {
                if self.active_target == CaptureTarget::Hardware
                    && self.backend.status() == PalBackendStatus::Disconnected
                    || self.is_virtual_disconnected()
                {
                    self.enter_disconnect_or_reconnect();
                } else {
                    return Ok(true);
                }
            }
            StreamState::Reconnecting => {}
        }
        if self.state != StreamState::Reconnecting {
            return match self.state {
                StreamState::Disconnected => {
                    Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected))
                }
                StreamState::Closed => Err(AudioError::from_kind(AudioErrorKind::StreamClosed)),
                _ => Ok(true),
            };
        }

        match self.attempt_open_by_policy() {
            Ok(ep) => {
                let dev_ch = ep.device_format.channels() as usize;
                let need_len = CAPTURE_PUMP_CHUNK_FRAMES.saturating_mul(dev_ch);
                if self.device_chunk_buf.len() != need_len {
                    self.device_chunk_buf.clear();
                    self.device_chunk_buf.resize(need_len, f32::from_bits(0));
                }
                self.backend = ep.backend;
                self.device_format = ep.device_format;
                self.local_pipeline = ep.local_pipeline;
                self.active_target = ep.active_target;
                self.active_device_id = ep.active_device_id;
                self.active_device_name = ep.active_device_name;
                self.effective_share_mode = ep.effective_share_mode;
                self.hardware_buffer_frames = ep.hardware_buffer_frames;
                self.virtual_epoch = ep.virtual_epoch;
                self.fallback_active = false;
                self.reconnect_count = self.reconnect_count.saturating_add(1);
                self.reconnect_attempts = 0;
                self.reconnect_timer = None;
                self.state = StreamState::Running;
                Ok(true)
            }
            Err(_) => {
                self.reconnect_attempts = self.reconnect_attempts.saturating_add(1);
                if self.reconnect_attempts >= self.reconnect_policy.max_attempts() {
                    match self.reconnect_policy.exhausted_fallback() {
                        DeviceFallbackPolicy::ReturnError => {
                            self.state = StreamState::Disconnected;
                            self.reconnect_timer = None;
                            return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
                        }
                        DeviceFallbackPolicy::FallbackToNull => {
                            self.fallback_to_null_internal();
                            return Ok(true);
                        }
                    }
                }
                self.reconnect_timer = Some(Stopwatch::start_new());
                Ok(false)
            }
        }
    }

    fn ensure_active_for_input(&mut self) -> Result<(), AudioError> {
        self.sync_hardware_disconnect(true);
        match self.state {
            StreamState::Running | StreamState::Paused | StreamState::Reconnecting => Ok(()),
            StreamState::Disconnected => {
                Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected))
            }
            StreamState::Closed => Err(AudioError::from_kind(AudioErrorKind::StreamClosed)),
        }
    }

    pub fn inject_memory_device_frames_f32(
        &mut self,
        device_interleaved: &[f32],
    ) -> Result<usize, AudioError> {
        self.ensure_active_for_input()?;
        if self.active_target != CaptureTarget::Memory {
            return Err(AudioError::new(
                AudioErrorKind::InvalidParameter,
                "Memory 録音ターゲット以外にはデバイス波形を注入できません",
            ));
        }
        let ch = self.device_format.channels() as usize;
        if ch == 0 || device_interleaved.len() % ch != 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }
        self.backend
            .inject_memory_f32(device_interleaved)
            .map_err(map_pal_error)
    }

    pub fn inject_memory_device_frames_i16(
        &mut self,
        device_interleaved: &[i16],
    ) -> Result<usize, AudioError> {
        self.ensure_active_for_input()?;
        if self.active_target != CaptureTarget::Memory {
            return Err(AudioError::new(
                AudioErrorKind::InvalidParameter,
                "Memory 録音ターゲット以外にはデバイス波形を注入できません",
            ));
        }
        let ch = self.device_format.channels() as usize;
        if ch == 0 || device_interleaved.len() % ch != 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }
        self.backend
            .inject_memory_i16(device_interleaved)
            .map_err(map_pal_error)
    }

    pub fn pending_memory_device_frames(&self) -> usize {
        if let (Some(bus), Some(id)) = (self.virtual_bus.as_ref(), self.active_device_id.as_ref()) {
            return bus.pending_capture_frames(id);
        }
        self.backend.pending_memory_frames()
    }

    pub fn pump_device_frames(&mut self, max_device_frames: usize) -> Result<usize, AudioError> {
        self.sync_hardware_disconnect(true);
        match self.state {
            StreamState::Running => {}
            StreamState::Paused | StreamState::Reconnecting => return Ok(0),
            StreamState::Disconnected => {
                return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
            }
            StreamState::Closed => {
                return Err(AudioError::from_kind(AudioErrorKind::StreamClosed));
            }
        }
        if self.active_target == CaptureTarget::Hardware || max_device_frames == 0 {
            return Ok(0);
        }
        let Some(pipeline) = self.local_pipeline.as_mut() else {
            return Ok(0);
        };
        let dev_ch = self.device_format.channels() as usize;
        if dev_ch == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
        }
        let mut remaining = max_device_frames;
        let mut total_processed = 0usize;
        while remaining > 0 {
            let chunk_frames = remaining.min(CAPTURE_PUMP_CHUNK_FRAMES);
            let sample_len = chunk_frames.saturating_mul(dev_ch);
            let Some(chunk_slice) = self.device_chunk_buf.get_mut(..sample_len) else {
                return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
            };
            let read_frames = if let (Some(bus), Some(id), Some(epoch)) = (
                self.virtual_bus.as_ref(),
                self.active_device_id.as_ref(),
                self.virtual_epoch,
            ) {
                match bus.read_capture_samples(id, epoch, chunk_slice) {
                    Ok(n) => {
                        self.virtual_captured_frames =
                            self.virtual_captured_frames.saturating_add(n as u64);
                        n
                    }
                    Err(err) if err.kind() == AudioErrorKind::StreamDisconnected => {
                        self.enter_disconnect_or_reconnect();
                        return Ok(total_processed);
                    }
                    Err(err) => return Err(err),
                }
            } else {
                self.backend
                    .read_interleaved_f32(chunk_slice)
                    .map_err(map_pal_error)?
            };
            if read_frames == 0 {
                break;
            }
            let valid_samples = read_frames.saturating_mul(dev_ch);
            let Some(valid_slice) = chunk_slice.get(..valid_samples) else {
                return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
            };
            pipeline.process_device_frames(valid_slice);
            total_processed = total_processed.saturating_add(read_frames);
            remaining = remaining.saturating_sub(read_frames);
            if read_frames < chunk_frames {
                break;
            }
        }
        Ok(total_processed)
    }

    pub fn read_frames_f32(&mut self, out_interleaved: &mut [f32]) -> Result<usize, AudioError> {
        self.sync_hardware_disconnect(true);
        if self.state == StreamState::Closed {
            return Err(AudioError::from_kind(AudioErrorKind::StreamClosed));
        }
        if self.state == StreamState::Disconnected && self.ring.available_read_frames() == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
        }
        Ok(self.ring.read_frames_f32(out_interleaved))
    }

    pub fn read_frames_i16(&mut self, out_interleaved: &mut [i16]) -> Result<usize, AudioError> {
        self.sync_hardware_disconnect(true);
        if self.state == StreamState::Closed {
            return Err(AudioError::from_kind(AudioErrorKind::StreamClosed));
        }
        if self.state == StreamState::Disconnected && self.ring.available_read_frames() == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
        }
        Ok(self.ring.read_frames_i16(out_interleaved))
    }

    pub fn clear_buffer(&mut self) {
        self.ring.clear();
    }

    pub const fn app_format(&self) -> PcmFormat {
        self.app_format
    }

    pub const fn device_format(&self) -> PcmFormat {
        self.device_format
    }

    pub const fn active_target(&self) -> CaptureTarget {
        self.active_target
    }

    pub fn active_backend(&self) -> ActiveBackend {
        if self.active_target == CaptureTarget::Hardware
            && self.state != StreamState::Closed
            && self.backend.status() == PalBackendStatus::Disconnected
            && !self.reconnect_policy.is_enabled()
            && self.fallback_policy == DeviceFallbackPolicy::FallbackToNull
        {
            return ActiveBackend::Null;
        }
        crate::capture_pipeline::from_pal_active_backend(self.backend.active_backend())
    }

    pub const fn active_device_id(&self) -> Option<&AudioDeviceId> {
        self.active_device_id.as_ref()
    }

    pub fn active_device_name(&self) -> Option<&str> {
        self.active_device_name.as_deref()
    }

    pub const fn effective_share_mode(&self) -> ShareMode {
        self.effective_share_mode
    }

    pub const fn hardware_buffer_frames(&self) -> Option<u32> {
        self.hardware_buffer_frames
    }

    pub const fn capture_mode(&self) -> CaptureMode {
        self.capture_mode
    }

    pub const fn is_fallback_active(&self) -> bool {
        self.fallback_active
    }

    pub const fn is_reconnecting(&self) -> bool {
        matches!(self.state, StreamState::Reconnecting)
    }

    pub const fn reconnect_count(&self) -> u64 {
        self.reconnect_count
    }

    pub const fn reconnect_attempts(&self) -> u32 {
        self.reconnect_attempts
    }

    pub fn state(&self) -> StreamState {
        if self.active_target == CaptureTarget::Hardware
            && self.state != StreamState::Closed
            && self.state != StreamState::Reconnecting
            && self.backend.status() == PalBackendStatus::Disconnected
            && !self.reconnect_policy.is_enabled()
            && self.fallback_policy == DeviceFallbackPolicy::ReturnError
        {
            return StreamState::Disconnected;
        }
        self.state
    }

    pub fn pause(&mut self) -> Result<(), AudioError> {
        self.sync_hardware_disconnect(false);
        match self.state {
            StreamState::Running => {
                self.state = StreamState::Paused;
                self.backend.pause();
                self.sync_hardware_disconnect(false);
                Ok(())
            }
            StreamState::Paused | StreamState::Reconnecting => Ok(()),
            StreamState::Disconnected => {
                Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected))
            }
            StreamState::Closed => Err(AudioError::from_kind(AudioErrorKind::StreamClosed)),
        }
    }

    pub fn resume(&mut self) -> Result<(), AudioError> {
        self.sync_hardware_disconnect(false);
        match self.state {
            StreamState::Paused => {
                self.backend.resume();
                self.sync_hardware_disconnect(false);
                if self.state == StreamState::Paused {
                    self.state = StreamState::Running;
                }
                Ok(())
            }
            StreamState::Running | StreamState::Reconnecting => Ok(()),
            StreamState::Disconnected => {
                Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected))
            }
            StreamState::Closed => Err(AudioError::from_kind(AudioErrorKind::StreamClosed)),
        }
    }

    pub fn close(&mut self) {
        self.state = StreamState::Closed;
        self.reconnect_timer = None;
        self.backend.close();
    }

    pub fn simulate_disconnect(&mut self) {
        self.enter_disconnect_or_reconnect();
    }

    pub fn available_read_frames(&self) -> usize {
        self.ring.available_read_frames()
    }

    pub fn buffered_frames(&self) -> usize {
        self.available_read_frames()
    }

    pub fn available_write_frames(&self) -> usize {
        self.ring.available_write_frames()
    }

    pub const fn buffer_capacity_frames(&self) -> usize {
        self.ring_capacity_frames
    }

    pub fn buffer_fill_ratio(&self) -> f32 {
        self.ring.fill_ratio()
    }

    pub fn captured_device_frames(&self) -> u64 {
        self.backend
            .captured_frames()
            .saturating_add(self.virtual_captured_frames)
    }

    pub fn captured_app_frames(&self) -> u64 {
        self.ring.total_written_frames()
    }

    pub fn overrun_frames(&self) -> u64 {
        self.ring.overrun_frames()
    }
}

impl Drop for AudioCaptureStream {
    fn drop(&mut self) {
        if self.state != StreamState::Closed {
            self.close();
        }
    }
}
