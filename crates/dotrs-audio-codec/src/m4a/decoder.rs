//! ISO BMFF / M4A（`.m4a`）音声トラック抽出・ALAC ストリーミングデコーダ公開ラッパです。

use crate::alac::AlacConfig;
use crate::error::CodecResult;
use crate::io::CodecReadSeek;
use crate::m4a::boxes::M4aTrackInfo;
use crate::m4a::decoder_core::M4aDecoderCore;
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::AudioStreamInfo;

/// ISO BMFF / M4A 音声トラック抽出・ALAC ストリーミングデコーダです。
pub struct M4aDecoder<R> {
    reader: R,
    core: M4aDecoderCore,
}

impl<R: CodecReadSeek> M4aDecoder<R> {
    /// 最初の対応 ALAC 音声トラックを開きます。
    pub fn open(mut reader: R, quota: &CodecQuota) -> CodecResult<Self> {
        let core = M4aDecoderCore::open_track(&mut reader, None, quota)?;
        Ok(Self { reader, core })
    }

    /// 指定した音声トラック番号（0-based、`soun` トラック内連番）を開きます。
    pub fn open_track(
        mut reader: R,
        audio_track_index: usize,
        quota: &CodecQuota,
    ) -> CodecResult<Self> {
        let core = M4aDecoderCore::open_track(&mut reader, Some(audio_track_index), quota)?;
        Ok(Self { reader, core })
    }

    /// 選択中トラックの `AlacConfig` を返します。
    pub const fn alac_config(&self) -> &AlacConfig {
        &self.core.alac_config
    }

    /// 選択中トラックのメタ情報を返します。
    pub const fn track_info(&self) -> &M4aTrackInfo {
        &self.core.track_info
    }

    /// ファイル内で検出された全音声トラック情報一覧を返します。
    pub fn tracks(&self) -> &[M4aTrackInfo] {
        self.core.tracks()
    }

    /// 宣言ビット深度の右詰め符号付き生 `i32` へ直接可逆復号します。
    pub fn decode_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core.decode_raw_i32(&mut self.reader, out_interleaved)
    }

    /// 内部リーダーを取り出します。
    pub fn into_inner(self) -> R {
        self.reader
    }
}

impl<R: CodecReadSeek> AudioDecoder for M4aDecoder<R> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.core.info
    }

    fn position_frames(&self) -> u64 {
        self.core.position_frames()
    }

    fn remaining_frames(&self) -> Option<u64> {
        self.core.remaining_frames()
    }

    fn is_finished(&self) -> bool {
        self.core.is_finished()
    }

    fn decode_frames_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        self.core
            .decode_frames_f32(&mut self.reader, out_interleaved)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        self.core
            .decode_frames_i16(&mut self.reader, out_interleaved)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core
            .decode_frames_i32(&mut self.reader, out_interleaved)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        self.core
            .decode_frames_f64(&mut self.reader, out_interleaved)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        self.core.seek_to_frame(&mut self.reader, target_frame)
    }
}
