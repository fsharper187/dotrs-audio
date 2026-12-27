use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio_core::{
    ActiveBackend, AudioDeviceId, AudioError, AudioErrorKind, AudioQuota, CaptureMode,
    CaptureOverflowPolicy, CaptureOverrunDeclicker, CaptureResampler, CaptureRingBuffer,
    DeviceSelector, DriveMode, LinuxBackendPolicy, PcmFormat, SampleFormat, ShareMode,
    map_frame_channels, sanitize_sample_f32,
};
use dotrs_audio_pal::{
    PalActiveBackend, PalCaptureMode, PalCaptureSink, PalDeviceSelector, PalDriveMode, PalError,
    PalLinuxBackendPolicy, PalSampleFormat, PalShareMode, PalStreamFormat,
};

pub(crate) const fn to_pal_drive_mode(mode: DriveMode) -> PalDriveMode {
    match mode {
        DriveMode::EventAsync => PalDriveMode::EventAsync,
        DriveMode::Polling => PalDriveMode::Polling,
    }
}

pub(crate) const fn to_pal_share_mode(mode: ShareMode) -> PalShareMode {
    match mode {
        ShareMode::Shared => PalShareMode::Shared,
        ShareMode::Exclusive => PalShareMode::Exclusive,
    }
}

pub(crate) const fn from_pal_share_mode(mode: PalShareMode) -> ShareMode {
    match mode {
        PalShareMode::Shared => ShareMode::Shared,
        PalShareMode::Exclusive => ShareMode::Exclusive,
    }
}

pub(crate) fn to_pal_device_selector(selector: &DeviceSelector) -> PalDeviceSelector {
    match selector {
        DeviceSelector::SystemDefault => PalDeviceSelector::SystemDefault,
        DeviceSelector::ById(id) => {
            PalDeviceSelector::ById(alloc::string::String::from(id.as_str()))
        }
        DeviceSelector::ByNameSubstring(q) => PalDeviceSelector::ByNameSubstring(q.clone()),
    }
}

pub(crate) fn parse_device_id_opt(raw: Option<alloc::string::String>) -> Option<AudioDeviceId> {
    let s = raw?;
    AudioDeviceId::create(s.as_str()).ok()
}

pub(crate) const fn to_pal_linux_policy(policy: LinuxBackendPolicy) -> PalLinuxBackendPolicy {
    match policy {
        LinuxBackendPolicy::PulseThenAlsa => PalLinuxBackendPolicy::PulseThenAlsa,
        LinuxBackendPolicy::AlsaThenPulse => PalLinuxBackendPolicy::AlsaThenPulse,
        LinuxBackendPolicy::PulseSocketOnly => PalLinuxBackendPolicy::PulseSocketOnly,
        LinuxBackendPolicy::AlsaOnly => PalLinuxBackendPolicy::AlsaOnly,
    }
}

pub(crate) const fn to_pal_capture_mode(mode: CaptureMode) -> PalCaptureMode {
    match mode {
        CaptureMode::Microphone => PalCaptureMode::Microphone,
        CaptureMode::Loopback => PalCaptureMode::Loopback,
    }
}

pub(crate) const fn to_pal_format(fmt: PcmFormat) -> PalStreamFormat {
    let sf = match fmt.sample_format() {
        SampleFormat::F32 => PalSampleFormat::F32,
        SampleFormat::I16 => PalSampleFormat::I16,
    };
    PalStreamFormat::new(fmt.sample_rate(), fmt.channels(), sf)
}

pub(crate) const fn from_pal_active_backend(backend: PalActiveBackend) -> ActiveBackend {
    match backend {
        PalActiveBackend::Null => ActiveBackend::Null,
        PalActiveBackend::Memory => ActiveBackend::Memory,
        PalActiveBackend::Wasapi => ActiveBackend::Wasapi,
        PalActiveBackend::PulseSocket => ActiveBackend::PulseSocket,
        PalActiveBackend::AlsaLib => ActiveBackend::AlsaLib,
        PalActiveBackend::AlsaIoctl => ActiveBackend::AlsaIoctl,
    }
}

pub(crate) const fn map_pal_error(err: PalError) -> AudioError {
    match err {
        PalError::BackendUnavailable => AudioError::from_kind(AudioErrorKind::BackendUnavailable),
        PalError::DeviceInUse => AudioError::from_kind(AudioErrorKind::DeviceInUse),
        PalError::DeviceNotFound => AudioError::from_kind(AudioErrorKind::DeviceNotFound),
        PalError::DeviceUnavailable => AudioError::from_kind(AudioErrorKind::DeviceUnavailable),
        PalError::ExclusiveModeUnavailable => {
            AudioError::from_kind(AudioErrorKind::ExclusiveModeUnavailable)
        }
        PalError::InvalidConfig => AudioError::from_kind(AudioErrorKind::InvalidSampleRate),
        PalError::QuotaExceeded => AudioError::from_kind(AudioErrorKind::QuotaExceeded),
        PalError::StreamDisconnected => AudioError::from_kind(AudioErrorKind::StreamDisconnected),
        PalError::UnsupportedFormat => AudioError::from_kind(AudioErrorKind::UnsupportedFormat),
    }
}

pub(crate) const fn is_non_fallback_config_error(err: PalError) -> bool {
    matches!(
        err,
        PalError::UnsupportedFormat
            | PalError::InvalidConfig
            | PalError::QuotaExceeded
            | PalError::DeviceInUse
            | PalError::ExclusiveModeUnavailable
    )
}

/// 事前確保済みワークバッファを持つ録音安全弁 1〜3 統合パイプラインです。
pub(crate) struct CapturePipeline {
    device_channels: usize,
    input_gain: f32,
    overflow_policy: CaptureOverflowPolicy,
    ring: Arc<CaptureRingBuffer>,
    resampler: CaptureResampler,
    declick: CaptureOverrunDeclicker,
    mapped_frame_buf: Vec<f32>,
}

impl CapturePipeline {
    pub(crate) fn create(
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

    /// アプリ形式とリングバッファを維持したまま、新デバイスの形式へ動的に再構成します。
    pub(crate) fn reconfigure(
        &mut self,
        new_device_format: PcmFormat,
        app_format: PcmFormat,
        quota: &AudioQuota,
        declick_frames: usize,
    ) -> Result<(), AudioError> {
        let new_resampler = CaptureResampler::create_with_quota(
            new_device_format.sample_rate(),
            app_format.sample_rate(),
            app_format.channels(),
            quota,
        )?;
        self.resampler = new_resampler;
        self.device_channels = new_device_format.channels() as usize;
        self.declick = CaptureOverrunDeclicker::new(app_format.channels() as usize, declick_frames);
        Ok(())
    }

    pub(crate) fn process_device_frames(&mut self, device_interleaved: &[f32]) {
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

impl PalCaptureSink for CapturePipeline {
    fn push_frames_f32(&mut self, device_interleaved: &[f32]) {
        self.process_device_frames(device_interleaved);
    }
}
