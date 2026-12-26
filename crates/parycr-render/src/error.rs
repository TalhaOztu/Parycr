//! Error types returned by `parycr-render`.

use std::error::Error;
use std::fmt;

/// Errors produced during renderer initialization, shader compilation, or frame rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    /// Requested graphics backend or runtime library is unavailable on this system.
    BackendUnavailable(String),
    /// Native window or headless surface creation failed.
    WindowCreationFailed(String),
    /// Shader compilation or program linking failed.
    ShaderCompileFailed(String),
    /// Swapchain/surface operation (present, resize, make-current) failed.
    SurfaceError(String),
    /// Renderer configuration contained an out-of-range or invalid setting.
    InvalidConfig(String),
    /// Frame, texture, or viewport dimensions were zero, oversized, or mismatched plane lengths.
    InvalidDimensions { width: u32, height: u32 },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BackendUnavailable(msg) => write!(f, "graphics backend unavailable: {msg}"),
            Self::WindowCreationFailed(msg) => write!(f, "window creation failed: {msg}"),
            Self::ShaderCompileFailed(msg) => write!(f, "shader compile failed: {msg}"),
            Self::SurfaceError(msg) => write!(f, "surface error: {msg}"),
            Self::InvalidConfig(msg) => write!(f, "invalid render config: {msg}"),
            Self::InvalidDimensions { width, height } => {
                write!(f, "invalid dimensions: {width}x{height}")
            }
        }
    }
}

impl Error for RenderError {}
