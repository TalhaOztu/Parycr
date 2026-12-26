use std::error::Error;
use std::fmt;

use parycr_protocol::VideoCodec;

/// Errors returned during decoder probing, initialization, or frame decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecoderError {
    /// The requested video codec is not supported by the selected backend.
    UnsupportedCodec(VideoCodec),
    /// A requested hardware or software backend is not available on this host.
    BackendUnavailable(String),
    /// Backend initialization or runtime configuration failed.
    InitFailed(String),
    /// Decoding an encoded packet failed.
    DecodeFailed(String),
    /// Input bitstream or raw fallback packet is malformed or truncated.
    InvalidBitstream(String),
    /// Frame dimensions are zero, exceed safe limits, or mismatch plane sizes.
    InvalidDimensions { width: u32, height: u32 },
}

impl fmt::Display for DecoderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedCodec(codec) => write!(f, "unsupported video codec: {codec}"),
            Self::BackendUnavailable(detail) => write!(f, "decoder backend unavailable: {detail}"),
            Self::InitFailed(detail) => write!(f, "decoder initialization failed: {detail}"),
            Self::DecodeFailed(detail) => write!(f, "video decode failed: {detail}"),
            Self::InvalidBitstream(detail) => write!(f, "invalid bitstream: {detail}"),
            Self::InvalidDimensions { width, height } => {
                write!(f, "invalid frame dimensions: {width}x{height}")
            }
        }
    }
}

impl Error for DecoderError {}
