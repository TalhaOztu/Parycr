use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use parycr_protocol::{BitrateMode, VideoCodec};

use crate::device::{parse_devices_output, select_device, AdbDevice};
use crate::error::AdbError;
use crate::socket::bind_ephemeral_listener;
use crate::tunnel::{unique_socket_name, Tunnel, TunnelMode};

/// Default remote location where `parycr-server.dex` is pushed on the device.
pub const DEFAULT_REMOTE_DEX_PATH: &str = "/data/local/tmp/parycr-server.dex";

/// Launch parameters forwarded to `com.parycr.server.Server` as `key=value` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerLaunchConfig {
    pub video_codec: VideoCodec,
    pub bitrate_bps: u32,
    pub bitrate_mode: BitrateMode,
    pub max_size: u32,
    pub max_fps: u16,
    pub i_frame_interval_s: u16,
    pub low_latency: bool,
    pub audio_enabled: bool,
    pub audio_bitrate_bps: u32,
    pub audio_frame_ms: u8,
    pub clipboard_autosync: bool,
    pub socket_name: String,
    pub tunnel_forward: bool,
    pub remote_dex_path: String,
}

impl Default for ServerLaunchConfig {
    fn default() -> Self {
        Self {
            video_codec: VideoCodec::H264,
            bitrate_bps: 12_000_000,
            bitrate_mode: BitrateMode::Cbr,
            max_size: 0,
            max_fps: 60,
            i_frame_interval_s: 2,
            low_latency: false,
            audio_enabled: true,
            audio_bitrate_bps: 128_000,
            audio_frame_ms: 20,
            clipboard_autosync: true,
            socket_name: "parycr".to_string(),
            tunnel_forward: false,
            remote_dex_path: DEFAULT_REMOTE_DEX_PATH.to_string(),
        }
    }
}

impl ServerLaunchConfig {
    /// Serializes configuration into the exact `key=value` format parsed by `Options.java`.
    pub fn to_server_args(&self) -> Vec<String> {
        vec![
            format!("socket_name={}", self.socket_name),
            format!("tunnel_forward={}", self.tunnel_forward),
            format!("video_codec={}", self.video_codec.as_str()),
            format!("video_bitrate={}", self.bitrate_bps),
            format!("bitrate_mode={}", self.bitrate_mode.as_str()),
            format!("max_size={}", self.max_size),
            format!("max_fps={}", self.max_fps),
            format!("i_frame_interval={}", self.i_frame_interval_s),
            format!("low_latency={}", self.low_latency),
            format!("audio={}", self.audio_enabled),
            format!("audio_bitrate={}", self.audio_bitrate_bps),
            format!("audio_frame_ms={}", self.audio_frame_ms),
            format!("clipboard_autosync={}", self.clipboard_autosync),
        ]
    }
}

/// RAII handle owning the remote `app_process` child and cleaning up the temp DEX on drop.
pub struct ServerProcess {
    adb_path: PathBuf,
    serial: String,
    remote_dex_path: String,
    child: Child,
    cleaned_up: bool,
}

impl ServerProcess {
    /// Checks whether the server launcher process has already exited.
    pub fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>, AdbError> {
        self.child.try_wait().map_err(AdbError::Io)
    }

    /// Terminates the `adb shell app_process` invocation and removes the temporary DEX.
    pub fn stop(&mut self) {
        if self.cleaned_up {
            return;
        }
        self.cleaned_up = true;
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = Command::new(&self.adb_path)
            .args(["-s", &self.serial, "shell", "rm", "-f", &self.remote_dex_path])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .output();
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Thin wrapper around the `adb` CLI for discovery, deployment, tunneling, and server launch.
#[derive(Debug, Clone)]
pub struct AdbClient {
    adb_path: PathBuf,
}

impl Default for AdbClient {
    fn default() -> Self {
        Self::new()
    }
}

impl AdbClient {
    /// Creates a client using `ADB` env var if set, otherwise `"adb"` from `PATH`.
    pub fn new() -> Self {
        let adb_path = std::env::var_os("ADB")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("adb"));
        Self { adb_path }
    }

    /// Creates a client targeting an explicit `adb` executable path.
    pub fn with_path(adb_path: impl Into<PathBuf>) -> Self {
        Self {
            adb_path: adb_path.into(),
        }
    }

    pub fn adb_path(&self) -> &Path {
        &self.adb_path
    }

    /// Runs `adb devices -l` and returns all attached devices.
    pub fn list_devices(&self) -> Result<Vec<AdbDevice>, AdbError> {
        let stdout = self.run_stdout(&["devices", "-l"])?;
        Ok(parse_devices_output(&stdout))
    }

    /// Lists devices and selects a single ready target matching optional `serial`.
    pub fn resolve_device(&self, serial: Option<&str>) -> Result<AdbDevice, AdbError> {
        let devices = self.list_devices()?;
        select_device(&devices, serial)
    }

    /// Pushes the local `parycr-server.dex` file to `remote_path` on the device.
    pub fn push_server(
        &self,
        serial: &str,
        local_dex: &Path,
        remote_path: &str,
    ) -> Result<(), AdbError> {
        if !local_dex.is_file() {
            return Err(AdbError::ServerBinaryMissing(local_dex.to_path_buf()));
        }
        let local_str = local_dex.to_string_lossy();
        self.run_stdout(&["-s", serial, "push", &local_str, remote_path])?;
        Ok(())
    }

    /// Sets up an `adb reverse` tunnel and returns the guard plus bound host loopback listener.
    pub fn setup_reverse(
        &self,
        serial: &str,
        socket_name: &str,
    ) -> Result<(Tunnel, TcpListener), AdbError> {
        let (listener, port) = bind_ephemeral_listener()?;
        let remote = format!("localabstract:{socket_name}");
        let local = format!("tcp:{port}");
        let out = Command::new(&self.adb_path)
            .args(["-s", serial, "reverse", &remote, &local])
            .output()
            .map_err(AdbError::from)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(AdbError::TunnelFailed(stderr));
        }
        let tunnel = Tunnel {
            adb_path: self.adb_path.clone(),
            serial: serial.to_string(),
            socket_name: socket_name.to_string(),
            local_port: port,
            mode: TunnelMode::Reverse,
            active: true,
        };
        Ok((tunnel, listener))
    }

    /// Sets up an `adb forward` tunnel from an OS-assigned host port to `localabstract:<socket>`.
    pub fn setup_forward(&self, serial: &str, socket_name: &str) -> Result<Tunnel, AdbError> {
        let (probe, port) = bind_ephemeral_listener()?;
        drop(probe);
        let local = format!("tcp:{port}");
        let remote = format!("localabstract:{socket_name}");
        let out = Command::new(&self.adb_path)
            .args(["-s", serial, "forward", &local, &remote])
            .output()
            .map_err(AdbError::from)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(AdbError::TunnelFailed(stderr));
        }
        Ok(Tunnel {
            adb_path: self.adb_path.clone(),
            serial: serial.to_string(),
            socket_name: socket_name.to_string(),
            local_port: port,
            mode: TunnelMode::Forward,
            active: true,
        })
    }

    /// Prefers `adb reverse` and falls back to `adb forward` if reverse tunneling is unavailable.
    pub fn setup_tunnel_auto(
        &self,
        serial: &str,
    ) -> Result<(Tunnel, Option<TcpListener>), AdbError> {
        let socket_name = unique_socket_name();
        match self.setup_reverse(serial, &socket_name) {
            Ok((tunnel, listener)) => Ok((tunnel, Some(listener))),
            Err(_) => {
                let tunnel = self.setup_forward(serial, &socket_name)?;
                Ok((tunnel, None))
            }
        }
    }

    /// Launches `com.parycr.server.Server` via Android `app_process` with the configured options.
    pub fn spawn_server(
        &self,
        serial: &str,
        config: &ServerLaunchConfig,
    ) -> Result<ServerProcess, AdbError> {
        let mut cmd = Command::new(&self.adb_path);
        cmd.args([
            "-s",
            serial,
            "shell",
            &format!("CLASSPATH={}", config.remote_dex_path),
            "app_process",
            "/",
            "com.parycr.server.Server",
        ]);
        for arg in config.to_server_args() {
            cmd.arg(arg);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let child = cmd.spawn().map_err(AdbError::from)?;
        Ok(ServerProcess {
            adb_path: self.adb_path.clone(),
            serial: serial.to_string(),
            remote_dex_path: config.remote_dex_path.clone(),
            child,
            cleaned_up: false,
        })
    }

    fn run_stdout(&self, args: &[&str]) -> Result<String, AdbError> {
        let output = Command::new(&self.adb_path)
            .args(args)
            .output()
            .map_err(AdbError::from)?;
        if !output.status.success() {
            return Err(AdbError::CommandFailed {
                cmd: format!("adb {}", args.join(" ")),
                code: output.status.code(),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}
