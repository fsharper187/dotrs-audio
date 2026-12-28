//! RFC 7845 Ogg Opus ストリーミングエンコーダ（`OggOpusEncoder<W>` 公開ラッパ）です。

use crate::error::CodecResult;
use crate::io::CodecWrite;
use crate::ogg::OggMuxer;
use crate::opus::enc_types::OggOpusEncodeOptions;
use crate::opus::header::{OpusHead, OpusTags};
use crate::opus::ogg_encoder_core::OggOpusEncoderCore;
use crate::quota::CodecQuota;
use crate::traits::AudioEncoder;
use crate::types::AudioStreamInfo;

/// RFC 7845 / RFC 6716 準拠の Ogg Opus ストリーミングエンコーダです。
///
/// `OggMuxer<W>` を内部保持し、`OpusHead` BOS 単独ページ・`OpusTags` 独立ページ・
/// `pre_skip` 先頭遅延補償・サンプル精度 EOS `granule_position` トリムを一貫管理します。
pub struct OggOpusEncoder<W> {
    muxer: OggMuxer<W>,
    core: OggOpusEncoderCore,
}

impl<W: CodecWrite> OggOpusEncoder<W> {
    /// 指定ライター・入力サンプルレート・チャンネル数・オプション・クォータで構築します。
    pub fn create(
        mut writer: W,
        sample_rate: u32,
        channels: u16,
        options: OggOpusEncodeOptions,
        quota: CodecQuota,
    ) -> CodecResult<Self> {
        // 先頭ヘッダページ群（OpusHead, OpusTags）を core::create で書き出し、正確なページ連番から継続
        let (core, mux_opts, next_seq, hdr_pages, hdr_packets, hdr_bytes) =
            OggOpusEncoderCore::create(&mut writer, sample_rate, channels, &options, quota)?;
        let muxer = OggMuxer::resume_after_headers(
            writer,
            mux_opts,
            next_seq,
            hdr_pages,
            hdr_packets,
            hdr_bytes,
        );
        Ok(Self { muxer, core })
    }

    /// 既定クォータで構築します。
    pub fn create_default(
        writer: W,
        sample_rate: u32,
        channels: u16,
        options: OggOpusEncodeOptions,
    ) -> CodecResult<Self> {
        Self::create(writer, sample_rate, channels, options, CodecQuota::new())
    }

    /// 書き出した `OpusHead` 情報を返します。
    pub const fn opus_head(&self) -> &OpusHead {
        &self.core.head
    }

    /// 書き出した `OpusTags` 情報を返します。
    pub const fn opus_tags(&self) -> &OpusTags {
        &self.core.tags
    }

    /// エンコーダを消費して内部ライターを取り出します。
    pub fn into_inner(self) -> W {
        self.muxer.into_inner()
    }
}

impl<W: CodecWrite> AudioEncoder for OggOpusEncoder<W> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.core.info
    }

    fn written_frames(&self) -> u64 {
        self.core.written_frames_in
    }

    fn is_finalized(&self) -> bool {
        self.core.finalized
    }

    fn encode_frames_f32(&mut self, interleaved: &[f32]) -> CodecResult<usize> {
        self.core.encode_frames_f32(&mut self.muxer, interleaved)
    }

    fn encode_frames_i16(&mut self, interleaved: &[i16]) -> CodecResult<usize> {
        self.core.encode_frames_i16(&mut self.muxer, interleaved)
    }

    fn encode_frames_i32(&mut self, interleaved: &[i32]) -> CodecResult<usize> {
        self.core.encode_frames_i32(&mut self.muxer, interleaved)
    }

    fn encode_frames_f64(&mut self, interleaved: &[f64]) -> CodecResult<usize> {
        self.core.encode_frames_f64(&mut self.muxer, interleaved)
    }

    fn finalize(&mut self) -> CodecResult<AudioStreamInfo> {
        self.core.finalize(&mut self.muxer)
    }
}
