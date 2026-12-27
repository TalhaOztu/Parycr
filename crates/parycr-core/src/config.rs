use std::path::PathBuf;
use std::time::Duration;

use parycr_adb::{ServerLaunchConfig, DEFAULT_REMOTE_DEX_PATH};
use parycr_audio::{AudioBackendKind, AudioEngineConfig, AudioOutputConfig, JitterConfig};
use parycr_decoder::{ColorInfo, DecoderConfig, HwBackendKind};
use parycr_protocol::{BitrateMode, VideoCodec};
use parycr_render::{GraphicsBackend, PresentMode, RenderConfig, ScalerMode};

use crate::error::CoreError;

/// Complete configuration governing a `parycr` mirroring session.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionConfig {
    pub serial: Option<String>,
    pub adb_path: Option<PathBuf>,
    pub server_dex_path: Option<PathBuf>,
    pub video_codec: VideoCodec,
    pub bitrate_bps: u32,
    pub min_bitrate_bps: u32,
    pub bitrate_mode: BitrateMode,
    pub max_size: u32,
    pub max_fps: u16,
    pub i_frame_interval_s: u16,
    pub hw_decoder: HwBackendKind,
    pub allow_sw_decode_fallback: bool,
    pub graphics_backend: GraphicsBackend,
    pub scaler: ScalerMode,
    pub cas_strength: f32,
    pub present_mode: PresentMode,
    pub refresh_rate_hz: u32,
    pub window_width: u32,
    pub window_height: u32,
    pub low_latency: bool,
    pub audio_enabled: bool,
    pub audio_bitrate_bps: u32,
    pub audio_buffer_ms: u32,
    pub audio_backend: AudioBackendKind,
    pub clipboard_autosync: bool,
    pub dynamic_bitrate: bool,
    pub force_adb_forward: bool,
    pub headless: bool,
    pub connect_timeout: Duration,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            serial: None,
            adb_path: None,
            server_dex_path: None,
            video_codec: VideoCodec::H264,
            bitrate_bps: 12_000_000,
            min_bitrate_bps: 1_000_000,
            bitrate_mode: BitrateMode::Cbr,
            max_size: 0,
            max_fps: 60,
            i_frame_interval_s: 2,
            hw_decoder: HwBackendKind::Auto,
            allow_sw_decode_fallback: true,
            graphics_backend: GraphicsBackend::Auto,
            scaler: ScalerMode::Lanczos3,
            cas_strength: 0.0,
            present_mode: PresentMode::Mailbox,
            refresh_rate_hz: 60,
            window_width: 1280,
            window_height: 720,
            low_latency: false,
            audio_enabled: true,
            audio_bitrate_bps: 128_000,
            audio_buffer_ms: 20,
            audio_backend: AudioBackendKind::Auto,
            clipboard_autosync: true,
            dynamic_bitrate: true,
            force_adb_forward: false,
            headless: false,
            connect_timeout: Duration::from_secs(10),
        }
    }
}

impl SessionConfig {
    /// Validates all cross-crate invariants before starting a session.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.bitrate_bps == 0 {
            return Err(CoreError::InvalidConfig(
                "bitrate must be greater than zero".to_string(),
            ));
        }
        if self.min_bitrate_bps == 0 {
            return Err(CoreError::InvalidConfig(
                "min_bitrate_bps must be greater than zero".to_string(),
            ));
        }
        if self.i_frame_interval_s == 0 {
            return Err(CoreError::InvalidConfig(
                "i_frame_interval must be >= 1 second".to_string(),
            ));
        }
        if !self.cas_strength.is_finite() || !(0.0..=1.0).contains(&self.cas_strength) {
            return Err(CoreError::InvalidConfig(format!(
                "cas strength must be within 0.0..=1.0, got {}",
                self.cas_strength
            )));
        }
        if self.audio_enabled && (self.audio_bitrate_bps < 6_000 || self.audio_bitrate_bps > 510_000)
        {
            return Err(CoreError::InvalidConfig(format!(
                "audio_bitrate must be in 6000..=510000 bps, got {}",
                self.audio_bitrate_bps
            )));
        }
        if self.audio_enabled && self.audio_buffer_ms == 0 {
            return Err(CoreError::InvalidConfig(
                "audio_buffer must be >= 1 ms".to_string(),
            ));
        }
        if self.window_width == 0 || self.window_height == 0 {
            return Err(CoreError::InvalidConfig(
                "window dimensions must be non-zero".to_string(),
            ));
        }
        if self.connect_timeout.is_zero() {
            return Err(CoreError::InvalidConfig(
                "connect_timeout must be non-zero".to_string(),
            ));
        }
        Ok(())
    }

    /// Returns the effective presentation mode after applying `--low-latency`.
    pub fn effective_present_mode(&self) -> PresentMode {
        if self.low_latency {
            PresentMode::Immediate
        } else {
            self.present_mode
        }
    }

    /// Returns the effective Opus frame duration in milliseconds (`10` in low-latency mode).
    pub fn effective_audio_frame_ms(&self) -> u8 {
        if self.low_latency {
            10
        } else {
            20
        }
    }

    /// Returns the effective initial audio jitter buffer target in milliseconds.
    pub fn effective_audio_buffer_ms(&self) -> u32 {
        if self.low_latency {
            self.audio_buffer_ms.clamp(5, 15)
        } else {
            self.audio_buffer_ms
        }
    }

    /// Returns the effective minimum bitrate floor for AIMD adaptation.
    pub fn effective_min_bitrate_bps(&self) -> u32 {
        self.min_bitrate_bps.min(self.bitrate_bps)
    }

    /// Resolves `parycr-server.dex` from explicit config, `PARYCR_SERVER_PATH`,
    /// executable directory, or workspace default `android-server/build/parycr-server.dex`.
    pub fn resolve_server_dex_path(&self) -> PathBuf {
        if let Some(path) = &self.server_dex_path {
            return path.clone();
        }
        if let Some(env_path) = std::env::var_os("PARYCR_SERVER_PATH") {
            if !env_path.is_empty() {
                return PathBuf::from(env_path);
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let candidate = dir.join("parycr-server.dex");
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
        PathBuf::from("android-server/build/parycr-server.dex")
    }

    /// Builds Android server launch parameters matching this session configuration.
    pub fn to_server_launch_config(
        &self,
        socket_name: String,
        tunnel_forward: bool,
    ) -> ServerLaunchConfig {
        ServerLaunchConfig {
            video_codec: self.video_codec,
            bitrate_bps: self.bitrate_bps,
            bitrate_mode: self.bitrate_mode,
            max_size: self.max_size,
            max_fps: self.max_fps,
            i_frame_interval_s: self.i_frame_interval_s,
            low_latency: self.low_latency,
            audio_enabled: self.audio_enabled,
            audio_bitrate_bps: self.audio_bitrate_bps,
            audio_frame_ms: self.effective_audio_frame_ms(),
            clipboard_autosync: self.clipboard_autosync,
            socket_name,
            tunnel_forward,
            remote_dex_path: DEFAULT_REMOTE_DEX_PATH.to_string(),
        }
    }

    /// Builds the `parycr-decoder` configuration for the negotiated stream colorimetry.
    pub fn to_decoder_config(&self, codec: VideoCodec, color: ColorInfo) -> DecoderConfig {
        DecoderConfig {
            codec,
            preferred_hw: self.hw_decoder,
            allow_sw_fallback: self.allow_sw_decode_fallback,
            color,
            pool_capacity: 6,
            threads: 0,
        }
    }

    /// Builds the `parycr-render` configuration.
    pub fn to_render_config(&self, rotation: u8) -> RenderConfig {
        RenderConfig {
            backend: self.graphics_backend,
            scaler: self.scaler,
            cas_strength: self.cas_strength,
            present_mode: self.effective_present_mode(),
            refresh_rate_hz: self.refresh_rate_hz,
            width: self.window_width,
            height: self.window_height,
            rotation,
            allow_software_fallback: true,
        }
    }

    /// Builds the `parycr-audio` configuration matching negotiated stream parameters.
    pub fn to_audio_config(&self, sample_rate: u32, channels: u16) -> AudioEngineConfig {
        let target_ms = self.effective_audio_buffer_ms();
        let min_ms = if self.low_latency {
            5
        } else {
            target_ms.min(10)
        };
        let max_ms = if self.low_latency {
            target_ms.max(30)
        } else {
            target_ms.max(60)
        };
        AudioEngineConfig {
            sample_rate,
            channels,
            jitter: JitterConfig {
                sample_rate,
                channels,
                target_ms,
                min_ms,
                max_ms,
                low_latency: self.low_latency,
            },
            output: AudioOutputConfig {
                sample_rate,
                channels,
                buffer_ms: if self.low_latency { 10 } else { 20 },
                app_name: "parycr".to_string(),
                stream_name: "Android Audio".to_string(),
            },
            preferred_backend: self.audio_backend,
        }
    }
}
