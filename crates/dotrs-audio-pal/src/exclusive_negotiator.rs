use alloc::vec::Vec;

use crate::backend::{PalDriveMode, PalError, PalShareMode, PalStreamFormat};
use crate::pcm_pack::{PcmPackFormat, WaveFormatBlob};

pub const HR_OK: i32 = 0;
pub const HR_UNSUPPORTED_FORMAT: i32 = 0x8889_0008u32 as i32;
pub const HR_DEVICE_IN_USE: i32 = 0x8889_000Au32 as i32;
pub const HR_EXCLUSIVE_NOT_ALLOWED: i32 = 0x8889_000Eu32 as i32;
pub const HR_CPUUSAGE_EXCEEDED: i32 = 0x8889_0017u32 as i32;
pub const HR_BUFFER_SIZE_NOT_ALIGNED: i32 = 0x8889_0019u32 as i32;
pub const HR_DEVICE_INVALIDATED: i32 = 0x8889_0004u32 as i32;
pub const HR_ENDPOINT_CREATE_FAILED: i32 = 0x8889_000Fu32 as i32;
pub const HR_SERVICE_NOT_RUNNING: i32 = 0x8889_0010u32 as i32;
pub const HR_RESOURCES_INVALIDATED: i32 = 0x8889_0026u32 as i32;

pub const DEFAULT_DEVICE_PERIOD_HNS: i64 = 100_000;
pub const MAX_EXCLUSIVE_PERIOD_MICROS: u32 = 500_000;

/// 排他モード交渉要求パラメータです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExclusiveRequest {
    pub sample_rate: u32,
    pub channels: u16,
    pub max_sample_rate: u32,
    pub max_channels: u16,
    pub drive_mode: PalDriveMode,
    pub is_loopback: bool,
    pub period_micros: Option<u32>,
    pub fallback_to_shared: bool,
}

/// 候補マトリクスの 1 項目です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExclusiveFormatCandidate {
    pub sample_rate: u32,
    pub channels: u16,
    pub pack: PcmPackFormat,
    pub legacy_waveformatex: bool,
    pub blob: WaveFormatBlob,
}

impl ExclusiveFormatCandidate {
    /// 対応する `PalStreamFormat` を返します。
    pub const fn stream_format(&self) -> PalStreamFormat {
        PalStreamFormat::new(
            self.sample_rate,
            self.channels,
            self.pack.to_pal_sample_format(),
        )
    }

    /// 1 フレームあたりのバイト数を返します。
    pub const fn block_align(&self) -> Option<usize> {
        self.pack.block_align(self.channels)
    }
}

/// 排他モード交渉結果です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExclusiveNegotiated {
    pub effective_share_mode: PalShareMode,
    pub format: Option<ExclusiveFormatCandidate>,
    pub buffer_frames: u32,
    pub buffer_duration_hns: i64,
    pub periodicity_hns: i64,
    pub aligned_retried: bool,
}

/// 排他モード固有の `HRESULT` を `PalError` へ決定論的に変換します。
pub const fn map_exclusive_hresult(hr: i32) -> PalError {
    match hr {
        HR_DEVICE_IN_USE => PalError::DeviceInUse,
        HR_EXCLUSIVE_NOT_ALLOWED | HR_CPUUSAGE_EXCEEDED => PalError::ExclusiveModeUnavailable,
        HR_UNSUPPORTED_FORMAT => PalError::UnsupportedFormat,
        HR_DEVICE_INVALIDATED
        | HR_ENDPOINT_CREATE_FAILED
        | HR_SERVICE_NOT_RUNNING
        | HR_RESOURCES_INVALIDATED => PalError::DeviceUnavailable,
        _ => PalError::DeviceUnavailable,
    }
}

/// 共有モードへの自動退避対象となる排他固有エラーかどうかを判定します。
pub const fn is_exclusive_fallback_error(err: PalError) -> bool {
    matches!(
        err,
        PalError::DeviceInUse | PalError::ExclusiveModeUnavailable | PalError::UnsupportedFormat
    )
}

/// `GetDevicePeriod` と `exclusive_period_micros` から `(buffer_hns, periodicity_hns)` を算出します。
pub fn compute_exclusive_timing(
    drive_mode: PalDriveMode,
    default_period_hns: i64,
    min_period_hns: i64,
    requested_period_micros: Option<u32>,
) -> (i64, i64) {
    let safe_min = if min_period_hns > 0 {
        min_period_hns
    } else {
        10_000
    };
    let safe_default = if default_period_hns > 0 {
        default_period_hns.max(safe_min)
    } else {
        DEFAULT_DEVICE_PERIOD_HNS.max(safe_min)
    };
    let period_hns = match requested_period_micros {
        Some(micros) => {
            let clamped_us = micros.min(MAX_EXCLUSIVE_PERIOD_MICROS) as i64;
            let req_hns = clamped_us.saturating_mul(10);
            req_hns.max(safe_min)
        }
        None => safe_default,
    };
    match drive_mode {
        PalDriveMode::EventAsync => (period_hns, period_hns),
        PalDriveMode::Polling => {
            let buf_hns = period_hns.saturating_mul(2).max(safe_default);
            (buf_hns, 0)
        }
    }
}

/// `0x88890019` 整列再試行時の `aligned_hns` をオーバーフロー安全かつ四捨五入整数演算で算出します。
pub fn compute_aligned_hns(aligned_frames: u32, sample_rate: u32) -> Result<i64, PalError> {
    if aligned_frames == 0 || sample_rate == 0 {
        return Err(PalError::InvalidConfig);
    }
    let frames = aligned_frames as u128;
    let rate = sample_rate as u128;
    let numer = frames
        .checked_mul(10_000_000)
        .and_then(|v| v.checked_add(rate / 2))
        .ok_or(PalError::InvalidConfig)?;
    let hns_u128 = numer / rate;
    let hns = i64::try_from(hns_u128).map_err(|_| PalError::InvalidConfig)?;
    if hns <= 0 {
        return Err(PalError::InvalidConfig);
    }
    Ok(hns)
}

fn push_unique_u32(list: &mut Vec<u32>, value: u32, max_value: u32) {
    if value == 0 || value > max_value {
        return;
    }
    if !list.contains(&value) {
        list.push(value);
    }
}

fn push_unique_u16(list: &mut Vec<u16>, value: u16, max_value: u16) {
    if value == 0 || value > max_value {
        return;
    }
    if !list.contains(&value) {
        list.push(value);
    }
}

/// 優先順付きの排他モードフォーマット候補マトリクスを生成します。
pub fn build_exclusive_candidates(
    req_rate: u32,
    req_channels: u16,
    max_rate: u32,
    max_channels: u16,
) -> Vec<ExclusiveFormatCandidate> {
    let mut rates = Vec::with_capacity(5);
    push_unique_u32(&mut rates, req_rate, max_rate);
    for &r in &[48_000u32, 44_100, 96_000, 192_000] {
        push_unique_u32(&mut rates, r, max_rate);
    }

    let mut channels_list = Vec::with_capacity(3);
    push_unique_u16(&mut channels_list, req_channels, max_channels);
    for &c in &[2u16, 1] {
        push_unique_u16(&mut channels_list, c, max_channels);
    }

    let mut out = Vec::new();
    for &rate in &rates {
        for &channels in &channels_list {
            for &pack in &PcmPackFormat::NEGOTIATION_ORDER {
                if let Some(blob) = WaveFormatBlob::new_extensible(pack, rate, channels) {
                    out.push(ExclusiveFormatCandidate {
                        sample_rate: rate,
                        channels,
                        pack,
                        legacy_waveformatex: false,
                        blob,
                    });
                }
            }
            if let Some(legacy_blob) = WaveFormatBlob::build_legacy_pcm16(rate, channels) {
                out.push(ExclusiveFormatCandidate {
                    sample_rate: rate,
                    channels,
                    pack: PcmPackFormat::Pcm16,
                    legacy_waveformatex: true,
                    blob: legacy_blob,
                });
            }
        }
    }
    out
}

/// 純粋ロジックでテスト可能な排他モード交渉ドライバ抽象です。
pub trait ExclusiveDriverOps {
    /// デバイスの `(default_period_hns, min_period_hns)` を取得します。
    fn query_device_period(&mut self) -> (i64, i64);
    /// 排他モードでのフォーマット対応可否を判定します（`ppClosestMatch = NULL` 前提）。
    fn is_format_supported_exclusive(&mut self, candidate: &ExclusiveFormatCandidate) -> bool;
    /// 現在のクライアントに対して `Initialize` を実行し、生の `HRESULT` を返します。
    fn initialize_exclusive(
        &mut self,
        candidate: &ExclusiveFormatCandidate,
        event_async: bool,
        buffer_hns: i64,
        periodicity_hns: i64,
    ) -> i32;
    /// 現在のクライアントから `GetBufferSize` のフレーム数を取得します。
    fn get_buffer_size(&mut self) -> Result<u32, i32>;
    /// 旧クライアントを解放し、新しいクライアントを再アクティベートします。
    fn reactivate_client(&mut self) -> Result<(), i32>;
    /// `EventAsync` 時に `SetEventHandle` を設定します。
    fn bind_event_handle(&mut self) -> Result<(), i32>;
    /// 共有モード初期化へ退避します（`fallback_to_shared = true` 時のみ呼ばれます）。
    fn open_shared_fallback(&mut self) -> Result<u32, PalError>;
}

fn try_shared_fallback<D: ExclusiveDriverOps>(
    ops: &mut D,
    err: PalError,
    allow_fallback: bool,
) -> Result<ExclusiveNegotiated, PalError> {
    if allow_fallback && is_exclusive_fallback_error(err) {
        let buffer_frames = ops.open_shared_fallback()?;
        return Ok(ExclusiveNegotiated {
            effective_share_mode: PalShareMode::Shared,
            format: None,
            buffer_frames,
            buffer_duration_hns: 0,
            periodicity_hns: 0,
            aligned_retried: false,
        });
    }
    Err(err)
}

/// 候補交渉・周期算出・`0x88890019` 整列再アクティベート・共有退避を統括する状態機械です。
pub fn negotiate_exclusive_client<D: ExclusiveDriverOps>(
    req: &ExclusiveRequest,
    ops: &mut D,
) -> Result<ExclusiveNegotiated, PalError> {
    if req.sample_rate == 0 || req.channels == 0 {
        return Err(PalError::InvalidConfig);
    }
    if req.is_loopback {
        return try_shared_fallback(ops, PalError::UnsupportedFormat, req.fallback_to_shared);
    }

    let candidates = build_exclusive_candidates(
        req.sample_rate,
        req.channels,
        req.max_sample_rate,
        req.max_channels,
    );
    let mut selected: Option<ExclusiveFormatCandidate> = None;
    for cand in &candidates {
        if ops.is_format_supported_exclusive(cand) {
            selected = Some(*cand);
            break;
        }
    }
    let Some(candidate) = selected else {
        return try_shared_fallback(ops, PalError::UnsupportedFormat, req.fallback_to_shared);
    };

    let (default_hns, min_hns) = ops.query_device_period();
    let (mut buffer_hns, mut periodicity_hns) =
        compute_exclusive_timing(req.drive_mode, default_hns, min_hns, req.period_micros);
    let event_async = req.drive_mode == PalDriveMode::EventAsync;

    let first_hr = ops.initialize_exclusive(&candidate, event_async, buffer_hns, periodicity_hns);
    let mut aligned_retried = false;

    if first_hr == HR_BUFFER_SIZE_NOT_ALIGNED {
        aligned_retried = true;
        let aligned_frames = match ops.get_buffer_size() {
            Ok(frames) if frames > 0 => frames,
            Ok(_) => return Err(PalError::DeviceUnavailable),
            Err(hr) => {
                let mapped = map_exclusive_hresult(hr);
                return try_shared_fallback(ops, mapped, req.fallback_to_shared);
            }
        };
        if let Err(hr) = ops.reactivate_client() {
            let mapped = map_exclusive_hresult(hr);
            return try_shared_fallback(ops, mapped, req.fallback_to_shared);
        }
        let aligned_hns = compute_aligned_hns(aligned_frames, candidate.sample_rate)?;
        buffer_hns = aligned_hns;
        periodicity_hns = if event_async { aligned_hns } else { 0 };
        let retry_hr =
            ops.initialize_exclusive(&candidate, event_async, buffer_hns, periodicity_hns);
        if retry_hr < 0 {
            let mapped = map_exclusive_hresult(retry_hr);
            return try_shared_fallback(ops, mapped, req.fallback_to_shared);
        }
    } else if first_hr < 0 {
        let mapped = map_exclusive_hresult(first_hr);
        return try_shared_fallback(ops, mapped, req.fallback_to_shared);
    }

    if event_async && let Err(hr) = ops.bind_event_handle() {
        let mapped = map_exclusive_hresult(hr);
        return try_shared_fallback(ops, mapped, req.fallback_to_shared);
    }

    let buffer_frames = match ops.get_buffer_size() {
        Ok(frames) if frames > 0 => frames,
        _ => return Err(PalError::DeviceUnavailable),
    };

    Ok(ExclusiveNegotiated {
        effective_share_mode: PalShareMode::Exclusive,
        format: Some(candidate),
        buffer_frames,
        buffer_duration_hns: buffer_hns,
        periodicity_hns,
        aligned_retried,
    })
}
