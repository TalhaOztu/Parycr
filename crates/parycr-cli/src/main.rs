mod args;
mod signal;

use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use parycr_adb::AdbClient;
use parycr_core::{probe_system, MirrorSession};

use crate::args::{help_text, parse_args, version_text, CliCommand};
use crate::signal::{install_shutdown_handler, shutdown_requested};

fn main() -> ExitCode {
    let command = match parse_args(std::env::args().skip(1)) {
        Ok(cmd) => cmd,
        Err(msg) => {
            eprintln!("parycr: {msg}\nRun 'parycr --help' for usage.");
            return ExitCode::FAILURE;
        }
    };

    match command {
        CliCommand::Help => {
            println!("{}", help_text());
            ExitCode::SUCCESS
        }
        CliCommand::Version => {
            println!("{}", version_text());
            ExitCode::SUCCESS
        }
        CliCommand::Probe { adb_path } => {
            let diag = probe_system(adb_path.as_deref());
            print!("{diag}");
            ExitCode::SUCCESS
        }
        CliCommand::ListDevices { adb_path } => {
            let client = match adb_path {
                Some(p) => AdbClient::with_path(p),
                None => AdbClient::new(),
            };
            match client.list_devices() {
                Ok(devices) if devices.is_empty() => {
                    println!("No Android devices connected.");
                    ExitCode::SUCCESS
                }
                Ok(devices) => {
                    for d in devices {
                        let model = d.model.as_deref().unwrap_or("unknown");
                        println!("{}\t{}\tmodel={model}", d.serial, d.state);
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("parycr: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        CliCommand::Run(config) => {
            install_shutdown_handler();
            let mut session = match MirrorSession::connect_adb(config) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("parycr: failed to start session: {err}");
                    return ExitCode::FAILURE;
                }
            };

            let hs = session.handshake();
            let window_mode = if session.has_window() {
                "native"
            } else {
                "headless"
            };
            println!(
                "Connected to '{}' ({}x{}, video={}, audio={}, window={window_mode})",
                hs.device_name,
                hs.width,
                hs.height,
                hs.video_codec,
                hs.audio_codec
            );

            while session.is_running() && !shutdown_requested() {
                match session.step_render() {
                    Ok(true) => {}
                    Ok(false) => thread::sleep(Duration::from_millis(2)),
                    Err(err) => {
                        eprintln!("parycr: session error: {err}");
                        break;
                    }
                }
            }

            let stats = session.shutdown();
            println!(
                "Session ended: presented={} dropped={} video_pkts={} audio_pkts={} bitrate={}bps",
                stats.render_stats.presented_frames,
                stats.render_stats.dropped_frames,
                stats.video_packets,
                stats.audio_packets,
                stats.current_bitrate_bps
            );
            ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parycr_audio::AudioBackendKind;
    use parycr_decoder::HwBackendKind;
    use parycr_protocol::{BitrateMode, VideoCodec};
    use parycr_render::{GraphicsBackend, ScalerMode};

    fn to_vec(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_all_required_cli_flags() {
        let cmd = parse_args(to_vec(&[
            "--bitrate",
            "16M",
            "--max-fps=120",
            "--codec",
            "h265",
            "--bitrate-mode",
            "vbr",
            "--i-frame-interval",
            "1",
            "--scaler",
            "bicubic",
            "--cas=0.35",
            "--low-latency",
            "--no-audio",
            "--audio-bitrate",
            "96K",
            "--audio-buffer",
            "12",
            "--no-clipboard-autosync",
            "--no-dynamic-bitrate",
            "--force-adb-forward",
            "--headless",
            "--hw-decoder",
            "vaapi",
            "--graphics-backend",
            "vulkan",
            "--audio-backend",
            "pipewire",
            "-s",
            "emulator-5554",
            "-m",
            "1920",
        ]))
        .unwrap();

        let CliCommand::Run(cfg) = cmd else {
            panic!("expected Run command");
        };
        assert_eq!(cfg.bitrate_bps, 16_000_000);
        assert_eq!(cfg.max_fps, 120);
        assert_eq!(cfg.video_codec, VideoCodec::H265);
        assert_eq!(cfg.bitrate_mode, BitrateMode::Vbr);
        assert_eq!(cfg.i_frame_interval_s, 1);
        assert_eq!(cfg.scaler, ScalerMode::Bicubic);
        assert!((cfg.cas_strength - 0.35).abs() < 1e-5);
        assert!(cfg.low_latency);
        assert!(!cfg.audio_enabled);
        assert_eq!(cfg.audio_bitrate_bps, 96_000);
        assert_eq!(cfg.audio_buffer_ms, 12);
        assert!(!cfg.clipboard_autosync);
        assert!(!cfg.dynamic_bitrate);
        assert!(cfg.force_adb_forward);
        assert!(cfg.headless);
        assert_eq!(cfg.hw_decoder, HwBackendKind::VaApi);
        assert_eq!(cfg.graphics_backend, GraphicsBackend::Vulkan);
        assert_eq!(cfg.audio_backend, AudioBackendKind::PipeWire);
        assert_eq!(cfg.serial.as_deref(), Some("emulator-5554"));
        assert_eq!(cfg.max_size, 1920);
    }

    #[test]
    fn parses_bitrate_suffixes_and_rejects_bad_inputs() {
        assert_eq!(args::parse_bitrate("12M").unwrap(), 12_000_000);
        assert_eq!(args::parse_bitrate("128k").unwrap(), 128_000);
        assert_eq!(args::parse_bitrate("8000000").unwrap(), 8_000_000);
        assert_eq!(args::parse_bitrate("1G").unwrap(), 1_000_000_000);
        assert!(args::parse_bitrate("").is_err());
        assert!(args::parse_bitrate("M").is_err());
        assert!(args::parse_bitrate("99G").is_err());
        assert!(parse_args(to_vec(&["--bogus"])).is_err());
        assert!(parse_args(to_vec(&["--bitrate"])).is_err());
        assert_eq!(parse_args(to_vec(&["--help"])).unwrap(), CliCommand::Help);
        assert_eq!(
            parse_args(to_vec(&["--version"])).unwrap(),
            CliCommand::Version
        );
        assert_eq!(
            parse_args(to_vec(&["--probe"])).unwrap(),
            CliCommand::Probe { adb_path: None }
        );
    }
}
