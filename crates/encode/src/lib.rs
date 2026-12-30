//! Hardware video encoding. NVIDIA, AMD and Intel drivers all provide Media
//! Foundation encoders, so one code path covers every vendor.

mod mft;

pub use mft::{EncodedFrame, VideoEncoder, VideoSettings};

#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("this GPU has no hardware encoder for the chosen codec")]
    NoEncoder,
    #[error("the encoder rejected {step}: {source}")]
    Rejected {
        step: &'static str,
        source: slipstream_win::Error,
    },
    #[error("the encoder failed: {0}")]
    Failed(#[from] slipstream_win::Error),
    #[error("the encoder stopped responding")]
    Timeout,
    #[error("the encoder is not ready for another frame")]
    Busy,
    #[error("the frame does not match the encoder's size")]
    WrongSize,
}
