use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use dotrs::System::Diagnostics::Stopwatch;
use dotrs_audio_core::{
    ActiveBackend, AudioDeviceId, AudioError, AudioErrorKind, AudioOutputOptions, AudioQuota,
    DeviceFallbackPolicy, OutputTarget, PcmFormat, PcmRingBuffer, ReconnectPolicy, SampleFormat,
    ShareMode, VirtualDeviceBus,
};
use dotrs_audio_pal::{PalBackendStatus, PalError, PalSink};
use dotrs_audio_synth::{SynthPatch, SynthSource, SynthVoice};

use crate::render_pipeline::{
    RenderPipeline, from_pal_active_backend, is_non_fallback_config_error, map_pal_error,
    to_pal_format,
};
use crate::stream_open::{
    OpenedOutputEndpoint, open_output_endpoint_by_reconnect_mode, open_output_endpoint_for_selector,
};
use crate::synth_bridge::map_synth_error;

const PUMP_CHUNK_FRAMES: usize = 512;
const SYNTH_STACK_SAMPLES: usize = 512;

/// オーディオ出力ストリームのライフサイクル状態です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamState {
    Running,
    Paused,
    Reconnecting,
    Disconnected,
    Closed,
}

impl StreamState {
    /// 再生中状態（`StreamState::Running` と同一値）です。
    #[allow(non_upper_case_globals)]
    pub const Playing: Self = Self::Running;
}

/// 安全弁 4 点・明示デバイス選択・自動再接続・排他モードを統合した低水準出力ストリームです。
pub struct AudioOutputStream {
    options: AudioOutputOptions,
    app_format: PcmFormat,
    device_format: PcmFormat,
    quota: AudioQuota,
    declick_decay_frames: usize,
    active_target: OutputTarget,
    active_device_id: Option<AudioDeviceId>,
    active_device_name: Option<String>,
    effective_share_mode: ShareMode,
    hardware_buffer_frames: Option<u32>,
    fallback_policy: DeviceFallbackPolicy,
    reconnect_policy: ReconnectPolicy,
    fallback_active: bool,
    state: StreamState,
    ring_capacity_frames: usize,
    ring: Arc<PcmRingBuffer>,
    underrun_counter: Arc<AtomicU64>,
    local_pipeline: Option<RenderPipeline>,
    sink: PalSink,
    virtual_bus: Option<VirtualDeviceBus>,
    virtual_epoch: Option<u64>,
    reconnect_count: u64,
    reconnect_attempts: u32,
    reconnect_timer: Option<Stopwatch>,
    device_chunk_buf: Vec<f32>,
}

impl AudioOutputStream {
    /// 指定オプションで出力ストリームを構築します（安全弁 4 統合）。
    pub fn create(options: &AudioOutputOptions) -> Result<Self, AudioError> {
        let quota = options.quota();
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
        let ring = Arc::new(PcmRingBuffer::create_with_quota(
            app_format.channels(),
            options.buffer_frames(),
            &quota,
        )?);
        let ring_capacity_frames = ring.capacity_frames();
        let underrun_counter = Arc::new(AtomicU64::new(0));
        let declick_decay_frames = options.declick_decay_frames();
        let fallback_policy = options.fallback_policy();
        let reconnect_policy = *options.reconnect_policy();
        let virtual_bus = options.virtual_bus().cloned();

        let opened = match open_output_endpoint_for_selector(
            options,
            options.device(),
            app_format,
            initial_device_format,
            &quota,
            declick_decay_frames,
            &ring,
            &underrun_counter,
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
                        let pipe = RenderPipeline::create(
                            app_format,
                            initial_device_format,
                            &quota,
                            declick_decay_frames,
                            Arc::clone(&ring),
                            Arc::clone(&underrun_counter),
                        )?;
                        let ep = OpenedOutputEndpoint {
                            sink: PalSink::new_null(to_pal_format(initial_device_format)),
                            device_format: initial_device_format,
                            local_pipeline: Some(pipe),
                            active_target: OutputTarget::Null,
                            active_device_id: AudioDeviceId::create("null:output").ok(),
                            active_device_name: Some(String::from("Virtual Null Output")),
                            effective_share_mode: ShareMode::Shared,
                            hardware_buffer_frames: None,
                            virtual_epoch: None,
                        };
                        (ep, true)
                    }
                }
            }
        };

        let (ep, fallback_active) = opened;
        let dev_ch = ep.device_format.channels() as usize;
        let chunk_samples = PUMP_CHUNK_FRAMES
            .checked_mul(dev_ch)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;

        Ok(Self {
            options: options.clone(),
            app_format,
            device_format: ep.device_format,
            quota,
            declick_decay_frames,
            active_target: ep.active_target,
            active_device_id: ep.active_device_id,
            active_device_name: ep.active_device_name,
            effective_share_mode: ep.effective_share_mode,
            hardware_buffer_frames: ep.hardware_buffer_frames,
            fallback_policy,
            reconnect_policy,
            fallback_active,
            state: StreamState::Running,
            ring_capacity_frames,
            ring,
            underrun_counter,
            local_pipeline: ep.local_pipeline,
            sink: ep.sink,
            virtual_bus,
            virtual_epoch: ep.virtual_epoch,
            reconnect_count: 0,
            reconnect_attempts: 0,
            reconnect_timer: None,
            device_chunk_buf: vec![f32::from_bits(0); chunk_samples],
        })
    }

    fn fallback_to_null_internal(&mut self) {
        let prev_rendered = self.sink.rendered_frames();
        self.sink.close();
        let pal_fmt = to_pal_format(self.device_format);
        self.sink = PalSink::new_null_with_rendered(pal_fmt, prev_rendered);
        if self.local_pipeline.is_none() {
            self.local_pipeline = RenderPipeline::create(
                self.app_format,
                self.device_format,
                &self.quota,
                self.declick_decay_frames,
                Arc::clone(&self.ring),
                Arc::clone(&self.underrun_counter),
            )
            .ok();
        }
        self.active_target = OutputTarget::Null;
        self.active_device_id = AudioDeviceId::create("null:output").ok();
        self.active_device_name = Some(String::from("Virtual Null Output"));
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
            self.sink.close();
            self.virtual_epoch = None;
            self.state = StreamState::Reconnecting;
            self.reconnect_attempts = 0;
            self.reconnect_timer = Some(Stopwatch::start_new());
            return;
        }
        match self.fallback_policy {
            DeviceFallbackPolicy::ReturnError => {
                self.state = StreamState::Disconnected;
                self.sink.close();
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
        let hw_lost = self.active_target == OutputTarget::Hardware
            && self.state != StreamState::Reconnecting
            && self.sink.status() == PalBackendStatus::Disconnected;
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

    fn attempt_open_by_policy(&mut self) -> Result<OpenedOutputEndpoint, PalError> {
        let existing_pipe = self.local_pipeline.take();
        open_output_endpoint_by_reconnect_mode(
            self.reconnect_policy.mode(),
            &self.options,
            self.app_format,
            &self.quota,
            self.declick_decay_frames,
            &self.ring,
            &self.underrun_counter,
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
                if self.active_target == OutputTarget::Hardware
                    && self.sink.status() == PalBackendStatus::Disconnected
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
                let need_len = PUMP_CHUNK_FRAMES.saturating_mul(dev_ch);
                if self.device_chunk_buf.len() != need_len {
                    self.device_chunk_buf.clear();
                    self.device_chunk_buf.resize(need_len, f32::from_bits(0));
                }
                self.sink = ep.sink;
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

    fn ensure_writable(&mut self) -> Result<(), AudioError> {
        self.sync_hardware_disconnect(true);
        match self.state {
            StreamState::Running | StreamState::Paused | StreamState::Reconnecting => Ok(()),
            StreamState::Disconnected => {
                Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected))
            }
            StreamState::Closed => Err(AudioError::from_kind(AudioErrorKind::StreamClosed)),
        }
    }

    /// アプリ形式のインターリーブ `f32` フレームをリングバッファへ書き込みます。
    pub fn write_frames_f32(&mut self, interleaved: &[f32]) -> Result<usize, AudioError> {
        self.ensure_writable()?;
        let ch = self.app_format.channels() as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }
        Ok(self.ring.write_frames_f32(interleaved))
    }

    /// アプリ形式のインターリーブ `i16` フレームをリングバッファへ書き込みます。
    pub fn write_frames_i16(&mut self, interleaved: &[i16]) -> Result<usize, AudioError> {
        self.ensure_writable()?;
        let ch = self.app_format.channels() as usize;
        if ch == 0 || interleaved.len() % ch != 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }
        Ok(self.ring.write_frames_i16(interleaved))
    }

    /// 任意の `SynthSource` から空き容量の範囲内で最大 `max_frames` をヒープ確保ゼロで直送します。
    pub fn render_synth_frames(
        &mut self,
        synth: &mut impl SynthSource,
        max_frames: usize,
    ) -> Result<usize, AudioError> {
        self.render_synth_frames_dyn(synth, max_frames)
    }

    fn render_synth_frames_dyn(
        &mut self,
        synth: &mut dyn SynthSource,
        max_frames: usize,
    ) -> Result<usize, AudioError> {
        self.ensure_writable()?;
        let app_ch = self.app_format.channels();
        if synth.channels() != app_ch {
            return Err(AudioError::new(
                AudioErrorKind::InvalidChannelCount,
                "シンセ出力チャンネル数とストリームのアプリ側チャンネル数が一致しません",
            ));
        }
        let ch = app_ch as usize;
        if ch == 0 || max_frames == 0 {
            return Ok(0);
        }
        let mut remaining = self.available_write_frames().min(max_frames);
        let max_batch_frames = SYNTH_STACK_SAMPLES / ch;
        if max_batch_frames == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
        }
        let mut stack_buf = [0.0f32; SYNTH_STACK_SAMPLES];
        let mut total_written = 0usize;
        while remaining > 0 {
            let batch_frames = remaining.min(max_batch_frames);
            let batch_samples = batch_frames.saturating_mul(ch);
            let Some(slice) = stack_buf.chunks_mut(batch_samples).next() else {
                return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
            };
            synth.render_frames_f32(slice).map_err(map_synth_error)?;
            let written = self.ring.write_frames_f32(slice);
            total_written = total_written.saturating_add(written);
            if written < batch_frames {
                break;
            }
            remaining = remaining.saturating_sub(batch_frames);
        }
        Ok(total_written)
    }

    /// 現在の滞留フレーム数が目標値に満たない場合、不足分を `SynthSource` から自動補充します。
    pub fn fill_from_synth(
        &mut self,
        synth: &mut impl SynthSource,
        target_buffered_frames: usize,
    ) -> Result<usize, AudioError> {
        self.ensure_writable()?;
        if synth.channels() != self.app_format.channels() {
            return Err(AudioError::new(
                AudioErrorKind::InvalidChannelCount,
                "シンセ出力チャンネル数とストリームのアプリ側チャンネル数が一致しません",
            ));
        }
        let buffered = self.buffered_frames();
        if buffered >= target_buffered_frames {
            return Ok(0);
        }
        let deficit = target_buffered_frames.saturating_sub(buffered);
        self.render_synth_frames_dyn(synth, deficit)
    }

    /// ワンショット SE パッチをヒープ確保ゼロでリングバッファへ直接書き込みます。
    pub fn write_sfx_oneshot(
        &mut self,
        patch: &SynthPatch,
        max_frames: usize,
    ) -> Result<usize, AudioError> {
        self.ensure_writable()?;
        let ch = self.app_format.channels() as usize;
        if ch == 0 || max_frames == 0 {
            return Ok(0);
        }
        let max_batch_frames = SYNTH_STACK_SAMPLES / ch;
        if max_batch_frames == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
        }
        let mut voice = SynthVoice::new(self.app_format.sample_rate());
        voice.trigger_oneshot(patch);
        let force_release_at = if patch.adsr().sustain_hold_secs().is_none() {
            Some(max_frames.saturating_mul(3) / 4)
        } else {
            None
        };
        let mut remaining = self.available_write_frames().min(max_frames);
        let mut stack_buf = [0.0f32; SYNTH_STACK_SAMPLES];
        let mut total_written = 0usize;
        let mut frame_pos = 0usize;
        let mut released = false;
        while remaining > 0 && voice.is_active() {
            let batch_frames = remaining.min(max_batch_frames);
            let batch_samples = batch_frames.saturating_mul(ch);
            let Some(slice) = stack_buf.chunks_mut(batch_samples).next() else {
                return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
            };
            let mut produced = 0usize;
            for frame in slice.chunks_exact_mut(ch) {
                if !released
                    && let Some(trigger_at) = force_release_at
                    && frame_pos >= trigger_at
                {
                    voice.note_off();
                    released = true;
                }
                let s = voice.next_sample();
                for dst in frame.iter_mut() {
                    *dst = s;
                }
                frame_pos = frame_pos.saturating_add(1);
                produced = produced.saturating_add(1);
                if !voice.is_active() {
                    break;
                }
            }
            let produced_samples = produced.saturating_mul(ch);
            let Some(valid_slice) = slice.get(..produced_samples) else {
                return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
            };
            let written = self.ring.write_frames_f32(valid_slice);
            total_written = total_written.saturating_add(written);
            if written < produced {
                break;
            }
            remaining = remaining.saturating_sub(produced);
        }
        Ok(total_written)
    }

    /// デバイス側指定フレーム数を安全弁 1〜3 を通して PAL シンク／仮想バスへ送出します。
    pub fn pump_device_frames(&mut self, device_frames: usize) -> Result<usize, AudioError> {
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
        if self.active_target == OutputTarget::Hardware || device_frames == 0 {
            return Ok(0);
        }
        let Some(pipeline) = self.local_pipeline.as_mut() else {
            return Ok(0);
        };
        let dev_ch = self.device_format.channels() as usize;
        let mut remaining = device_frames;
        let mut total_written = 0usize;
        while remaining > 0 {
            let chunk_frames = remaining.min(PUMP_CHUNK_FRAMES);
            let sample_len = chunk_frames.saturating_mul(dev_ch);
            let Some(chunk_slice) = self.device_chunk_buf.get_mut(..sample_len) else {
                return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
            };
            pipeline.render_into(chunk_slice);
            if let (Some(bus), Some(id), Some(epoch)) = (
                self.virtual_bus.as_ref(),
                self.active_device_id.as_ref(),
                self.virtual_epoch,
            ) && let Err(err) = bus.append_output_samples(id, epoch, chunk_slice)
            {
                if err.kind() == AudioErrorKind::StreamDisconnected {
                    self.enter_disconnect_or_reconnect();
                    return Ok(total_written);
                }
                return Err(err);
            }
            let written = self
                .sink
                .write_interleaved_f32(chunk_slice)
                .map_err(map_pal_error)?;
            total_written = total_written.saturating_add(written);
            remaining = remaining.saturating_sub(chunk_frames);
        }
        Ok(total_written)
    }

    pub const fn app_format(&self) -> PcmFormat {
        self.app_format
    }

    pub const fn device_format(&self) -> PcmFormat {
        self.device_format
    }

    pub const fn active_target(&self) -> OutputTarget {
        self.active_target
    }

    pub fn active_backend(&self) -> ActiveBackend {
        if self.active_target == OutputTarget::Hardware
            && self.state != StreamState::Closed
            && self.sink.status() == PalBackendStatus::Disconnected
            && !self.reconnect_policy.is_enabled()
            && self.fallback_policy == DeviceFallbackPolicy::FallbackToNull
        {
            return ActiveBackend::Null;
        }
        from_pal_active_backend(self.sink.active_backend())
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
        if self.active_target == OutputTarget::Hardware
            && self.state != StreamState::Closed
            && self.state != StreamState::Reconnecting
            && self.sink.status() == PalBackendStatus::Disconnected
            && !self.reconnect_policy.is_enabled()
            && self.fallback_policy == DeviceFallbackPolicy::ReturnError
        {
            return StreamState::Disconnected;
        }
        self.state
    }

    pub fn pause(&mut self) {
        self.sync_hardware_disconnect(false);
        if self.state == StreamState::Running {
            self.state = StreamState::Paused;
            self.sink.pause();
            self.sync_hardware_disconnect(false);
        }
    }

    pub fn resume(&mut self) {
        self.sync_hardware_disconnect(false);
        if self.state == StreamState::Paused {
            self.sink.resume();
            self.sync_hardware_disconnect(false);
            if self.state == StreamState::Paused {
                self.state = StreamState::Running;
            }
        }
    }

    pub fn close(&mut self) {
        self.state = StreamState::Closed;
        self.reconnect_timer = None;
        self.sink.close();
    }

    pub fn simulate_disconnect(&mut self) {
        self.enter_disconnect_or_reconnect();
    }

    pub fn buffered_frames(&self) -> usize {
        self.ring.available_read_frames()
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

    pub fn rendered_device_frames(&self) -> u64 {
        self.sink.rendered_frames()
    }

    pub fn underrun_frames(&self) -> u64 {
        self.underrun_counter.load(Ordering::Acquire)
    }

    pub fn captured_device_samples(&self) -> &[f32] {
        self.sink.captured_samples()
    }

    pub fn take_captured_device_samples(&mut self) -> Vec<f32> {
        self.sink.take_captured_samples()
    }
}

impl Drop for AudioOutputStream {
    fn drop(&mut self) {
        if self.state != StreamState::Closed {
            self.close();
        }
    }
}
