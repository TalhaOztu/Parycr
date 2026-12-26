//! OS-isolated graphics backend and window-system runtime probes.

use std::fmt;
use std::str::FromStr;

use crate::RenderError;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod unix;

#[cfg(target_os = "windows")]
pub mod windows;

#[cfg(target_os = "macos")]
pub mod macos;

/// Graphics rendering backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphicsBackend {
    /// Automatically pick the best available hardware backend, falling back to software.
    #[default]
    Auto,
    Vulkan,
    Metal,
    Dx12,
    OpenGl,
    Software,
}

impl GraphicsBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Vulkan => "vulkan",
            Self::Metal => "metal",
            Self::Dx12 => "dx12",
            Self::OpenGl => "opengl",
            Self::Software => "software",
        }
    }
}

impl fmt::Display for GraphicsBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GraphicsBackend {
    type Err = RenderError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "vulkan" | "vk" => Ok(Self::Vulkan),
            "metal" | "mtl" => Ok(Self::Metal),
            "dx12" | "d3d12" => Ok(Self::Dx12),
            "opengl" | "gl" | "egl" => Ok(Self::OpenGl),
            "software" | "cpu" | "sw" => Ok(Self::Software),
            _ => Err(RenderError::InvalidConfig(format!(
                "unknown graphics backend: {s}"
            ))),
        }
    }
}

/// Detected host windowing system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSystem {
    Wayland,
    X11,
    Win32,
    AppKit,
    Headless,
}

impl WindowSystem {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::Win32 => "win32",
            Self::AppKit => "appkit",
            Self::Headless => "headless",
        }
    }
}

impl fmt::Display for WindowSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Availability status for one graphics backend discovered via runtime library probing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendProbeEntry {
    pub backend: GraphicsBackend,
    pub available: bool,
    pub library: Option<String>,
    pub detail: String,
}

/// Summary of graphics APIs and windowing libraries available on the current host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuProbeReport {
    pub window_system: WindowSystem,
    pub wayland_available: bool,
    pub x11_available: bool,
    pub backends: Vec<BackendProbeEntry>,
    pub preferred_backend: GraphicsBackend,
}

impl GpuProbeReport {
    /// Looks up the probe entry for `backend`, if reported on this platform.
    pub fn find(&self, backend: GraphicsBackend) -> Option<&BackendProbeEntry> {
        self.backends.iter().find(|entry| entry.backend == backend)
    }

    /// Returns `true` when `backend` is usable on this host.
    pub fn is_available(&self, backend: GraphicsBackend) -> bool {
        match backend {
            GraphicsBackend::Software => true,
            GraphicsBackend::Auto => true,
            other => self.find(other).is_some_and(|e| e.available),
        }
    }
}

/// Detects the active host windowing system without linking any windowing crate.
pub fn detect_window_system() -> WindowSystem {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        unix::detect_window_system()
    }
    #[cfg(target_os = "windows")]
    {
        windows::detect_window_system()
    }
    #[cfg(target_os = "macos")]
    {
        macos::detect_window_system()
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "windows",
        target_os = "macos"
    )))]
    {
        WindowSystem::Headless
    }
}

/// Probes graphics APIs and windowing libraries available at runtime via `dlopen` / `LoadLibraryA`.
pub fn probe_graphics_backends() -> GpuProbeReport {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        unix::probe_graphics_backends()
    }
    #[cfg(target_os = "windows")]
    {
        windows::probe_graphics_backends()
    }
    #[cfg(target_os = "macos")]
    {
        macos::probe_graphics_backends()
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "windows",
        target_os = "macos"
    )))]
    {
        GpuProbeReport {
            window_system: WindowSystem::Headless,
            wayland_available: false,
            x11_available: false,
            backends: vec![BackendProbeEntry {
                backend: GraphicsBackend::Software,
                available: true,
                library: None,
                detail: "built-in CPU reference renderer".to_string(),
            }],
            preferred_backend: GraphicsBackend::Software,
        }
    }
}
