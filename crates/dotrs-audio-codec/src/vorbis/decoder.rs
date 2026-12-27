//! Xiph.Org Vorbis I ストリーミングデコーダ（公開ラッパ）です。

use crate::error::CodecResult;
use crate::io::{CodecRead, CodecSeek};
use crate::ogg::OggDemuxer;
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::AudioStreamInfo;
use crate::vorbis::comment::{VorbisComment, VorbisLoopInfo};
use crate::vorbis::decoder_core::VorbisDecoderCore;

pub use crate::vorbis::decoder_core::VorbisDecodeOptions;

/// Xiph.Org Vorbis I 仕様準拠の Ogg Vorbis I ストリーミングデコーダです。
pub struct VorbisDecoder<R> {
    demuxer: OggDemuxer<R>,
    core: VorbisDecoderCore,
}

impl<R: CodecRead + CodecSeek> VorbisDecoder<R> {
    /// 既定クォータでシーク可能な Ogg Vorbis I ストリームを開きます。
    pub fn open(reader: R) -> CodecResult<Self> {
        Self::open_with_quota(reader, CodecQuota::new())
    }

    /// 指定クォータでシーク可能な Ogg Vorbis I ストリームを開きます。
    pub fn open_with_quota(reader: R, quota: CodecQuota) -> CodecResult<Self> {
        let options = VorbisDecodeOptions::new().with_quota(quota);
        Self::open_with_options(reader, &options)
    }

    /// 詳細オプション付きでシーク可能な Ogg Vorbis I ストリームを開きます。
    pub fn open_with_options(reader: R, options: &VorbisDecodeOptions) -> CodecResult<Self> {
        let mut demuxer = OggDemuxer::open(reader, options.to_ogg_options())?;
        let core = VorbisDecoderCore::open_seekable(&mut demuxer, options)?;
        Ok(Self { demuxer, core })
    }
}

impl<R: CodecRead> VorbisDecoder<R> {
    /// シーク非対応の順次読み取りストリームから Ogg Vorbis I デコーダを開きます。
    pub fn open_streaming_with_quota(reader: R, quota: CodecQuota) -> CodecResult<Self> {
        let options = VorbisDecodeOptions::new().with_quota(quota);
        let mut demuxer = OggDemuxer::open(reader, options.to_ogg_options())?;
        let core = VorbisDecoderCore::open_streaming(&mut demuxer, &options)?;
        Ok(Self { demuxer, core })
    }

    /// Vorbis Comment メタデータを返します。
    pub const fn comments(&self) -> &VorbisComment {
        &self.core.comments
    }

    /// ゲーム用ループタグ情報（検出された場合）を返します。
    pub const fn loop_info(&self) -> Option<VorbisLoopInfo> {
        self.core.comments.loop_info()
    }

    /// エンコーダ Vendor 文字列を返します。
    pub fn vendor(&self) -> &str {
        self.core.comments.vendor()
    }

    /// 公称ビットレート（bps）を返します。
    pub const fn nominal_bitrate(&self) -> i32 {
        self.core.ident.bitrate_nominal
    }

    /// 最大ビットレート（bps）を返します。
    pub const fn maximum_bitrate(&self) -> i32 {
        self.core.ident.bitrate_maximum
    }

    /// 最小ビットレート（bps）を返します。
    pub const fn minimum_bitrate(&self) -> i32 {
        self.core.ident.bitrate_minimum
    }

    /// 短ブロックサイズ `blocksize_0` を返します。
    pub const fn blocksize_0(&self) -> u16 {
        self.core.ident.blocksize_0
    }

    /// 長ブロックサイズ `blocksize_1` を返します。
    pub const fn blocksize_1(&self) -> u16 {
        self.core.ident.blocksize_1
    }

    /// 総サンプルフレーム数（判明している場合）を返します。
    pub const fn total_frames(&self) -> Option<u64> {
        self.core.total_frames
    }

    /// デコーダを消費して内部のリーダーを取り出します。
    pub fn into_inner(self) -> R {
        self.demuxer.into_inner()
    }
}

impl<R: CodecRead + CodecSeek> AudioDecoder for VorbisDecoder<R> {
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
