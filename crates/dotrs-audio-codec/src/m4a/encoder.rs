//! ISO BMFF / M4A（ALAC）ストリーミングエンコーダ公開ラッパです。

use crate::error::CodecResult;
use crate::io::CodecWriteSeek;
use crate::m4a::encoder_core::{M4aEncodeOptions, M4aEncoderCore};
use crate::traits::AudioEncoder;
use crate::types::AudioStreamInfo;

/// ISO BMFF / M4A（ALAC）ストリーミングエンコーダです。
pub struct M4aEncoder<W> {
    writer: W,
    core: M4aEncoderCore,
}

impl<W: CodecWriteSeek> M4aEncoder<W> {
    /// シーク可能ライターへ M4A エンコーダを作成します。
    pub fn create(mut writer: W, options: &M4aEncodeOptions) -> CodecResult<Self> {
        let core = M4aEncoderCore::create(&mut writer, options)?;
        Ok(Self { writer, core })
    }

    /// 宣言ビット深度の右詰め符号付き生 `i32` を直接可逆書き込みします。
    pub fn encode_i32(&mut self, interleaved_raw: &[i32]) -> CodecResult<usize> {
        self.core.encode_raw_i32(&mut self.writer, interleaved_raw)
    }

    /// 内部ライターを取り出します。
    pub fn into_inner(self) -> W {
        self.writer
    }
}

impl<W: CodecWriteSeek> AudioEncoder for M4aEncoder<W> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.core.info
    }

    fn written_frames(&self) -> u64 {
        self.core.written_frames()
    }

    fn is_finalized(&self) -> bool {
        self.core.is_finalized()
    }

    fn encode_frames_f32(&mut self, interleaved: &[f32]) -> CodecResult<usize> {
        self.core.encode_frames_f32(&mut self.writer, interleaved)
    }

    fn encode_frames_i16(&mut self, interleaved: &[i16]) -> CodecResult<usize> {
        self.core.encode_frames_i16(&mut self.writer, interleaved)
    }

    fn encode_frames_i32(&mut self, interleaved: &[i32]) -> CodecResult<usize> {
        self.core.encode_frames_i32(&mut self.writer, interleaved)
    }

    fn encode_frames_f64(&mut self, interleaved: &[f64]) -> CodecResult<usize> {
        self.core.encode_frames_f64(&mut self.writer, interleaved)
    }

    fn finalize(&mut self) -> CodecResult<AudioStreamInfo> {
        self.core.finalize(&mut self.writer)
    }
}
