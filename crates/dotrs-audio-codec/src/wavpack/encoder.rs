//! WavPack（`.wv` 単体 ＆ `.wv + .wvc` ペア）ストリーミングエンコーダ公開ラッパです。

use alloc::vec::Vec;

use crate::error::CodecResult;
use crate::io::CodecWriteSeek;
use crate::pcm::{f64_to_i32, i16_to_i32, sanitize_f32, sanitize_f64};
use crate::traits::AudioEncoder;
use crate::types::AudioStreamInfo;
use crate::wavpack::encoder_core::{WavPackEncodeOptions, WavPackEncoderCore, WavPackSampleFormat};

fn convert_left_i32_to_raw(sample_format: WavPackSampleFormat, left: &[i32]) -> Vec<i32> {
    let shift = match sample_format {
        WavPackSampleFormat::Lpcm { bits_per_sample } => {
            32u32.saturating_sub(bits_per_sample as u32)
        }
        WavPackSampleFormat::Float32 => 0,
    };
    let mut out = Vec::with_capacity(left.len());
    for &s in left {
        out.push(s >> shift);
    }
    out
}

/// WavPack（`.wv`）単体ストリーミングエンコーダです。
pub struct WavPackEncoder<W> {
    writer: W,
    core: WavPackEncoderCore,
    sample_format: WavPackSampleFormat,
}

impl<W: CodecWriteSeek> WavPackEncoder<W> {
    /// 設定を検証して WavPack エンコーダを開きます。
    pub fn create(writer: W, options: &WavPackEncodeOptions) -> CodecResult<Self> {
        let core = WavPackEncoderCore::create(options)?;
        Ok(Self {
            writer,
            core,
            sample_format: options.sample_format(),
        })
    }

    /// 宣言ビット幅の右詰め生 `i32` フレームを符号化して書き込みます。
    pub fn encode_i32(&mut self, interleaved_raw: &[i32]) -> CodecResult<usize> {
        self.core
            .encode_raw_i32(&mut self.writer, None, interleaved_raw)
    }

    /// 生の有限 `f32` フレームを完全可逆符号化して書き込みます。
    pub fn encode_raw_f32(&mut self, interleaved_f32: &[f32]) -> CodecResult<usize> {
        self.core
            .encode_raw_f32(&mut self.writer, None, interleaved_f32)
    }

    /// 内部ライターを取り出します。
    pub fn into_inner(self) -> W {
        self.writer
    }
}

impl<W: CodecWriteSeek> AudioEncoder for WavPackEncoder<W> {
    fn stream_info(&self) -> &AudioStreamInfo {
        self.core.stream_info()
    }

    fn written_frames(&self) -> u64 {
        self.core.written_frames()
    }

    fn is_finalized(&self) -> bool {
        self.core.is_finalized()
    }

    fn encode_frames_f32(&mut self, interleaved: &[f32]) -> CodecResult<usize> {
        if matches!(self.sample_format, WavPackSampleFormat::Float32) {
            let clean: Vec<f32> = interleaved.iter().copied().map(sanitize_f32).collect();
            self.core.encode_raw_f32(&mut self.writer, None, &clean)
        } else {
            self.core
                .encode_raw_f32(&mut self.writer, None, interleaved)
        }
    }

    fn encode_frames_i16(&mut self, interleaved: &[i16]) -> CodecResult<usize> {
        let left: Vec<i32> = interleaved.iter().copied().map(i16_to_i32).collect();
        let raw = convert_left_i32_to_raw(self.sample_format, &left);
        self.core.encode_raw_i32(&mut self.writer, None, &raw)
    }

    fn encode_frames_i32(&mut self, interleaved: &[i32]) -> CodecResult<usize> {
        let raw = convert_left_i32_to_raw(self.sample_format, interleaved);
        self.core.encode_raw_i32(&mut self.writer, None, &raw)
    }

    fn encode_frames_f64(&mut self, interleaved: &[f64]) -> CodecResult<usize> {
        let left: Vec<i32> = interleaved
            .iter()
            .copied()
            .map(|v| f64_to_i32(sanitize_f64(v)))
            .collect();
        let raw = convert_left_i32_to_raw(self.sample_format, &left);
        self.core.encode_raw_i32(&mut self.writer, None, &raw)
    }

    fn finalize(&mut self) -> CodecResult<AudioStreamInfo> {
        self.core.finalize(&mut self.writer, None)
    }
}

/// ハイブリッド `.wv` ＋ `.wvc` 補正ストリーム同時生成エンコーダです。
pub struct WavPackHybridPairEncoder<W, C> {
    wv_writer: W,
    wvc_writer: C,
    core: WavPackEncoderCore,
    sample_format: WavPackSampleFormat,
}

impl<W: CodecWriteSeek, C: CodecWriteSeek> WavPackHybridPairEncoder<W, C> {
    /// `.wv` と `.wvc` の同時出力エンコーダを開きます。
    pub fn create(
        wv_writer: W,
        wvc_writer: C,
        options: &WavPackEncodeOptions,
    ) -> CodecResult<Self> {
        let core = WavPackEncoderCore::create(options)?;
        Ok(Self {
            wv_writer,
            wvc_writer,
            core,
            sample_format: options.sample_format(),
        })
    }

    /// 宣言ビット幅の右詰め生 `i32` フレームを `.wv` と `.wvc` へ同時符号化します。
    pub fn encode_i32(&mut self, interleaved_raw: &[i32]) -> CodecResult<usize> {
        self.core.encode_raw_i32(
            &mut self.wv_writer,
            Some(&mut self.wvc_writer),
            interleaved_raw,
        )
    }

    /// `f32` フレームを `.wv` と `.wvc` へ同時符号化します。
    pub fn encode_frames_f32(&mut self, interleaved: &[f32]) -> CodecResult<usize> {
        if matches!(self.sample_format, WavPackSampleFormat::Float32) {
            let clean: Vec<f32> = interleaved.iter().copied().map(sanitize_f32).collect();
            self.core
                .encode_raw_f32(&mut self.wv_writer, Some(&mut self.wvc_writer), &clean)
        } else {
            self.core
                .encode_raw_f32(&mut self.wv_writer, Some(&mut self.wvc_writer), interleaved)
        }
    }

    /// 双方のストリームを確定して `AudioStreamInfo` を返します。
    pub fn finalize(&mut self) -> CodecResult<AudioStreamInfo> {
        self.core
            .finalize(&mut self.wv_writer, Some(&mut self.wvc_writer))
    }

    /// 内部ライターペアを取り出します。
    pub fn into_inner(self) -> (W, C) {
        (self.wv_writer, self.wvc_writer)
    }
}
