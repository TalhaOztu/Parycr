use std::fmt;
use std::path::Path;

use parycr_adb::{AdbClient, AdbDevice};
use parycr_audio::{probe_audio_backends, AudioBackendKind};
use parycr_control::{probe_clipboard_backend, ClipboardBackendKind};
use parycr_decoder::{
    probe_available_backends, probe_ffmpeg_hw, FfmpegHwProbeReport, HwProbeReport,
};
use parycr_render::{detect_window_system, probe_graphics_backends, GpuProbeReport, WindowSystem};

/// Aggregated runtime probe report across ADB, video decode, graphics, audio, and clipboard.
#[derive(Debug)]
pub struct SystemDiagnostics {
    pub adb_path: String,
    pub adb_devices: Result<Vec<AdbDevice>, String>,
    pub hw_decoders: Vec<HwProbeReport>,
    pub ffmpeg_hw: Result<FfmpegHwProbeReport, String>,
    pub window_system: WindowSystem,
    pub graphics: GpuProbeReport,
    pub audio_backends: Vec<AudioBackendKind>,
    pub clipboard_backend: ClipboardBackendKind,
}

/// Probes every host subsystem dynamically without requiring a live device or display server.
pub fn probe_system(adb_path: Option<&Path>) -> SystemDiagnostics {
    let client = match adb_path {
        Some(path) => AdbClient::with_path(path),
        None => AdbClient::new(),
    };
    let adb_path_str = client.adb_path().display().to_string();
    let adb_devices = client.list_devices().map_err(|e| e.to_string());

    SystemDiagnostics {
        adb_path: adb_path_str,
        adb_devices,
        hw_decoders: probe_available_backends(),
        ffmpeg_hw: probe_ffmpeg_hw().map_err(|e| e.to_string()),
        window_system: detect_window_system(),
        graphics: probe_graphics_backends(),
        audio_backends: probe_audio_backends(),
        clipboard_backend: probe_clipboard_backend(),
    }
}

impl fmt::Display for SystemDiagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "parycr system diagnostics ({}-{})",
            std::env::consts::OS,
            std::env::consts::ARCH
        )?;
        writeln!(f, "  adb: {}", self.adb_path)?;
        match &self.adb_devices {
            Ok(list) if list.is_empty() => writeln!(f, "  devices: none attached")?,
            Ok(list) => {
                for d in list {
                    let model = d.model.as_deref().unwrap_or("unknown");
                    writeln!(f, "  device: {} ({}, model={model})", d.serial, d.state)?;
                }
            }
            Err(err) => writeln!(f, "  devices: unavailable ({err})")?,
        }
        writeln!(f, "  window system: {}", self.window_system)?;
        writeln!(
            f,
            "  graphics preferred: {}",
            self.graphics.preferred_backend
        )?;
        for entry in &self.graphics.backends {
            writeln!(
                f,
                "    - {}: {} ({})",
                entry.backend,
                if entry.available { "yes" } else { "no" },
                entry.detail
            )?;
        }
        writeln!(f, "  hw video decoders:")?;
        for report in &self.hw_decoders {
            writeln!(
                f,
                "    - {}: {} ({})",
                report.kind.as_str(),
                if report.available { "yes" } else { "no" },
                report.detail
            )?;
        }
        match &self.ffmpeg_hw {
            Ok(hw) => {
                let active = hw
                    .devices
                    .iter()
                    .filter(|d| d.available)
                    .map(|d| d.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(
                    f,
                    "  ffmpeg hw bridge: avcodec={} avutil={} (devices: {})",
                    hw.avcodec_lib,
                    hw.avutil_lib,
                    if active.is_empty() { "none" } else { &active }
                )?;
            }
            Err(err) => writeln!(f, "  ffmpeg hw bridge: unavailable ({err})")?,
        }
        let audio_list = self
            .audio_backends
            .iter()
            .map(|b| b.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            f,
            "  audio backends: {}",
            if audio_list.is_empty() {
                "none"
            } else {
                &audio_list
            }
        )?;
        writeln!(f, "  clipboard backend: {:?}", self.clipboard_backend)
    }
}
