//! ISO/IEC 11172-3 / 13818-3 / MPEG-2.5 Layer III ストリーミングデコーダ（公開ラッパ）です。

use crate::error::CodecResult;
use crate::io::{CodecRead, CodecReadSeek};
use crate::mp3::decoder_core::Mp3DecoderCore;
use crate::mp3::header::Mp3FrameHeader;
use crate::mp3::tags::Mp3GaplessInfo;
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::AudioStreamInfo;

pub use crate::mp3::decoder_core::Mp3DecodeOptions;

/// MP3（MPEG-1 / MPEG-2 LSF / MPEG-2.5 Layer III）ストリーミングデコーダです。
pub struct Mp3Decoder<R> {
    reader: R,
    core: Mp3DecoderCore,
}

impl<R: CodecReadSeek> Mp3Decoder<R> {
    /// 既定オプション（ギャップレストリム有効）でシーク可能な MP3 ストリームを開きます。
    pub fn open(reader: R) -> CodecResult<Self> {
        Self::open_with_quota(reader, CodecQuota::new())
    }

    /// 指定クォータでシーク可能な MP3 ストリームを開きます。
    pub fn open_with_quota(reader: R, quota: CodecQuota) -> CodecResult<Self> {
        let options = Mp3DecodeOptions::new().with_quota(quota);
        Self::open_with_options(reader, &options)
    }

    /// 詳細オプション付きでシーク可能な MP3 ストリームを開きます。
    pub fn open_with_options(mut reader: R, options: &Mp3DecodeOptions) -> CodecResult<Self> {
        let core = Mp3DecoderCore::open_seekable(&mut reader, options)?;
        Ok(Self { reader, core })
    }
}

impl<R: CodecRead> Mp3Decoder<R> {
    /// シーク非対応の順次読み取りストリームから MP3 デコーダを開きます。
    pub fn open_streaming_with_options(
        mut reader: R,
        options: &Mp3DecodeOptions,
    ) -> CodecResult<Self> {
        let core = Mp3DecoderCore::open_streaming(&mut reader, options)?;
        Ok(Self { reader, core })
    }

    /// 順次読み取りストリームから `f32` フレームを復号します（非シーク用）。
    pub fn read_streaming_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        self.core
            .decode_frames_f32_streaming(&mut self.reader, out_interleaved)
    }

    /// 検出されたギャップレス再生情報および VBR メタデータ情報を返します。
    pub const fn gapless_info(&self) -> &Mp3GaplessInfo {
        &self.core.gapless_info
    }

    /// 音声ストリーム先頭で確定した MP3 フレームヘッダ情報を返します。
    pub const fn header(&self) -> &Mp3FrameHeader {
        &self.core.header
    }

    /// 総サンプルフレーム数（判明している場合）を返します。
    pub const fn total_frames(&self) -> Option<u64> {
        self.core.total_frames
    }

    /// 索引化された音声 MP3 フレーム数を返します（非シーク時は 0）。
    pub fn indexed_frame_count(&self) -> usize {
        self.core.indexed_frame_count()
    }

    /// デコーダを消費して内部のリーダーを取り出します。
    pub fn into_inner(self) -> R {
        self.reader
    }
}

impl<R: CodecReadSeek> AudioDecoder for Mp3Decoder<R> {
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
            .decode_frames_f32_seekable(&mut self.reader, out_interleaved)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        self.core
            .decode_frames_i16_seekable(&mut self.reader, out_interleaved)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core
            .decode_frames_i32_seekable(&mut self.reader, out_interleaved)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        self.core
            .decode_frames_f64_seekable(&mut self.reader, out_interleaved)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        self.core.seek_to_frame(&mut self.reader, target_frame)
    }
}
