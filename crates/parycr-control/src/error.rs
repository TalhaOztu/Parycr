use std::error::Error;
use std::fmt;
use std::io;

use parycr_protocol::ProtocolError;

/// Errors produced by host input mapping or clipboard synchronization.
#[derive(Debug)]
pub enum ControlError {
    /// No supported clipboard backend is available in the current environment.
    ClipboardUnavailable,
    /// The clipboard backend failed while reading or writing text.
    ClipboardFailed(String),
    /// A viewport geometry or pointer coordinate was invalid (non-finite or degenerate).
    InvalidCoordinate,
    /// Wire-protocol validation or encoding error.
    Protocol(ProtocolError),
    /// Underlying operating-system I/O error.
    Io(io::Error),
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClipboardUnavailable => f.write_str("clipboard backend unavailable"),
            Self::ClipboardFailed(msg) => write!(f, "clipboard operation failed: {msg}"),
            Self::InvalidCoordinate => f.write_str("invalid viewport or pointer coordinate"),
            Self::Protocol(err) => write!(f, "control protocol error: {err}"),
            Self::Io(err) => write!(f, "control I/O error: {err}"),
        }
    }
}

impl Error for ControlError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Protocol(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::ClipboardUnavailable | Self::ClipboardFailed(_) | Self::InvalidCoordinate => None,
        }
    }
}

impl From<ProtocolError> for ControlError {
    fn from(err: ProtocolError) -> Self {
        Self::Protocol(err)
    }
}

impl From<io::Error> for ControlError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}
