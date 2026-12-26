use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SOCKET_COUNTER: AtomicU32 = AtomicU32::new(1);

/// ADB transport tunnel direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelMode {
    /// Device connects back to a host loopback TCP listener (`adb reverse`).
    Reverse,
    /// Host connects to a device abstract Unix socket (`adb forward`).
    Forward,
}

/// Generates a unique Android abstract local socket name per session.
pub fn unique_socket_name() -> String {
    let pid = std::process::id();
    let seq = SOCKET_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!("parycr_{pid:x}_{seq:x}_{nanos:08x}")
}

/// RAII guard for an active `adb reverse` or `adb forward` rule.
#[derive(Debug)]
pub struct Tunnel {
    pub(crate) adb_path: PathBuf,
    pub(crate) serial: String,
    pub(crate) socket_name: String,
    pub(crate) local_port: u16,
    pub(crate) mode: TunnelMode,
    pub(crate) active: bool,
}

impl Tunnel {
    pub fn mode(&self) -> TunnelMode {
        self.mode
    }

    pub fn socket_name(&self) -> &str {
        &self.socket_name
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// Explicitly removes the ADB tunnel rule immediately.
    pub fn close(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let (subcmd, target) = match self.mode {
            TunnelMode::Reverse => ("reverse", format!("localabstract:{}", self.socket_name)),
            TunnelMode::Forward => ("forward", format!("tcp:{}", self.local_port)),
        };
        let _ = Command::new(&self.adb_path)
            .args(["-s", &self.serial, subcmd, "--remove", &target])
            .output();
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.close();
    }
}
