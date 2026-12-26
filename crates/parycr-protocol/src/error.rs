use std::error::Error;
use std::fmt;
use std::io;

/// Errors produced when encoding or decoding `parycr` wire protocol v1 messages.
#[derive(Debug)]
pub enum ProtocolError {
    /// Handshake magic did not match `PROTOCOL_MAGIC` (`"PRCR"`).
    InvalidMagic(u32),
    /// Handshake protocol version is not supported.
    UnsupportedVersion(u16),
    /// Unknown message discriminant tag.
    UnknownTag(u8),
    /// Encoded integer value is not valid for the target enum field.
    InvalidEnumValue { field: &'static str, value: u32 },
    /// Frame or string length exceeds the protocol safety limit.
    PayloadTooLarge { len: usize, max: usize },
    /// Buffer ended before a complete message could be decoded.
    TruncatedFrame,
    /// String payload was not valid UTF-8.
    InvalidUtf8,
    /// Underlying stream I/O error.
    Io(io::Error),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic(m) => write!(f, "invalid protocol magic: 0x{m:08x}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported protocol version: {v}"),
            Self::UnknownTag(t) => write!(f, "unknown protocol message tag: 0x{t:02x}"),
            Self::InvalidEnumValue { field, value } => {
                write!(f, "invalid value {value} for enum field '{field}'")
            }
            Self::PayloadTooLarge { len, max } => {
                write!(f, "payload length {len} exceeds maximum {max}")
            }
            Self::TruncatedFrame => f.write_str("truncated protocol frame"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 in protocol string"),
            Self::Io(err) => write!(f, "protocol I/O error: {err}"),
        }
    }
}

impl Error for ProtocolError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for ProtocolError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}
