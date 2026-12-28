//! SMF（`.mid`）を `dotrs-audio-synth` 内蔵音源で再生する `AudioDecoder` 実装です。

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::CodecRead;
use crate::pcm::{f32_to_i16, f32_to_i32};
use crate::quota::CodecQuota;
use crate::smf::events::{SmfDecodeOptions, SmfFile, SmfLoopInfo};
use crate::smf::parser::parse_smf_reader;
use crate::smf::renderer::SmfRenderer;
use crate::smf::timeline::{SmfTimeline, build_smf_timeline};
use crate::traits::AudioDecoder;
use crate::types::{AudioStreamInfo, ContainerFormat, WaveSampleEncoding};

/// サウンドフォント不要・3 環境 0 ULP 決定論の SMF ストリーミングデコーダです。
pub struct SmfDecoder {
    info: AudioStreamInfo,
    smf: SmfFile,
    timeline: SmfTimeline,
    renderer: SmfRenderer,
    event_cursor: usize,
    pos_frames: u64,
}

impl SmfDecoder {
    /// 既定オプション（48 kHz / `GeneralSynth`）で `CodecRead` から開きます。
    pub fn open(mut reader: impl CodecRead, quota: &CodecQuota) -> CodecResult<Self> {
        let opts = SmfDecodeOptions::new().with_quota(*quota);
        Self::open_with_options(&mut reader, &opts)
    }

    /// 指定オプションで `CodecRead` から SMF デコーダを開きます。
    pub fn open_with_options(
        mut reader: impl CodecRead,
        options: &SmfDecodeOptions,
    ) -> CodecResult<Self> {
        let smf = parse_smf_reader(&mut reader, &options.quota())?;
        Self::create_from_smf(smf, options)
    }

    /// 解析済み `SmfFile` とオプションから SMF デコーダを構築します。
    pub fn create_from_smf(smf: SmfFile, options: &SmfDecodeOptions) -> CodecResult<Self> {
        let sr = options.sample_rate();
        if !(8_000..=192_000).contains(&sr) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "SMF レンダリングサンプルレートは 8000〜192000 Hz の範囲で指定してください",
            ));
        }
        let max_v = options.max_voices();
        if !(1..=128).contains(&max_v) {
            return Err(CodecError::new(
                CodecErrorKind::InvalidParameter,
                "SMF 最大同時発音数は 1〜128 の範囲で指定してください",
            ));
        }
        let timeline = build_smf_timeline(&smf, sr, &options.quota())?;
        let renderer = SmfRenderer::new(options);
        let info = AudioStreamInfo {
            container: ContainerFormat::Smf,
            encoding: WaveSampleEncoding::Smf,
            sample_rate: sr,
            channels: 2,
            bits_per_sample: 32,
            valid_bits_per_sample: 32,
            channel_mask: AudioStreamInfo::default_channel_mask(2),
            block_align: 8,
            samples_per_block: 1,
            total_frames: Some(timeline.total_frames),
            data_byte_len: 0,
            is_extensible: false,
        };
        Ok(Self {
            info,
            smf,
            timeline,
            renderer,
            event_cursor: 0,
            pos_frames: 0,
        })
    }

    /// 抽出済みのゲーム BGM ループタグ情報を返します。
    pub const fn loop_info(&self) -> &SmfLoopInfo {
        &self.timeline.loop_info
    }

    /// 解析済み `SmfFile` 参照を返します。
    pub const fn smf_file(&self) -> &SmfFile {
        &self.smf
    }

    /// タイムライン総フレーム数を返します。
    pub const fn total_frames(&self) -> u64 {
        self.timeline.total_frames
    }

    #[inline]
    fn dispatch_due_events(&mut self) {
        while let Some(ev) = self.timeline.events.get(self.event_cursor) {
            if ev.frame > self.pos_frames {
                break;
            }
            self.renderer.apply_event(ev.event);
            self.event_cursor = self.event_cursor.saturating_add(1);
        }
    }
}

impl AudioDecoder for SmfDecoder {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.info
    }

    fn position_frames(&self) -> u64 {
        self.pos_frames
    }

    fn remaining_frames(&self) -> Option<u64> {
        Some(self.timeline.total_frames.saturating_sub(self.pos_frames))
    }

    fn is_finished(&self) -> bool {
        self.pos_frames >= self.timeline.total_frames
    }

    fn decode_frames_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        if out_interleaved.len() % 2 != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let req_frames = out_interleaved.len() / 2;
        let rem = self.timeline.total_frames.saturating_sub(self.pos_frames);
        let take = req_frames.min(rem as usize);
        if let Some(slice) = out_interleaved.get_mut(..take.saturating_mul(2)) {
            for pair in slice.chunks_exact_mut(2) {
                self.dispatch_due_events();
                let (l, r) = self.renderer.render_stereo_frame();
                if let Some(dl) = pair.first_mut() {
                    *dl = l;
                }
                if let Some(dr) = pair.get_mut(1) {
                    *dr = r;
                }
                self.pos_frames = self.pos_frames.saturating_add(1);
            }
        }
        Ok(take)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        if out_interleaved.len() % 2 != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let req_frames = out_interleaved.len() / 2;
        let rem = self.timeline.total_frames.saturating_sub(self.pos_frames);
        let take = req_frames.min(rem as usize);
        if let Some(slice) = out_interleaved.get_mut(..take.saturating_mul(2)) {
            for pair in slice.chunks_exact_mut(2) {
                self.dispatch_due_events();
                let (l, r) = self.renderer.render_stereo_frame();
                if let Some(dl) = pair.first_mut() {
                    *dl = f32_to_i16(l);
                }
                if let Some(dr) = pair.get_mut(1) {
                    *dr = f32_to_i16(r);
                }
                self.pos_frames = self.pos_frames.saturating_add(1);
            }
        }
        Ok(take)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        if out_interleaved.len() % 2 != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let req_frames = out_interleaved.len() / 2;
        let rem = self.timeline.total_frames.saturating_sub(self.pos_frames);
        let take = req_frames.min(rem as usize);
        if let Some(slice) = out_interleaved.get_mut(..take.saturating_mul(2)) {
            for pair in slice.chunks_exact_mut(2) {
                self.dispatch_due_events();
                let (l, r) = self.renderer.render_stereo_frame();
                if let Some(dl) = pair.first_mut() {
                    *dl = f32_to_i32(l);
                }
                if let Some(dr) = pair.get_mut(1) {
                    *dr = f32_to_i32(r);
                }
                self.pos_frames = self.pos_frames.saturating_add(1);
            }
        }
        Ok(take)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        if out_interleaved.len() % 2 != 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
        }
        let req_frames = out_interleaved.len() / 2;
        let rem = self.timeline.total_frames.saturating_sub(self.pos_frames);
        let take = req_frames.min(rem as usize);
        if let Some(slice) = out_interleaved.get_mut(..take.saturating_mul(2)) {
            for pair in slice.chunks_exact_mut(2) {
                self.dispatch_due_events();
                let (l, r) = self.renderer.render_stereo_frame();
                if let Some(dl) = pair.first_mut() {
                    *dl = l as f64;
                }
                if let Some(dr) = pair.get_mut(1) {
                    *dr = r as f64;
                }
                self.pos_frames = self.pos_frames.saturating_add(1);
            }
        }
        Ok(take)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        let clamped = target_frame.min(self.timeline.total_frames);
        self.renderer.reset();
        self.event_cursor = 0;
        self.pos_frames = 0;
        while let Some(ev) = self.timeline.events.get(self.event_cursor) {
            if ev.frame >= clamped {
                break;
            }
            let gap = ev.frame.saturating_sub(self.pos_frames);
            if gap > 0 {
                self.renderer.fast_forward_frames(gap);
                self.pos_frames = ev.frame;
            }
            self.renderer.apply_event(ev.event);
            self.event_cursor = self.event_cursor.saturating_add(1);
        }
        let tail_gap = clamped.saturating_sub(self.pos_frames);
        if tail_gap > 0 {
            self.renderer.fast_forward_frames(tail_gap);
            self.pos_frames = clamped;
        }
        Ok(self.pos_frames)
    }
}
