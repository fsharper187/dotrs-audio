//! WavPack（`.wv` 単体 ＆ `.wv + .wvc` 補正）ストリーミングデコーダ公開ラッパです。

use crate::error::CodecResult;
use crate::io::CodecReadSeek;
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::AudioStreamInfo;
use crate::wavpack::decoder_core::WavPackDecoderCore;

/// WavPack（`.wv`）単体ストリーミングデコーダです（可逆・ハイブリッド非可逆両対応）。
pub struct WavPackDecoder<R> {
    reader: R,
    core: WavPackDecoderCore,
}

impl<R: CodecReadSeek> WavPackDecoder<R> {
    /// シーク可能リーダーから `.wv` デコーダを開きます。
    pub fn open(mut reader: R, quota: &CodecQuota) -> CodecResult<Self> {
        let core = WavPackDecoderCore::open(&mut reader, None, quota)?;
        Ok(Self { reader, core })
    }

    /// `.wv` リーダーと `.wvc` 補正リーダーをペアで開き、`WavPackCorrectionDecoder` を返します。
    pub fn open_with_correction<C: CodecReadSeek>(
        wv_reader: R,
        wvc_reader: C,
        quota: &CodecQuota,
    ) -> CodecResult<WavPackCorrectionDecoder<R, C>> {
        WavPackCorrectionDecoder::open(wv_reader, wvc_reader, quota)
    }

    /// 浮動小数点 `f32` WavPack かどうかを返します。
    pub const fn is_float(&self) -> bool {
        self.core.is_float()
    }

    /// ハイブリッドモード（`HYBRID_FLAG`）かどうかを返します。
    pub const fn is_hybrid(&self) -> bool {
        self.core.is_hybrid()
    }

    /// 宣言ビット深度の右詰め生 `i32` へ直接復号します。
    pub fn decode_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core
            .decode_raw_i32(&mut self.reader, None, out_interleaved)
    }

    /// `-0.0` や非正規化数を含む有限 `f32` ビットをそのまま復元して復号します。
    pub fn decode_raw_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        self.core
            .decode_raw_f32(&mut self.reader, None, out_interleaved)
    }

    /// 内部リーダーを取り出します。
    pub fn into_inner(self) -> R {
        self.reader
    }
}

impl<R: CodecReadSeek> AudioDecoder for WavPackDecoder<R> {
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
            .decode_frames_f32(&mut self.reader, None, out_interleaved)
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        self.core
            .decode_frames_i16(&mut self.reader, None, out_interleaved)
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core
            .decode_frames_i32(&mut self.reader, None, out_interleaved)
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        self.core
            .decode_frames_f64(&mut self.reader, None, out_interleaved)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        self.core
            .seek_to_frame(&mut self.reader, None, target_frame)
    }
}

/// WavPack ハイブリッド `.wv` ＋ `.wvc` 補正ストリーム完全可逆デコーダです。
pub struct WavPackCorrectionDecoder<R, C> {
    wv_reader: R,
    wvc_reader: C,
    core: WavPackDecoderCore,
}

impl<R: CodecReadSeek, C: CodecReadSeek> WavPackCorrectionDecoder<R, C> {
    /// `.wv` と `.wvc` のシーク可能リーダーペアから完全可逆デコーダを開きます。
    pub fn open(mut wv_reader: R, mut wvc_reader: C, quota: &CodecQuota) -> CodecResult<Self> {
        let core = WavPackDecoderCore::open(&mut wv_reader, Some(&mut wvc_reader), quota)?;
        Ok(Self {
            wv_reader,
            wvc_reader,
            core,
        })
    }

    /// 浮動小数点 `f32` WavPack かどうかを返します。
    pub const fn is_float(&self) -> bool {
        self.core.is_float()
    }

    /// ハイブリッドモードかどうかを返します。
    pub const fn is_hybrid(&self) -> bool {
        self.core.is_hybrid()
    }

    /// 補正ストリーム併用中かどうかを返します（常に `true`）。
    pub const fn has_correction(&self) -> bool {
        self.core.has_correction()
    }

    /// 宣言ビット深度の右詰め生 `i32` へ完全可逆復号します。
    pub fn decode_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core.decode_raw_i32(
            &mut self.wv_reader,
            Some(&mut self.wvc_reader),
            out_interleaved,
        )
    }

    /// 生の有限 IEEE `f32` ビットをそのまま復元して復号します。
    pub fn decode_raw_f32(&mut self, out_interleaved: &mut [f32]) -> CodecResult<usize> {
        self.core.decode_raw_f32(
            &mut self.wv_reader,
            Some(&mut self.wvc_reader),
            out_interleaved,
        )
    }

    /// 内部リーダーペアを取り出します。
    pub fn into_inner(self) -> (R, C) {
        (self.wv_reader, self.wvc_reader)
    }
}

impl<R: CodecReadSeek, C: CodecReadSeek> AudioDecoder for WavPackCorrectionDecoder<R, C> {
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
        self.core.decode_frames_f32(
            &mut self.wv_reader,
            Some(&mut self.wvc_reader),
            out_interleaved,
        )
    }

    fn decode_frames_i16(&mut self, out_interleaved: &mut [i16]) -> CodecResult<usize> {
        self.core.decode_frames_i16(
            &mut self.wv_reader,
            Some(&mut self.wvc_reader),
            out_interleaved,
        )
    }

    fn decode_frames_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core.decode_frames_i32(
            &mut self.wv_reader,
            Some(&mut self.wvc_reader),
            out_interleaved,
        )
    }

    fn decode_frames_f64(&mut self, out_interleaved: &mut [f64]) -> CodecResult<usize> {
        self.core.decode_frames_f64(
            &mut self.wv_reader,
            Some(&mut self.wvc_reader),
            out_interleaved,
        )
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> CodecResult<u64> {
        self.core.seek_to_frame(
            &mut self.wv_reader,
            Some(&mut self.wvc_reader),
            target_frame,
        )
    }
}
