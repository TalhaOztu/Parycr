//! Core session orchestration, adaptive bitrate control, A/V sync monitoring, and diagnostics.

pub mod adaptive;
pub mod config;
pub mod diagnostics;
pub mod error;
pub mod session;

pub use adaptive::{AvSyncMonitor, BitrateController};
pub use config::SessionConfig;
pub use diagnostics::{probe_system, SystemDiagnostics};
pub use error::CoreError;
pub use session::{translate_window_event, MirrorSession, SessionStats, SessionStreams};

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::{Duration, Instant};

    use parycr_audio::{AudioOutputConfig, CaptureSink};
    use parycr_control::{HostInputEvent, HostKey, KeyModifiers, MemoryClipboard};
    use parycr_decoder::{ActiveBackend, HwBackendKind};
    use parycr_protocol::{
        clipboard_hash, write_packet, AudioCodec, ColorMatrix, ColorRange, ControlMessage,
        DeviceMessage, HandshakeFlags, MediaPacketHeader, PacketFlags, SessionHandshake,
        VideoCodec,
    };
    use parycr_render::{PresentMode, WindowEvent, WindowKey, WindowModifiers, WindowMouseButton};

    use super::*;

    // Verified 98-byte HEVC Annex-B frame (VPS + SPS + PPS + IDR_N_LP, solid 64x64 Y=180 U=96 V=160).
    const TEST_HEVC_64X64: [u8; 98] = [
        0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08, 0x00, 0x00, 0x03,
        0x00, 0x9f, 0xa8, 0x00, 0x00, 0x03, 0x00, 0x00, 0x1e, 0xba, 0x02, 0x40, 0x00, 0x00, 0x00,
        0x01, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9f, 0xa8, 0x00, 0x00, 0x03,
        0x00, 0x00, 0x1e, 0xa0, 0x20, 0x81, 0x05, 0x96, 0xe9, 0x29, 0x30, 0xb8, 0x04, 0x00, 0x00,
        0x0f, 0xa0, 0x00, 0x01, 0xd4, 0xc0, 0x20, 0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xc0, 0x71,
        0x81, 0x12, 0x00, 0x00, 0x01, 0x28, 0x01, 0xac, 0xf8, 0xca, 0x96, 0x17, 0x9e, 0xf7, 0xff,
        0xbf, 0x52, 0x16, 0x5c, 0x1b, 0x30, 0xfc, 0xf8,
    ];

    fn connected_tcp_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        client.set_nodelay(true).unwrap();
        server.set_nodelay(true).unwrap();
        (client, server)
    }

    #[test]
    fn session_config_validation_and_low_latency_overrides() {
        let mut cfg = SessionConfig::default();
        cfg.validate().unwrap();
        assert_eq!(cfg.effective_present_mode(), PresentMode::Mailbox);
        assert_eq!(cfg.effective_audio_frame_ms(), 20);
        assert_eq!(cfg.effective_audio_buffer_ms(), 20);

        cfg.low_latency = true;
        assert_eq!(cfg.effective_present_mode(), PresentMode::Immediate);
        assert_eq!(cfg.effective_audio_frame_ms(), 10);
        assert_eq!(cfg.effective_audio_buffer_ms(), 15);

        cfg.bitrate_bps = 0;
        assert!(matches!(cfg.validate(), Err(CoreError::InvalidConfig(_))));
        cfg.bitrate_bps = 8_000_000;
        cfg.cas_strength = 1.5;
        assert!(matches!(cfg.validate(), Err(CoreError::InvalidConfig(_))));
        cfg.cas_strength = 0.25;
        cfg.audio_bitrate_bps = 1000;
        assert!(matches!(cfg.validate(), Err(CoreError::InvalidConfig(_))));
    }

    #[test]
    fn adaptive_bitrate_controller_aimd_decrease_and_recovery() {
        let mut ctrl = BitrateController::new(true, 10_000_000, 2_000_000, 12_000_000);

        // >5% drop ratio triggers immediate 20% decrease.
        let msg = ctrl.evaluate(90, 10, Some(20_000));
        assert_eq!(msg, Some(ControlMessage::SetBitrate { bps: 8_000_000 }));
        assert_eq!(ctrl.current_bps(), 8_000_000);

        // High RTT also triggers decrease.
        let msg = ctrl.evaluate(190, 10, Some(100_000));
        assert_eq!(msg, Some(ControlMessage::SetBitrate { bps: 6_400_000 }));

        // 4 clean windows should not raise yet; 5th triggers +10%.
        for i in 1..=4u64 {
            assert_eq!(ctrl.evaluate(190 + i * 60, 10, Some(15_000)), None);
        }
        let msg = ctrl.evaluate(490, 10, Some(15_000));
        assert_eq!(msg, Some(ControlMessage::SetBitrate { bps: 7_040_000 }));

        // Disabled controller never emits updates.
        let mut off = BitrateController::new(false, 10_000_000, 1_000_000, 10_000_000);
        assert_eq!(off.evaluate(50, 50, Some(500_000)), None);
    }

    #[test]
    fn av_sync_monitor_biases_smoothly_and_disables_in_low_latency() {
        let mut normal = AvSyncMonitor::new(false, 20);
        normal.record_audio(100_000, 110_000);
        normal.record_video(100_000, 140_000); // video trails audio by 30 ms
        let bias = normal.evaluate().expect("expected gentle audio target bump");
        assert!((21..=25).contains(&bias));
        assert!((normal.skew_ms() - 30.0).abs() < 0.01);

        let mut ll = AvSyncMonitor::new(true, 10);
        ll.record_audio(100_000, 110_000);
        ll.record_video(100_000, 150_000);
        assert_eq!(ll.evaluate(), None);
        assert!((ll.skew_ms() - 40.0).abs() < 0.01);
    }

    #[test]
    fn system_diagnostics_probe_executes_cleanly() {
        let diag = probe_system(None);
        let text = diag.to_string();
        assert!(text.contains("parycr system diagnostics"));
        assert!(text.contains("window system:"));
        assert!(text.contains("audio backends:"));
        assert!(text.contains("clipboard backend:"));
    }

    #[test]
    fn end_to_end_loopback_session_video_audio_clipboard_and_input() {
        let (video_client, mut video_server) = connected_tcp_pair();
        let (audio_client, mut audio_server) = connected_tcp_pair();
        let (ctrl_client, mut ctrl_server) = connected_tcp_pair();

        let host_clip = MemoryClipboard::with_initial("host-paste-✓");
        let host_clip_view = host_clip.clone();
        let capture_sink = CaptureSink::new(AudioOutputConfig::default());
        let captured_audio = capture_sink.shared_buffer();

        let server_thread = thread::spawn(move || {
            let hs = SessionHandshake {
                flags: HandshakeFlags::default()
                    .with(HandshakeFlags::AUDIO_ENABLED)
                    .with(HandshakeFlags::CONTROL_ENABLED)
                    .with(HandshakeFlags::COLORIMETRY_VALID),
                video_codec: VideoCodec::H265,
                color_matrix: ColorMatrix::Bt709,
                color_range: ColorRange::Limited,
                audio_codec: AudioCodec::Opus,
                width: 64,
                height: 64,
                max_fps: 60,
                audio_channels: 2,
                audio_frame_ms: 20,
                audio_sample_rate: 48_000,
                device_name: "Mock Pixel".to_string(),
            };
            hs.write_to(&mut video_server).unwrap();

            // Send two real 98-byte HEVC Annex-B frames decoded live via libde265.
            for i in 0..2u64 {
                let hdr = MediaPacketHeader {
                    pts_us: (i + 1) * 16_666,
                    flags: PacketFlags::default().with(PacketFlags::KEY_FRAME),
                    meta: 0,
                    payload_len: TEST_HEVC_64X64.len() as u32,
                };
                write_packet(&mut video_server, hdr, &TEST_HEVC_64X64).unwrap();
            }

            // Send two valid RFC 6716 20 ms stereo Opus silence packets + one PLC discontinuity.
            let opus_pkt = [0xfc_u8, 0xff, 0xfe];
            for i in 0..2u64 {
                let hdr = MediaPacketHeader {
                    pts_us: (i + 1) * 20_000,
                    flags: PacketFlags::default(),
                    meta: 20,
                    payload_len: opus_pkt.len() as u32,
                };
                write_packet(&mut audio_server, hdr, &opus_pkt).unwrap();
            }
            let disc_hdr = MediaPacketHeader {
                pts_us: 60_000,
                flags: PacketFlags::default().with(PacketFlags::DISCONTINUITY),
                meta: 20,
                payload_len: 0,
            };
            write_packet(&mut audio_server, disc_hdr, &[]).unwrap();

            // Push device clipboard update, then answer Ping and inspect Ctrl+V SetClipboard.
            let clip_text = "device-text-✓".to_string();
            DeviceMessage::DeviceClipboard {
                sequence: 1,
                content_hash: clipboard_hash(&clip_text),
                text: clip_text,
            }
            .write_to(&mut ctrl_server)
            .unwrap();

            let mut saw_paste_clip = false;
            let mut saw_ping = false;
            ctrl_server
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            for _ in 0..6 {
                match ControlMessage::read_from(&mut ctrl_server) {
                    Ok(ControlMessage::Ping { timestamp_us }) => {
                        saw_ping = true;
                        DeviceMessage::Pong {
                            timestamp_us,
                            server_time_us: 500_000,
                        }
                        .write_to(&mut ctrl_server)
                        .unwrap();
                    }
                    Ok(ControlMessage::SetClipboard {
                        sequence,
                        paste,
                        text,
                        ..
                    }) if paste => {
                        saw_paste_clip = text == "host-paste-✓";
                        DeviceMessage::AckClipboard { sequence }
                            .write_to(&mut ctrl_server)
                            .unwrap();
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
                if saw_ping && saw_paste_clip {
                    break;
                }
            }
            (saw_ping, saw_paste_clip)
        });

        let config = SessionConfig {
            video_codec: VideoCodec::H265,
            hw_decoder: HwBackendKind::None,
            window_width: 128,
            window_height: 128,
            clipboard_autosync: true,
            headless: true,
            ..SessionConfig::default()
        };
        let streams = SessionStreams {
            video: video_client,
            audio: Some(audio_client),
            control: ctrl_client,
        };
        let mut session = MirrorSession::from_streams(
            config,
            streams,
            Some(Box::new(host_clip)),
            Some(Box::new(capture_sink)),
        )
        .unwrap();
        assert!(!session.has_window());

        session.send_ping().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut rendered = 0u32;
        let mut sent_paste = false;
        while Instant::now() < deadline {
            if session.step_render().unwrap() {
                rendered += 1;
            }
            if !sent_paste && host_clip_view.read().unwrap() == "device-text-✓" {
                // Verify device-to-host clipboard synced and immediate poll causes zero echo bounce.
                session.poll_clipboard().unwrap();
                // Replace host text and trigger Ctrl+V paste shortcut.
                host_clip_view.write("host-paste-✓").unwrap();
                session
                    .send_input(HostInputEvent::Key {
                        key: HostKey::V,
                        pressed: true,
                        repeat: 0,
                        modifiers: KeyModifiers::empty().with(KeyModifiers::CTRL),
                        text: None,
                    })
                    .unwrap();
                sent_paste = true;
            }
            let st = session.stats();
            if rendered >= 1
                && st.rtt_us.is_some()
                && st.audio_packets >= 3
                && st.clipboard_stats.acks_received >= 1
                && !captured_audio.lock().unwrap().is_empty()
            {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        let final_stats = session.shutdown();
        let (saw_ping, saw_paste_clip) = server_thread.join().unwrap();

        assert!(saw_ping, "mock server should receive Ping");
        assert!(saw_paste_clip, "mock server should receive atomic Ctrl+V SetClipboard");
        assert_eq!(final_stats.device_name, "Mock Pixel");
        assert_eq!(final_stats.video_backend, ActiveBackend::LibDe265);
        assert!(final_stats.render_stats.presented_frames >= 1);
        assert!(final_stats.video_packets >= 2);
        assert!(final_stats.audio_packets >= 3);
        assert!(final_stats.rtt_us.is_some());
        assert_eq!(final_stats.clipboard_stats.received_from_device, 1);
        assert!(final_stats.clipboard_stats.echoes_suppressed >= 1);
        assert_eq!(final_stats.clipboard_stats.acks_received, 1);
        assert!(!captured_audio.lock().unwrap().is_empty());
    }

    #[test]
    fn window_event_translation_covers_keys_pointer_and_scroll() {
        assert_eq!(translate_window_event(WindowEvent::CloseRequested), None);
        assert_eq!(
            translate_window_event(WindowEvent::Resized {
                width: 800,
                height: 600
            }),
            None
        );
        assert_eq!(translate_window_event(WindowEvent::RedrawRequested), None);

        let key = translate_window_event(WindowEvent::Key {
            key: WindowKey::V,
            pressed: true,
            repeat: 0,
            modifiers: WindowModifiers {
                ctrl: true,
                shift: true,
                ..Default::default()
            },
            text: None,
        })
        .unwrap();
        assert!(matches!(
            key,
            HostInputEvent::Key {
                key: HostKey::V,
                pressed: true,
                ..
            }
        ));

        let click = translate_window_event(WindowEvent::PointerButton {
            button: WindowMouseButton::Left,
            pressed: true,
            x: 12.0,
            y: 24.0,
        })
        .unwrap();
        assert!(matches!(click, HostInputEvent::PointerButton { .. }));

        let mv = translate_window_event(WindowEvent::PointerMove { x: 15.0, y: 25.0 }).unwrap();
        assert!(matches!(mv, HostInputEvent::PointerMove { .. }));

        let sc = translate_window_event(WindowEvent::Scroll {
            x: 15.0,
            y: 25.0,
            dx: 0.0,
            dy: 1.0,
        })
        .unwrap();
        assert!(matches!(sc, HostInputEvent::Scroll { .. }));
    }

    #[test]
    fn loopback_session_with_live_window_when_display_available() {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display {
            eprintln!("skipping live window MirrorSession test (DISPLAY unset)");
            return;
        }

        let (video_client, mut video_server) = connected_tcp_pair();
        let (ctrl_client, _ctrl_server) = connected_tcp_pair();

        let server_thread = thread::spawn(move || {
            let hs = SessionHandshake {
                flags: HandshakeFlags::default()
                    .with(HandshakeFlags::CONTROL_ENABLED)
                    .with(HandshakeFlags::COLORIMETRY_VALID),
                video_codec: VideoCodec::H265,
                color_matrix: ColorMatrix::Bt709,
                color_range: ColorRange::Limited,
                audio_codec: AudioCodec::None,
                width: 64,
                height: 64,
                max_fps: 60,
                audio_channels: 0,
                audio_frame_ms: 0,
                audio_sample_rate: 0,
                device_name: "Windowed HEVC".to_string(),
            };
            hs.write_to(&mut video_server).unwrap();
            let hdr = MediaPacketHeader {
                pts_us: 16_666,
                flags: PacketFlags::default().with(PacketFlags::KEY_FRAME),
                meta: 0,
                payload_len: TEST_HEVC_64X64.len() as u32,
            };
            write_packet(&mut video_server, hdr, &TEST_HEVC_64X64).unwrap();
        });

        let config = SessionConfig {
            video_codec: VideoCodec::H265,
            hw_decoder: HwBackendKind::None,
            audio_enabled: false,
            clipboard_autosync: false,
            window_width: 240,
            window_height: 240,
            headless: false,
            ..SessionConfig::default()
        };
        let streams = SessionStreams {
            video: video_client,
            audio: None,
            control: ctrl_client,
        };
        let mut session = MirrorSession::from_streams(
            config,
            streams,
            Some(Box::new(MemoryClipboard::new())),
            None,
        )
        .unwrap();
        assert!(
            session.has_window(),
            "expected native X11+EGL window when DISPLAY is set"
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if session.step_render().unwrap() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        let stats = session.shutdown();
        server_thread.join().unwrap();
        assert_eq!(stats.video_backend, ActiveBackend::LibDe265);
        assert!(stats.render_stats.presented_frames >= 1);
    }
}
