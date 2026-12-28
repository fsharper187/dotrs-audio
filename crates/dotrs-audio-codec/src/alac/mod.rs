//! ALAC（Apple Lossless Audio Codec）可逆コーデックコアモジュールです。

pub use bitstream::{AlacBitReader, AlacBitWriter};
pub use cookie::validate_alac_config;
pub use dp::sign_extend;
pub use matrix::{combine_shifted_lsb, mix_stereo_pair, split_shifted_lsb, unmix_stereo_pair};
pub use packet_dec::AlacPacketDecoder;
pub use packet_enc::AlacPacketEncoder;
pub use types::{
    ALAC_CHANNEL_LAYOUT_INFO_BYTES, ALAC_DEFAULT_FRAME_LENGTH, ALAC_DEFAULT_KB,
    ALAC_DEFAULT_MAX_RUN, ALAC_DEFAULT_MB, ALAC_DEFAULT_PB, ALAC_MAX_CHANNELS,
    ALAC_MAX_FRAME_LENGTH, ALAC_SPECIFIC_CONFIG_BYTES, AlacChannelLayoutTag, AlacChannelOrder,
    AlacConfig, AlacEncodeOptions, standard_slot_to_pcm,
};

pub mod ag;
pub mod bitstream;
pub mod cookie;
pub mod dp;
pub mod matrix;
pub mod packet_dec;
pub mod packet_enc;
pub mod types;
