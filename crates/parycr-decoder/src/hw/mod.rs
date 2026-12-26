//! Runtime hardware video decode probing across Linux/FreeBSD, Windows, macOS, and FFmpeg.

pub mod ffmpeg_hw;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod unix;
#[cfg(target_os = "windows")]
pub mod windows;

/// Hardware acceleration backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwBackendKind {
    Auto,
    VulkanVideo,
    VaApi,
    Nvdec,
    D3d11Va,
    VideoToolbox,
    None,
}

impl HwBackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::VulkanVideo => "vulkan-video",
            Self::VaApi => "vaapi",
            Self::Nvdec => "nvdec",
            Self::D3d11Va => "d3d11va",
            Self::VideoToolbox => "videotoolbox",
            Self::None => "none",
        }
    }
}

/// Result of probing a single hardware video decode backend at runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HwProbeReport {
    pub kind: HwBackendKind,
    pub available: bool,
    pub detail: String,
}

/// Probes all platform-native hardware video decode backends dynamically at runtime.
pub fn probe_available_backends() -> Vec<HwProbeReport> {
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
        Vec::new()
    }
}
