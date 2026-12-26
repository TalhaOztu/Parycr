//! Linux/FreeBSD clipboard backend supporting Wayland (`wl-clipboard`) and X11 (`xclip`/`xsel`).

use std::env;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use crate::error::ControlError;

use super::{ClipboardBackend, ClipboardBackendKind, MemoryClipboard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnixTool {
    WlClipboard,
    Xclip,
    Xsel,
}

pub(super) struct UnixClipboard {
    tool: UnixTool,
}

impl UnixClipboard {
    fn new(tool: UnixTool) -> Self {
        Self { tool }
    }
}

impl ClipboardBackend for UnixClipboard {
    fn kind(&self) -> ClipboardBackendKind {
        match self.tool {
            UnixTool::WlClipboard => ClipboardBackendKind::Wayland,
            UnixTool::Xclip | UnixTool::Xsel => ClipboardBackendKind::X11,
        }
    }

    fn get_text(&self) -> Result<String, ControlError> {
        let mut cmd = match self.tool {
            UnixTool::WlClipboard => {
                let mut c = Command::new("wl-paste");
                c.arg("--no-newline");
                c
            }
            UnixTool::Xclip => {
                let mut c = Command::new("xclip");
                c.args(["-selection", "clipboard", "-o"]);
                c
            }
            UnixTool::Xsel => {
                let mut c = Command::new("xsel");
                c.args(["--clipboard", "--output"]);
                c
            }
        };

        let output = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if is_empty_clipboard_stderr(self.tool, &stderr) {
                return Ok(String::new());
            }
            return Err(ControlError::ClipboardFailed(format!(
                "{} exited with {}: {}",
                tool_name(self.tool),
                output.status,
                stderr.trim()
            )));
        }

        String::from_utf8(output.stdout).map_err(|err| {
            ControlError::ClipboardFailed(format!(
                "invalid UTF-8 from {}: {err}",
                tool_name(self.tool)
            ))
        })
    }

    fn set_text(&mut self, text: &str) -> Result<(), ControlError> {
        // Wayland/X11 clipboard tools commonly fork a background owner process.
        // Redirect stdout/stderr to /dev/null and drop stdin before waiting so the
        // daemonized child never keeps a pipe open and hangs `wait()`.
        if self.tool == UnixTool::WlClipboard && text.is_empty() {
            let status = Command::new("wl-copy")
                .arg("--clear")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?;
            if !status.success() {
                return Err(ControlError::ClipboardFailed(format!(
                    "wl-copy --clear exited with {status}"
                )));
            }
            return Ok(());
        }

        let mut cmd = match self.tool {
            UnixTool::WlClipboard => Command::new("wl-copy"),
            UnixTool::Xclip => {
                let mut c = Command::new("xclip");
                c.args(["-selection", "clipboard", "-i"]);
                c
            }
            UnixTool::Xsel => {
                let mut c = Command::new("xsel");
                c.args(["--clipboard", "--input"]);
                c
            }
        };

        let mut child = cmd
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
                "{} exited with {status}",
                tool_name(self.tool)
            )));
        }
        Ok(())
    }
}

pub(super) fn probe() -> ClipboardBackendKind {
    match detect_tool() {
        Some(UnixTool::WlClipboard) => ClipboardBackendKind::Wayland,
        Some(UnixTool::Xclip | UnixTool::Xsel) => ClipboardBackendKind::X11,
        None => ClipboardBackendKind::Memory,
    }
}

pub(super) fn open() -> Box<dyn ClipboardBackend> {
    match detect_tool() {
        Some(tool) => Box::new(UnixClipboard::new(tool)),
        None => Box::new(MemoryClipboard::new()),
    }
}

fn detect_tool() -> Option<UnixTool> {
    if has_non_empty_env("WAYLAND_DISPLAY")
        && command_exists("wl-paste")
        && command_exists("wl-copy")
    {
        return Some(UnixTool::WlClipboard);
    }
    if has_non_empty_env("DISPLAY") {
        if command_exists("xclip") {
            return Some(UnixTool::Xclip);
        }
        if command_exists("xsel") {
            return Some(UnixTool::Xsel);
        }
    }
    None
}

fn has_non_empty_env(name: &str) -> bool {
    env::var_os(name).is_some_and(|v| !v.is_empty())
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

fn is_empty_clipboard_stderr(tool: UnixTool, stderr: &str) -> bool {
    match tool {
        UnixTool::WlClipboard => {
            stderr.contains("Nothing is copied") || stderr.contains("No selection")
        }
        UnixTool::Xclip => {
            stderr.contains("target STRING not available")
                || stderr.contains("target UTF8_STRING not available")
                || stderr.contains("selection CLIPBOARD is empty")
        }
        UnixTool::Xsel => stderr.trim().is_empty(),
    }
}

const fn tool_name(tool: UnixTool) -> &'static str {
    match tool {
        UnixTool::WlClipboard => "wl-clipboard",
        UnixTool::Xclip => "xclip",
        UnixTool::Xsel => "xsel",
    }
}
