use crate::error::{CodecError, CodecErrorKind, CodecResult};

/// 不正ヘッダによる巨大確保・チャンク洪水・DoS を防止するコーデック上限設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CodecQuota {
    max_sample_rate: u32,
    max_channels: u16,
    max_frames: u64,
    max_decode_alloc_bytes: usize,
    max_memory_encode_bytes: usize,
    max_stream_bytes: u64,
    max_chunks: usize,
    max_metadata_bytes: usize,
    max_block_align: usize,
}

impl Default for CodecQuota {
    fn default() -> Self {
        Self::new()
    }
}

impl CodecQuota {
    /// 既定の上限設定（384 kHz / 32ch / 256 MiB / 4,096 チャンク）で構築します。
    pub const fn new() -> Self {
        Self {
            max_sample_rate: 384_000,
            max_channels: 32,
            max_frames: 1_073_741_824,
            max_decode_alloc_bytes: 268_435_456,
            max_memory_encode_bytes: 268_435_456,
            max_stream_bytes: u64::MAX,
            max_chunks: 4_096,
            max_metadata_bytes: 1_048_576,
            max_block_align: 65_536,
        }
    }

    /// 最大サンプルレート（Hz）を設定します。
    pub const fn with_max_sample_rate(mut self, max_sample_rate: u32) -> Self {
        self.max_sample_rate = max_sample_rate;
        self
    }

    /// 最大チャンネル数を設定します。
    pub const fn with_max_channels(mut self, max_channels: u16) -> Self {
        self.max_channels = max_channels;
        self
    }

    /// 最大フレーム数を設定します。
    pub const fn with_max_frames(mut self, max_frames: u64) -> Self {
        self.max_frames = max_frames;
        self
    }

    /// 一括デコード時の最大メモリ確保バイト数を設定します。
    pub const fn with_max_decode_alloc_bytes(mut self, max_decode_alloc_bytes: usize) -> Self {
        self.max_decode_alloc_bytes = max_decode_alloc_bytes;
        self
    }

    /// インメモリエンコード時の最大出力バイト数を設定します。
    pub const fn with_max_memory_encode_bytes(mut self, max_memory_encode_bytes: usize) -> Self {
        self.max_memory_encode_bytes = max_memory_encode_bytes;
        self
    }

    /// 処理対象の最大ストリーム総バイト数を設定します。
    pub const fn with_max_stream_bytes(mut self, max_stream_bytes: u64) -> Self {
        self.max_stream_bytes = max_stream_bytes;
        self
    }

    /// コンテナ走査時の最大チャンク数を設定します。
    pub const fn with_max_chunks(mut self, max_chunks: usize) -> Self {
        self.max_chunks = max_chunks;
        self
    }

    /// メタデータ／拡張ヘッダチャンクの最大バイト数を設定します。
    pub const fn with_max_metadata_bytes(mut self, max_metadata_bytes: usize) -> Self {
        self.max_metadata_bytes = max_metadata_bytes;
        self
    }

    /// 許可する最大 `block_align` バイト数を設定します。
    pub const fn with_max_block_align(mut self, max_block_align: usize) -> Self {
        self.max_block_align = max_block_align;
        self
    }

    /// 最大サンプルレート（Hz）を返します。
    pub const fn max_sample_rate(&self) -> u32 {
        self.max_sample_rate
    }

    /// 最大チャンネル数を返します。
    pub const fn max_channels(&self) -> u16 {
        self.max_channels
    }

    /// 最大フレーム数を返します。
    pub const fn max_frames(&self) -> u64 {
        self.max_frames
    }

    /// 一括デコード時の最大メモリ確保バイト数を返します。
    pub const fn max_decode_alloc_bytes(&self) -> usize {
        self.max_decode_alloc_bytes
    }

    /// インメモリエンコード時の最大出力バイト数を返します。
    pub const fn max_memory_encode_bytes(&self) -> usize {
        self.max_memory_encode_bytes
    }

    /// 最大ストリーム総バイト数を返します。
    pub const fn max_stream_bytes(&self) -> u64 {
        self.max_stream_bytes
    }

    /// 最大チャンク数を返します。
    pub const fn max_chunks(&self) -> usize {
        self.max_chunks
    }

    /// 最大メタデータバイト数を返します。
    pub const fn max_metadata_bytes(&self) -> usize {
        self.max_metadata_bytes
    }

    /// 最大 `block_align` バイト数を返します。
    pub const fn max_block_align(&self) -> usize {
        self.max_block_align
    }

    /// サンプルレートが妥当かつクォータ以内かを検証します。
    pub const fn validate_sample_rate(&self, sample_rate: u32) -> CodecResult<()> {
        if sample_rate == 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidSampleRate,
                "サンプルレートは 1 以上である必要があります",
            ));
        }
        if sample_rate > self.max_sample_rate {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "サンプルレートがコーデッククォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// チャンネル数が妥当かつクォータ以内かを検証します。
    pub const fn validate_channels(&self, channels: u16) -> CodecResult<()> {
        if channels == 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidChannelCount,
                "チャンネル数は 1 以上である必要があります",
            ));
        }
        if channels > self.max_channels {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "チャンネル数がコーデッククォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// フレーム数がクォータ以内かを検証します。
    pub const fn validate_frames(&self, frames: u64) -> CodecResult<()> {
        if frames > self.max_frames {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "フレーム数がコーデッククォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// 一括デコード確保バイト数がクォータ以内かを検証します。
    pub const fn validate_decode_alloc_bytes(&self, bytes: usize) -> CodecResult<()> {
        if bytes > self.max_decode_alloc_bytes {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "一括デコードのメモリ確保サイズがクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// インメモリエンコード出力バイト数がクォータ以内かを検証します。
    pub const fn validate_memory_encode_bytes(&self, bytes: usize) -> CodecResult<()> {
        if bytes > self.max_memory_encode_bytes {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "インメモリエンコード出力サイズがクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// ストリーム総バイト数がクォータ以内かを検証します。
    pub const fn validate_stream_bytes(&self, bytes: u64) -> CodecResult<()> {
        if bytes > self.max_stream_bytes {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "ストリーム総バイト数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// チャンク走査件数がクォータ以内かを検証します。
    pub const fn validate_chunk_count(&self, count: usize) -> CodecResult<()> {
        if count > self.max_chunks {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "コンテナのチャンク数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// メタデータ／拡張チャンク長がクォータ以内かを検証します。
    pub const fn validate_metadata_bytes(&self, bytes: u64) -> CodecResult<()> {
        if bytes > (self.max_metadata_bytes as u64) {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "メタデータチャンクサイズがクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// `block_align` が 1 以上かつクォータ以内かを検証します。
    pub const fn validate_block_align(&self, block_align: u32) -> CodecResult<()> {
        if block_align == 0 {
            return Err(CodecError::new(
                CodecErrorKind::InvalidBlockAlign,
                "block_align は 1 以上である必要があります",
            ));
        }
        if (block_align as usize) > self.max_block_align {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "block_align がコーデッククォータ上限を超過しました",
            ));
        }
        Ok(())
    }
}
