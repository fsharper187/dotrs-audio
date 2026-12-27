#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub use error::{CodecError, CodecErrorKind, CodecResult};
pub use io::{
    CodecRead, CodecReadSeek, CodecSeek, CodecWrite, CodecWriteSeek, SliceReader, VecWriter,
};
#[cfg(feature = "fs")]
pub use io::{FileReader, FileWriter};
pub use probe::{
    GUID_W64_RIFF, GUID_W64_WAVE, decode_bytes_to_f32, decode_bytes_to_f64, decode_bytes_to_i16,
    decode_bytes_to_i32, open_decoder, open_decoder_from_bytes, probe_bytes, probe_container,
    probe_stream,
};
#[cfg(feature = "fs")]
pub use probe::{decode_file_to_f32, open_decoder_from_file, probe_file};
pub use quota::CodecQuota;
pub use traits::{
    AudioDecoder, AudioEncoder, decode_all_f32, decode_all_f64, decode_all_i16, decode_all_i32,
};
pub use types::{
    AudioStreamInfo, ContainerFormat, WavContainerMode, WavEncodeOptions, WaveSampleEncoding,
};
#[cfg(feature = "wav")]
pub use wav::{
    DEFAULT_IMA_ADPCM_SAMPLES_PER_BLOCK, DEFAULT_MS_ADPCM_COEFFS,
    DEFAULT_MS_ADPCM_SAMPLES_PER_BLOCK, WavDecoder, WavEncoder, alaw_decode_i16, alaw_encode_i16,
    encode_wav_bytes_f32, encode_wav_bytes_f64, encode_wav_bytes_i16, encode_wav_bytes_i32,
    mulaw_decode_i16, mulaw_encode_i16,
};
#[cfg(all(feature = "wav", feature = "fs"))]
pub use wav::{write_wav_file_f32, write_wav_file_f64, write_wav_file_i16, write_wav_file_i32};

pub mod error;
pub mod io;
pub mod probe;
pub mod quota;
pub mod traits;
pub mod types;
#[cfg(feature = "wav")]
pub mod wav;
