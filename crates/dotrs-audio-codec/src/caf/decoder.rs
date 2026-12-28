//! Apple Core Audio Format（`.caf`）ストリーミングデコーダ公開ラッパです。

use alloc::string::String;

use crate::alac::AlacConfig;
use crate::caf::decoder_core::CafDecoderCore;
use crate::error::CodecResult;
use crate::io::CodecReadSeek;
use crate::quota::CodecQuota;
use crate::traits::AudioDecoder;
use crate::types::AudioStreamInfo;

/// Apple Core Audio Format（`.caf`）ストリーミングデコーダ（ALAC & LPCM 対応）です。
pub struct CafDecoder<R> {
    reader: R,
    core: CafDecoderCore,
}

impl<R: CodecReadSeek> CafDecoder<R> {
    /// シーク可能リーダーから CAF デコーダを開きます。
    pub fn open(mut reader: R, quota: &CodecQuota) -> CodecResult<Self> {
        let core = CafDecoderCore::open(&mut reader, quota)?;
        Ok(Self { reader, core })
    }

    /// ALAC 符号化時の `AlacConfig` を返します（LPCM 時は `None`）。
    pub const fn alac_config(&self) -> Option<&AlacConfig> {
        self.core.alac_config()
    }

    /// CAF `info` チャンクの Key-Value エントリ一覧を返します。
    pub fn info_entries(&self) -> &[(String, String)] {
        &self.core.info_entries
    }

    /// CAF `chan` レイアウトタグを返します（存在時）。
    pub const fn channel_layout_tag(&self) -> Option<u32> {
        self.core.channel_layout_tag
    }

    /// ALAC 時は宣言ビット深度の右詰め符号付き生 `i32`（LPCM 時は左詰め `i32`）へ直接復号します。
    pub fn decode_i32(&mut self, out_interleaved: &mut [i32]) -> CodecResult<usize> {
        self.core.decode_raw_i32(&mut self.reader, out_interleaved)
    }

    /// 内部リーダーを取り出します。
    pub fn into_inner(self) -> R {
        self.reader
    }
}

impl<R: CodecReadSeek> AudioDecoder for CafDecoder<R> {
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
