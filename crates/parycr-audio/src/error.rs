use std::error::Error;
use std::fmt;
use std::io;

/// Errors produced by Opus decoding, configuration validation, or audio output.
#[derive(Debug)]
pub enum AudioError {
    /// `libopus` could not be loaded at runtime when native decoding was required.
    DecoderUnavailable,
    /// `libopus` returned a negative error code while decoding or initializing.
    DecodeFailed(i32),
    /// Supplied sample rate, channel count, or buffering parameters are invalid.
    InvalidConfig,
    /// No usable audio output backend could be opened on this host.
    OutputUnavailable,
    /// Writing PCM frames to the active audio backend failed.
    OutputWriteFailed(String),
    /// Underlying OS I/O error.
    Io(io::Error),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DecoderUnavailable => f.write_str("libopus decoder library is unavailable"),
            Self::DecodeFailed(code) => write!(f, "libopus decode failed (error code {code})"),
            Self::InvalidConfig => f.write_str("invalid audio configuration"),
            Self::OutputUnavailable => f.write_str("no audio output backend is available"),
            Self::OutputWriteFailed(msg) => write!(f, "audio output write failed: {msg}"),
            Self::Io(err) => write!(f, "audio I/O error: {err}"),
        }
    }
}

impl Error for AudioError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for AudioError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}
