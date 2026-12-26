use std::io::{Read, Write};

use crate::error::ProtocolError;
use crate::handshake::{read_exact_or_truncated, ColorMatrix, ColorRange};

/// Maximum UTF-8 byte length permitted in `ControlMessage::InjectText`.
pub const MAX_INJECT_TEXT_LEN: usize = 4096;
/// Maximum UTF-8 byte length permitted in clipboard messages (256 KiB).
pub const MAX_CLIPBOARD_TEXT_LEN: usize = 256 * 1024;

/// Android key action code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyAction {
    Down = 0,
    Up = 1,
}

impl KeyAction {
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            0 => Ok(Self::Down),
            1 => Ok(Self::Up),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "key_action",
                value: value as u32,
            }),
        }
    }
}

/// Android motion/touch action code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TouchAction {
    Down = 0,
    Up = 1,
    Move = 2,
    Cancel = 3,
    HoverMove = 7,
}

impl TouchAction {
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            0 => Ok(Self::Down),
            1 => Ok(Self::Up),
            2 => Ok(Self::Move),
            3 => Ok(Self::Cancel),
            7 => Ok(Self::HoverMove),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "touch_action",
                value: value as u32,
            }),
        }
    }
}

/// Device display power mode matching Android `SurfaceControl` constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ScreenPowerMode {
    Off = 0,
    Normal = 2,
}

impl ScreenPowerMode {
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            0 => Ok(Self::Off),
            2 => Ok(Self::Normal),
            _ => Err(ProtocolError::InvalidEnumValue {
                field: "screen_power_mode",
                value: value as u32,
            }),
        }
    }
}

/// Host-to-device control channel messages (big-endian, 1-byte tag prefix).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlMessage {
    InjectKeycode {
        action: KeyAction,
        keycode: u32,
        repeat: u32,
        metastate: u32,
    },
    InjectText {
        text: String,
    },
    InjectTouch {
        action: TouchAction,
        pointer_id: u64,
        x: i32,
        y: i32,
        screen_w: u16,
        screen_h: u16,
        pressure: u16,
        buttons: u32,
    },
    InjectScroll {
        x: i32,
        y: i32,
        screen_w: u16,
        screen_h: u16,
        hscroll: i16,
        vscroll: i16,
        buttons: u32,
    },
    SetClipboard {
        sequence: u64,
        content_hash: u64,
        paste: bool,
        text: String,
    },
    RequestKeyFrame,
    SetBitrate {
        bps: u32,
    },
    SetDisplayPower {
        mode: ScreenPowerMode,
    },
    BackOrScreenOn {
        action: KeyAction,
    },
    Ping {
        timestamp_us: u64,
    },
}

impl ControlMessage {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut buf = Vec::with_capacity(32);
        match self {
            Self::InjectKeycode {
                action,
                keycode,
                repeat,
                metastate,
            } => {
                buf.push(0x01);
                buf.push(action.to_u8());
                buf.extend_from_slice(&keycode.to_be_bytes());
                buf.extend_from_slice(&repeat.to_be_bytes());
                buf.extend_from_slice(&metastate.to_be_bytes());
            }
            Self::InjectText { text } => {
                let bytes = text.as_bytes();
                if bytes.len() > MAX_INJECT_TEXT_LEN {
                    return Err(ProtocolError::PayloadTooLarge {
                        len: bytes.len(),
                        max: MAX_INJECT_TEXT_LEN,
                    });
                }
                buf.push(0x02);
                buf.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
                buf.extend_from_slice(bytes);
            }
            Self::InjectTouch {
                action,
                pointer_id,
                x,
                y,
                screen_w,
                screen_h,
                pressure,
                buttons,
            } => {
                buf.push(0x03);
                buf.push(action.to_u8());
                buf.extend_from_slice(&pointer_id.to_be_bytes());
                buf.extend_from_slice(&x.to_be_bytes());
                buf.extend_from_slice(&y.to_be_bytes());
                buf.extend_from_slice(&screen_w.to_be_bytes());
                buf.extend_from_slice(&screen_h.to_be_bytes());
                buf.extend_from_slice(&pressure.to_be_bytes());
                buf.extend_from_slice(&buttons.to_be_bytes());
            }
            Self::InjectScroll {
                x,
                y,
                screen_w,
                screen_h,
                hscroll,
                vscroll,
                buttons,
            } => {
                buf.push(0x04);
                buf.extend_from_slice(&x.to_be_bytes());
                buf.extend_from_slice(&y.to_be_bytes());
                buf.extend_from_slice(&screen_w.to_be_bytes());
                buf.extend_from_slice(&screen_h.to_be_bytes());
                buf.extend_from_slice(&hscroll.to_be_bytes());
                buf.extend_from_slice(&vscroll.to_be_bytes());
                buf.extend_from_slice(&buttons.to_be_bytes());
            }
            Self::SetClipboard {
                sequence,
                content_hash,
                paste,
                text,
            } => {
                let bytes = text.as_bytes();
                if bytes.len() > MAX_CLIPBOARD_TEXT_LEN {
                    return Err(ProtocolError::PayloadTooLarge {
                        len: bytes.len(),
                        max: MAX_CLIPBOARD_TEXT_LEN,
                    });
                }
                buf.push(0x05);
                buf.extend_from_slice(&sequence.to_be_bytes());
                buf.extend_from_slice(&content_hash.to_be_bytes());
                buf.push(u8::from(*paste));
                buf.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                buf.extend_from_slice(bytes);
            }
            Self::RequestKeyFrame => {
                buf.push(0x06);
            }
            Self::SetBitrate { bps } => {
                buf.push(0x07);
                buf.extend_from_slice(&bps.to_be_bytes());
            }
            Self::SetDisplayPower { mode } => {
                buf.push(0x08);
                buf.push(mode.to_u8());
            }
            Self::BackOrScreenOn { action } => {
                buf.push(0x09);
                buf.push(action.to_u8());
            }
            Self::Ping { timestamp_us } => {
                buf.push(0x0A);
                buf.extend_from_slice(&timestamp_us.to_be_bytes());
            }
        }
        Ok(buf)
    }

    pub fn write_to<W: Write>(&self, writer: &mut W) -> Result<(), ProtocolError> {
        let encoded = self.encode()?;
        writer.write_all(&encoded)?;
        Ok(())
    }

    pub fn read_from<R: Read>(reader: &mut R) -> Result<Self, ProtocolError> {
        let tag = read_u8(reader)?;
        match tag {
            0x01 => {
                let mut payload = [0u8; 13];
                read_exact_or_truncated(reader, &mut payload)?;
                Ok(Self::InjectKeycode {
                    action: KeyAction::from_u8(payload[0])?,
                    keycode: u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]),
                    repeat: u32::from_be_bytes([payload[5], payload[6], payload[7], payload[8]]),
                    metastate: u32::from_be_bytes([
                        payload[9],
                        payload[10],
                        payload[11],
                        payload[12],
                    ]),
                })
            }
            0x02 => {
                let len = read_u16(reader)? as usize;
                let text = read_utf8(reader, len, MAX_INJECT_TEXT_LEN)?;
                Ok(Self::InjectText { text })
            }
            0x03 => {
                let mut payload = [0u8; 27];
                read_exact_or_truncated(reader, &mut payload)?;
                Ok(Self::InjectTouch {
                    action: TouchAction::from_u8(payload[0])?,
                    pointer_id: u64::from_be_bytes([
                        payload[1], payload[2], payload[3], payload[4], payload[5], payload[6],
                        payload[7], payload[8],
                    ]),
                    x: i32::from_be_bytes([payload[9], payload[10], payload[11], payload[12]]),
                    y: i32::from_be_bytes([payload[13], payload[14], payload[15], payload[16]]),
                    screen_w: u16::from_be_bytes([payload[17], payload[18]]),
                    screen_h: u16::from_be_bytes([payload[19], payload[20]]),
                    pressure: u16::from_be_bytes([payload[21], payload[22]]),
                    buttons: u32::from_be_bytes([
                        payload[23],
                        payload[24],
                        payload[25],
                        payload[26],
                    ]),
                })
            }
            0x04 => {
                let mut payload = [0u8; 20];
                read_exact_or_truncated(reader, &mut payload)?;
                Ok(Self::InjectScroll {
                    x: i32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]),
                    y: i32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]),
                    screen_w: u16::from_be_bytes([payload[8], payload[9]]),
                    screen_h: u16::from_be_bytes([payload[10], payload[11]]),
                    hscroll: i16::from_be_bytes([payload[12], payload[13]]),
                    vscroll: i16::from_be_bytes([payload[14], payload[15]]),
                    buttons: u32::from_be_bytes([
                        payload[16],
                        payload[17],
                        payload[18],
                        payload[19],
                    ]),
                })
            }
            0x05 => {
                let mut head = [0u8; 21];
                read_exact_or_truncated(reader, &mut head)?;
                let sequence = u64::from_be_bytes([
                    head[0], head[1], head[2], head[3], head[4], head[5], head[6], head[7],
                ]);
                let content_hash = u64::from_be_bytes([
                    head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
                ]);
                let paste = match head[16] {
                    0 => false,
                    1 => true,
                    v => {
                        return Err(ProtocolError::InvalidEnumValue {
                            field: "paste",
                            value: v as u32,
                        });
                    }
                };
                let len = u32::from_be_bytes([head[17], head[18], head[19], head[20]]) as usize;
                let text = read_utf8(reader, len, MAX_CLIPBOARD_TEXT_LEN)?;
                Ok(Self::SetClipboard {
                    sequence,
                    content_hash,
                    paste,
                    text,
                })
            }
            0x06 => Ok(Self::RequestKeyFrame),
            0x07 => {
                let bps = read_u32(reader)?;
                Ok(Self::SetBitrate { bps })
            }
            0x08 => {
                let mode = ScreenPowerMode::from_u8(read_u8(reader)?)?;
                Ok(Self::SetDisplayPower { mode })
            }
            0x09 => {
                let action = KeyAction::from_u8(read_u8(reader)?)?;
                Ok(Self::BackOrScreenOn { action })
            }
            0x0A => {
                let timestamp_us = read_u64(reader)?;
                Ok(Self::Ping { timestamp_us })
            }
            other => Err(ProtocolError::UnknownTag(other)),
        }
    }
}

/// Device-to-host control channel messages (big-endian, 1-byte tag prefix).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceMessage {
    DeviceClipboard {
        sequence: u64,
        content_hash: u64,
        text: String,
    },
    AckClipboard {
        sequence: u64,
    },
    VideoConfigChanged {
        width: u32,
        height: u32,
        rotation: u8,
        color_matrix: ColorMatrix,
        color_range: ColorRange,
    },
    Pong {
        timestamp_us: u64,
        server_time_us: u64,
    },
}

impl DeviceMessage {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut buf = Vec::with_capacity(24);
        match self {
            Self::DeviceClipboard {
                sequence,
                content_hash,
                text,
            } => {
                let bytes = text.as_bytes();
                if bytes.len() > MAX_CLIPBOARD_TEXT_LEN {
                    return Err(ProtocolError::PayloadTooLarge {
                        len: bytes.len(),
                        max: MAX_CLIPBOARD_TEXT_LEN,
                    });
                }
                buf.push(0x01);
                buf.extend_from_slice(&sequence.to_be_bytes());
                buf.extend_from_slice(&content_hash.to_be_bytes());
                buf.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                buf.extend_from_slice(bytes);
            }
            Self::AckClipboard { sequence } => {
                buf.push(0x02);
                buf.extend_from_slice(&sequence.to_be_bytes());
            }
            Self::VideoConfigChanged {
                width,
                height,
                rotation,
                color_matrix,
                color_range,
            } => {
                buf.push(0x03);
                buf.extend_from_slice(&width.to_be_bytes());
                buf.extend_from_slice(&height.to_be_bytes());
                buf.push(*rotation);
                buf.push(color_matrix.to_u8());
                buf.push(color_range.to_u8());
            }
            Self::Pong {
                timestamp_us,
                server_time_us,
            } => {
                buf.push(0x04);
                buf.extend_from_slice(&timestamp_us.to_be_bytes());
                buf.extend_from_slice(&server_time_us.to_be_bytes());
            }
        }
        Ok(buf)
    }

    pub fn write_to<W: Write>(&self, writer: &mut W) -> Result<(), ProtocolError> {
        let encoded = self.encode()?;
        writer.write_all(&encoded)?;
        Ok(())
    }

    pub fn read_from<R: Read>(reader: &mut R) -> Result<Self, ProtocolError> {
        let tag = read_u8(reader)?;
        match tag {
            0x01 => {
                let mut head = [0u8; 20];
                read_exact_or_truncated(reader, &mut head)?;
                let sequence = u64::from_be_bytes([
                    head[0], head[1], head[2], head[3], head[4], head[5], head[6], head[7],
                ]);
                let content_hash = u64::from_be_bytes([
                    head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
                ]);
                let len = u32::from_be_bytes([head[16], head[17], head[18], head[19]]) as usize;
                let text = read_utf8(reader, len, MAX_CLIPBOARD_TEXT_LEN)?;
                Ok(Self::DeviceClipboard {
                    sequence,
                    content_hash,
                    text,
                })
            }
            0x02 => {
                let sequence = read_u64(reader)?;
                Ok(Self::AckClipboard { sequence })
            }
            0x03 => {
                let mut payload = [0u8; 11];
                read_exact_or_truncated(reader, &mut payload)?;
                Ok(Self::VideoConfigChanged {
                    width: u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]),
                    height: u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]),
                    rotation: payload[8],
                    color_matrix: ColorMatrix::from_u8(payload[9])?,
                    color_range: ColorRange::from_u8(payload[10])?,
                })
            }
            0x04 => {
                let mut payload = [0u8; 16];
                read_exact_or_truncated(reader, &mut payload)?;
                Ok(Self::Pong {
                    timestamp_us: u64::from_be_bytes([
                        payload[0], payload[1], payload[2], payload[3], payload[4], payload[5],
                        payload[6], payload[7],
                    ]),
                    server_time_us: u64::from_be_bytes([
                        payload[8],
                        payload[9],
                        payload[10],
                        payload[11],
                        payload[12],
                        payload[13],
                        payload[14],
                        payload[15],
                    ]),
                })
            }
            other => Err(ProtocolError::UnknownTag(other)),
        }
    }
}

fn read_u8<R: Read>(reader: &mut R) -> Result<u8, ProtocolError> {
    let mut b = [0u8; 1];
    read_exact_or_truncated(reader, &mut b)?;
    Ok(b[0])
}

fn read_u16<R: Read>(reader: &mut R) -> Result<u16, ProtocolError> {
    let mut b = [0u8; 2];
    read_exact_or_truncated(reader, &mut b)?;
    Ok(u16::from_be_bytes(b))
}

fn read_u32<R: Read>(reader: &mut R) -> Result<u32, ProtocolError> {
    let mut b = [0u8; 4];
    read_exact_or_truncated(reader, &mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn read_u64<R: Read>(reader: &mut R) -> Result<u64, ProtocolError> {
    let mut b = [0u8; 8];
    read_exact_or_truncated(reader, &mut b)?;
    Ok(u64::from_be_bytes(b))
}

fn read_utf8<R: Read>(reader: &mut R, len: usize, max: usize) -> Result<String, ProtocolError> {
    if len > max {
        return Err(ProtocolError::PayloadTooLarge { len, max });
    }
    let mut bytes = vec![0u8; len];
    if len > 0 {
        read_exact_or_truncated(reader, &mut bytes)?;
    }
    String::from_utf8(bytes).map_err(|_| ProtocolError::InvalidUtf8)
}
