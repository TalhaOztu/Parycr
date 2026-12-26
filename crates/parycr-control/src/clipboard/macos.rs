//! macOS AppKit pasteboard backend via `pbpaste`/`pbcopy` with UTF-8 locale.

use std::env;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use crate::error::ControlError;

use super::{ClipboardBackend, ClipboardBackendKind, MemoryClipboard};

pub(super) struct MacOsClipboard;

impl ClipboardBackend for MacOsClipboard {
    fn kind(&self) -> ClipboardBackendKind {
        ClipboardBackendKind::MacOsAppKit
    }

    fn get_text(&self) -> Result<String, ControlError> {
        let output = Command::new("pbpaste")
            .env("LC_CTYPE", "UTF-8")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ControlError::ClipboardFailed(format!(
                "pbpaste exited with {}: {}",
                output.status,
                stderr.trim()
            )));
        }

        String::from_utf8(output.stdout)
            .map_err(|err| ControlError::ClipboardFailed(format!("invalid UTF-8 from pbpaste: {err}")))
    }

    fn set_text(&mut self, text: &str) -> Result<(), ControlError> {
        let mut child = Command::new("pbcopy")
            .env("LC_CTYPE", "UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
            stdin.flush()?;
        }

        let status = child.wait()?;
        if !status.success() {
            return Err(ControlError::ClipboardFailed(format!(
                "pbcopy exited with {status}"
            )));
        }
        Ok(())
    }
}

pub(super) fn probe() -> ClipboardBackendKind {
    if command_exists("pbpaste") && command_exists("pbcopy") {
        ClipboardBackendKind::MacOsAppKit
    } else {
        ClipboardBackendKind::Memory
    }
}

pub(super) fn open() -> Box<dyn ClipboardBackend> {
    if command_exists("pbpaste") && command_exists("pbcopy") {
        Box::new(MacOsClipboard)
    } else {
        Box::new(MemoryClipboard::new())
    }
}

fn command_exists(program: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(program);
        if let Ok(meta) = candidate.metadata() {
            if meta.is_file() && (meta.permissions().mode() & 0o111) != 0 {
                return true;
            }
        }
    }
    false
}
