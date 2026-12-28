//! RFC 7845 Ogg Opus ストリーミングデコーダ（公開ラッパ）です。

use crate::error::CodecResult;
use crate::io::{CodecRead, CodecSeek};
use crate::ogg::OggDemuxer;
use crate::opus::header::{OpusHead, OpusTags};
use crate::opus::ogg_decoder_core::OpusOggCore;
use crate::opus::types::{OpusGaplessInfo, OpusLoopInfo};
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::AudioStreamInfo;

pub use crate::opus::ogg_decoder_core::OpusDecodeOptions;

/// RFC 7845 / RFC 6716 準拠の Ogg Opus ストリーミングデコーダです。
pub struct OpusDecoder<R> {
    demuxer: OggDemuxer<R>,
    core: OpusOggCore,
}

impl<R: CodecRead + CodecSeek> OpusDecoder<R> {
    /// 既定クォータでシーク可能な Ogg Opus ストリームを開きます。
    pub fn open(reader: R) -> CodecResult<Self> {
        Self::open_with_quota(reader, CodecQuota::new())
    }

    /// 指定クォータでシーク可能な Ogg Opus ストリームを開きます。
    pub fn open_with_quota(reader: R, quota: CodecQuota) -> CodecResult<Self> {
        let options = OpusDecodeOptions::new().with_quota(quota);
        Self::open_with_options(reader, &options)
    }

    /// 詳細オプション付きでシーク可能な Ogg Opus ストリームを開きます。
    pub fn open_with_options(reader: R, options: &OpusDecodeOptions) -> CodecResult<Self> {
        let mut demuxer = OggDemuxer::open(reader, options.to_ogg_options())?;
        let core = OpusOggCore::open_seekable(&mut demuxer, options)?;
        Ok(Self { demuxer, core })
    }
}

impl<R: CodecRead> OpusDecoder<R> {
    /// シーク非対応の順次読み取りストリームから Ogg Opus デコーダを開きます。
    pub fn open_streaming_with_quota(reader: R, quota: CodecQuota) -> CodecResult<Self> {
        let options = OpusDecodeOptions::new().with_quota(quota);
        let mut demuxer = OggDemuxer::open(reader, options.to_ogg_options())?;
        let core = OpusOggCore::open_streaming(&mut demuxer, &options)?;
        Ok(Self { demuxer, core })
    }

    /// `OpusHead` 識別ヘッダを返します。
    pub const fn opus_head(&self) -> &OpusHead {
        &self.core.head
    }

    /// `OpusTags` コメントヘッダを返します。
    pub const fn opus_tags(&self) -> &OpusTags {
        &self.core.tags
    }

    /// ギャップレス再生情報（`pre_skip`・EOS トリム）を返します。
    pub const fn gapless_info(&self) -> &OpusGaplessInfo {
        &self.core.gapless
    }

    /// ゲーム用ループタグ情報（存在する場合）を返します。
    pub const fn loop_info(&self) -> Option<OpusLoopInfo> {
        self.core.tags.loop_info()
    }

    /// 出力ゲイン（Q7.8 dB）を返します。
    pub const fn output_gain_q8(&self) -> i16 {
        self.core.head.output_gain_q8
    }

    /// `OpusTags` の Vendor 文字列を返します。
    pub fn vendor(&self) -> &str {
        self.core.tags.vendor()
    }

    /// 総サンプルフレーム数（`eos_granule - pre_skip`、判明時）を返します。
    pub const fn total_frames(&self) -> Option<u64> {
        self.core.total_frames
    }

    /// デコーダを消費して内部のリーダーを取り出します。
    pub fn into_inner(self) -> R {
        self.demuxer.into_inner()
    }
}

impl<R: CodecRead + CodecSeek> AudioDecoder for OpusDecoder<R> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.core.info
    }

    fn position_frames(&self) -> u64 {
        self.core.pos_frames
    }

    fn remaining_frames(&self) -> Option<u64> {
        self.core
            .total_frames
            .map(|total| total.saturating_sub(self.core.pos_frames))
    }

    fn is_finished(&self) -> bool {
        self.core.eof_reached && self.core.available_pcm_frames() == 0
    }

    fn decode_frames_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        self.core
            .decode_frames_f32(&mut self.demuxer, out_interleaved)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        self.core
            .decode_frames_i16(&mut self.demuxer, out_interleaved)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core
            .decode_frames_i32(&mut self.demuxer, out_interleaved)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        self.core
            .decode_frames_f64(&mut self.demuxer, out_interleaved)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        self.core.seek_to_frame(&mut self.demuxer, target_frame)
    }
}
