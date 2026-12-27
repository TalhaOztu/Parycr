//! OS-isolated interactive native window backends backed by runtime-loaded OpenGL contexts.

use parycr_decoder::DecodedFrame;

use crate::error::RenderError;
use crate::pacer::{PresentMode, ViewportRect};
use crate::platform::{GraphicsBackend, WindowSystem};
use crate::ScalerMode;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod unix;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "macos")]
mod macos;

/// Window creation parameters passed to [`NativeWindow::open`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub present_mode: PresentMode,
    pub resizable: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: "parycr".to_string(),
            width: 1280,
            height: 720,
            present_mode: PresentMode::Mailbox,
            resizable: true,
        }
    }
}

/// Active keyboard modifier flags reported by native windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct WindowModifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

/// Host mouse buttons emitted by native window backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowMouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Platform-neutral keyboard key codes mirroring `parycr-control::HostKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowKey {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Minus,
    Equals,
    LeftBracket,
    RightBracket,
    Backslash,
    Semicolon,
    Apostrophe,
    Grave,
    Comma,
    Period,
    Slash,
    Enter,
    Escape,
    Backspace,
    Tab,
    Space,
    Delete,
    Insert,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    ShiftLeft,
    ShiftRight,
    ControlLeft,
    ControlRight,
    AltLeft,
    AltRight,
    MetaLeft,
    MetaRight,
    VolumeUp,
    VolumeDown,
    Power,
    AndroidBack,
    AndroidHome,
    AndroidAppSwitch,
    Unknown,
}

/// Events produced by [`NativeWindow::poll_events`].
#[derive(Debug, Clone, PartialEq)]
pub enum WindowEvent {
    CloseRequested,
    Resized {
        width: u32,
        height: u32,
    },
    RedrawRequested,
    Key {
        key: WindowKey,
        pressed: bool,
        repeat: u32,
        modifiers: WindowModifiers,
        text: Option<String>,
    },
    PointerButton {
        button: WindowMouseButton,
        pressed: bool,
        x: f32,
        y: f32,
    },
    PointerMove {
        x: f32,
        y: f32,
    },
    Scroll {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
}

/// Cross-platform interactive desktop window presenting frames via [`crate::gl_pipeline::GlShaderPipeline`].
pub struct NativeWindow {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    inner: unix::PlatformWindow,
    #[cfg(target_os = "windows")]
    inner: windows::PlatformWindow,
    #[cfg(target_os = "macos")]
    inner: macos::PlatformWindow,
}

impl NativeWindow {
    /// Opens an interactive native window and initializes its OpenGL shader pipeline.
    pub fn open(config: WindowConfig) -> Result<Self, RenderError> {
        if config.width == 0 || config.height == 0 {
            return Err(RenderError::InvalidDimensions {
                width: config.width,
                height: config.height,
            });
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            Ok(Self {
                inner: unix::PlatformWindow::open(config)?,
            })
        }
        #[cfg(target_os = "windows")]
        {
            Ok(Self {
                inner: windows::PlatformWindow::open(config)?,
            })
        }
        #[cfg(target_os = "macos")]
        {
            Ok(Self {
                inner: macos::PlatformWindow::open(config)?,
            })
        }
        #[cfg(not(any(
            target_os = "linux",
            target_os = "freebsd",
            target_os = "windows",
            target_os = "macos"
        )))]
        {
            let _ = config;
            Err(RenderError::BackendUnavailable(
                "native window backend unavailable on this platform".to_string(),
            ))
        }
    }

    /// Drains all pending OS window/input events without blocking.
    pub fn poll_events(&mut self) -> Vec<WindowEvent> {
        self.inner.poll_events()
    }

    /// Uploads `frame`, executes GPU YUV->RGB + scaling (+ optional CAS), and swaps buffers.
    pub fn present_frame(
        &mut self,
        frame: &DecodedFrame,
        viewport: ViewportRect,
        scaler: ScalerMode,
        cas_strength: f32,
        rotation: u8,
    ) -> Result<(), RenderError> {
        self.inner
            .present_frame(frame, viewport, scaler, cas_strength, rotation)
    }

    /// Redraws the most recently uploaded frame from GPU textures and swaps buffers.
    pub fn redraw_last(
        &mut self,
        viewport: ViewportRect,
        scaler: ScalerMode,
        cas_strength: f32,
        rotation: u8,
    ) -> Result<(), RenderError> {
        self.inner
            .redraw_last(viewport, scaler, cas_strength, rotation)
    }

    /// Updates the native window title.
    pub fn set_title(&mut self, title: &str) {
        self.inner.set_title(title);
    }

    /// Updates the swap interval policy (`Fifo` = vsync, `Mailbox`/`Immediate` = unthrottled).
    pub fn set_present_mode(&mut self, mode: PresentMode) {
        self.inner.set_present_mode(mode);
    }

    /// Returns the current client area `(width, height)` in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.inner.size()
    }

    /// Returns the underlying windowing system (`X11`, `Win32`, `AppKit`).
    pub fn window_system(&self) -> WindowSystem {
        self.inner.window_system()
    }

    /// Returns the active GPU rendering backend (`OpenGl`).
    pub fn active_backend(&self) -> GraphicsBackend {
        self.inner.active_backend()
    }

    /// Reads back the current window framebuffer as top-down RGBA8 bytes.
    pub fn read_pixels_rgba(&self) -> Result<Vec<u8>, RenderError> {
        self.inner.read_pixels_rgba()
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "freebsd")))]
    pub(crate) fn send_synthetic_test_events(&self) {
        self.inner.send_synthetic_test_events();
    }
}
