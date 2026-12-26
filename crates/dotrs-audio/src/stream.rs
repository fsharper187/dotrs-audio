use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio_core::{
    AudioError, AudioErrorKind, AudioOutputOptions, DeclickAttenuator, DeviceFallbackPolicy,
    DriveMode, LinuxBackendPolicy, OutputTarget, PcmFormat, PcmRingBuffer, SampleFormat, ShareMode,
    StreamingResampler, map_frame_channels, sanitize_samples_f32,
};
use dotrs_audio_pal::{
    PalDriveMode, PalError, PalHardwareConfig, PalLinuxBackendPolicy, PalSampleFormat,
    PalShareMode, PalSink, PalStreamFormat,
};

const PUMP_CHUNK_FRAMES: usize = 512;

/// オーディオ出力ストリームのライフサイクル状態です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamState {
    Running,
    Paused,
    Disconnected,
    Closed,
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

const fn map_pal_error(err: PalError) -> AudioError {
    match err {
        PalError::BackendUnavailable => AudioError::from_kind(AudioErrorKind::BackendUnavailable),
        PalError::DeviceUnavailable => AudioError::from_kind(AudioErrorKind::DeviceUnavailable),
        PalError::InvalidConfig => AudioError::from_kind(AudioErrorKind::InvalidSampleRate),
        PalError::StreamDisconnected => AudioError::from_kind(AudioErrorKind::StreamDisconnected),
    }
}

/// 安全弁 4 点と Lock-Free SPSC リングバッファを統合した低水準出力ストリームです。
pub struct AudioOutputStream {
    app_format: PcmFormat,
    device_format: PcmFormat,
    active_target: OutputTarget,
    fallback_policy: DeviceFallbackPolicy,
    fallback_active: bool,
    state: StreamState,
    ring: PcmRingBuffer,
    resampler: StreamingResampler,
    declick: DeclickAttenuator,
    sink: PalSink,
    src_frame_buf: Vec<f32>,
    mapped_frame_buf: Vec<f32>,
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
        let device_format =
            PcmFormat::create_with_quota(dev_rate, dev_channels, SampleFormat::F32, &quota)?;
        let ring = PcmRingBuffer::create_with_quota(
            app_format.channels(),
            options.buffer_frames(),
            &quota,
        )?;
        let resampler = StreamingResampler::create_with_quota(
            app_format.sample_rate(),
            device_format.sample_rate(),
            device_format.channels(),
            &quota,
        )?;

        let pal_fmt = to_pal_format(device_format);
        let fallback_policy = options.fallback_policy();
        let (sink, active_target, fallback_active) = match options.target() {
            OutputTarget::Memory => (PalSink::new_memory(pal_fmt), OutputTarget::Memory, false),
            OutputTarget::Null => (PalSink::new_null(pal_fmt), OutputTarget::Null, false),
            OutputTarget::Hardware => {
                let effective_drive = options.windows().effective_drive_mode(options.drive_mode());
                let _linux_drive = options.linux().effective_drive_mode(options.drive_mode());
                let _win_backend = options.windows().backend();
                let hw_cfg = PalHardwareConfig::new(
                    pal_fmt,
                    ring.capacity_frames(),
                    to_pal_drive_mode(effective_drive),
                    to_pal_share_mode(options.windows().share_mode()),
                    to_pal_linux_policy(options.linux().backend()),
                );
                match PalSink::open_hardware(&hw_cfg) {
                    Ok(hw_sink) => (hw_sink, OutputTarget::Hardware, false),
                    Err(err) => match fallback_policy {
                        DeviceFallbackPolicy::ReturnError => return Err(map_pal_error(err)),
                        DeviceFallbackPolicy::FallbackToNull => {
                            (PalSink::new_null(pal_fmt), OutputTarget::Null, true)
                        }
                    },
                }
            }
        };

        let app_ch = app_format.channels() as usize;
        let dev_ch = device_format.channels() as usize;
        let chunk_samples = PUMP_CHUNK_FRAMES
            .checked_mul(dev_ch)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;

        Ok(Self {
            app_format,
            device_format,
            active_target,
            fallback_policy,
            fallback_active,
            state: StreamState::Running,
            ring,
            resampler,
            declick: DeclickAttenuator::new(dev_ch, options.declick_decay_frames()),
            sink,
            src_frame_buf: vec![f32::from_bits(0); app_ch],
            mapped_frame_buf: vec![f32::from_bits(0); dev_ch],
            device_chunk_buf: vec![f32::from_bits(0); chunk_samples],
        })
    }

    fn ensure_writable(&self) -> Result<(), AudioError> {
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

    /// デバイス側指定フレーム数を安全弁 1〜3 を通して PAL シンクへ送出します。
    pub fn pump_device_frames(&mut self, device_frames: usize) -> Result<usize, AudioError> {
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
        if device_frames == 0 {
            return Ok(0);
        }

        let dev_ch = self.device_format.channels() as usize;
        let mut remaining = device_frames;
        let mut total_written = 0usize;

        while remaining > 0 {
            let chunk_frames = remaining.min(PUMP_CHUNK_FRAMES);
            let sample_len = chunk_frames.saturating_mul(dev_ch);
            let Some(chunk_slice) = self.device_chunk_buf.get_mut(..sample_len) else {
                return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
            };

            for out_frame in chunk_slice.chunks_exact_mut(dev_ch) {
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

    /// デバイス不在・切断による Null フォールバックが有効かどうかを返します。
    pub const fn is_fallback_active(&self) -> bool {
        self.fallback_active
    }

    /// 現在のストリーム状態を返します。
    pub const fn state(&self) -> StreamState {
        self.state
    }

    /// ストリームを一時停止します。
    pub fn pause(&mut self) {
        if self.state == StreamState::Running {
            self.state = StreamState::Paused;
        }
    }

    /// 一時停止中のストリームを再開します。
    pub fn resume(&mut self) {
        if self.state == StreamState::Paused {
            self.state = StreamState::Running;
        }
    }

    /// ストリームを閉じます。
    pub fn close(&mut self) {
        self.state = StreamState::Closed;
        self.sink.close();
    }

    /// 再生中のデバイス切断イベントを模擬し、安全弁 4 に基づいて遷移します。
    pub fn simulate_disconnect(&mut self) {
        if self.state == StreamState::Closed {
            return;
        }
        match self.fallback_policy {
            DeviceFallbackPolicy::ReturnError => {
                self.state = StreamState::Disconnected;
                self.sink.close();
            }
            DeviceFallbackPolicy::FallbackToNull => {
                let pal_fmt = to_pal_format(self.device_format);
                self.sink = PalSink::new_null(pal_fmt);
                self.active_target = OutputTarget::Null;
                self.fallback_active = true;
            }
        }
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
        self.ring.capacity_frames()
    }

    /// リングバッファの充填率（`0.0..=1.0`）を返します。
    pub fn buffer_fill_ratio(&self) -> f32 {
        self.ring.fill_ratio()
    }

    /// PAL シンクへ送出済みの累計デバイスフレーム数を返します。
    pub const fn rendered_device_frames(&self) -> u64 {
        self.sink.rendered_frames()
    }

    /// 累計アンダーラン（枯渇）デバイスフレーム数を返します。
    pub const fn underrun_frames(&self) -> u64 {
        self.declick.underrun_frames()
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
