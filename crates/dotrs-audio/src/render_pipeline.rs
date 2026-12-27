use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use dotrs_audio_core::{
    ActiveBackend, AudioDeviceId, AudioError, AudioErrorKind, AudioQuota, DeclickAttenuator,
    DeviceSelector, DriveMode, LinuxBackendPolicy, PcmFormat, PcmRingBuffer, ShareMode,
    StreamingResampler, map_frame_channels, sanitize_samples_f32,
};
use dotrs_audio_pal::{
    PalActiveBackend, PalDeviceSelector, PalDriveMode, PalError, PalFrameSource,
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

pub(crate) const fn to_pal_linux_policy(policy: LinuxBackendPolicy) -> PalLinuxBackendPolicy {
    match policy {
        LinuxBackendPolicy::PulseThenAlsa => PalLinuxBackendPolicy::PulseThenAlsa,
        LinuxBackendPolicy::AlsaThenPulse => PalLinuxBackendPolicy::AlsaThenPulse,
        LinuxBackendPolicy::PulseSocketOnly => PalLinuxBackendPolicy::PulseSocketOnly,
        LinuxBackendPolicy::AlsaOnly => PalLinuxBackendPolicy::AlsaOnly,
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

pub(crate) const fn to_pal_format(fmt: PcmFormat) -> PalStreamFormat {
    let sf = match fmt.sample_format() {
        dotrs_audio_core::SampleFormat::F32 => PalSampleFormat::F32,
        dotrs_audio_core::SampleFormat::I16 => PalSampleFormat::I16,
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

/// 事前確保済みワークバッファを持つ安全弁 1〜3 統合レンダーパイプラインです。
pub(crate) struct RenderPipeline {
    device_channels: usize,
    ring: Arc<PcmRingBuffer>,
    resampler: StreamingResampler,
    declick: DeclickAttenuator,
    underrun_counter: Arc<AtomicU64>,
    src_frame_buf: Vec<f32>,
    mapped_frame_buf: Vec<f32>,
}

impl RenderPipeline {
    pub(crate) fn create(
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

    /// アプリ形式とリングバッファを維持したまま、新デバイスの形式へ動的に再構成します。
    pub(crate) fn reconfigure(
        &mut self,
        app_format: PcmFormat,
        new_device_format: PcmFormat,
        quota: &AudioQuota,
        declick_decay_frames: usize,
    ) -> Result<(), AudioError> {
        let new_resampler = StreamingResampler::create_with_quota(
            app_format.sample_rate(),
            new_device_format.sample_rate(),
            new_device_format.channels(),
            quota,
        )?;
        let new_dev_ch = new_device_format.channels() as usize;
        self.resampler = new_resampler;
        self.device_channels = new_dev_ch;
        self.mapped_frame_buf.clear();
        self.mapped_frame_buf.resize(new_dev_ch, f32::from_bits(0));
        self.declick.reconfigure(new_dev_ch, declick_decay_frames);
        Ok(())
    }

    pub(crate) fn render_into(&mut self, out_interleaved: &mut [f32]) {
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
