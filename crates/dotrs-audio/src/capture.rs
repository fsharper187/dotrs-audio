use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio_core::{
    ActiveBackend, AudioCaptureOptions, AudioError, AudioErrorKind, AudioQuota, CaptureMode,
    CaptureOverflowPolicy, CaptureOverrunDeclicker, CaptureResampler, CaptureRingBuffer,
    CaptureTarget, DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy, PcmFormat, SampleFormat,
    ShareMode, map_frame_channels, sanitize_sample_f32,
};
use dotrs_audio_pal::{
    PalActiveBackend, PalBackendStatus, PalCaptureBackend, PalCaptureConfig, PalCaptureMode,
    PalDriveMode, PalError, PalLinuxBackendPolicy, PalSampleFormat, PalShareMode, PalStreamFormat,
};

use crate::stream::StreamState;

const CAPTURE_PUMP_CHUNK_FRAMES: usize = 512;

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

const fn to_pal_capture_mode(mode: CaptureMode) -> PalCaptureMode {
    match mode {
        CaptureMode::Microphone => PalCaptureMode::Microphone,
        CaptureMode::Loopback => PalCaptureMode::Loopback,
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

/// 事前確保済みワークバッファを持つ録音安全弁 1〜3 統合パイプラインです。
struct CapturePipeline {
    device_channels: usize,
    input_gain: f32,
    overflow_policy: CaptureOverflowPolicy,
    ring: Arc<CaptureRingBuffer>,
    resampler: CaptureResampler,
    declick: CaptureOverrunDeclicker,
    mapped_frame_buf: Vec<f32>,
}

impl CapturePipeline {
    fn create(
        device_format: PcmFormat,
        app_format: PcmFormat,
        quota: &AudioQuota,
        declick_frames: usize,
        input_gain: f32,
        overflow_policy: CaptureOverflowPolicy,
        ring: Arc<CaptureRingBuffer>,
    ) -> Result<Self, AudioError> {
        let resampler = CaptureResampler::create_with_quota(
            device_format.sample_rate(),
            app_format.sample_rate(),
            app_format.channels(),
            quota,
        )?;
        let dev_ch = device_format.channels() as usize;
        let app_ch = app_format.channels() as usize;
        Ok(Self {
            device_channels: dev_ch,
            input_gain,
            overflow_policy,
            ring,
            resampler,
            declick: CaptureOverrunDeclicker::new(app_ch, declick_frames),
            mapped_frame_buf: vec![f32::from_bits(0); app_ch],
        })
    }

    fn process_device_frames(&mut self, device_interleaved: &[f32]) {
        if self.device_channels == 0 {
            return;
        }
        let gain = self.input_gain;
        let ring = &self.ring;
        let declick = &mut self.declick;
        let mapped_buf = &mut self.mapped_frame_buf;
        let resampler = &mut self.resampler;
        let _policy = self.overflow_policy;

        for src_frame in device_interleaved.chunks_exact(self.device_channels) {
            map_frame_channels(src_frame, mapped_buf);
            resampler.push_frame(mapped_buf, |app_frame| {
                for sample in app_frame.iter_mut() {
                    *sample = sanitize_sample_f32(*sample * gain);
                }
                if ring.available_write_frames() > 0 {
                    declick.process_writable_frame(app_frame);
                    let written = ring.push_frames_f32(app_frame);
                    if written == 0 {
                        declick.notify_overrun();
                        ring.record_overrun_frames(1);
                    }
                } else {
                    declick.notify_overrun();
                    ring.record_overrun_frames(1);
                }
            });
        }
    }
}

/// 録音安全弁 4 点と Safe Lock-Free SPSC リングバッファを統合した低水準録音ストリームです。
pub struct AudioCaptureStream {
    app_format: PcmFormat,
    device_format: PcmFormat,
    active_target: CaptureTarget,
    capture_mode: CaptureMode,
    fallback_policy: DeviceFallbackPolicy,
    fallback_active: bool,
    state: StreamState,
    ring_capacity_frames: usize,
    ring: Arc<CaptureRingBuffer>,
    pipeline: CapturePipeline,
    backend: PalCaptureBackend,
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
        let (dev_rate, dev_channels) = match options.simulated_device_format() {
            Some(pair) => pair,
            None => (app_format.sample_rate(), app_format.channels()),
        };
        let initial_device_format =
            PcmFormat::create_with_quota(dev_rate, dev_channels, SampleFormat::F32, &quota)?;
        let ring = Arc::new(CaptureRingBuffer::create_with_quota(
            app_format.channels(),
            options.buffer_frames(),
            &quota,
        )?);
        let ring_capacity_frames = ring.capacity_frames();
        let fallback_policy = options.fallback_policy();
        let capture_mode = options.capture_mode();
        let initial_pal_fmt = to_pal_format(initial_device_format);

        let max_memory_samples = quota
            .max_capture_memory_frames()
            .checked_mul(initial_device_format.channels() as usize)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;

        let (backend, device_format, active_target, fallback_active) = match options.target() {
            CaptureTarget::Memory => (
                PalCaptureBackend::new_memory(initial_pal_fmt, max_memory_samples),
                initial_device_format,
                CaptureTarget::Memory,
                false,
            ),
            CaptureTarget::Null => (
                PalCaptureBackend::new_null(initial_pal_fmt),
                initial_device_format,
                CaptureTarget::Null,
                false,
            ),
            CaptureTarget::Hardware => {
                let _win_backend = options.windows().backend();
                let hw_cfg = PalCaptureConfig::new(
                    initial_pal_fmt,
                    ring.capacity_frames(),
                    to_pal_drive_mode(options.effective_windows_drive_mode()),
                    to_pal_share_mode(options.windows().share_mode()),
                    to_pal_capture_mode(options.effective_windows_capture_mode()),
                    to_pal_drive_mode(options.effective_linux_drive_mode()),
                    to_pal_linux_policy(options.linux().backend()),
                    to_pal_capture_mode(options.effective_linux_capture_mode()),
                )
                .with_quota_limits(quota.max_sample_rate(), quota.max_channels());

                match PalCaptureBackend::open_hardware(&hw_cfg) {
                    Ok(hw_backend) => {
                        let actual_pal = hw_backend.format();
                        let actual_fmt = PcmFormat::create_with_quota(
                            actual_pal.sample_rate(),
                            actual_pal.channels(),
                            SampleFormat::F32,
                            &quota,
                        )?;
                        (hw_backend, actual_fmt, CaptureTarget::Hardware, false)
                    }
                    Err(err) => {
                        if is_non_fallback_config_error(err) {
                            return Err(map_pal_error(err));
                        }
                        match fallback_policy {
                            DeviceFallbackPolicy::ReturnError => {
                                return Err(map_pal_error(err));
                            }
                            DeviceFallbackPolicy::FallbackToNull => (
                                PalCaptureBackend::new_null(initial_pal_fmt),
                                initial_device_format,
                                CaptureTarget::Null,
                                true,
                            ),
                        }
                    }
                }
            }
        };

        let pipeline = CapturePipeline::create(
            device_format,
            app_format,
            &quota,
            options.declick_frames(),
            input_gain,
            options.overflow_policy(),
            Arc::clone(&ring),
        )?;

        let dev_ch = device_format.channels() as usize;
        let chunk_samples = CAPTURE_PUMP_CHUNK_FRAMES
            .checked_mul(dev_ch)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;

        Ok(Self {
            app_format,
            device_format,
            active_target,
            capture_mode,
            fallback_policy,
            fallback_active,
            state: StreamState::Running,
            ring_capacity_frames,
            ring,
            pipeline,
            backend,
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
                self.backend.close();
            }
            DeviceFallbackPolicy::FallbackToNull => {
                let prev_captured = self.backend.captured_frames();
                let was_paused = self.state == StreamState::Paused;
                self.backend.close();
                let pal_fmt = to_pal_format(self.device_format);
                let mut null_backend =
                    PalCaptureBackend::new_null_with_captured(pal_fmt, prev_captured);
                if was_paused {
                    null_backend.pause();
                }
                self.backend = null_backend;
                self.active_target = CaptureTarget::Null;
                self.fallback_active = true;
            }
        }
    }

    fn sync_hardware_disconnect(&mut self) {
        if self.active_target == CaptureTarget::Hardware
            && self.state != StreamState::Closed
            && self.backend.status() == PalBackendStatus::Disconnected
        {
            self.apply_disconnect();
        }
    }

    fn ensure_active_for_input(&mut self) -> Result<(), AudioError> {
        self.sync_hardware_disconnect();
        match self.state {
            StreamState::Running | StreamState::Paused => Ok(()),
            StreamState::Disconnected => {
                Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected))
            }
            StreamState::Closed => Err(AudioError::from_kind(AudioErrorKind::StreamClosed)),
        }
    }

    /// `Memory` 録音バックエンドへシミュレートされたデバイス入力 `f32` フレームを注入します。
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

    /// `Memory` 録音バックエンドへシミュレートされたデバイス入力 `i16` フレームを注入します。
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

    /// `Memory` 録音バックエンド内で未処理のデバイスフレーム数を返します。
    pub fn pending_memory_device_frames(&self) -> usize {
        self.backend.pending_memory_frames()
    }

    /// デバイスから最大 `max_device_frames` を取得し、安全弁 1〜3 を通してリングバッファへ格納します。
    pub fn pump_device_frames(&mut self, max_device_frames: usize) -> Result<usize, AudioError> {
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
        if max_device_frames == 0 {
            return Ok(0);
        }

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

            let read_frames = self
                .backend
                .read_interleaved_f32(chunk_slice)
                .map_err(map_pal_error)?;
            if read_frames == 0 {
                break;
            }
            let valid_samples = read_frames.saturating_mul(dev_ch);
            let Some(valid_slice) = chunk_slice.get(..valid_samples) else {
                return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
            };
            self.pipeline.process_device_frames(valid_slice);
            total_processed = total_processed.saturating_add(read_frames);
            remaining = remaining.saturating_sub(read_frames);
            if read_frames < chunk_frames {
                break;
            }
        }

        Ok(total_processed)
    }

    /// アプリ形式のインターリーブ `f32` フレームを録音リングバッファから読み出します。
    pub fn read_frames_f32(&mut self, out_interleaved: &mut [f32]) -> Result<usize, AudioError> {
        self.sync_hardware_disconnect();
        if self.state == StreamState::Closed {
            return Err(AudioError::from_kind(AudioErrorKind::StreamClosed));
        }
        if self.state == StreamState::Disconnected && self.ring.available_read_frames() == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
        }
        Ok(self.ring.read_frames_f32(out_interleaved))
    }

    /// アプリ形式のインターリーブ `i16` フレームを録音リングバッファから読み出します。
    pub fn read_frames_i16(&mut self, out_interleaved: &mut [i16]) -> Result<usize, AudioError> {
        self.sync_hardware_disconnect();
        if self.state == StreamState::Closed {
            return Err(AudioError::from_kind(AudioErrorKind::StreamClosed));
        }
        if self.state == StreamState::Disconnected && self.ring.available_read_frames() == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
        }
        Ok(self.ring.read_frames_i16(out_interleaved))
    }

    /// 録音リングバッファ内の未読データを破棄します。
    pub fn clear_buffer(&mut self) {
        self.ring.clear();
    }

    /// アプリ側の PCM 形式を返します。
    pub const fn app_format(&self) -> PcmFormat {
        self.app_format
    }

    /// デバイス側の PCM 形式を返します。
    pub const fn device_format(&self) -> PcmFormat {
        self.device_format
    }

    /// 現在有効な録音ターゲットを返します。
    pub const fn active_target(&self) -> CaptureTarget {
        self.active_target
    }

    /// 現在実際に選択・稼働しているバックエンド種別を返します。
    pub fn active_backend(&self) -> ActiveBackend {
        if self.active_target == CaptureTarget::Hardware
            && self.state != StreamState::Closed
            && self.backend.status() == PalBackendStatus::Disconnected
            && self.fallback_policy == DeviceFallbackPolicy::FallbackToNull
        {
            return ActiveBackend::Null;
        }
        from_pal_active_backend(self.backend.active_backend())
    }

    /// 録音モード（マイク／ループバック）を返します。
    pub const fn capture_mode(&self) -> CaptureMode {
        self.capture_mode
    }

    /// デバイス不在・切断による Null フォールバックが有効かどうかを返します。
    pub const fn is_fallback_active(&self) -> bool {
        self.fallback_active
    }

    /// 現在のストリーム状態を返します。
    pub fn state(&self) -> StreamState {
        if self.active_target == CaptureTarget::Hardware
            && self.state != StreamState::Closed
            && self.backend.status() == PalBackendStatus::Disconnected
            && self.fallback_policy == DeviceFallbackPolicy::ReturnError
        {
            return StreamState::Disconnected;
        }
        self.state
    }

    /// 録音ストリームを一時停止します。
    pub fn pause(&mut self) -> Result<(), AudioError> {
        self.sync_hardware_disconnect();
        match self.state {
            StreamState::Running => {
                self.state = StreamState::Paused;
                self.backend.pause();
                self.sync_hardware_disconnect();
                Ok(())
            }
            StreamState::Paused => Ok(()),
            StreamState::Disconnected => {
                Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected))
            }
            StreamState::Closed => Err(AudioError::from_kind(AudioErrorKind::StreamClosed)),
        }
    }

    /// 一時停止中の録音ストリームを再開します。
    pub fn resume(&mut self) -> Result<(), AudioError> {
        self.sync_hardware_disconnect();
        match self.state {
            StreamState::Paused => {
                self.backend.resume();
                self.sync_hardware_disconnect();
                if self.state == StreamState::Paused {
                    self.state = StreamState::Running;
                }
                Ok(())
            }
            StreamState::Running => Ok(()),
            StreamState::Disconnected => {
                Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected))
            }
            StreamState::Closed => Err(AudioError::from_kind(AudioErrorKind::StreamClosed)),
        }
    }

    /// 録音ストリームを閉じます。
    pub fn close(&mut self) {
        self.state = StreamState::Closed;
        self.backend.close();
    }

    /// 録音中のデバイス切断イベントを模擬し、安全弁 4 に基づいて遷移します。
    pub fn simulate_disconnect(&mut self) {
        self.apply_disconnect();
    }

    /// 録音リングバッファ内に蓄積されている未読フレーム数を返します。
    pub fn available_read_frames(&self) -> usize {
        self.ring.available_read_frames()
    }

    /// 録音リングバッファ内に滞留しているフレーム数を返します（`available_read_frames` の別名）。
    pub fn buffered_frames(&self) -> usize {
        self.available_read_frames()
    }

    /// 録音リングバッファの空きフレーム数を返します。
    pub fn available_write_frames(&self) -> usize {
        self.ring.available_write_frames()
    }

    /// 録音リングバッファの総容量フレーム数を返します。
    pub const fn buffer_capacity_frames(&self) -> usize {
        self.ring_capacity_frames
    }

    /// 録音リングバッファの充填率（`0.0..=1.0`）を返します。
    pub fn buffer_fill_ratio(&self) -> f32 {
        self.ring.fill_ratio()
    }

    /// バックエンドから取得済みの累計デバイスフレーム数を返します。
    pub fn captured_device_frames(&self) -> u64 {
        self.backend.captured_frames()
    }

    /// 変換後に録音リングバッファへ格納済みの累計アプリフレーム数を返します。
    pub fn captured_app_frames(&self) -> u64 {
        self.ring.total_written_frames()
    }

    /// 累計オーバーラン破棄フレーム数を返します。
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
