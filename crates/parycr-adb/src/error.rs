use std::error::Error;
use std::fmt;
use std::io;
use std::path::PathBuf;

/// Errors returned by ADB discovery, tunneling, deployment, and socket setup.
#[derive(Debug)]
pub enum AdbError {
    /// The `adb` executable could not be found on `PATH` or at the configured path.
    AdbNotFound,
    /// An `adb` command exited with a non-zero status.
    CommandFailed {
        cmd: String,
        code: Option<i32>,
        stderr: String,
    },
    /// No Android devices or emulators are currently attached.
    NoDevices,
    /// Multiple devices are attached and no `--serial` selector was supplied.
    MultipleDevices(Vec<String>),
    /// The requested `--serial` did not match any attached device.
    DeviceNotFound(String),
    /// The selected device is present but not in the `device` ready state.
    DeviceUnavailable { serial: String, state: String },
    /// Local `parycr-server.dex` binary could not be found.
    ServerBinaryMissing(PathBuf),
    /// Setting up an ADB reverse or forward tunnel failed.
    TunnelFailed(String),
    /// Timed out waiting for a socket connection or accept.
    Timeout(&'static str),
    /// Underlying OS I/O error.
    Io(io::Error),
}

impl fmt::Display for AdbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AdbNotFound => f.write_str("adb executable not found on PATH"),
            Self::CommandFailed { cmd, code, stderr } => {
                let code_str = code.map_or_else(|| "signal".to_string(), |c| c.to_string());
                write!(f, "adb command '{cmd}' failed (exit {code_str}): {stderr}")
            }
            Self::NoDevices => f.write_str("no Android devices connected via adb"),
            Self::MultipleDevices(serials) => write!(
                f,
                "multiple Android devices connected ({}); pass --serial",
                serials.join(", ")
            ),
            Self::DeviceNotFound(serial) => write!(f, "adb device '{serial}' not found"),
            Self::DeviceUnavailable { serial, state } => {
                write!(f, "adb device '{serial}' is not ready (state: {state})")
            }
            Self::ServerBinaryMissing(path) => {
                write!(f, "Android server DEX not found at {}", path.display())
            }
            Self::TunnelFailed(msg) => write!(f, "adb tunnel setup failed: {msg}"),
            Self::Timeout(op) => write!(f, "timed out during {op}"),
            Self::Io(err) => write!(f, "adb I/O error: {err}"),
        }
    }
}

impl Error for AdbError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for AdbError {
    fn from(err: io::Error) -> Self {
        if err.kind() == io::ErrorKind::NotFound {
            Self::AdbNotFound
        } else {
            Self::Io(err)
        }
    }
}
