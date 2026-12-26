//! ADB device discovery, tunnel lifecycle, server DEX deployment, and TCP socket tuning.

pub mod client;
pub mod device;
pub mod error;
pub mod socket;
pub mod tunnel;

pub use client::{AdbClient, ServerLaunchConfig, ServerProcess, DEFAULT_REMOTE_DEX_PATH};
pub use device::{parse_devices_output, select_device, AdbDevice, DeviceState};
pub use error::AdbError;
pub use socket::{
    accept_with_timeout, bind_ephemeral_listener, connect_with_retry, tune_tcp_stream, ChannelRole,
    DEFAULT_IO_TIMEOUT,
};
pub use tunnel::{unique_socket_name, Tunnel, TunnelMode};

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::SocketAddr;
    use std::thread;
    use std::time::Duration;

    use parycr_protocol::{BitrateMode, VideoCodec};

    use super::*;

    #[test]
    fn parses_adb_devices_and_handles_selection() {
        let sample = "\
* daemon not running; starting now at tcp:5037
* daemon started successfully
List of devices attached
emulator-5554\tdevice product:sdk_gphone64_x86_64 model:Pixel_9 transport_id:1
R5CX12345\tunauthorized transport_id:2
";
        let devices = parse_devices_output(sample);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].serial, "emulator-5554");
        assert_eq!(devices[0].state, DeviceState::Device);
        assert_eq!(devices[0].model.as_deref(), Some("Pixel_9"));
        assert_eq!(devices[0].transport_id.as_deref(), Some("1"));
        assert_eq!(devices[1].serial, "R5CX12345");
        assert_eq!(devices[1].state, DeviceState::Unauthorized);

        // Only one device is ready, so implicit selection succeeds.
        let selected = select_device(&devices, None).unwrap();
        assert_eq!(selected.serial, "emulator-5554");

        // Requesting the unauthorized device reports DeviceUnavailable.
        assert!(matches!(
            select_device(&devices, Some("R5CX12345")),
            Err(AdbError::DeviceUnavailable { .. })
        ));

        // Requesting a missing serial reports DeviceNotFound.
        assert!(matches!(
            select_device(&devices, Some("missing")),
            Err(AdbError::DeviceNotFound(_))
        ));

        // Empty list reports NoDevices.
        assert!(matches!(select_device(&[], None), Err(AdbError::NoDevices)));

        // Two ready devices require --serial.
        let two_ready = parse_devices_output(
            "List of devices attached\nAAA\tdevice\nBBB\tdevice\n",
        );
        assert!(matches!(
            select_device(&two_ready, None),
            Err(AdbError::MultipleDevices(list)) if list == vec!["AAA", "BBB"]
        ));
    }

    #[test]
    fn launch_config_formats_expected_args() {
        let cfg = ServerLaunchConfig {
            video_codec: VideoCodec::H265,
            bitrate_bps: 20_000_000,
            bitrate_mode: BitrateMode::Cbr,
            max_size: 1920,
            max_fps: 120,
            i_frame_interval_s: 1,
            low_latency: true,
            audio_enabled: true,
            audio_bitrate_bps: 160_000,
            audio_frame_ms: 10,
            clipboard_autosync: false,
            socket_name: "parycr_test".to_string(),
            tunnel_forward: true,
            remote_dex_path: DEFAULT_REMOTE_DEX_PATH.to_string(),
        };
        let args = cfg.to_server_args();
        assert!(args.contains(&"socket_name=parycr_test".to_string()));
        assert!(args.contains(&"tunnel_forward=true".to_string()));
        assert!(args.contains(&"video_codec=h265".to_string()));
        assert!(args.contains(&"video_bitrate=20000000".to_string()));
        assert!(args.contains(&"bitrate_mode=cbr".to_string()));
        assert!(args.contains(&"max_size=1920".to_string()));
        assert!(args.contains(&"max_fps=120".to_string()));
        assert!(args.contains(&"i_frame_interval=1".to_string()));
        assert!(args.contains(&"low_latency=true".to_string()));
        assert!(args.contains(&"audio_frame_ms=10".to_string()));
        assert!(args.contains(&"clipboard_autosync=false".to_string()));
    }

    #[test]
    fn loopback_socket_tuning_and_roundtrip() {
        let (listener, port) = bind_ephemeral_listener().unwrap();
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let server_thread = thread::spawn(move || {
            let mut stream =
                accept_with_timeout(&listener, ChannelRole::Video, Duration::from_secs(2)).unwrap();
            assert!(stream.nodelay().unwrap());
            let mut buf = [0u8; 4];
            stream.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, b"ping");
            stream.write_all(b"pong").unwrap();
        });

        let mut client =
            connect_with_retry(addr, ChannelRole::Video, Duration::from_secs(2)).unwrap();
        assert!(client.nodelay().unwrap());
        client.write_all(b"ping").unwrap();
        let mut reply = [0u8; 4];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"pong");
        server_thread.join().unwrap();
    }

    #[test]
    fn unique_socket_names_are_distinct() {
        let a = unique_socket_name();
        let b = unique_socket_name();
        assert_ne!(a, b);
        assert!(a.starts_with("parycr_"));
    }
}
