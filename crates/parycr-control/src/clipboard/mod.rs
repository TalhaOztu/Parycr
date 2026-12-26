//! Platform-isolated clipboard backend trait, probe, and in-memory fallback.

use std::sync::{Arc, Mutex};

use crate::error::ControlError;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod unix;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "macos")]
mod macos;

/// Concrete host clipboard backend selected at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardBackendKind {
    Wayland,
    X11,
    Win32,
    MacOsAppKit,
    Memory,
}

/// Abstract UTF-8 clipboard storage used by [`crate::ClipboardSync`].
pub trait ClipboardBackend: Send {
    fn kind(&self) -> ClipboardBackendKind;
    fn get_text(&self) -> Result<String, ControlError>;
    fn set_text(&mut self, text: &str) -> Result<(), ControlError>;
}

/// Thread-safe in-memory clipboard used in unit tests and headless environments.
#[derive(Debug, Clone, Default)]
pub struct MemoryClipboard {
    shared: Arc<Mutex<String>>,
}

impl MemoryClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_initial(text: impl Into<String>) -> Self {
        Self {
            shared: Arc::new(Mutex::new(text.into())),
        }
    }

    pub fn from_shared(shared: Arc<Mutex<String>>) -> Self {
        Self { shared }
    }

    pub fn shared(&self) -> Arc<Mutex<String>> {
        Arc::clone(&self.shared)
    }

    pub fn read(&self) -> Result<String, ControlError> {
        let guard = self
            .shared
            .lock()
            .map_err(|_| ControlError::ClipboardFailed("memory clipboard lock poisoned".into()))?;
        Ok(guard.clone())
    }

    pub fn write(&self, text: &str) -> Result<(), ControlError> {
        let mut guard = self
            .shared
            .lock()
            .map_err(|_| ControlError::ClipboardFailed("memory clipboard lock poisoned".into()))?;
        guard.clear();
        guard.push_str(text);
        Ok(())
    }
}

impl ClipboardBackend for MemoryClipboard {
    fn kind(&self) -> ClipboardBackendKind {
        ClipboardBackendKind::Memory
    }

    fn get_text(&self) -> Result<String, ControlError> {
        self.read()
    }

    fn set_text(&mut self, text: &str) -> Result<(), ControlError> {
        self.write(text)
    }
}

/// Reports which clipboard backend [`open_host_clipboard`] would select on this host.
pub fn probe_clipboard_backend() -> ClipboardBackendKind {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        unix::probe()
    }
    #[cfg(target_os = "windows")]
    {
        windows::probe()
    }
    #[cfg(target_os = "macos")]
    {
        macos::probe()
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "windows",
        target_os = "macos"
    )))]
    {
        ClipboardBackendKind::Memory
    }
}

/// Opens the best available clipboard backend for the current platform, falling back
/// cleanly to [`MemoryClipboard`] when running headless or without host clipboard tools.
pub fn open_host_clipboard() -> Box<dyn ClipboardBackend> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        unix::open()
    }
    #[cfg(target_os = "windows")]
    {
        windows::open()
    }
    #[cfg(target_os = "macos")]
    {
        macos::open()
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "windows",
        target_os = "macos"
    )))]
    {
        Box::new(MemoryClipboard::new())
    }
}
