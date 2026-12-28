//! Xiph.Org Vorbis I 仕様準拠 Ogg Vorbis ストリーミングエンコーダ公開ラッパです。

use crate::error::CodecResult;
use crate::io::CodecWrite;
use crate::ogg::OggMuxer;
use crate::traits::AudioEncoder;
use crate::types::AudioStreamInfo;
use crate::vorbis::comment::VorbisComment;
use crate::vorbis::enc_types::VorbisEncodeOptions;
use crate::vorbis::header::VorbisIdentHeader;
use crate::vorbis::ogg_encoder_core::OggVorbisEncoderCore;

/// Xiph.Org Vorbis I 仕様準拠の Ogg Vorbis I ストリーミングエンコーダです。
pub struct OggVorbisEncoder<W> {
    muxer: OggMuxer<W>,
    core: OggVorbisEncoderCore,
}

/// `OggVorbisEncoder<W>` の短縮型エイリアスです。
pub type VorbisEncoder<W> = OggVorbisEncoder<W>;

impl<W: CodecWrite> OggVorbisEncoder<W> {
    /// 指定ライター・サンプルレート・チャンネル数・オプションでエンコーダを構築します。
    pub fn create(
        mut writer: W,
        sample_rate: u32,
        channels: u16,
        options: &VorbisEncodeOptions,
    ) -> CodecResult<Self> {
        let (core, mux_opts, next_seq, hdr_pages, hdr_packets, hdr_bytes) =
            OggVorbisEncoderCore::create(&mut writer, sample_rate, channels, options)?;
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

    /// 書き出した Vorbis Identification ヘッダ情報を返します。
    pub const fn ident_header(&self) -> &VorbisIdentHeader {
        &self.core.ident
    }

    /// 書き出した Vorbis Comment メタデータを返します。
    pub const fn comments(&self) -> &VorbisComment {
        &self.core.comments
    }

    /// これまで送出した短ブロック（Mode 0 / 固定ブロック）数を返します。
    pub const fn short_blocks_emitted(&self) -> u64 {
        self.core.short_blocks_emitted
    }

    /// これまで送出した長ブロック（Mode 1）数を返します。
    pub const fn long_blocks_emitted(&self) -> u64 {
        self.core.long_blocks_emitted
    }

    /// エンコーダを消費して内部のライターを取り出します。
    pub fn into_inner(self) -> W {
        self.muxer.into_inner()
    }
}

impl<W: CodecWrite> AudioEncoder for OggVorbisEncoder<W> {
    fn stream_info(&self) -> &AudioStreamInfo {
        &self.core.info
    }

    fn written_frames(&self) -> u64 {
        self.core.written_frames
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
