use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use dotrs_audio_core::{
    ActiveBackend, AudioError, AudioErrorKind, AudioOutputOptions, AudioQuota, DeclickAttenuator,
    DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy, OutputTarget, PcmFormat, PcmRingBuffer,
    SampleFormat, ShareMode, StreamingResampler, map_frame_channels, sanitize_samples_f32,
};
use dotrs_audio_pal::{
    PalActiveBackend, PalBackendStatus, PalDriveMode, PalError, PalFrameSource, PalHardwareConfig,
    PalLinuxBackendPolicy, PalSampleFormat, PalShareMode, PalSink, PalSourceFactory,
    PalStreamFormat,
};
use dotrs_audio_synth::{SynthPatch, SynthSource, SynthVoice};

use crate::synth_bridge::map_synth_error;

const PUMP_CHUNK_FRAMES: usize = 512;
const SYNTH_STACK_SAMPLES: usize = 512;

/// オーディオ出力ストリームのライフサイクル状態です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamState {
    Running,
    Paused,
    Disconnected,
    Closed,
}

impl StreamState {
    /// 再生中状態（`StreamState::Running` と同一値）です。
    #[allow(non_upper_case_globals)]
    pub const Playing: Self = Self::Running;
}

const fn to_pal_drive_mode(mode: DriveMode) -> PalDriveMode {
    match mode {
        DriveMode::EventAsync => PalDriveMode::EventAsync,
        DriveMode::Polling => PalDriveMode::Polling,
    }
}

const fn to_pal_share_mode(mode: ShareMode) -> PalShareMode {
    match mode {
        ShareMode::Shared => PalShareMode::Shared,
        ShareMode::Exclusive => PalShareMode::Exclusive,
    }
}

const fn to_pal_linux_policy(policy: LinuxBackendPolicy) -> PalLinuxBackendPolicy {
    match policy {
        LinuxBackendPolicy::PulseThenAlsa => PalLinuxBackendPolicy::PulseThenAlsa,
        LinuxBackendPolicy::AlsaThenPulse => PalLinuxBackendPolicy::AlsaThenPulse,
        LinuxBackendPolicy::PulseSocketOnly => PalLinuxBackendPolicy::PulseSocketOnly,
        LinuxBackendPolicy::AlsaOnly => PalLinuxBackendPolicy::AlsaOnly,
    }
}

const fn to_pal_format(fmt: PcmFormat) -> PalStreamFormat {
    let sf = match fmt.sample_format() {
        SampleFormat::F32 => PalSampleFormat::F32,
        SampleFormat::I16 => PalSampleFormat::I16,
    };
    PalStreamFormat::new(fmt.sample_rate(), fmt.channels(), sf)
}

const fn from_pal_active_backend(backend: PalActiveBackend) -> ActiveBackend {
    match backend {
        PalActiveBackend::Null => ActiveBackend::Null,
        PalActiveBackend::Memory => ActiveBackend::Memory,
        PalActiveBackend::Wasapi => ActiveBackend::Wasapi,
        PalActiveBackend::PulseSocket => ActiveBackend::PulseSocket,
        PalActiveBackend::AlsaLib => ActiveBackend::AlsaLib,
        PalActiveBackend::AlsaIoctl => ActiveBackend::AlsaIoctl,
    }
}

const fn map_pal_error(err: PalError) -> AudioError {
    match err {
        PalError::BackendUnavailable => AudioError::from_kind(AudioErrorKind::BackendUnavailable),
        PalError::DeviceUnavailable => AudioError::from_kind(AudioErrorKind::DeviceUnavailable),
        PalError::InvalidConfig => AudioError::from_kind(AudioErrorKind::InvalidSampleRate),
        PalError::QuotaExceeded => AudioError::from_kind(AudioErrorKind::QuotaExceeded),
        PalError::StreamDisconnected => AudioError::from_kind(AudioErrorKind::StreamDisconnected),
        PalError::UnsupportedFormat => AudioError::from_kind(AudioErrorKind::UnsupportedFormat),
    }
}

const fn is_non_fallback_config_error(err: PalError) -> bool {
    matches!(
        err,
        PalError::UnsupportedFormat | PalError::InvalidConfig | PalError::QuotaExceeded
    )
}

/// 事前確保済みワークバッファを持つ安全弁 1〜3 統合レンダーパイプラインです。
struct RenderPipeline {
    device_channels: usize,
    ring: Arc<PcmRingBuffer>,
    resampler: StreamingResampler,
    declick: DeclickAttenuator,
    underrun_counter: Arc<AtomicU64>,
    src_frame_buf: Vec<f32>,
    mapped_frame_buf: Vec<f32>,
}

impl RenderPipeline {
    fn create(
        app_format: PcmFormat,
        device_format: PcmFormat,
        quota: &AudioQuota,
        declick_decay_frames: usize,
        ring: Arc<PcmRingBuffer>,
        underrun_counter: Arc<AtomicU64>,
    ) -> Result<Self, AudioError> {
        let resampler = StreamingResampler::create_with_quota(
            app_format.sample_rate(),
            device_format.sample_rate(),
            device_format.channels(),
            quota,
        )?;
        let app_ch = app_format.channels() as usize;
        let dev_ch = device_format.channels() as usize;
        Ok(Self {
            device_channels: dev_ch,
            ring,
            resampler,
            declick: DeclickAttenuator::new(dev_ch, declick_decay_frames),
            underrun_counter,
            src_frame_buf: vec![f32::from_bits(0); app_ch],
            mapped_frame_buf: vec![f32::from_bits(0); dev_ch],
        })
    }

    fn render_into(&mut self, out_interleaved: &mut [f32]) {
        if self.device_channels == 0 {
            for sample in out_interleaved.iter_mut() {
                *sample = f32::from_bits(0);
            }
            return;
        }
        for out_frame in out_interleaved.chunks_exact_mut(self.device_channels) {
            let ring = &self.ring;
            let src_buf = &mut self.src_frame_buf;
            let mapped_buf = &mut self.mapped_frame_buf;
            let got = self.resampler.next_frame(out_frame, |dst_device_frame| {
                let read = ring.read_frames_f32(src_buf);
                if read == 0 {
                    return false;
                }
                map_frame_channels(src_buf, mapped_buf);
                dst_device_frame.copy_from_slice(mapped_buf);
                true
            });

            if got {
                sanitize_samples_f32(out_frame);
                self.declick.observe_active_frame(out_frame);
            } else {
                self.declick.fill_underrun_frame(out_frame);
                sanitize_samples_f32(out_frame);
            }
        }
        self.underrun_counter
            .store(self.declick.underrun_frames(), Ordering::Release);
    }
}

impl PalFrameSource for RenderPipeline {
    fn render_frames_f32(&mut self, out_interleaved: &mut [f32]) {
        self.render_into(out_interleaved);
    }
}

/// 安全弁 4 点と Lock-Free SPSC リングバッファを統合した低水準出力ストリームです。
pub struct AudioOutputStream {
    app_format: PcmFormat,
    device_format: PcmFormat,
    quota: AudioQuota,
    declick_decay_frames: usize,
    active_target: OutputTarget,
    fallback_policy: DeviceFallbackPolicy,
    fallback_active: bool,
    state: StreamState,
    ring_capacity_frames: usize,
    ring: Arc<PcmRingBuffer>,
    underrun_counter: Arc<AtomicU64>,
    local_pipeline: Option<RenderPipeline>,
    sink: PalSink,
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
        let (dev_rate, dev_channels) = match options.simulated_device_format() {
            Some(pair) => pair,
            None => (app_format.sample_rate(), app_format.channels()),
        };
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
        let initial_pal_fmt = to_pal_format(initial_device_format);

        let (sink, device_format, local_pipeline, active_target, fallback_active) =
            match options.target() {
                OutputTarget::Memory => {
                    let pipe = RenderPipeline::create(
                        app_format,
                        initial_device_format,
                        &quota,
                        declick_decay_frames,
                        Arc::clone(&ring),
                        Arc::clone(&underrun_counter),
                    )?;
                    (
                        PalSink::new_memory(initial_pal_fmt),
                        initial_device_format,
                        Some(pipe),
                        OutputTarget::Memory,
                        false,
                    )
                }
                OutputTarget::Null => {
                    let pipe = RenderPipeline::create(
                        app_format,
                        initial_device_format,
                        &quota,
                        declick_decay_frames,
                        Arc::clone(&ring),
                        Arc::clone(&underrun_counter),
                    )?;
                    (
                        PalSink::new_null(initial_pal_fmt),
                        initial_device_format,
                        Some(pipe),
                        OutputTarget::Null,
                        false,
                    )
                }
                OutputTarget::Hardware => {
                    let _win_backend = options.windows().backend();
                    let hw_cfg = PalHardwareConfig::new(
                        initial_pal_fmt,
                        ring.capacity_frames(),
                        to_pal_drive_mode(options.effective_windows_drive_mode()),
                        to_pal_share_mode(options.windows().share_mode()),
                        to_pal_drive_mode(options.effective_linux_drive_mode()),
                        to_pal_linux_policy(options.linux().backend()),
                    )
                    .with_quota_limits(quota.max_sample_rate(), quota.max_channels());

                    let factory_ring = Arc::clone(&ring);
                    let factory_underrun = Arc::clone(&underrun_counter);
                    let factory_quota = quota;
                    let factory: PalSourceFactory = Box::new(move |actual_pal_fmt| {
                        let actual_fmt = PcmFormat::create_with_quota(
                            actual_pal_fmt.sample_rate(),
                            actual_pal_fmt.channels(),
                            SampleFormat::F32,
                            &factory_quota,
                        )
                        .map_err(|_| PalError::QuotaExceeded)?;
                        let pipe = RenderPipeline::create(
                            app_format,
                            actual_fmt,
                            &factory_quota,
                            declick_decay_frames,
                            factory_ring,
                            factory_underrun,
                        )
                        .map_err(|_| PalError::InvalidConfig)?;
                        Ok(Box::new(pipe) as Box<dyn PalFrameSource>)
                    });

                    match PalSink::open_hardware_with_source(&hw_cfg, factory) {
                        Ok(hw_sink) => {
                            let actual_pal = hw_sink.format();
                            let actual_fmt = PcmFormat::create_with_quota(
                                actual_pal.sample_rate(),
                                actual_pal.channels(),
                                SampleFormat::F32,
                                &quota,
                            )?;
                            (hw_sink, actual_fmt, None, OutputTarget::Hardware, false)
                        }
                        Err(err) => {
                            if is_non_fallback_config_error(err) {
                                return Err(map_pal_error(err));
                            }
                            match fallback_policy {
                                DeviceFallbackPolicy::ReturnError => {
                                    return Err(map_pal_error(err));
                                }
                                DeviceFallbackPolicy::FallbackToNull => {
                                    let pipe = RenderPipeline::create(
                                        app_format,
                                        initial_device_format,
                                        &quota,
                                        declick_decay_frames,
                                        Arc::clone(&ring),
                                        Arc::clone(&underrun_counter),
                                    )?;
                                    (
                                        PalSink::new_null(initial_pal_fmt),
                                        initial_device_format,
                                        Some(pipe),
                                        OutputTarget::Null,
                                        true,
                                    )
                                }
                            }
                        }
                    }
                }
            };

        let dev_ch = device_format.channels() as usize;
        let chunk_samples = PUMP_CHUNK_FRAMES
            .checked_mul(dev_ch)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;

        Ok(Self {
            app_format,
            device_format,
            quota,
            declick_decay_frames,
            active_target,
            fallback_policy,
            fallback_active,
            state: StreamState::Running,
            ring_capacity_frames,
            ring,
            underrun_counter,
            local_pipeline,
            sink,
            device_chunk_buf: vec![f32::from_bits(0); chunk_samples],
        })
    }

    fn apply_disconnect(&mut self) {
        if self.state == StreamState::Closed {
            return;
        }
        match self.fallback_policy {
            DeviceFallbackPolicy::ReturnError => {
                self.state = StreamState::Disconnected;
                self.sink.close();
            }
            DeviceFallbackPolicy::FallbackToNull => {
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
                self.fallback_active = true;
                self.state = StreamState::Running;
            }
        }
    }

    fn sync_hardware_disconnect(&mut self) {
        if self.active_target == OutputTarget::Hardware
            && self.state != StreamState::Closed
            && self.sink.status() == PalBackendStatus::Disconnected
        {
            self.apply_disconnect();
        }
    }

    fn ensure_writable(&mut self) -> Result<(), AudioError> {
        self.sync_hardware_disconnect();
        match self.state {
            StreamState::Running | StreamState::Paused => Ok(()),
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

        let free_frames = self.available_write_frames();
        let mut remaining = free_frames.min(max_frames);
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
        self.fill_from_synth_dyn(synth, target_buffered_frames)
    }

    fn fill_from_synth_dyn(
        &mut self,
        synth: &mut dyn SynthSource,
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
        let app_ch = self.app_format.channels();
        let ch = app_ch as usize;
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

    /// デバイス側指定フレーム数を安全弁 1〜3 を通して PAL シンクへ送出します。
    pub fn pump_device_frames(&mut self, device_frames: usize) -> Result<usize, AudioError> {
        self.sync_hardware_disconnect();
        match self.state {
            StreamState::Running => {}
            StreamState::Paused => return Ok(0),
            StreamState::Disconnected => {
                return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
            }
            StreamState::Closed => {
                return Err(AudioError::from_kind(AudioErrorKind::StreamClosed));
            }
        }
        if self.active_target == OutputTarget::Hardware {
            return Ok(0);
        }
        if device_frames == 0 {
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

            let written = self
                .sink
                .write_interleaved_f32(chunk_slice)
                .map_err(map_pal_error)?;
            total_written = total_written.saturating_add(written);
            remaining = remaining.saturating_sub(chunk_frames);
        }

        Ok(total_written)
    }

    /// アプリ側の PCM 形式を返します。
    pub const fn app_format(&self) -> PcmFormat {
        self.app_format
    }

    /// デバイス側の PCM 形式を返します。
    pub const fn device_format(&self) -> PcmFormat {
        self.device_format
    }

    /// 現在有効な出力ターゲットを返します。
    pub const fn active_target(&self) -> OutputTarget {
        self.active_target
    }

    /// 現在実際に選択・稼働しているバックエンド種別を返します。
    pub fn active_backend(&self) -> ActiveBackend {
        if self.active_target == OutputTarget::Hardware
            && self.state != StreamState::Closed
            && self.sink.status() == PalBackendStatus::Disconnected
            && self.fallback_policy == DeviceFallbackPolicy::FallbackToNull
        {
            return ActiveBackend::Null;
        }
        from_pal_active_backend(self.sink.active_backend())
    }

    /// デバイス不在・切断による Null フォールバックが有効かどうかを返します。
    pub const fn is_fallback_active(&self) -> bool {
        self.fallback_active
    }

    /// 現在のストリーム状態を返します。
    pub fn state(&self) -> StreamState {
        if self.active_target == OutputTarget::Hardware
            && self.state != StreamState::Closed
            && self.sink.status() == PalBackendStatus::Disconnected
            && self.fallback_policy == DeviceFallbackPolicy::ReturnError
        {
            return StreamState::Disconnected;
        }
        self.state
    }

    /// ストリームを一時停止します。
    pub fn pause(&mut self) {
        self.sync_hardware_disconnect();
        if self.state == StreamState::Running {
            self.state = StreamState::Paused;
            self.sink.pause();
            self.sync_hardware_disconnect();
        }
    }

    /// 一時停止中のストリームを再開します。
    pub fn resume(&mut self) {
        self.sync_hardware_disconnect();
        if self.state == StreamState::Paused {
            self.sink.resume();
            self.sync_hardware_disconnect();
            if self.state == StreamState::Paused {
                self.state = StreamState::Running;
            }
        }
    }

    /// ストリームを閉じます。
    pub fn close(&mut self) {
        self.state = StreamState::Closed;
        self.sink.close();
    }

    /// 再生中のデバイス切断イベントを模擬し、安全弁 4 に基づいて遷移します。
    pub fn simulate_disconnect(&mut self) {
        self.apply_disconnect();
    }

    /// リングバッファ内に滞留しているフレーム数を返します。
    pub fn buffered_frames(&self) -> usize {
        self.ring.available_read_frames()
    }

    /// リングバッファに今すぐ書ける空きフレーム数を返します。
    pub fn available_write_frames(&self) -> usize {
        self.ring.available_write_frames()
    }

    /// リングバッファの総容量フレーム数を返します。
    pub const fn buffer_capacity_frames(&self) -> usize {
        self.ring_capacity_frames
    }

    /// リングバッファの充填率（`0.0..=1.0`）を返します。
    pub fn buffer_fill_ratio(&self) -> f32 {
        self.ring.fill_ratio()
    }

    /// PAL シンクへ送出済みの累計デバイスフレーム数を返します。
    pub fn rendered_device_frames(&self) -> u64 {
        self.sink.rendered_frames()
    }

    /// 累計アンダーラン（枯渇）デバイスフレーム数を返します。
    pub fn underrun_frames(&self) -> u64 {
        self.underrun_counter.load(Ordering::Acquire)
    }

    /// Memory シンクで捕捉されたデバイス側サンプル列を返します。
    pub fn captured_device_samples(&self) -> &[f32] {
        self.sink.captured_samples()
    }

    /// Memory シンクで捕捉されたデバイス側サンプル列を取り出して空にします。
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
