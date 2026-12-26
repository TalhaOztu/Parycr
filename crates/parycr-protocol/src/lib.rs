//! Locked v1 binary wire protocol for `parycr` host/server communication.
//!
//! This crate intentionally has zero external dependencies so it compiles
//! identically on Linux, Windows, macOS, and FreeBSD.

pub mod control;
pub mod error;
pub mod frame;
pub mod handshake;
pub mod hash;

pub use control::{
    ControlMessage, DeviceMessage, KeyAction, ScreenPowerMode, TouchAction, MAX_CLIPBOARD_TEXT_LEN,
    MAX_INJECT_TEXT_LEN,
};
pub use error::ProtocolError;
pub use frame::{
    read_packet_into, write_packet, MediaPacketHeader, PacketFlags, MAX_AUDIO_PACKET_LEN,
    MAX_VIDEO_PACKET_LEN, MEDIA_HEADER_LEN,
};
pub use handshake::{
    AudioCodec, BitrateMode, ColorMatrix, ColorRange, HandshakeFlags, SessionHandshake, VideoCodec,
    HANDSHAKE_FIXED_LEN, MAX_DEVICE_NAME_LEN, PROTOCOL_MAGIC, PROTOCOL_VERSION,
};
pub use hash::{clipboard_hash, fnv1a_64, FNV1A_64_OFFSET_BASIS, FNV1A_64_PRIME};

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn fnv1a_matches_standard_and_utf8_vectors() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
        assert_eq!(clipboard_hash("parycr-utf8-✓"), 0x4d81_de62_56c5_b8d4);
    }

    #[test]
    fn handshake_roundtrip_and_errors() {
        let hs = SessionHandshake {
            flags: HandshakeFlags::default()
                .with(HandshakeFlags::AUDIO_ENABLED)
                .with(HandshakeFlags::CONTROL_ENABLED)
                .with(HandshakeFlags::COLORIMETRY_VALID)
                .with(HandshakeFlags::LOW_LATENCY),
            video_codec: VideoCodec::H265,
            color_matrix: ColorMatrix::Bt709,
            color_range: ColorRange::Limited,
            audio_codec: AudioCodec::Opus,
            width: 1080,
            height: 2400,
            max_fps: 120,
            audio_channels: 2,
            audio_frame_ms: 20,
            audio_sample_rate: 48_000,
            device_name: "Pixel 9 Pro".to_string(),
        };

        let bytes = hs.encode().unwrap();
        assert_eq!(bytes.len(), HANDSHAKE_FIXED_LEN + hs.device_name.len());
        let decoded = SessionHandshake::read_from(&mut Cursor::new(&bytes)).unwrap();
        assert_eq!(decoded, hs);
        assert!(decoded.flags.audio_enabled());
        assert!(decoded.flags.control_enabled());
        assert!(decoded.flags.colorimetry_valid());
        assert!(decoded.flags.low_latency());

        let mut bad_magic = bytes.clone();
        bad_magic[0] ^= 0xff;
        assert!(matches!(
            SessionHandshake::read_from(&mut Cursor::new(&bad_magic)),
            Err(ProtocolError::InvalidMagic(_))
        ));

        let mut bad_ver = bytes.clone();
        bad_ver[5] = 9;
        assert!(matches!(
            SessionHandshake::read_from(&mut Cursor::new(&bad_ver)),
            Err(ProtocolError::UnsupportedVersion(9))
        ));

        let mut bad_utf8 = bytes;
        let last = bad_utf8.len() - 1;
        bad_utf8[last] = 0xff;
        assert!(matches!(
            SessionHandshake::read_from(&mut Cursor::new(&bad_utf8)),
            Err(ProtocolError::InvalidUtf8)
        ));

        assert!(matches!(
            SessionHandshake::read_from(&mut Cursor::new(&[0u8; 8])),
            Err(ProtocolError::TruncatedFrame)
        ));
    }

    #[test]
    fn media_packet_roundtrip_and_buffer_reuse() {
        let header = MediaPacketHeader {
            pts_us: 123_456_789,
            flags: PacketFlags::default()
                .with(PacketFlags::KEY_FRAME)
                .with(PacketFlags::DISCONTINUITY),
            meta: 0x0102,
            payload_len: 5,
        };
        let payload = [10u8, 20, 30, 40, 50];
        let mut wire = Vec::new();
        write_packet(&mut wire, header, &payload).unwrap();
        assert_eq!(wire.len(), MEDIA_HEADER_LEN + payload.len());

        let mut reusable = Vec::with_capacity(64);
        let ptr_before = reusable.as_ptr();
        let read_hdr =
            read_packet_into(&mut Cursor::new(&wire), MAX_VIDEO_PACKET_LEN, &mut reusable)
                .unwrap();
        assert_eq!(read_hdr, header);
        assert_eq!(reusable, payload);
        assert_eq!(reusable.as_ptr(), ptr_before);
        assert!(read_hdr.flags.is_key_frame());
        assert!(read_hdr.flags.is_discontinuity());

        assert!(matches!(
            read_packet_into(&mut Cursor::new(&wire), 4, &mut reusable),
            Err(ProtocolError::PayloadTooLarge { len: 5, max: 4 })
        ));
    }

    #[test]
    fn control_messages_roundtrip_all_variants() {
        let text = "hello ✓".to_string();
        let hash = clipboard_hash(&text);
        let messages = vec![
            ControlMessage::InjectKeycode {
                action: KeyAction::Down,
                keycode: 66,
                repeat: 0,
                metastate: 1,
            },
            ControlMessage::InjectText { text: text.clone() },
            ControlMessage::InjectTouch {
                action: TouchAction::Move,
                pointer_id: 0x1122_3344_5566_7788,
                x: 540,
                y: 1200,
                screen_w: 1080,
                screen_h: 2400,
                pressure: 65535,
                buttons: 1,
            },
            ControlMessage::InjectScroll {
                x: 100,
                y: 200,
                screen_w: 1080,
                screen_h: 2400,
                hscroll: -120,
                vscroll: 240,
                buttons: 0,
            },
            ControlMessage::SetClipboard {
                sequence: 42,
                content_hash: hash,
                paste: true,
                text,
            },
            ControlMessage::RequestKeyFrame,
            ControlMessage::SetBitrate { bps: 16_000_000 },
            ControlMessage::SetDisplayPower {
                mode: ScreenPowerMode::Off,
            },
            ControlMessage::BackOrScreenOn {
                action: KeyAction::Up,
            },
            ControlMessage::Ping {
                timestamp_us: 999_001,
            },
        ];

        let mut wire = Vec::new();
        for msg in &messages {
            msg.write_to(&mut wire).unwrap();
        }
        let mut cursor = Cursor::new(&wire);
        for expected in &messages {
            let actual = ControlMessage::read_from(&mut cursor).unwrap();
            assert_eq!(&actual, expected);
        }

        assert!(matches!(
            ControlMessage::read_from(&mut Cursor::new(&[0x7f])),
            Err(ProtocolError::UnknownTag(0x7f))
        ));
    }

    #[test]
    fn device_messages_roundtrip_all_variants() {
        let text = "device-copy-✓".to_string();
        let messages = vec![
            DeviceMessage::DeviceClipboard {
                sequence: 7,
                content_hash: clipboard_hash(&text),
                text,
            },
            DeviceMessage::AckClipboard { sequence: 42 },
            DeviceMessage::VideoConfigChanged {
                width: 2400,
                height: 1080,
                rotation: 1,
                color_matrix: ColorMatrix::Bt601,
                color_range: ColorRange::Full,
            },
            DeviceMessage::Pong {
                timestamp_us: 100,
                server_time_us: 200_000,
            },
        ];

        let mut wire = Vec::new();
        for msg in &messages {
            msg.write_to(&mut wire).unwrap();
        }
        let mut cursor = Cursor::new(&wire);
        for expected in &messages {
            let actual = DeviceMessage::read_from(&mut cursor).unwrap();
            assert_eq!(&actual, expected);
        }

        assert!(matches!(
            DeviceMessage::read_from(&mut Cursor::new(&[0xfe])),
            Err(ProtocolError::UnknownTag(0xfe))
        ));
    }

    #[test]
    fn oversized_text_rejected() {
        let oversized = "a".repeat(MAX_INJECT_TEXT_LEN + 1);
        let msg = ControlMessage::InjectText { text: oversized };
        assert!(matches!(
            msg.encode(),
            Err(ProtocolError::PayloadTooLarge { .. })
        ));
    }
}
