use std::fmt;
use std::io::{Read, Write};
use std::str::FromStr;

use crate::error::ProtocolError;

/// Magic header identifying a `parycr` stream (`"PRCR"` in ASCII).
pub const PROTOCOL_MAGIC: u32 = 0x5052_4352;
/// Wire protocol version locked for v1 host/server interoperability.
pub const PROTOCOL_VERSION: u16 = 1;
/// Size in bytes of the fixed big-endian handshake prefix before `device_name`.
pub const HANDSHAKE_FIXED_LEN: usize = 32;
/// Maximum allowed UTF-8 byte length for the device name field.
pub const MAX_DEVICE_NAME_LEN: usize = 128;

/// Negotiated video codec on the video stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VideoCodec {
    H264 = 1,
    H265 = 2,
    Av1 = 3,
}

impl VideoCodec {
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            1 => Ok(Self::H264),
            2 => Ok(Self::H265),
            3 => Ok(Self::Av1),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "video_codec",
                value: value as u32,
            }),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::H265 => "h265",
            Self::Av1 => "av1",
        }
    }
}

impl fmt::Display for VideoCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for VideoCodec {
    type Err = ProtocolError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "h264" | "avc" => Ok(Self::H264),
            "h265" | "hevc" => Ok(Self::H265),
            "av1" => Ok(Self::Av1),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "video_codec",
                value: u32::MAX,
            }),
        }
    }
}

/// Android `MediaCodecInfo.EncoderCapabilities` bitrate control mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BitrateMode {
    Vbr = 0,
    Cbr = 1,
    Cq = 2,
}

impl BitrateMode {
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            0 => Ok(Self::Vbr),
            1 => Ok(Self::Cbr),
            2 => Ok(Self::Cq),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "bitrate_mode",
                value: value as u32,
            }),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vbr => "vbr",
            Self::Cbr => "cbr",
            Self::Cq => "cq",
        }
    }
}

impl fmt::Display for BitrateMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BitrateMode {
    type Err = ProtocolError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "vbr" => Ok(Self::Vbr),
            "cbr" => Ok(Self::Cbr),
            "cq" => Ok(Self::Cq),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "bitrate_mode",
                value: u32::MAX,
            }),
        }
    }
}

/// Negotiated audio codec on the dedicated audio stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AudioCodec {
    None = 0,
    Opus = 1,
}

impl AudioCodec {
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::Opus),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "audio_codec",
                value: value as u32,
            }),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Opus => "opus",
        }
    }
}

impl fmt::Display for AudioCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AudioCodec {
    type Err = ProtocolError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "none" | "off" => Ok(Self::None),
            "opus" => Ok(Self::Opus),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "audio_codec",
                value: u32::MAX,
            }),
        }
    }
}

/// Explicit YUV color matrix signaled to the GPU shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ColorMatrix {
    Bt709 = 1,
    Bt601 = 2,
}

impl ColorMatrix {
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            1 => Ok(Self::Bt709),
            2 => Ok(Self::Bt601),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "color_matrix",
                value: value as u32,
            }),
        }
    }
}

/// Explicit YUV quantization range signaled to the GPU shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ColorRange {
    Limited = 0,
    Full = 1,
}

impl ColorRange {
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            0 => Ok(Self::Limited),
            1 => Ok(Self::Full),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "color_range",
                value: value as u32,
            }),
        }
    }
}

/// Bitmask flags exchanged in [`SessionHandshake`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HandshakeFlags(pub u16);

impl HandshakeFlags {
    pub const AUDIO_ENABLED: u16 = 1 << 0;
    pub const CONTROL_ENABLED: u16 = 1 << 1;
    pub const COLORIMETRY_VALID: u16 = 1 << 2;
    pub const LOW_LATENCY: u16 = 1 << 3;

    pub const fn contains(self, bit: u16) -> bool {
        (self.0 & bit) != 0
    }

    pub const fn with(self, bit: u16) -> Self {
        Self(self.0 | bit)
    }

    pub const fn audio_enabled(self) -> bool {
        self.contains(Self::AUDIO_ENABLED)
    }

    pub const fn control_enabled(self) -> bool {
        self.contains(Self::CONTROL_ENABLED)
    }

    pub const fn colorimetry_valid(self) -> bool {
        self.contains(Self::COLORIMETRY_VALID)
    }

    pub const fn low_latency(self) -> bool {
        self.contains(Self::LOW_LATENCY)
    }
}

/// Session negotiation header sent once by the Android server on the video socket.
///
/// Layout (32-byte fixed prefix, big-endian, followed by `name_len` UTF-8 bytes):
/// - `0..4`: `magic: u32` (`0x5052_4352`)
/// - `4..6`: `version: u16` (`1`)
/// - `6..8`: `flags: u16`
/// - `8`: `video_codec: u8`
/// - `9`: `color_matrix: u8`
/// - `10`: `color_range: u8`
/// - `11`: `audio_codec: u8`
/// - `12..16`: `width: u32`
/// - `16..20`: `height: u32`
/// - `20..22`: `max_fps: u16`
/// - `22`: `audio_channels: u8`
/// - `23`: `audio_frame_ms: u8`
/// - `24..28`: `audio_sample_rate: u32`
/// - `28..30`: `reserved: u16` (`0`)
/// - `30..32`: `name_len: u16`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHandshake {
    pub flags: HandshakeFlags,
    pub video_codec: VideoCodec,
    pub color_matrix: ColorMatrix,
    pub color_range: ColorRange,
    pub audio_codec: AudioCodec,
    pub width: u32,
    pub height: u32,
    pub max_fps: u16,
    pub audio_channels: u8,
    pub audio_frame_ms: u8,
    pub audio_sample_rate: u32,
    pub device_name: String,
}

impl SessionHandshake {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let name_bytes = self.device_name.as_bytes();
        if name_bytes.len() > MAX_DEVICE_NAME_LEN {
            return Err(ProtocolError::PayloadTooLarge {
                len: name_bytes.len(),
                max: MAX_DEVICE_NAME_LEN,
            });
        }
        let mut buf = Vec::with_capacity(HANDSHAKE_FIXED_LEN + name_bytes.len());
        buf.extend_from_slice(&PROTOCOL_MAGIC.to_be_bytes());
        buf.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
        buf.extend_from_slice(&self.flags.0.to_be_bytes());
        buf.push(self.video_codec.to_u8());
        buf.push(self.color_matrix.to_u8());
        buf.push(self.color_range.to_u8());
        buf.push(self.audio_codec.to_u8());
        buf.extend_from_slice(&self.width.to_be_bytes());
        buf.extend_from_slice(&self.height.to_be_bytes());
        buf.extend_from_slice(&self.max_fps.to_be_bytes());
        buf.push(self.audio_channels);
        buf.push(self.audio_frame_ms);
        buf.extend_from_slice(&self.audio_sample_rate.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&(name_bytes.len() as u16).to_be_bytes());
        buf.extend_from_slice(name_bytes);
        Ok(buf)
    }

    pub fn write_to<W: Write>(&self, writer: &mut W) -> Result<(), ProtocolError> {
        let encoded = self.encode()?;
        writer.write_all(&encoded)?;
        Ok(())
    }

    pub fn read_from<R: Read>(reader: &mut R) -> Result<Self, ProtocolError> {
        let mut fixed = [0u8; HANDSHAKE_FIXED_LEN];
        read_exact_or_truncated(reader, &mut fixed)?;

        let magic = u32::from_be_bytes([fixed[0], fixed[1], fixed[2], fixed[3]]);
        if magic != PROTOCOL_MAGIC {
            return Err(ProtocolError::InvalidMagic(magic));
        }

        let version = u16::from_be_bytes([fixed[4], fixed[5]]);
        if version != PROTOCOL_VERSION {
            return Err(ProtocolError::UnsupportedVersion(version));
        }

        let flags = HandshakeFlags(u16::from_be_bytes([fixed[6], fixed[7]]));
        let video_codec = VideoCodec::from_u8(fixed[8])?;
        let color_matrix = ColorMatrix::from_u8(fixed[9])?;
        let color_range = ColorRange::from_u8(fixed[10])?;
        let audio_codec = AudioCodec::from_u8(fixed[11])?;
        let width = u32::from_be_bytes([fixed[12], fixed[13], fixed[14], fixed[15]]);
        let height = u32::from_be_bytes([fixed[16], fixed[17], fixed[18], fixed[19]]);
        let max_fps = u16::from_be_bytes([fixed[20], fixed[21]]);
        let audio_channels = fixed[22];
        let audio_frame_ms = fixed[23];
        let audio_sample_rate = u32::from_be_bytes([fixed[24], fixed[25], fixed[26], fixed[27]]);
        // fixed[28..30] reserved
        let name_len = u16::from_be_bytes([fixed[30], fixed[31]]) as usize;
        if name_len > MAX_DEVICE_NAME_LEN {
            return Err(ProtocolError::PayloadTooLarge {
                len: name_len,
                max: MAX_DEVICE_NAME_LEN,
            });
        }

        let mut name_bytes = vec![0u8; name_len];
        read_exact_or_truncated(reader, &mut name_bytes)?;
        let device_name = String::from_utf8(name_bytes).map_err(|_| ProtocolError::InvalidUtf8)?;

        Ok(Self {
            flags,
            video_codec,
            color_matrix,
            color_range,
            audio_codec,
            width,
            height,
            max_fps,
            audio_channels,
            audio_frame_ms,
            audio_sample_rate,
            device_name,
        })
    }
}

pub(crate) fn read_exact_or_truncated<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
) -> Result<(), ProtocolError> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
            Err(ProtocolError::TruncatedFrame)
        }
        Err(err) => Err(ProtocolError::Io(err)),
    }
}
