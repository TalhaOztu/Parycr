use std::path::PathBuf;
use std::str::FromStr;

use parycr_audio::AudioBackendKind;
use parycr_core::SessionConfig;
use parycr_decoder::HwBackendKind;
use parycr_protocol::{BitrateMode, VideoCodec};
use parycr_render::{GraphicsBackend, ScalerMode};

/// Top-level command parsed from process arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum CliCommand {
    Run(SessionConfig),
    Probe { adb_path: Option<PathBuf> },
    ListDevices { adb_path: Option<PathBuf> },
    Help,
    Version,
}

/// Parses a bitrate string supporting raw bps or `K`/`M`/`G` suffixes (e.g., `12M`, `128K`).
pub fn parse_bitrate(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("bitrate cannot be empty".to_string());
    }
    let (digits, mult): (&str, u64) = match trimmed.as_bytes().last().copied() {
        Some(b'k' | b'K') => (&trimmed[..trimmed.len() - 1], 1_000),
        Some(b'm' | b'M') => (&trimmed[..trimmed.len() - 1], 1_000_000),
        Some(b'g' | b'G') => (&trimmed[..trimmed.len() - 1], 1_000_000_000),
        _ => (trimmed, 1),
    };
    if digits.is_empty() {
        return Err(format!("invalid bitrate value: {raw}"));
    }
    let base: u64 = digits
        .parse()
        .map_err(|_| format!("invalid bitrate value: {raw}"))?;
    let total = base
        .checked_mul(mult)
        .ok_or_else(|| format!("bitrate overflows u32: {raw}"))?;
    u32::try_from(total).map_err(|_| format!("bitrate overflows u32: {raw}"))
}

fn parse_hw_decoder(raw: &str) -> Result<HwBackendKind, String> {
    match raw.to_ascii_lowercase().as_str() {
        "auto" => Ok(HwBackendKind::Auto),
        "vulkan" | "vulkan-video" | "vk" => Ok(HwBackendKind::VulkanVideo),
        "vaapi" | "va" => Ok(HwBackendKind::VaApi),
        "nvdec" | "cuda" => Ok(HwBackendKind::Nvdec),
        "d3d11va" | "d3d11" => Ok(HwBackendKind::D3d11Va),
        "videotoolbox" | "vt" => Ok(HwBackendKind::VideoToolbox),
        "none" | "sw" | "off" => Ok(HwBackendKind::None),
        _ => Err(format!("unknown --hw-decoder value: {raw}")),
    }
}

fn parse_audio_backend(raw: &str) -> Result<AudioBackendKind, String> {
    match raw.to_ascii_lowercase().as_str() {
        "auto" => Ok(AudioBackendKind::Auto),
        "pipewire" | "pw" => Ok(AudioBackendKind::PipeWire),
        "pulseaudio" | "pulse" | "pa" => Ok(AudioBackendKind::PulseAudio),
        "alsa" => Ok(AudioBackendKind::Alsa),
        "wasapi" => Ok(AudioBackendKind::Wasapi),
        "coreaudio" => Ok(AudioBackendKind::CoreAudio),
        "oss" => Ok(AudioBackendKind::Oss),
        "sndio" => Ok(AudioBackendKind::Sndio),
        "null" | "none" => Ok(AudioBackendKind::Null),
        _ => Err(format!("unknown --audio-backend value: {raw}")),
    }
}

/// Parses CLI arguments (excluding `argv[0]`) supporting both `--flag val` and `--flag=val`.
pub fn parse_args<I: IntoIterator<Item = String>>(iter: I) -> Result<CliCommand, String> {
    let args: Vec<String> = iter.into_iter().collect();
    let mut cfg = SessionConfig::default();
    let mut probe = false;
    let mut list_devices = false;

    let mut i = 0usize;
    while i < args.len() {
        let raw = &args[i];
        let (flag, inline_val): (&str, Option<&str>) = if raw.starts_with("--") {
            match raw.split_once('=') {
                Some((k, v)) => (k, Some(v)),
                None => (raw.as_str(), None),
            }
        } else {
            (raw.as_str(), None)
        };

        let mut next_val = |flag_name: &str| -> Result<String, String> {
            if let Some(v) = inline_val {
                return Ok(v.to_string());
            }
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| format!("missing value for {flag_name}"))
        };

        match flag {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "-V" | "--version" => return Ok(CliCommand::Version),
            "--probe" => probe = true,
            "--list-devices" => list_devices = true,
            "-s" | "--serial" => cfg.serial = Some(next_val(flag)?),
            "-m" | "--max-size" => {
                cfg.max_size = next_val(flag)?
                    .parse()
                    .map_err(|_| "invalid --max-size integer".to_string())?;
            }
            "--bitrate" | "-b" => cfg.bitrate_bps = parse_bitrate(&next_val(flag)?)?,
            "--bitrate-mode" => {
                cfg.bitrate_mode = BitrateMode::from_str(&next_val(flag)?)
                    .map_err(|e| format!("invalid --bitrate-mode: {e}"))?;
            }
            "--max-fps" => {
                cfg.max_fps = next_val(flag)?
                    .parse()
                    .map_err(|_| "invalid --max-fps integer".to_string())?;
            }
            "--codec" | "--video-codec" => {
                cfg.video_codec = VideoCodec::from_str(&next_val(flag)?)
                    .map_err(|e| format!("invalid --codec: {e}"))?;
            }
            "--i-frame-interval" => {
                cfg.i_frame_interval_s = next_val(flag)?
                    .parse()
                    .map_err(|_| "invalid --i-frame-interval integer".to_string())?;
            }
            "--scaler" => {
                cfg.scaler = ScalerMode::from_str(&next_val(flag)?)
                    .map_err(|e| format!("invalid --scaler: {e}"))?;
            }
            "--cas" => {
                cfg.cas_strength = next_val(flag)?
                    .parse()
                    .map_err(|_| "invalid --cas float (expected 0.0..=1.0)".to_string())?;
            }
            "--low-latency" => cfg.low_latency = true,
            "--no-audio" => cfg.audio_enabled = false,
            "--audio-bitrate" => cfg.audio_bitrate_bps = parse_bitrate(&next_val(flag)?)?,
            "--audio-buffer" => {
                cfg.audio_buffer_ms = next_val(flag)?
                    .parse()
                    .map_err(|_| "invalid --audio-buffer integer (ms)".to_string())?;
            }
            "--no-clipboard-autosync" => cfg.clipboard_autosync = false,
            "--no-dynamic-bitrate" => cfg.dynamic_bitrate = false,
            "--force-adb-forward" => cfg.force_adb_forward = true,
            "--headless" => cfg.headless = true,
            "--hw-decoder" => cfg.hw_decoder = parse_hw_decoder(&next_val(flag)?)?,
            "--graphics-backend" => {
                cfg.graphics_backend = GraphicsBackend::from_str(&next_val(flag)?)
                    .map_err(|e| format!("invalid --graphics-backend: {e}"))?;
            }
            "--audio-backend" => cfg.audio_backend = parse_audio_backend(&next_val(flag)?)?,
            "--adb-path" => cfg.adb_path = Some(PathBuf::from(next_val(flag)?)),
            "--server-path" => cfg.server_dex_path = Some(PathBuf::from(next_val(flag)?)),
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    if probe {
        return Ok(CliCommand::Probe {
            adb_path: cfg.adb_path,
        });
    }
    if list_devices {
        return Ok(CliCommand::ListDevices {
            adb_path: cfg.adb_path,
        });
    }

    cfg.validate().map_err(|e| e.to_string())?;
    Ok(CliCommand::Run(cfg))
}

pub fn version_text() -> String {
    format!(
        "parycr {} ({}-{})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

pub fn help_text() -> &'static str {
    "\
parycr - High-performance Rust Android screen mirroring

USAGE:
  parycr [OPTIONS]

OPTIONS:
  -s, --serial <ID>             Target specific ADB device serial
  -m, --max-size <PX>           Limit max video dimension (default: 0 = native)
  -b, --bitrate <RATE>          Video bitrate, e.g. 12M, 8000K (default: 12M)
      --bitrate-mode <MODE>     cbr | vbr | cq (default: cbr)
      --max-fps <FPS>           Maximum encoder FPS (default: 60)
      --codec <CODEC>           h264 | h265 | av1 (default: h264)
      --i-frame-interval <SEC>  Keyframe interval in seconds (default: 2)
      --scaler <FILTER>         bilinear | bicubic | lanczos3 (default: lanczos3)
      --cas <STRENGTH>          Contrast Adaptive Sharpening 0.0..=1.0 (default: 0.0)
      --low-latency             Minimal buffering, 10 ms Opus, immediate present
      --no-audio                Disable Android audio forwarding
      --audio-bitrate <RATE>    Opus bitrate, e.g. 128K (default: 128K)
      --audio-buffer <MS>       Adaptive audio jitter target ms (default: 20)
      --no-clipboard-autosync   Disable background clipboard polling (Ctrl+V still syncs)
      --no-dynamic-bitrate      Disable AIMD automatic bitrate adaptation
      --hw-decoder <BACKEND>    auto | vulkan | vaapi | nvdec | d3d11va | videotoolbox | none
      --graphics-backend <API>  auto | vulkan | metal | dx12 | opengl | software
      --audio-backend <API>     auto | pipewire | pulseaudio | alsa | wasapi | coreaudio | oss | sndio | null
      --adb-path <PATH>         Override adb executable path
      --server-path <PATH>      Override parycr-server.dex path
      --force-adb-forward       Force adb forward instead of adb reverse
      --headless                Run without opening a desktop window
      --probe                   Probe host graphics, HW decode, audio, clipboard, and ADB
      --list-devices            List connected ADB devices and exit
  -h, --help                    Show this help message
  -V, --version                 Show version information"
}
