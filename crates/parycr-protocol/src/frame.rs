use std::io::{Read, Write};

use crate::error::ProtocolError;
use crate::handshake::read_exact_or_truncated;

/// Fixed 16-byte aligned big-endian header preceding every video or audio packet.
pub const MEDIA_HEADER_LEN: usize = 16;
/// Sanity limit for a single encoded video packet (16 MiB).
pub const MAX_VIDEO_PACKET_LEN: usize = 16 * 1024 * 1024;
/// Sanity limit for a single encoded audio packet (64 KiB).
pub const MAX_AUDIO_PACKET_LEN: usize = 64 * 1024;

/// Bitmask flags describing a media packet payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PacketFlags(pub u16);

impl PacketFlags {
    pub const CONFIG: u16 = 1 << 0;
    pub const KEY_FRAME: u16 = 1 << 1;
    pub const SESSION_CHANGE: u16 = 1 << 2;
    pub const DISCONTINUITY: u16 = 1 << 3;
    pub const END_OF_STREAM: u16 = 1 << 4;

    pub const fn contains(self, bit: u16) -> bool {
        (self.0 & bit) != 0
    }

    pub const fn with(self, bit: u16) -> Self {
        Self(self.0 | bit)
    }

    pub const fn is_config(self) -> bool {
        self.contains(Self::CONFIG)
    }

    pub const fn is_key_frame(self) -> bool {
        self.contains(Self::KEY_FRAME)
    }

    pub const fn is_session_change(self) -> bool {
        self.contains(Self::SESSION_CHANGE)
    }

    pub const fn is_discontinuity(self) -> bool {
        self.contains(Self::DISCONTINUITY)
    }

    pub const fn is_eos(self) -> bool {
        self.contains(Self::END_OF_STREAM)
    }
}

/// 16-byte big-endian media packet header shared by video and audio channels.
///
/// Layout:
/// - `0..8`: `pts_us: u64` (Android `CLOCK_MONOTONIC` microseconds)
/// - `8..10`: `flags: u16`
/// - `10..12`: `meta: u16` (video: rotation/colorimetry; audio: frame duration ms)
/// - `12..16`: `payload_len: u32`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaPacketHeader {
    pub pts_us: u64,
    pub flags: PacketFlags,
    pub meta: u16,
    pub payload_len: u32,
}

impl MediaPacketHeader {
    pub const fn to_bytes(self) -> [u8; MEDIA_HEADER_LEN] {
        let pts = self.pts_us.to_be_bytes();
        let flags = self.flags.0.to_be_bytes();
        let meta = self.meta.to_be_bytes();
        let len = self.payload_len.to_be_bytes();
        [
            pts[0], pts[1], pts[2], pts[3], pts[4], pts[5], pts[6], pts[7], flags[0], flags[1],
            meta[0], meta[1], len[0], len[1], len[2], len[3],
        ]
    }

    pub const fn from_bytes(bytes: [u8; MEDIA_HEADER_LEN]) -> Self {
        let pts_us = u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        let flags = PacketFlags(u16::from_be_bytes([bytes[8], bytes[9]]));
        let meta = u16::from_be_bytes([bytes[10], bytes[11]]);
        let payload_len = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        Self {
            pts_us,
            flags,
            meta,
            payload_len,
        }
    }
}

/// Writes a framed media packet header followed immediately by `payload`.
pub fn write_packet<W: Write>(
    writer: &mut W,
    header: MediaPacketHeader,
    payload: &[u8],
) -> Result<(), ProtocolError> {
    if payload.len() != header.payload_len as usize {
        return Err(ProtocolError::PayloadTooLarge {
            len: payload.len(),
            max: header.payload_len as usize,
        });
    }
    writer.write_all(&header.to_bytes())?;
    if !payload.is_empty() {
        writer.write_all(payload)?;
    }
    Ok(())
}

/// Reads a framed media packet into a caller-owned reusable buffer to avoid per-packet allocs.
pub fn read_packet_into<R: Read>(
    reader: &mut R,
    max_len: usize,
    buf: &mut Vec<u8>,
) -> Result<MediaPacketHeader, ProtocolError> {
    let mut raw_header = [0u8; MEDIA_HEADER_LEN];
    read_exact_or_truncated(reader, &mut raw_header)?;
    let header = MediaPacketHeader::from_bytes(raw_header);
    let len = header.payload_len as usize;
    if len > max_len {
        return Err(ProtocolError::PayloadTooLarge { len, max: max_len });
    }
    buf.clear();
    if len > 0 {
        buf.resize(len, 0);
        read_exact_or_truncated(reader, buf)?;
    }
    Ok(header)
}
