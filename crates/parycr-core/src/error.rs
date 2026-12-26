use std::error::Error;
use std::fmt;
use std::io;

use parycr_adb::AdbError;
use parycr_audio::AudioError;
use parycr_control::ControlError;
use parycr_decoder::DecoderError;
use parycr_protocol::ProtocolError;
use parycr_render::RenderError;

/// Unified error type returned by `parycr-core` session management.
#[derive(Debug)]
pub enum CoreError {
    Protocol(ProtocolError),
    Adb(AdbError),
    Decoder(DecoderError),
    Audio(AudioError),
    Render(RenderError),
    Control(ControlError),
    InvalidConfig(String),
    Disconnected(&'static str),
    Io(io::Error),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(err) => write!(f, "protocol error: {err}"),
            Self::Adb(err) => write!(f, "adb error: {err}"),
            Self::Decoder(err) => write!(f, "decoder error: {err}"),
            Self::Audio(err) => write!(f, "audio error: {err}"),
            Self::Render(err) => write!(f, "render error: {err}"),
            Self::Control(err) => write!(f, "control error: {err}"),
            Self::InvalidConfig(msg) => write!(f, "invalid session config: {msg}"),
            Self::Disconnected(ch) => write!(f, "channel disconnected: {ch}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl Error for CoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Protocol(e) => Some(e),
            Self::Adb(e) => Some(e),
            Self::Decoder(e) => Some(e),
            Self::Audio(e) => Some(e),
            Self::Render(e) => Some(e),
            Self::Control(e) => Some(e),
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<ProtocolError> for CoreError {
    fn from(err: ProtocolError) -> Self {
        Self::Protocol(err)
    }
}

impl From<AdbError> for CoreError {
    fn from(err: AdbError) -> Self {
        Self::Adb(err)
    }
}

impl From<DecoderError> for CoreError {
    fn from(err: DecoderError) -> Self {
        Self::Decoder(err)
    }
}

impl From<AudioError> for CoreError {
    fn from(err: AudioError) -> Self {
        Self::Audio(err)
    }
}

impl From<RenderError> for CoreError {
    fn from(err: RenderError) -> Self {
        Self::Render(err)
    }
}

impl From<ControlError> for CoreError {
    fn from(err: ControlError) -> Self {
        Self::Control(err)
    }
}

impl From<io::Error> for CoreError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}
