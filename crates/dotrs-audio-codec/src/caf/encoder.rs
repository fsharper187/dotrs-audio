//! Apple Core Audio Format（`.caf`）ストリーミングエンコーダ公開ラッパです。

use crate::caf::encoder_core::{CafEncodeOptions, CafEncoderCore};
use crate::error::CodecResult;
use crate::io::CodecWriteSeek;
use crate::traits::AudioEncoder;
use crate::types::AudioStreamInfo;

/// Apple Core Audio Format（`.caf`）ストリーミングエンコーダ（ALAC & LPCM 対応）です。
pub struct CafEncoder<W> {
    writer: W,
    core: CafEncoderCore,
}

impl<W: CodecWriteSeek> CafEncoder<W> {
    /// シーク可能ライターへ CAF エンコーダを作成します。
    pub fn create(mut writer: W, options: &CafEncodeOptions) -> CodecResult<Self> {
        let core = CafEncoderCore::create(&mut writer, options)?;
        Ok(Self { writer, core })
    }

    /// ALAC 時は宣言ビット深度の右詰め符号付き生 `i32`（LPCM 時は左詰め `i32`）を直接書き込みます。
    pub fn encode_i32(&mut self, interleaved_raw: &[i32]) -> CodecResult<usize> {
        self.core.encode_raw_i32(&mut self.writer, interleaved_raw)
    }

    /// 内部ライターを取り出します。
    pub fn into_inner(self) -> W {
        self.writer
    }
}

impl<W: CodecWriteSeek> AudioEncoder for CafEncoder<W> {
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
