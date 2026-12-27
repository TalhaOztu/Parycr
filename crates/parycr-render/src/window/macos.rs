//! macOS native AppKit + NSOpenGL 3.2 Core interactive window backend (runtime-loaded Obj-C FFI).

use std::ffi::{c_char, c_double, c_int, c_long, c_ulong, c_void, CString};
use std::mem;
use std::ptr;

use parycr_decoder::DecodedFrame;

use crate::dynlib::DynamicLibrary;
use crate::error::RenderError;
use crate::gl_pipeline::GlShaderPipeline;
use crate::pacer::{PresentMode, ViewportRect};
use crate::platform::{GraphicsBackend, WindowSystem};
use crate::window::{WindowConfig, WindowEvent, WindowKey, WindowModifiers, WindowMouseButton};
use crate::ScalerMode;

type Id = *mut c_void;
type Class = *mut c_void;
type Sel = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct NSPoint {
    x: c_double,
    y: c_double,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSSize {
    width: c_double,
    height: c_double,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSRect {
    origin: NSPoint,
    size: NSSize,
}

type ObjcGetClassFn = unsafe extern "C" fn(*const c_char) -> Class;
type SelRegisterNameFn = unsafe extern "C" fn(*const c_char) -> Sel;

const NS_WINDOW_STYLE_TITLED: c_ulong = 1 << 0;
const NS_WINDOW_STYLE_CLOSABLE: c_ulong = 1 << 1;
const NS_WINDOW_STYLE_MINIATURIZABLE: c_ulong = 1 << 2;
const NS_WINDOW_STYLE_RESIZABLE: c_ulong = 1 << 3;
const NS_BACKING_STORE_BUFFERED: c_ulong = 2;

const NS_EVENT_TYPE_LEFT_MOUSE_DOWN: c_ulong = 1;
const NS_EVENT_TYPE_LEFT_MOUSE_UP: c_ulong = 2;
const NS_EVENT_TYPE_RIGHT_MOUSE_DOWN: c_ulong = 3;
const NS_EVENT_TYPE_RIGHT_MOUSE_UP: c_ulong = 4;
const NS_EVENT_TYPE_MOUSE_MOVED: c_ulong = 5;
const NS_EVENT_TYPE_LEFT_MOUSE_DRAGGED: c_ulong = 6;
const NS_EVENT_TYPE_RIGHT_MOUSE_DRAGGED: c_ulong = 7;
const NS_EVENT_TYPE_KEY_DOWN: c_ulong = 10;
const NS_EVENT_TYPE_KEY_UP: c_ulong = 11;
const NS_EVENT_TYPE_SCROLL_WHEEL: c_ulong = 22;
const NS_EVENT_TYPE_OTHER_MOUSE_DOWN: c_ulong = 25;
const NS_EVENT_TYPE_OTHER_MOUSE_UP: c_ulong = 26;
const NS_EVENT_MASK_ANY: c_ulong = u64::MAX as c_ulong;

const NS_MOD_SHIFT: c_ulong = 1 << 17;
const NS_MOD_CONTROL: c_ulong = 1 << 18;
const NS_MOD_OPTION: c_ulong = 1 << 19;
const NS_MOD_COMMAND: c_ulong = 1 << 20;

const NS_OPENGL_PFA_DOUBLE_BUFFER: u32 = 5;
const NS_OPENGL_PFA_COLOR_SIZE: u32 = 8;
const NS_OPENGL_PFA_ALPHA_SIZE: u32 = 11;
const NS_OPENGL_PFA_OPENGL_PROFILE: u32 = 99;
const NS_OPENGL_PROFILE_VERSION_3_2_CORE: u32 = 0x3200;
const NS_OPENGL_CP_SWAP_INTERVAL: c_int = 222;

#[derive(Clone, Copy)]
struct ObjC {
    get_class: ObjcGetClassFn,
    sel_register_name: SelRegisterNameFn,
    msg_send: *const c_void,
}

impl ObjC {
    unsafe fn class(&self, name: &str) -> Class {
        let cname = CString::new(name).expect("static class name");
        (self.get_class)(cname.as_ptr())
    }

    unsafe fn sel(&self, name: &str) -> Sel {
        let cname = CString::new(name).expect("static selector name");
        (self.sel_register_name)(cname.as_ptr())
    }

    unsafe fn send_id(&self, obj: Id, sel: Sel) -> Id {
        let f: unsafe extern "C" fn(Id, Sel) -> Id = mem::transmute(self.msg_send);
        f(obj, sel)
    }

    unsafe fn send_id_ptr(&self, obj: Id, sel: Sel, a: *const c_void) -> Id {
        let f: unsafe extern "C" fn(Id, Sel, *const c_void) -> Id = mem::transmute(self.msg_send);
        f(obj, sel, a)
    }

    unsafe fn send_void(&self, obj: Id, sel: Sel) {
        let f: unsafe extern "C" fn(Id, Sel) = mem::transmute(self.msg_send);
        f(obj, sel);
    }

    unsafe fn send_void_id(&self, obj: Id, sel: Sel, a: Id) {
        let f: unsafe extern "C" fn(Id, Sel, Id) = mem::transmute(self.msg_send);
        f(obj, sel, a);
    }

    unsafe fn send_void_bool(&self, obj: Id, sel: Sel, a: i8) {
        let f: unsafe extern "C" fn(Id, Sel, i8) = mem::transmute(self.msg_send);
        f(obj, sel, a);
    }

    unsafe fn send_bool(&self, obj: Id, sel: Sel) -> bool {
        let f: unsafe extern "C" fn(Id, Sel) -> i8 = mem::transmute(self.msg_send);
        f(obj, sel) != 0
    }

    unsafe fn send_ulong(&self, obj: Id, sel: Sel) -> c_ulong {
        let f: unsafe extern "C" fn(Id, Sel) -> c_ulong = mem::transmute(self.msg_send);
        f(obj, sel)
    }

    unsafe fn send_u16(&self, obj: Id, sel: Sel) -> u16 {
        let f: unsafe extern "C" fn(Id, Sel) -> u16 = mem::transmute(self.msg_send);
        f(obj, sel)
    }

    unsafe fn send_long(&self, obj: Id, sel: Sel) -> c_long {
        let f: unsafe extern "C" fn(Id, Sel) -> c_long = mem::transmute(self.msg_send);
        f(obj, sel)
    }

    unsafe fn send_f64(&self, obj: Id, sel: Sel) -> c_double {
        let f: unsafe extern "C" fn(Id, Sel) -> c_double = mem::transmute(self.msg_send);
        f(obj, sel)
    }

    unsafe fn send_point(&self, obj: Id, sel: Sel) -> NSPoint {
        let f: unsafe extern "C" fn(Id, Sel) -> NSPoint = mem::transmute(self.msg_send);
        f(obj, sel)
    }

    unsafe fn send_rect(&self, obj: Id, sel: Sel) -> NSRect {
        let f: unsafe extern "C" fn(Id, Sel) -> NSRect = mem::transmute(self.msg_send);
        f(obj, sel)
    }
}

fn map_mac_keycode(code: u16) -> WindowKey {
    match code {
        0 => WindowKey::A,
        1 => WindowKey::S,
        2 => WindowKey::D,
        3 => WindowKey::F,
        4 => WindowKey::H,
        5 => WindowKey::G,
        6 => WindowKey::Z,
        7 => WindowKey::X,
        8 => WindowKey::C,
        9 => WindowKey::V,
        11 => WindowKey::B,
        12 => WindowKey::Q,
        13 => WindowKey::W,
        14 => WindowKey::E,
        15 => WindowKey::R,
        16 => WindowKey::Y,
        17 => WindowKey::T,
        18 => WindowKey::Digit1,
        19 => WindowKey::Digit2,
        20 => WindowKey::Digit3,
        21 => WindowKey::Digit4,
        22 => WindowKey::Digit6,
        23 => WindowKey::Digit5,
        24 => WindowKey::Equals,
        25 => WindowKey::Digit9,
        26 => WindowKey::Digit7,
        27 => WindowKey::Minus,
        28 => WindowKey::Digit8,
        29 => WindowKey::Digit0,
        30 => WindowKey::RightBracket,
        31 => WindowKey::O,
        32 => WindowKey::U,
        33 => WindowKey::LeftBracket,
        34 => WindowKey::I,
        35 => WindowKey::P,
        36 => WindowKey::Enter,
        37 => WindowKey::L,
        38 => WindowKey::J,
        39 => WindowKey::Apostrophe,
        40 => WindowKey::K,
        41 => WindowKey::Semicolon,
        42 => WindowKey::Backslash,
        43 => WindowKey::Comma,
        44 => WindowKey::Slash,
        45 => WindowKey::N,
        46 => WindowKey::M,
        47 => WindowKey::Period,
        48 => WindowKey::Tab,
        49 => WindowKey::Space,
        50 => WindowKey::Grave,
        51 => WindowKey::Backspace,
        53 => WindowKey::Escape,
        115 => WindowKey::Home,
        116 => WindowKey::PageUp,
        117 => WindowKey::Delete,
        119 => WindowKey::End,
        121 => WindowKey::PageDown,
        122 => WindowKey::F1,
        120 => WindowKey::F2,
        99 => WindowKey::F3,
        118 => WindowKey::F4,
        96 => WindowKey::F5,
        97 => WindowKey::F6,
        98 => WindowKey::F7,
        100 => WindowKey::F8,
        101 => WindowKey::F9,
        109 => WindowKey::F10,
        103 => WindowKey::F11,
        111 => WindowKey::F12,
        123 => WindowKey::ArrowLeft,
        124 => WindowKey::ArrowRight,
        125 => WindowKey::ArrowDown,
        126 => WindowKey::ArrowUp,
        _ => WindowKey::Unknown,
    }
}

pub struct PlatformWindow {
    _objc_lib: DynamicLibrary,
    _appkit: DynamicLibrary,
    _opengl: DynamicLibrary,
    objc: ObjC,
    app: Id,
    window: Id,
    gl_ctx: Id,
    width: u32,
    height: u32,
    pipeline: mem::ManuallyDrop<GlShaderPipeline>,
}

impl PlatformWindow {
    pub fn open(config: WindowConfig) -> Result<Self, RenderError> {
        let objc_lib = DynamicLibrary::open("/usr/lib/libobjc.A.dylib")
            .map_err(RenderError::BackendUnavailable)?;
        let appkit = DynamicLibrary::open("/System/Library/Frameworks/AppKit.framework/AppKit")
            .map_err(RenderError::BackendUnavailable)?;
        let opengl = DynamicLibrary::open("/System/Library/Frameworks/OpenGL.framework/OpenGL")
            .map_err(RenderError::BackendUnavailable)?;

        // SAFETY: Standard macOS Objective-C runtime and AppKit/NSOpenGL APIs.
        unsafe {
            let objc = ObjC {
                get_class: objc_lib
                    .get_symbol("objc_getClass")
                    .map_err(RenderError::BackendUnavailable)?,
                sel_register_name: objc_lib
                    .get_symbol("sel_registerName")
                    .map_err(RenderError::BackendUnavailable)?,
                msg_send: objc_lib
                    .get_raw_symbol("objc_msgSend")
                    .map_err(RenderError::BackendUnavailable)?,
            };

            let app_cls = objc.class("NSApplication");
            let app = objc.send_id(app_cls, objc.sel("sharedApplication"));
            if app.is_null() {
                return Err(RenderError::SurfaceError(
                    "NSApplication sharedApplication returned nil".to_string(),
                ));
            }
            let set_policy: unsafe extern "C" fn(Id, Sel, c_long) -> i8 =
                mem::transmute(objc.msg_send);
            let _ = set_policy(app, objc.sel("setActivationPolicy:"), 0);
            objc.send_void(app, objc.sel("finishLaunching"));

            let frame = NSRect {
                origin: NSPoint { x: 100.0, y: 100.0 },
                size: NSSize {
                    width: config.width as c_double,
                    height: config.height as c_double,
                },
            };
            let mut style = NS_WINDOW_STYLE_TITLED | NS_WINDOW_STYLE_CLOSABLE | NS_WINDOW_STYLE_MINIATURIZABLE;
            if config.resizable {
                style |= NS_WINDOW_STYLE_RESIZABLE;
            }
            let win_alloc = objc.send_id(objc.class("NSWindow"), objc.sel("alloc"));
            let init_win: unsafe extern "C" fn(Id, Sel, NSRect, c_ulong, c_ulong, i8) -> Id =
                mem::transmute(objc.msg_send);
            let window = init_win(
                win_alloc,
                objc.sel("initWithContentRect:styleMask:backing:defer:"),
                frame,
                style,
                NS_BACKING_STORE_BUFFERED,
                0,
            );
            if window.is_null() {
                return Err(RenderError::SurfaceError(
                    "NSWindow initialization returned nil".to_string(),
                ));
            }

            let ctitle = CString::new(config.title.as_str()).unwrap_or_else(|_| CString::new("parycr").unwrap());
            let ns_title = objc.send_id_ptr(
                objc.class("NSString"),
                objc.sel("stringWithUTF8String:"),
                ctitle.as_ptr() as *const c_void,
            );
            objc.send_void_id(window, objc.sel("setTitle:"), ns_title);

            let attrs: [u32; 8] = [
                NS_OPENGL_PFA_OPENGL_PROFILE,
                NS_OPENGL_PROFILE_VERSION_3_2_CORE,
                NS_OPENGL_PFA_DOUBLE_BUFFER,
                NS_OPENGL_PFA_COLOR_SIZE,
                24,
                NS_OPENGL_PFA_ALPHA_SIZE,
                8,
                0,
            ];
            let pf_alloc = objc.send_id(objc.class("NSOpenGLPixelFormat"), objc.sel("alloc"));
            let pf = objc.send_id_ptr(
                pf_alloc,
                objc.sel("initWithAttributes:"),
                attrs.as_ptr() as *const c_void,
            );
            if pf.is_null() {
                return Err(RenderError::SurfaceError(
                    "NSOpenGLPixelFormat init failed".to_string(),
                ));
            }
            let ctx_alloc = objc.send_id(objc.class("NSOpenGLContext"), objc.sel("alloc"));
            let init_ctx: unsafe extern "C" fn(Id, Sel, Id, Id) -> Id =
                mem::transmute(objc.msg_send);
            let gl_ctx = init_ctx(
                ctx_alloc,
                objc.sel("initWithFormat:shareContext:"),
                pf,
                ptr::null_mut(),
            );
            if gl_ctx.is_null() {
                return Err(RenderError::SurfaceError(
                    "NSOpenGLContext init failed".to_string(),
                ));
            }
            let view = objc.send_id(window, objc.sel("contentView"));
            objc.send_void_id(gl_ctx, objc.sel("setView:"), view);
            objc.send_void(gl_ctx, objc.sel("makeCurrentContext"));

            let mut swap_val: c_int = match config.present_mode {
                PresentMode::Fifo => 1,
                PresentMode::Mailbox | PresentMode::Immediate => 0,
            };
            let set_vals: unsafe extern "C" fn(Id, Sel, *const c_int, c_int) =
                mem::transmute(objc.msg_send);
            set_vals(
                gl_ctx,
                objc.sel("setValues:forParameter:"),
                &mut swap_val,
                NS_OPENGL_CP_SWAP_INTERVAL,
            );

            objc.send_void_id(window, objc.sel("makeKeyAndOrderFront:"), ptr::null_mut());
            objc.send_void_bool(app, objc.sel("activateIgnoringOtherApps:"), 1);

            let pipeline = GlShaderPipeline::new(false, |name| {
                opengl.get_raw_symbol(name).unwrap_or(ptr::null_mut())
            })?;

            Ok(Self {
                _objc_lib: objc_lib,
                _appkit: appkit,
                _opengl: opengl,
                objc,
                app,
                window,
                gl_ctx,
                width: config.width,
                height: config.height,
                pipeline: mem::ManuallyDrop::new(pipeline),
            })
        }
    }

    pub fn poll_events(&mut self) -> Vec<WindowEvent> {
        let mut out = Vec::new();
        // SAFETY: Non-blocking AppKit event pump on the main thread.
        unsafe {
            if !self.objc.send_bool(self.window, self.objc.sel("isVisible")) {
                out.push(WindowEvent::CloseRequested);
                return out;
            }
            let view = self.objc.send_id(self.window, self.objc.sel("contentView"));
            let bounds = self.objc.send_rect(view, self.objc.sel("bounds"));
            let nw = bounds.size.width.max(1.0).round() as u32;
            let nh = bounds.size.height.max(1.0).round() as u32;
            if nw != self.width || nh != self.height {
                self.width = nw;
                self.height = nh;
                self.objc.send_void(self.gl_ctx, self.objc.sel("update"));
                out.push(WindowEvent::Resized {
                    width: nw,
                    height: nh,
                });
            }

            let distant_past = self
                .objc
                .send_id(self.objc.class("NSDate"), self.objc.sel("distantPast"));
            let mode_name = CString::new("kCFRunLoopDefaultMode").expect("static mode");
            let mode = self.objc.send_id_ptr(
                self.objc.class("NSString"),
                self.objc.sel("stringWithUTF8String:"),
                mode_name.as_ptr() as *const c_void,
            );
            let next_ev: unsafe extern "C" fn(Id, Sel, c_ulong, Id, Id, i8) -> Id =
                mem::transmute(self.objc.msg_send);
            let sel_next = self
                .objc
                .sel("nextEventMatchingMask:untilDate:inMode:dequeue:");

            loop {
                let ev = next_ev(self.app, sel_next, NS_EVENT_MASK_ANY, distant_past, mode, 1);
                if ev.is_null() {
                    break;
                }
                let ev_type = self.objc.send_ulong(ev, self.objc.sel("type"));
                let pt = self.objc.send_point(ev, self.objc.sel("locationInWindow"));
                let y_top = (self.height as c_double - pt.y).max(0.0) as f32;
                let x = pt.x as f32;
                let mods = self.objc.send_ulong(ev, self.objc.sel("modifierFlags"));
                let modifiers = WindowModifiers {
                    shift: (mods & NS_MOD_SHIFT) != 0,
                    ctrl: (mods & NS_MOD_CONTROL) != 0,
                    alt: (mods & NS_MOD_OPTION) != 0,
                    meta: (mods & NS_MOD_COMMAND) != 0,
                };
                match ev_type {
                    NS_EVENT_TYPE_KEY_DOWN | NS_EVENT_TYPE_KEY_UP => {
                        let code = self.objc.send_u16(ev, self.objc.sel("keyCode"));
                        let pressed = ev_type == NS_EVENT_TYPE_KEY_DOWN;
                        let repeat = if pressed && self.objc.send_bool(ev, self.objc.sel("isARepeat"))
                        {
                            1
                        } else {
                            0
                        };
                        out.push(WindowEvent::Key {
                            key: map_mac_keycode(code),
                            pressed,
                            repeat,
                            modifiers,
                            text: None,
                        });
                    }
                    NS_EVENT_TYPE_LEFT_MOUSE_DOWN | NS_EVENT_TYPE_LEFT_MOUSE_UP => {
                        out.push(WindowEvent::PointerButton {
                            button: WindowMouseButton::Left,
                            pressed: ev_type == NS_EVENT_TYPE_LEFT_MOUSE_DOWN,
                            x,
                            y: y_top,
                        });
                    }
                    NS_EVENT_TYPE_RIGHT_MOUSE_DOWN | NS_EVENT_TYPE_RIGHT_MOUSE_UP => {
                        out.push(WindowEvent::PointerButton {
                            button: WindowMouseButton::Right,
                            pressed: ev_type == NS_EVENT_TYPE_RIGHT_MOUSE_DOWN,
                            x,
                            y: y_top,
                        });
                    }
                    NS_EVENT_TYPE_OTHER_MOUSE_DOWN | NS_EVENT_TYPE_OTHER_MOUSE_UP => {
                        let btn_num = self.objc.send_long(ev, self.objc.sel("buttonNumber"));
                        let button = match btn_num {
                            2 => WindowMouseButton::Middle,
                            3 => WindowMouseButton::Back,
                            4 => WindowMouseButton::Forward,
                            _ => WindowMouseButton::Middle,
                        };
                        out.push(WindowEvent::PointerButton {
                            button,
                            pressed: ev_type == NS_EVENT_TYPE_OTHER_MOUSE_DOWN,
                            x,
                            y: y_top,
                        });
                    }
                    NS_EVENT_TYPE_MOUSE_MOVED
                    | NS_EVENT_TYPE_LEFT_MOUSE_DRAGGED
                    | NS_EVENT_TYPE_RIGHT_MOUSE_DRAGGED => {
                        out.push(WindowEvent::PointerMove { x, y: y_top });
                    }
                    NS_EVENT_TYPE_SCROLL_WHEEL => {
                        let dx = self.objc.send_f64(ev, self.objc.sel("scrollingDeltaX")) as f32;
                        let dy = self.objc.send_f64(ev, self.objc.sel("scrollingDeltaY")) as f32;
                        out.push(WindowEvent::Scroll {
                            x,
                            y: y_top,
                            dx,
                            dy,
                        });
                    }
                    _ => {}
                }
                self.objc.send_void_id(self.app, self.objc.sel("sendEvent:"), ev);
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
        unsafe { self.objc.send_void(self.gl_ctx, self.objc.sel("makeCurrentContext")) };
        self.pipeline.upload_and_draw(
            frame,
            self.width,
            self.height,
            viewport,
            scaler,
            cas_strength,
            rotation,
        )?;
        unsafe { self.objc.send_void(self.gl_ctx, self.objc.sel("flushBuffer")) };
        Ok(())
    }

    pub fn redraw_last(
        &mut self,
        viewport: ViewportRect,
        scaler: ScalerMode,
        cas_strength: f32,
        rotation: u8,
    ) -> Result<(), RenderError> {
        unsafe { self.objc.send_void(self.gl_ctx, self.objc.sel("makeCurrentContext")) };
        self.pipeline
            .draw_current(self.width, self.height, viewport, scaler, cas_strength, rotation)?;
        unsafe { self.objc.send_void(self.gl_ctx, self.objc.sel("flushBuffer")) };
        Ok(())
    }

    pub fn set_title(&mut self, title: &str) {
        let ctitle = CString::new(title).unwrap_or_else(|_| CString::new("parycr").unwrap());
        unsafe {
            let ns_title = self.objc.send_id_ptr(
                self.objc.class("NSString"),
                self.objc.sel("stringWithUTF8String:"),
                ctitle.as_ptr() as *const c_void,
            );
            self.objc
                .send_void_id(self.window, self.objc.sel("setTitle:"), ns_title);
        }
    }

    pub fn set_present_mode(&mut self, mode: PresentMode) {
        let mut swap_val: c_int = match mode {
            PresentMode::Fifo => 1,
            PresentMode::Mailbox | PresentMode::Immediate => 0,
        };
        unsafe {
            let set_vals: unsafe extern "C" fn(Id, Sel, *const c_int, c_int) =
                mem::transmute(self.objc.msg_send);
            set_vals(
                self.gl_ctx,
                self.objc.sel("setValues:forParameter:"),
                &mut swap_val,
                NS_OPENGL_CP_SWAP_INTERVAL,
            );
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn window_system(&self) -> WindowSystem {
        WindowSystem::AppKit
    }

    pub fn active_backend(&self) -> GraphicsBackend {
        GraphicsBackend::OpenGl
    }

    pub fn read_pixels_rgba(&self) -> Result<Vec<u8>, RenderError> {
        unsafe { self.objc.send_void(self.gl_ctx, self.objc.sel("makeCurrentContext")) };
        Ok(self.pipeline.read_pixels_rgba(self.width, self.height))
    }
}

impl Drop for PlatformWindow {
    fn drop(&mut self) {
        // SAFETY: Delete GL resources while NSOpenGLContext is current, then close NSWindow.
        unsafe {
            self.objc
                .send_void(self.gl_ctx, self.objc.sel("makeCurrentContext"));
            mem::ManuallyDrop::drop(&mut self.pipeline);
            self.objc
                .send_void(self.objc.class("NSOpenGLContext"), self.objc.sel("clearCurrentContext"));
            self.objc.send_void(self.window, self.objc.sel("close"));
        }
    }
}
