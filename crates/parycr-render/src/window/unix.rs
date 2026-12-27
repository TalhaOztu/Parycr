//! Linux/FreeBSD X11 + EGL (OpenGL 3.3 Core / ES 3.0) interactive window backend (runtime-loaded).

use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CString};
use std::mem::ManuallyDrop;
use std::ptr;

use parycr_decoder::DecodedFrame;

use crate::dynlib::DynamicLibrary;
use crate::error::RenderError;
use crate::gl_pipeline::GlShaderPipeline;
use crate::pacer::{PresentMode, ViewportRect};
use crate::platform::{GraphicsBackend, WindowSystem};
use crate::window::{WindowConfig, WindowEvent, WindowKey, WindowModifiers, WindowMouseButton};
use crate::ScalerMode;

type XDisplay = *mut c_void;
type XWindow = c_ulong;
type XAtom = c_ulong;
type KeySym = c_ulong;
#[cfg(test)]
type KeyCode = u8;

type EglDisplay = *mut c_void;
type EglConfig = *mut c_void;
type EglContext = *mut c_void;
type EglSurface = *mut c_void;
type EglBoolean = c_uint;
type EglEnum = c_uint;
type EglInt = c_int;

const X_KEY_PRESS: c_int = 2;
const X_KEY_RELEASE: c_int = 3;
const X_BUTTON_PRESS: c_int = 4;
const X_BUTTON_RELEASE: c_int = 5;
const X_MOTION_NOTIFY: c_int = 6;
const X_EXPOSE: c_int = 12;
const X_CONFIGURE_NOTIFY: c_int = 22;
const X_CLIENT_MESSAGE: c_int = 33;

const X_KEY_PRESS_MASK: c_long = 1 << 0;
const X_KEY_RELEASE_MASK: c_long = 1 << 1;
const X_BUTTON_PRESS_MASK: c_long = 1 << 2;
const X_BUTTON_RELEASE_MASK: c_long = 1 << 3;
const X_POINTER_MOTION_MASK: c_long = 1 << 6;
const X_EXPOSURE_MASK: c_long = 1 << 15;
const X_STRUCTURE_NOTIFY_MASK: c_long = 1 << 17;

const X_SHIFT_MASK: c_uint = 1 << 0;
const X_CONTROL_MASK: c_uint = 1 << 2;
const X_MOD1_MASK: c_uint = 1 << 3;
const X_MOD4_MASK: c_uint = 1 << 6;

const X_BUTTON1: c_uint = 1;
const X_BUTTON2: c_uint = 2;
const X_BUTTON3: c_uint = 3;
const X_BUTTON4: c_uint = 4;
const X_BUTTON5: c_uint = 5;
const X_BUTTON6: c_uint = 6;
const X_BUTTON7: c_uint = 7;
const X_BUTTON8: c_uint = 8;
const X_BUTTON9: c_uint = 9;

const EGL_FALSE: EglBoolean = 0;
const EGL_NONE: EglInt = 0x3038;
const EGL_RED_SIZE: EglInt = 0x3024;
const EGL_GREEN_SIZE: EglInt = 0x3023;
const EGL_BLUE_SIZE: EglInt = 0x3022;
const EGL_ALPHA_SIZE: EglInt = 0x3021;
const EGL_SURFACE_TYPE: EglInt = 0x3033;
const EGL_WINDOW_BIT: EglInt = 0x0004;
const EGL_RENDERABLE_TYPE: EglInt = 0x3040;
const EGL_OPENGL_BIT: EglInt = 0x0008;
const EGL_OPENGL_ES3_BIT: EglInt = 0x0040;
const EGL_OPENGL_ES_API: EglEnum = 0x30A0;
const EGL_OPENGL_API: EglEnum = 0x30A2;
const EGL_CONTEXT_MAJOR_VERSION: EglInt = 0x3098;
const EGL_CONTEXT_MINOR_VERSION: EglInt = 0x30FB;
const EGL_CONTEXT_OPENGL_PROFILE_MASK: EglInt = 0x30FD;
const EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT: EglInt = 0x0000_0001;

/// Exact 192-byte LP64 `XEvent` union buffer (offsets verified against `/usr/include/X11/Xlib.h`).
#[repr(C, align(8))]
struct RawXEvent([u8; 192]);

impl RawXEvent {
    fn zeroed() -> Self {
        Self([0u8; 192])
    }

    fn read_i32(&self, offset: usize) -> i32 {
        i32::from_ne_bytes(self.0[offset..offset + 4].try_into().unwrap())
    }

    fn read_u32(&self, offset: usize) -> u32 {
        u32::from_ne_bytes(self.0[offset..offset + 4].try_into().unwrap())
    }

    fn read_ulong(&self, offset: usize) -> c_ulong {
        let sz = std::mem::size_of::<c_ulong>();
        let mut arr = [0u8; 8];
        arr[..sz].copy_from_slice(&self.0[offset..offset + sz]);
        u64::from_ne_bytes(arr) as c_ulong
    }

    #[cfg(test)]
    fn write_i32(&mut self, offset: usize, v: i32) {
        self.0[offset..offset + 4].copy_from_slice(&v.to_ne_bytes());
    }

    #[cfg(test)]
    fn write_u32(&mut self, offset: usize, v: u32) {
        self.0[offset..offset + 4].copy_from_slice(&v.to_ne_bytes());
    }

    #[cfg(test)]
    fn write_usize(&mut self, offset: usize, v: usize) {
        let sz = std::mem::size_of::<usize>();
        self.0[offset..offset + sz].copy_from_slice(&v.to_ne_bytes());
    }

    #[cfg(test)]
    fn write_ulong(&mut self, offset: usize, v: c_ulong) {
        let sz = std::mem::size_of::<c_ulong>();
        self.0[offset..offset + sz].copy_from_slice(&v.to_ne_bytes());
    }

    fn event_type(&self) -> c_int {
        self.read_i32(0)
    }
}

type XOpenDisplayFn = unsafe extern "C" fn(*const c_char) -> XDisplay;
type XCloseDisplayFn = unsafe extern "C" fn(XDisplay) -> c_int;
type XDefaultScreenFn = unsafe extern "C" fn(XDisplay) -> c_int;
type XRootWindowFn = unsafe extern "C" fn(XDisplay, c_int) -> XWindow;
type XCreateSimpleWindowFn = unsafe extern "C" fn(
    XDisplay,
    XWindow,
    c_int,
    c_int,
    c_uint,
    c_uint,
    c_uint,
    c_ulong,
    c_ulong,
) -> XWindow;
type XDestroyWindowFn = unsafe extern "C" fn(XDisplay, XWindow) -> c_int;
type XSelectInputFn = unsafe extern "C" fn(XDisplay, XWindow, c_long) -> c_int;
type XStoreNameFn = unsafe extern "C" fn(XDisplay, XWindow, *const c_char) -> c_int;
type XInternAtomFn = unsafe extern "C" fn(XDisplay, *const c_char, c_int) -> XAtom;
type XSetWmProtocolsFn = unsafe extern "C" fn(XDisplay, XWindow, *mut XAtom, c_int) -> c_int;
type XMapWindowFn = unsafe extern "C" fn(XDisplay, XWindow) -> c_int;
type XFlushFn = unsafe extern "C" fn(XDisplay) -> c_int;
type XPendingFn = unsafe extern "C" fn(XDisplay) -> c_int;
type XNextEventFn = unsafe extern "C" fn(XDisplay, *mut RawXEvent) -> c_int;
type XLookupStringFn =
    unsafe extern "C" fn(*mut RawXEvent, *mut c_char, c_int, *mut KeySym, *mut c_void) -> c_int;
#[cfg(test)]
type XKeysymToKeycodeFn = unsafe extern "C" fn(XDisplay, KeySym) -> KeyCode;
#[cfg(test)]
type XSendEventFn = unsafe extern "C" fn(XDisplay, XWindow, c_int, c_long, *mut RawXEvent) -> c_int;
#[cfg(test)]
type XSyncFn = unsafe extern "C" fn(XDisplay, c_int) -> c_int;

type EglGetDisplayFn = unsafe extern "C" fn(*mut c_void) -> EglDisplay;
type EglInitializeFn = unsafe extern "C" fn(EglDisplay, *mut EglInt, *mut EglInt) -> EglBoolean;
type EglTerminateFn = unsafe extern "C" fn(EglDisplay) -> EglBoolean;
type EglBindApiFn = unsafe extern "C" fn(EglEnum) -> EglBoolean;
type EglChooseConfigFn =
    unsafe extern "C" fn(EglDisplay, *const EglInt, *mut EglConfig, EglInt, *mut EglInt) -> EglBoolean;
type EglCreateWindowSurfaceFn =
    unsafe extern "C" fn(EglDisplay, EglConfig, XWindow, *const EglInt) -> EglSurface;
type EglDestroySurfaceFn = unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBoolean;
type EglCreateContextFn =
    unsafe extern "C" fn(EglDisplay, EglConfig, EglContext, *const EglInt) -> EglContext;
type EglDestroyContextFn = unsafe extern "C" fn(EglDisplay, EglContext) -> EglBoolean;
type EglMakeCurrentFn =
    unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContext) -> EglBoolean;
type EglSwapIntervalFn = unsafe extern "C" fn(EglDisplay, EglInt) -> EglBoolean;
type EglSwapBuffersFn = unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBoolean;
type EglGetProcAddressFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;

fn x_modifiers(state: c_uint) -> WindowModifiers {
    WindowModifiers {
        shift: (state & X_SHIFT_MASK) != 0,
        ctrl: (state & X_CONTROL_MASK) != 0,
        alt: (state & X_MOD1_MASK) != 0,
        meta: (state & X_MOD4_MASK) != 0,
    }
}

fn map_x_keysym(sym: KeySym) -> WindowKey {
    match sym {
        0x0061 | 0x0041 => WindowKey::A,
        0x0062 | 0x0042 => WindowKey::B,
        0x0063 | 0x0043 => WindowKey::C,
        0x0064 | 0x0044 => WindowKey::D,
        0x0065 | 0x0045 => WindowKey::E,
        0x0066 | 0x0046 => WindowKey::F,
        0x0067 | 0x0047 => WindowKey::G,
        0x0068 | 0x0048 => WindowKey::H,
        0x0069 | 0x0049 => WindowKey::I,
        0x006A | 0x004A => WindowKey::J,
        0x006B | 0x004B => WindowKey::K,
        0x006C | 0x004C => WindowKey::L,
        0x006D | 0x004D => WindowKey::M,
        0x006E | 0x004E => WindowKey::N,
        0x006F | 0x004F => WindowKey::O,
        0x0070 | 0x0050 => WindowKey::P,
        0x0071 | 0x0051 => WindowKey::Q,
        0x0072 | 0x0052 => WindowKey::R,
        0x0073 | 0x0053 => WindowKey::S,
        0x0074 | 0x0054 => WindowKey::T,
        0x0075 | 0x0055 => WindowKey::U,
        0x0076 | 0x0056 => WindowKey::V,
        0x0077 | 0x0057 => WindowKey::W,
        0x0078 | 0x0058 => WindowKey::X,
        0x0079 | 0x0059 => WindowKey::Y,
        0x007A | 0x005A => WindowKey::Z,
        0x0030 => WindowKey::Digit0,
        0x0031 => WindowKey::Digit1,
        0x0032 => WindowKey::Digit2,
        0x0033 => WindowKey::Digit3,
        0x0034 => WindowKey::Digit4,
        0x0035 => WindowKey::Digit5,
        0x0036 => WindowKey::Digit6,
        0x0037 => WindowKey::Digit7,
        0x0038 => WindowKey::Digit8,
        0x0039 => WindowKey::Digit9,
        0x002D => WindowKey::Minus,
        0x003D => WindowKey::Equals,
        0x005B => WindowKey::LeftBracket,
        0x005D => WindowKey::RightBracket,
        0x005C => WindowKey::Backslash,
        0x003B => WindowKey::Semicolon,
        0x0027 => WindowKey::Apostrophe,
        0x0060 => WindowKey::Grave,
        0x002C => WindowKey::Comma,
        0x002E => WindowKey::Period,
        0x002F => WindowKey::Slash,
        0x0020 => WindowKey::Space,
        0xFF08 => WindowKey::Backspace,
        0xFF09 => WindowKey::Tab,
        0xFF0D => WindowKey::Enter,
        0xFF1B => WindowKey::Escape,
        0xFFFF => WindowKey::Delete,
        0xFF63 => WindowKey::Insert,
        0xFF50 => WindowKey::Home,
        0xFF51 => WindowKey::ArrowLeft,
        0xFF52 => WindowKey::ArrowUp,
        0xFF53 => WindowKey::ArrowRight,
        0xFF54 => WindowKey::ArrowDown,
        0xFF55 => WindowKey::PageUp,
        0xFF56 => WindowKey::PageDown,
        0xFF57 => WindowKey::End,
        0xFFBE => WindowKey::F1,
        0xFFBF => WindowKey::F2,
        0xFFC0 => WindowKey::F3,
        0xFFC1 => WindowKey::F4,
        0xFFC2 => WindowKey::F5,
        0xFFC3 => WindowKey::F6,
        0xFFC4 => WindowKey::F7,
        0xFFC5 => WindowKey::F8,
        0xFFC6 => WindowKey::F9,
        0xFFC7 => WindowKey::F10,
        0xFFC8 => WindowKey::F11,
        0xFFC9 => WindowKey::F12,
        0xFFE1 => WindowKey::ShiftLeft,
        0xFFE2 => WindowKey::ShiftRight,
        0xFFE3 => WindowKey::ControlLeft,
        0xFFE4 => WindowKey::ControlRight,
        0xFFE9 => WindowKey::AltLeft,
        0xFFEA => WindowKey::AltRight,
        0xFFEB => WindowKey::MetaLeft,
        0xFFEC => WindowKey::MetaRight,
        _ => WindowKey::Unknown,
    }
}

pub struct PlatformWindow {
    _x11_lib: DynamicLibrary,
    _egl_lib: DynamicLibrary,
    _gl_lib: DynamicLibrary,
    x_display: XDisplay,
    x_window: XWindow,
    wm_delete_window: XAtom,
    egl_display: EglDisplay,
    egl_surface: EglSurface,
    egl_context: EglContext,
    width: u32,
    height: u32,
    pipeline: ManuallyDrop<GlShaderPipeline>,
    x_store_name: XStoreNameFn,
    x_pending: XPendingFn,
    x_next_event: XNextEventFn,
    x_lookup_string: XLookupStringFn,
    x_flush: XFlushFn,
    x_destroy_window: XDestroyWindowFn,
    x_close_display: XCloseDisplayFn,
    #[cfg(test)]
    x_keysym_to_keycode: XKeysymToKeycodeFn,
    #[cfg(test)]
    x_send_event: XSendEventFn,
    #[cfg(test)]
    x_sync: XSyncFn,
    egl_make_current: EglMakeCurrentFn,
    egl_swap_interval: EglSwapIntervalFn,
    egl_swap_buffers: EglSwapBuffersFn,
    egl_destroy_surface: EglDestroySurfaceFn,
    egl_destroy_context: EglDestroyContextFn,
    egl_terminate: EglTerminateFn,
}

impl PlatformWindow {
    pub fn open(config: WindowConfig) -> Result<Self, RenderError> {
        let x11_lib = DynamicLibrary::open("libX11.so.6").map_err(RenderError::BackendUnavailable)?;
        let egl_lib = DynamicLibrary::open("libEGL.so.1").map_err(RenderError::BackendUnavailable)?;
        let (gl_lib, _) = DynamicLibrary::open_first(&["libGL.so.1", "libGL.so"])
            .map_err(RenderError::BackendUnavailable)?;

        // SAFETY: All symbols match Xlib and Khronos EGL 1.5 C ABIs.
        unsafe {
            let x_open_display: XOpenDisplayFn = x11_lib
                .get_symbol("XOpenDisplay")
                .map_err(RenderError::BackendUnavailable)?;
            let x_close_display: XCloseDisplayFn = x11_lib
                .get_symbol("XCloseDisplay")
                .map_err(RenderError::BackendUnavailable)?;
            let x_default_screen: XDefaultScreenFn = x11_lib
                .get_symbol("XDefaultScreen")
                .map_err(RenderError::BackendUnavailable)?;
            let x_root_window: XRootWindowFn = x11_lib
                .get_symbol("XRootWindow")
                .map_err(RenderError::BackendUnavailable)?;
            let x_create_simple_window: XCreateSimpleWindowFn = x11_lib
                .get_symbol("XCreateSimpleWindow")
                .map_err(RenderError::BackendUnavailable)?;
            let x_destroy_window: XDestroyWindowFn = x11_lib
                .get_symbol("XDestroyWindow")
                .map_err(RenderError::BackendUnavailable)?;
            let x_select_input: XSelectInputFn = x11_lib
                .get_symbol("XSelectInput")
                .map_err(RenderError::BackendUnavailable)?;
            let x_store_name: XStoreNameFn = x11_lib
                .get_symbol("XStoreName")
                .map_err(RenderError::BackendUnavailable)?;
            let x_intern_atom: XInternAtomFn = x11_lib
                .get_symbol("XInternAtom")
                .map_err(RenderError::BackendUnavailable)?;
            let x_set_wm_protocols: XSetWmProtocolsFn = x11_lib
                .get_symbol("XSetWMProtocols")
                .map_err(RenderError::BackendUnavailable)?;
            let x_map_window: XMapWindowFn = x11_lib
                .get_symbol("XMapWindow")
                .map_err(RenderError::BackendUnavailable)?;
            let x_flush: XFlushFn = x11_lib
                .get_symbol("XFlush")
                .map_err(RenderError::BackendUnavailable)?;
            let x_pending: XPendingFn = x11_lib
                .get_symbol("XPending")
                .map_err(RenderError::BackendUnavailable)?;
            let x_next_event: XNextEventFn = x11_lib
                .get_symbol("XNextEvent")
                .map_err(RenderError::BackendUnavailable)?;
            let x_lookup_string: XLookupStringFn = x11_lib
                .get_symbol("XLookupString")
                .map_err(RenderError::BackendUnavailable)?;
            #[cfg(test)]
            let x_keysym_to_keycode: XKeysymToKeycodeFn = x11_lib
                .get_symbol("XKeysymToKeycode")
                .map_err(RenderError::BackendUnavailable)?;
            #[cfg(test)]
            let x_send_event: XSendEventFn = x11_lib
                .get_symbol("XSendEvent")
                .map_err(RenderError::BackendUnavailable)?;
            #[cfg(test)]
            let x_sync: XSyncFn = x11_lib
                .get_symbol("XSync")
                .map_err(RenderError::BackendUnavailable)?;

            let egl_get_display: EglGetDisplayFn = egl_lib
                .get_symbol("eglGetDisplay")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_initialize: EglInitializeFn = egl_lib
                .get_symbol("eglInitialize")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_terminate: EglTerminateFn = egl_lib
                .get_symbol("eglTerminate")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_bind_api: EglBindApiFn = egl_lib
                .get_symbol("eglBindAPI")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_choose_config: EglChooseConfigFn = egl_lib
                .get_symbol("eglChooseConfig")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_create_window_surface: EglCreateWindowSurfaceFn = egl_lib
                .get_symbol("eglCreateWindowSurface")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_destroy_surface: EglDestroySurfaceFn = egl_lib
                .get_symbol("eglDestroySurface")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_create_context: EglCreateContextFn = egl_lib
                .get_symbol("eglCreateContext")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_destroy_context: EglDestroyContextFn = egl_lib
                .get_symbol("eglDestroyContext")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_make_current: EglMakeCurrentFn = egl_lib
                .get_symbol("eglMakeCurrent")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_swap_interval: EglSwapIntervalFn = egl_lib
                .get_symbol("eglSwapInterval")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_swap_buffers: EglSwapBuffersFn = egl_lib
                .get_symbol("eglSwapBuffers")
                .map_err(RenderError::BackendUnavailable)?;
            let egl_get_proc_address: EglGetProcAddressFn = egl_lib
                .get_symbol("eglGetProcAddress")
                .map_err(RenderError::BackendUnavailable)?;

            let x_display = x_open_display(ptr::null());
            if x_display.is_null() {
                return Err(RenderError::BackendUnavailable(
                    "XOpenDisplay returned null (no X11/XWayland DISPLAY available)".to_string(),
                ));
            }
            let screen = x_default_screen(x_display);
            let root = x_root_window(x_display, screen);
            let x_window =
                x_create_simple_window(x_display, root, 0, 0, config.width, config.height, 0, 0, 0);
            if x_window == 0 {
                let _ = x_close_display(x_display);
                return Err(RenderError::SurfaceError(
                    "XCreateSimpleWindow failed".to_string(),
                ));
            }

            let title_c = CString::new(config.title.as_str())
                .unwrap_or_else(|_| CString::new("parycr").unwrap());
            let _ = x_store_name(x_display, x_window, title_c.as_ptr());

            let wm_name = CString::new("WM_DELETE_WINDOW").expect("static atom name");
            let mut wm_delete_window = x_intern_atom(x_display, wm_name.as_ptr(), 0);
            let _ = x_set_wm_protocols(x_display, x_window, &mut wm_delete_window, 1);

            let mask = X_EXPOSURE_MASK
                | X_STRUCTURE_NOTIFY_MASK
                | X_KEY_PRESS_MASK
                | X_KEY_RELEASE_MASK
                | X_BUTTON_PRESS_MASK
                | X_BUTTON_RELEASE_MASK
                | X_POINTER_MOTION_MASK;
            let _ = x_select_input(x_display, x_window, mask);
            let _ = x_map_window(x_display, x_window);
            let _ = x_flush(x_display);

            let egl_display = egl_get_display(x_display);
            if egl_display.is_null() {
                let _ = x_destroy_window(x_display, x_window);
                let _ = x_close_display(x_display);
                return Err(RenderError::BackendUnavailable(
                    "eglGetDisplay(x_display) returned EGL_NO_DISPLAY".to_string(),
                ));
            }
            let mut major: EglInt = 0;
            let mut minor: EglInt = 0;
            if egl_initialize(egl_display, &mut major, &mut minor) == EGL_FALSE {
                let _ = x_destroy_window(x_display, x_window);
                let _ = x_close_display(x_display);
                return Err(RenderError::BackendUnavailable(
                    "eglInitialize failed on X11 display".to_string(),
                ));
            }

            let mut chosen_cfg: EglConfig = ptr::null_mut();
            let mut egl_context: EglContext = ptr::null_mut();
            let mut is_gles = false;
            let attempts = [
                (
                    EGL_OPENGL_API,
                    EGL_OPENGL_BIT,
                    [
                        EGL_CONTEXT_MAJOR_VERSION,
                        3,
                        EGL_CONTEXT_MINOR_VERSION,
                        3,
                        EGL_CONTEXT_OPENGL_PROFILE_MASK,
                        EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT,
                        EGL_NONE,
                    ],
                    false,
                ),
                (
                    EGL_OPENGL_ES_API,
                    EGL_OPENGL_ES3_BIT,
                    [
                        EGL_CONTEXT_MAJOR_VERSION,
                        3,
                        EGL_CONTEXT_MINOR_VERSION,
                        0,
                        EGL_NONE,
                        EGL_NONE,
                        EGL_NONE,
                    ],
                    true,
                ),
            ];

            for (api, render_bit, ctx_attribs, gles_flag) in attempts {
                if egl_bind_api(api) == EGL_FALSE {
                    continue;
                }
                let cfg_attribs = [
                    EGL_SURFACE_TYPE,
                    EGL_WINDOW_BIT,
                    EGL_RENDERABLE_TYPE,
                    render_bit,
                    EGL_RED_SIZE,
                    8,
                    EGL_GREEN_SIZE,
                    8,
                    EGL_BLUE_SIZE,
                    8,
                    EGL_ALPHA_SIZE,
                    8,
                    EGL_NONE,
                ];
                let mut cfg: EglConfig = ptr::null_mut();
                let mut num_cfg: EglInt = 0;
                if egl_choose_config(egl_display, cfg_attribs.as_ptr(), &mut cfg, 1, &mut num_cfg)
                    == EGL_FALSE
                    || num_cfg == 0
                    || cfg.is_null()
                {
                    continue;
                }
                let ctx = egl_create_context(egl_display, cfg, ptr::null_mut(), ctx_attribs.as_ptr());
                if !ctx.is_null() {
                    chosen_cfg = cfg;
                    egl_context = ctx;
                    is_gles = gles_flag;
                    break;
                }
            }

            if egl_context.is_null() || chosen_cfg.is_null() {
                let _ = egl_terminate(egl_display);
                let _ = x_destroy_window(x_display, x_window);
                let _ = x_close_display(x_display);
                return Err(RenderError::BackendUnavailable(
                    "failed to create OpenGL 3.3 Core or ES 3.0 EGL window context".to_string(),
                ));
            }

            let egl_surface =
                egl_create_window_surface(egl_display, chosen_cfg, x_window, ptr::null());
            if egl_surface.is_null() {
                let _ = egl_destroy_context(egl_display, egl_context);
                let _ = egl_terminate(egl_display);
                let _ = x_destroy_window(x_display, x_window);
                let _ = x_close_display(x_display);
                return Err(RenderError::SurfaceError(
                    "eglCreateWindowSurface failed".to_string(),
                ));
            }

            if egl_make_current(egl_display, egl_surface, egl_surface, egl_context) == EGL_FALSE {
                let _ = egl_destroy_surface(egl_display, egl_surface);
                let _ = egl_destroy_context(egl_display, egl_context);
                let _ = egl_terminate(egl_display);
                let _ = x_destroy_window(x_display, x_window);
                let _ = x_close_display(x_display);
                return Err(RenderError::SurfaceError(
                    "eglMakeCurrent failed on X11 window".to_string(),
                ));
            }

            let interval = match config.present_mode {
                PresentMode::Fifo => 1,
                PresentMode::Mailbox | PresentMode::Immediate => 0,
            };
            let _ = egl_swap_interval(egl_display, interval);

            let pipeline = GlShaderPipeline::new(is_gles, |name| {
                let cname = CString::new(name).ok();
                gl_lib
                    .get_raw_symbol(name)
                    .ok()
                    .filter(|p| !p.is_null())
                    .or_else(|| cname.map(|c| egl_get_proc_address(c.as_ptr())))
                    .unwrap_or(ptr::null_mut())
            })
            .inspect_err(|_| {
                let _ = egl_make_current(
                    egl_display,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
                let _ = egl_destroy_surface(egl_display, egl_surface);
                let _ = egl_destroy_context(egl_display, egl_context);
                let _ = egl_terminate(egl_display);
                let _ = x_destroy_window(x_display, x_window);
                let _ = x_close_display(x_display);
            })?;

            Ok(Self {
                _x11_lib: x11_lib,
                _egl_lib: egl_lib,
                _gl_lib: gl_lib,
                x_display,
                x_window,
                wm_delete_window,
                egl_display,
                egl_surface,
                egl_context,
                width: config.width,
                height: config.height,
                pipeline: ManuallyDrop::new(pipeline),
                x_store_name,
                x_pending,
                x_next_event,
                x_lookup_string,
                x_flush,
                x_destroy_window,
                x_close_display,
                #[cfg(test)]
                x_keysym_to_keycode,
                #[cfg(test)]
                x_send_event,
                #[cfg(test)]
                x_sync,
                egl_make_current,
                egl_swap_interval,
                egl_swap_buffers,
                egl_destroy_surface,
                egl_destroy_context,
                egl_terminate,
            })
        }
    }

    pub fn poll_events(&mut self) -> Vec<WindowEvent> {
        let mut out = Vec::new();
        // SAFETY: Non-blocking drain of pending X11 events on owning display connection.
        unsafe {
            while (self.x_pending)(self.x_display) > 0 {
                let mut ev = RawXEvent::zeroed();
                let _ = (self.x_next_event)(self.x_display, &mut ev);
                match ev.event_type() {
                    X_KEY_PRESS | X_KEY_RELEASE => {
                        let pressed = ev.event_type() == X_KEY_PRESS;
                        let state = ev.read_u32(80);
                        let mut keysym: KeySym = 0;
                        let mut buf = [0u8; 16];
                        let n = (self.x_lookup_string)(
                            &mut ev,
                            buf.as_mut_ptr() as *mut c_char,
                            buf.len() as c_int,
                            &mut keysym,
                            ptr::null_mut(),
                        );
                        let modifiers = x_modifiers(state);
                        let text = if pressed && n > 0 && !modifiers.ctrl && !modifiers.meta {
                            let s = String::from_utf8_lossy(&buf[..n as usize]).into_owned();
                            if s.chars().all(|c| !c.is_control()) {
                                Some(s)
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        out.push(WindowEvent::Key {
                            key: map_x_keysym(keysym),
                            pressed,
                            repeat: 0,
                            modifiers,
                            text,
                        });
                    }
                    X_BUTTON_PRESS | X_BUTTON_RELEASE => {
                        let pressed = ev.event_type() == X_BUTTON_PRESS;
                        let x = ev.read_i32(64) as f32;
                        let y = ev.read_i32(68) as f32;
                        let button = ev.read_u32(84);
                        match button {
                            X_BUTTON4 if pressed => out.push(WindowEvent::Scroll {
                                x,
                                y,
                                dx: 0.0,
                                dy: 1.0,
                            }),
                            X_BUTTON5 if pressed => out.push(WindowEvent::Scroll {
                                x,
                                y,
                                dx: 0.0,
                                dy: -1.0,
                            }),
                            X_BUTTON6 if pressed => out.push(WindowEvent::Scroll {
                                x,
                                y,
                                dx: -1.0,
                                dy: 0.0,
                            }),
                            X_BUTTON7 if pressed => out.push(WindowEvent::Scroll {
                                x,
                                y,
                                dx: 1.0,
                                dy: 0.0,
                            }),
                            X_BUTTON1 => out.push(WindowEvent::PointerButton {
                                button: WindowMouseButton::Left,
                                pressed,
                                x,
                                y,
                            }),
                            X_BUTTON2 => out.push(WindowEvent::PointerButton {
                                button: WindowMouseButton::Middle,
                                pressed,
                                x,
                                y,
                            }),
                            X_BUTTON3 => out.push(WindowEvent::PointerButton {
                                button: WindowMouseButton::Right,
                                pressed,
                                x,
                                y,
                            }),
                            X_BUTTON8 => out.push(WindowEvent::PointerButton {
                                button: WindowMouseButton::Back,
                                pressed,
                                x,
                                y,
                            }),
                            X_BUTTON9 => out.push(WindowEvent::PointerButton {
                                button: WindowMouseButton::Forward,
                                pressed,
                                x,
                                y,
                            }),
                            _ => {}
                        }
                    }
                    X_MOTION_NOTIFY => {
                        out.push(WindowEvent::PointerMove {
                            x: ev.read_i32(64) as f32,
                            y: ev.read_i32(68) as f32,
                        });
                    }
                    X_CONFIGURE_NOTIFY => {
                        let w = ev.read_i32(56);
                        let h = ev.read_i32(60);
                        if w > 0 && h > 0 && (w as u32 != self.width || h as u32 != self.height) {
                            self.width = w as u32;
                            self.height = h as u32;
                            out.push(WindowEvent::Resized {
                                width: self.width,
                                height: self.height,
                            });
                        }
                    }
                    X_EXPOSE => out.push(WindowEvent::RedrawRequested),
                    X_CLIENT_MESSAGE
                        if ev.read_i32(48) == 32 && ev.read_ulong(56) == self.wm_delete_window =>
                    {
                        out.push(WindowEvent::CloseRequested);
                    }
                    _ => {}
                }
            }
        }
        out
    }

    pub fn present_frame(
        &mut self,
        frame: &DecodedFrame,
        viewport: ViewportRect,
        scaler: ScalerMode,
        cas_strength: f32,
        rotation: u8,
    ) -> Result<(), RenderError> {
        self.pipeline.upload_and_draw(
            frame,
            self.width,
            self.height,
            viewport,
            scaler,
            cas_strength,
            rotation,
        )?;
        // SAFETY: Valid current EGL window surface.
        if unsafe { (self.egl_swap_buffers)(self.egl_display, self.egl_surface) } == EGL_FALSE {
            Err(RenderError::SurfaceError(
                "eglSwapBuffers failed on X11 window".to_string(),
            ))
        } else {
            Ok(())
        }
    }

    pub fn redraw_last(
        &mut self,
        viewport: ViewportRect,
        scaler: ScalerMode,
        cas_strength: f32,
        rotation: u8,
    ) -> Result<(), RenderError> {
        self.pipeline
            .draw_current(self.width, self.height, viewport, scaler, cas_strength, rotation)?;
        if unsafe { (self.egl_swap_buffers)(self.egl_display, self.egl_surface) } == EGL_FALSE {
            Err(RenderError::SurfaceError(
                "eglSwapBuffers failed on X11 redraw".to_string(),
            ))
        } else {
            Ok(())
        }
    }

    pub fn set_title(&mut self, title: &str) {
        let ctitle = CString::new(title).unwrap_or_else(|_| CString::new("parycr").unwrap());
        // SAFETY: Valid X11 display and window handles.
        unsafe {
            let _ = (self.x_store_name)(self.x_display, self.x_window, ctitle.as_ptr());
            let _ = (self.x_flush)(self.x_display);
        }
    }

    pub fn set_present_mode(&mut self, mode: PresentMode) {
        let interval = match mode {
            PresentMode::Fifo => 1,
            PresentMode::Mailbox | PresentMode::Immediate => 0,
        };
        // SAFETY: EGL context is current on calling thread.
        unsafe {
            let _ = (self.egl_swap_interval)(self.egl_display, interval);
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn window_system(&self) -> WindowSystem {
        WindowSystem::X11
    }

    pub fn active_backend(&self) -> GraphicsBackend {
        GraphicsBackend::OpenGl
    }

    pub fn read_pixels_rgba(&self) -> Result<Vec<u8>, RenderError> {
        Ok(self.pipeline.read_pixels_rgba(self.width, self.height))
    }

    #[cfg(test)]
    pub(crate) fn send_synthetic_test_events(&self) {
        // SAFETY: Sends synthetic X11 events directly to our own window for deterministic Xvfb verification.
        unsafe {
            let kc: KeyCode = (self.x_keysym_to_keycode)(self.x_display, 0x0061); // 'a'
            let mut key_ev = RawXEvent::zeroed();
            key_ev.write_i32(0, X_KEY_PRESS);
            key_ev.write_i32(16, 1); // send_event
            key_ev.write_usize(24, self.x_display as usize);
            key_ev.write_ulong(32, self.x_window);
            key_ev.write_u32(84, u32::from(kc));
            let _ = (self.x_send_event)(self.x_display, self.x_window, 0, X_KEY_PRESS_MASK, &mut key_ev);

            let mut btn_ev = RawXEvent::zeroed();
            btn_ev.write_i32(0, X_BUTTON_PRESS);
            btn_ev.write_i32(16, 1);
            btn_ev.write_usize(24, self.x_display as usize);
            btn_ev.write_ulong(32, self.x_window);
            btn_ev.write_i32(64, 80);
            btn_ev.write_i32(68, 60);
            btn_ev.write_u32(84, X_BUTTON1);
            let _ = (self.x_send_event)(
                self.x_display,
                self.x_window,
                0,
                X_BUTTON_PRESS_MASK,
                &mut btn_ev,
            );

            let mut close_ev = RawXEvent::zeroed();
            close_ev.write_i32(0, X_CLIENT_MESSAGE);
            close_ev.write_i32(16, 1);
            close_ev.write_usize(24, self.x_display as usize);
            close_ev.write_ulong(32, self.x_window);
            close_ev.write_ulong(40, self.wm_delete_window);
            close_ev.write_i32(48, 32);
            close_ev.write_ulong(56, self.wm_delete_window);
            let _ = (self.x_send_event)(self.x_display, self.x_window, 0, 0, &mut close_ev);

            let _ = (self.x_sync)(self.x_display, 0);
        }
    }
}

impl Drop for PlatformWindow {
    fn drop(&mut self) {
        // SAFETY: Destroy GL pipeline objects while EGL context is current, then tear down EGL & X11.
        unsafe {
            let _ = (self.egl_make_current)(
                self.egl_display,
                self.egl_surface,
                self.egl_surface,
                self.egl_context,
            );
            ManuallyDrop::drop(&mut self.pipeline);
            let _ = (self.egl_make_current)(
                self.egl_display,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            let _ = (self.egl_destroy_surface)(self.egl_display, self.egl_surface);
            let _ = (self.egl_destroy_context)(self.egl_display, self.egl_context);
            let _ = (self.egl_terminate)(self.egl_display);
            let _ = (self.x_destroy_window)(self.x_display, self.x_window);
            let _ = (self.x_close_display)(self.x_display);
        }
    }
}
