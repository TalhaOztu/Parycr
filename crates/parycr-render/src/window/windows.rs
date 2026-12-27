//! Windows native Win32 + WGL OpenGL 3.3 Core window backend (runtime-loaded).

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_uint, c_void, CString};
use std::mem;
use std::ptr;

use parycr_decoder::DecodedFrame;

use crate::dynlib::DynamicLibrary;
use crate::error::RenderError;
use crate::gl_pipeline::GlShaderPipeline;
use crate::pacer::{PresentMode, ViewportRect};
use crate::platform::{GraphicsBackend, WindowSystem};
use crate::window::{
    WindowConfig, WindowEvent, WindowKey, WindowModifiers, WindowMouseButton,
};
use crate::ScalerMode;

type Hwnd = *mut c_void;
type Hdc = *mut c_void;
type Hglrc = *mut c_void;
type Hinstance = *mut c_void;
type Atom = u16;
type Bool = c_int;
type Dword = u32;
type Uint = c_uint;
type Wparam = usize;
type Lparam = isize;
type Lresult = isize;

const CS_OWNDC: Uint = 0x0020;
const WS_OVERLAPPEDWINDOW: Dword = 0x00CF_0000;
const WS_CAPTION: Dword = 0x00C0_0000;
const WS_SYSMENU: Dword = 0x0008_0000;
const WS_MINIMIZEBOX: Dword = 0x0002_0000;
const CW_USEDEFAULT: c_int = -2_147_483_648;
const SW_SHOW: c_int = 5;
const PM_REMOVE: Uint = 0x0001;

const WM_DESTROY: Uint = 0x0002;
const WM_SIZE: Uint = 0x0005;
const WM_PAINT: Uint = 0x000F;
const WM_CLOSE: Uint = 0x0010;
const WM_KEYDOWN: Uint = 0x0100;
const WM_KEYUP: Uint = 0x0101;
const WM_SYSKEYDOWN: Uint = 0x0104;
const WM_SYSKEYUP: Uint = 0x0105;
const WM_MOUSEMOVE: Uint = 0x0200;
const WM_LBUTTONDOWN: Uint = 0x0201;
const WM_LBUTTONUP: Uint = 0x0202;
const WM_RBUTTONDOWN: Uint = 0x0204;
const WM_RBUTTONUP: Uint = 0x0205;
const WM_MBUTTONDOWN: Uint = 0x0207;
const WM_MBUTTONUP: Uint = 0x0208;
const WM_MOUSEWHEEL: Uint = 0x020A;
const WM_MOUSEHWHEEL: Uint = 0x020E;

const PFD_TYPE_RGBA: u8 = 0;
const PFD_MAIN_PLANE: u8 = 0;
const PFD_DOUBLEBUFFER: Dword = 0x0000_0001;
const PFD_DRAW_TO_WINDOW: Dword = 0x0000_0004;
const PFD_SUPPORT_OPENGL: Dword = 0x0000_0020;

const WGL_CONTEXT_MAJOR_VERSION_ARB: c_int = 0x2091;
const WGL_CONTEXT_MINOR_VERSION_ARB: c_int = 0x2092;
const WGL_CONTEXT_PROFILE_MASK_ARB: c_int = 0x9126;
const WGL_CONTEXT_CORE_PROFILE_BIT_ARB: c_int = 0x0000_0001;

const VK_SHIFT: c_int = 0x10;
const VK_CONTROL: c_int = 0x11;
const VK_MENU: c_int = 0x12;
const VK_LWIN: c_int = 0x5B;
const VK_RWIN: c_int = 0x5C;

#[repr(C)]
struct WndClassW {
    style: Uint,
    lpfn_wnd_proc: Option<unsafe extern "system" fn(Hwnd, Uint, Wparam, Lparam) -> Lresult>,
    cb_cls_extra: c_int,
    cb_wnd_extra: c_int,
    h_instance: Hinstance,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: Uint,
    w_param: Wparam,
    l_param: Lparam,
    time: Dword,
    pt: Point,
}

#[repr(C)]
struct PixelFormatDescriptor {
    n_size: u16,
    n_version: u16,
    dw_flags: Dword,
    i_pixel_type: u8,
    c_color_bits: u8,
    c_red_bits: u8,
    c_red_shift: u8,
    c_green_bits: u8,
    c_green_shift: u8,
    c_blue_bits: u8,
    c_blue_shift: u8,
    c_alpha_bits: u8,
    c_alpha_shift: u8,
    c_accum_bits: u8,
    c_accum_red_bits: u8,
    c_accum_green_bits: u8,
    c_accum_blue_bits: u8,
    c_accum_alpha_bits: u8,
    c_depth_bits: u8,
    c_stencil_bits: u8,
    c_aux_buffers: u8,
    i_layer_type: u8,
    b_reserved: u8,
    dw_layer_mask: Dword,
    dw_visible_mask: Dword,
    dw_damage_mask: Dword,
}

thread_local! {
    static PENDING_EVENTS: RefCell<Vec<WindowEvent>> = const { RefCell::new(Vec::new()) };
    static GET_KEY_STATE_FN: RefCell<Option<unsafe extern "system" fn(c_int) -> i16>> = const { RefCell::new(None) };
    static DEF_WINDOW_PROC_FN: RefCell<Option<unsafe extern "system" fn(Hwnd, Uint, Wparam, Lparam) -> Lresult>> = const { RefCell::new(None) };
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn current_modifiers() -> WindowModifiers {
    let down = |vk: c_int| -> bool {
        GET_KEY_STATE_FN.with(|slot| {
            slot.borrow()
                .map(|f| unsafe { (f)(vk) < 0 })
                .unwrap_or(false)
        })
    };
    WindowModifiers {
        shift: down(VK_SHIFT),
        ctrl: down(VK_CONTROL),
        alt: down(VK_MENU),
        meta: down(VK_LWIN) || down(VK_RWIN),
    }
}

fn map_vk(vk: u32) -> WindowKey {
    match vk {
        0x41 => WindowKey::A,
        0x42 => WindowKey::B,
        0x43 => WindowKey::C,
        0x44 => WindowKey::D,
        0x45 => WindowKey::E,
        0x46 => WindowKey::F,
        0x47 => WindowKey::G,
        0x48 => WindowKey::H,
        0x49 => WindowKey::I,
        0x4A => WindowKey::J,
        0x4B => WindowKey::K,
        0x4C => WindowKey::L,
        0x4D => WindowKey::M,
        0x4E => WindowKey::N,
        0x4F => WindowKey::O,
        0x50 => WindowKey::P,
        0x51 => WindowKey::Q,
        0x52 => WindowKey::R,
        0x53 => WindowKey::S,
        0x54 => WindowKey::T,
        0x55 => WindowKey::U,
        0x56 => WindowKey::V,
        0x57 => WindowKey::W,
        0x58 => WindowKey::X,
        0x59 => WindowKey::Y,
        0x5A => WindowKey::Z,
        0x30 => WindowKey::Digit0,
        0x31 => WindowKey::Digit1,
        0x32 => WindowKey::Digit2,
        0x33 => WindowKey::Digit3,
        0x34 => WindowKey::Digit4,
        0x35 => WindowKey::Digit5,
        0x36 => WindowKey::Digit6,
        0x37 => WindowKey::Digit7,
        0x38 => WindowKey::Digit8,
        0x39 => WindowKey::Digit9,
        0x08 => WindowKey::Backspace,
        0x09 => WindowKey::Tab,
        0x0D => WindowKey::Enter,
        0x1B => WindowKey::Escape,
        0x20 => WindowKey::Space,
        0x21 => WindowKey::PageUp,
        0x22 => WindowKey::PageDown,
        0x23 => WindowKey::End,
        0x24 => WindowKey::Home,
        0x25 => WindowKey::ArrowLeft,
        0x26 => WindowKey::ArrowUp,
        0x27 => WindowKey::ArrowRight,
        0x28 => WindowKey::ArrowDown,
        0x2D => WindowKey::Insert,
        0x2E => WindowKey::Delete,
        0x70 => WindowKey::F1,
        0x71 => WindowKey::F2,
        0x72 => WindowKey::F3,
        0x73 => WindowKey::F4,
        0x74 => WindowKey::F5,
        0x75 => WindowKey::F6,
        0x76 => WindowKey::F7,
        0x77 => WindowKey::F8,
        0x78 => WindowKey::F9,
        0x79 => WindowKey::F10,
        0x7A => WindowKey::F11,
        0x7B => WindowKey::F12,
        0xA0 | 0x10 => WindowKey::ShiftLeft,
        0xA1 => WindowKey::ShiftRight,
        0xA2 | 0x11 => WindowKey::ControlLeft,
        0xA3 => WindowKey::ControlRight,
        0xA4 | 0x12 => WindowKey::AltLeft,
        0xA5 => WindowKey::AltRight,
        0x5B => WindowKey::MetaLeft,
        0x5C => WindowKey::MetaRight,
        0xBD => WindowKey::Minus,
        0xBB => WindowKey::Equals,
        0xDB => WindowKey::LeftBracket,
        0xDD => WindowKey::RightBracket,
        0xDC => WindowKey::Backslash,
        0xBA => WindowKey::Semicolon,
        0xDE => WindowKey::Apostrophe,
        0xC0 => WindowKey::Grave,
        0xBC => WindowKey::Comma,
        0xBE => WindowKey::Period,
        0xBF => WindowKey::Slash,
        _ => WindowKey::Unknown,
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: Hwnd,
    msg: Uint,
    w_param: Wparam,
    l_param: Lparam,
) -> Lresult {
    let lo_i16 = |v: isize| (v & 0xFFFF) as i16 as f32;
    let hi_i16 = |v: isize| ((v >> 16) & 0xFFFF) as i16 as f32;
    let event = match msg {
        WM_CLOSE | WM_DESTROY => Some(WindowEvent::CloseRequested),
        WM_SIZE => {
            let w = (l_param as usize & 0xFFFF) as u32;
            let h = ((l_param as usize >> 16) & 0xFFFF) as u32;
            Some(WindowEvent::Resized { width: w, height: h })
        }
        WM_PAINT => Some(WindowEvent::RedrawRequested),
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let pressed = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            let repeat = if (l_param & (1 << 30)) != 0 { 1 } else { 0 };
            Some(WindowEvent::Key {
                key: map_vk(w_param as u32),
                pressed,
                repeat,
                modifiers: current_modifiers(),
                text: None,
            })
        }
        WM_MOUSEMOVE => Some(WindowEvent::PointerMove {
            x: lo_i16(l_param),
            y: hi_i16(l_param),
        }),
        WM_LBUTTONDOWN | WM_LBUTTONUP => Some(WindowEvent::PointerButton {
            button: WindowMouseButton::Left,
            pressed: msg == WM_LBUTTONDOWN,
            x: lo_i16(l_param),
            y: hi_i16(l_param),
        }),
        WM_RBUTTONDOWN | WM_RBUTTONUP => Some(WindowEvent::PointerButton {
            button: WindowMouseButton::Right,
            pressed: msg == WM_RBUTTONDOWN,
            x: lo_i16(l_param),
            y: hi_i16(l_param),
        }),
        WM_MBUTTONDOWN | WM_MBUTTONUP => Some(WindowEvent::PointerButton {
            button: WindowMouseButton::Middle,
            pressed: msg == WM_MBUTTONDOWN,
            x: lo_i16(l_param),
            y: hi_i16(l_param),
        }),
        WM_MOUSEWHEEL => {
            let delta = ((w_param >> 16) as i16) as f32 / 120.0;
            Some(WindowEvent::Scroll {
                x: lo_i16(l_param),
                y: hi_i16(l_param),
                dx: 0.0,
                dy: delta,
            })
        }
        WM_MOUSEHWHEEL => {
            let delta = ((w_param >> 16) as i16) as f32 / 120.0;
            Some(WindowEvent::Scroll {
                x: lo_i16(l_param),
                y: hi_i16(l_param),
                dx: delta,
                dy: 0.0,
            })
        }
        _ => None,
    };

    if let Some(ev) = event {
        PENDING_EVENTS.with(|q| q.borrow_mut().push(ev));
        if msg == WM_CLOSE {
            return 0;
        }
    }

    DEF_WINDOW_PROC_FN.with(|slot| match *slot.borrow() {
        Some(f) => f(hwnd, msg, w_param, l_param),
        None => 0,
    })
}

type RegisterClassWFn = unsafe extern "system" fn(*const WndClassW) -> Atom;
type CreateWindowExWFn = unsafe extern "system" fn(
    Dword,
    *const u16,
    *const u16,
    Dword,
    c_int,
    c_int,
    c_int,
    c_int,
    Hwnd,
    *mut c_void,
    Hinstance,
    *mut c_void,
) -> Hwnd;
type ShowWindowFn = unsafe extern "system" fn(Hwnd, c_int) -> Bool;
type DestroyWindowFn = unsafe extern "system" fn(Hwnd) -> Bool;
type GetDcFn = unsafe extern "system" fn(Hwnd) -> Hdc;
type ReleaseDcFn = unsafe extern "system" fn(Hwnd, Hdc) -> c_int;
type PeekMessageWFn = unsafe extern "system" fn(*mut Msg, Hwnd, Uint, Uint, Uint) -> Bool;
type TranslateMessageFn = unsafe extern "system" fn(*const Msg) -> Bool;
type DispatchMessageWFn = unsafe extern "system" fn(*const Msg) -> Lresult;
type SetWindowTextWFn = unsafe extern "system" fn(Hwnd, *const u16) -> Bool;
type DefWindowProcWFn = unsafe extern "system" fn(Hwnd, Uint, Wparam, Lparam) -> Lresult;
type GetKeyStateFn = unsafe extern "system" fn(c_int) -> i16;
type GetModuleHandleWFn = unsafe extern "system" fn(*const u16) -> Hinstance;
type ChoosePixelFormatFn = unsafe extern "system" fn(Hdc, *const PixelFormatDescriptor) -> c_int;
type SetPixelFormatFn =
    unsafe extern "system" fn(Hdc, c_int, *const PixelFormatDescriptor) -> Bool;
type SwapBuffersFn = unsafe extern "system" fn(Hdc) -> Bool;
type WglCreateContextFn = unsafe extern "system" fn(Hdc) -> Hglrc;
type WglMakeCurrentFn = unsafe extern "system" fn(Hdc, Hglrc) -> Bool;
type WglDeleteContextFn = unsafe extern "system" fn(Hglrc) -> Bool;
type WglGetProcAddressFn = unsafe extern "system" fn(*const c_char) -> *mut c_void;
type WglCreateContextAttribsArbFn =
    unsafe extern "system" fn(Hdc, Hglrc, *const c_int) -> Hglrc;
type WglSwapIntervalExtFn = unsafe extern "system" fn(c_int) -> Bool;

pub struct PlatformWindow {
    _user32: DynamicLibrary,
    _gdi32: DynamicLibrary,
    _opengl32: DynamicLibrary,
    _kernel32: DynamicLibrary,
    hwnd: Hwnd,
    hdc: Hdc,
    hglrc: Hglrc,
    width: u32,
    height: u32,
    pipeline: mem::ManuallyDrop<GlShaderPipeline>,
    destroy_window: DestroyWindowFn,
    release_dc: ReleaseDcFn,
    peek_message: PeekMessageWFn,
    translate_message: TranslateMessageFn,
    dispatch_message: DispatchMessageWFn,
    set_window_text: SetWindowTextWFn,
    swap_buffers: SwapBuffersFn,
    wgl_make_current: WglMakeCurrentFn,
    wgl_delete_context: WglDeleteContextFn,
    swap_interval_ext: Option<WglSwapIntervalExtFn>,
}

impl PlatformWindow {
    pub fn open(config: WindowConfig) -> Result<Self, RenderError> {
        let user32 = DynamicLibrary::open("user32.dll").map_err(RenderError::BackendUnavailable)?;
        let gdi32 = DynamicLibrary::open("gdi32.dll").map_err(RenderError::BackendUnavailable)?;
        let opengl32 =
            DynamicLibrary::open("opengl32.dll").map_err(RenderError::BackendUnavailable)?;
        let kernel32 =
            DynamicLibrary::open("kernel32.dll").map_err(RenderError::BackendUnavailable)?;

        // SAFETY: All symbols match Win32 / WGL specifications.
        unsafe {
            let register_class: RegisterClassWFn = user32
                .get_symbol("RegisterClassW")
                .map_err(RenderError::BackendUnavailable)?;
            let create_window: CreateWindowExWFn = user32
                .get_symbol("CreateWindowExW")
                .map_err(RenderError::BackendUnavailable)?;
            let show_window: ShowWindowFn = user32
                .get_symbol("ShowWindow")
                .map_err(RenderError::BackendUnavailable)?;
            let destroy_window: DestroyWindowFn = user32
                .get_symbol("DestroyWindow")
                .map_err(RenderError::BackendUnavailable)?;
            let get_dc: GetDcFn = user32
                .get_symbol("GetDC")
                .map_err(RenderError::BackendUnavailable)?;
            let release_dc: ReleaseDcFn = user32
                .get_symbol("ReleaseDC")
                .map_err(RenderError::BackendUnavailable)?;
            let peek_message: PeekMessageWFn = user32
                .get_symbol("PeekMessageW")
                .map_err(RenderError::BackendUnavailable)?;
            let translate_message: TranslateMessageFn = user32
                .get_symbol("TranslateMessage")
                .map_err(RenderError::BackendUnavailable)?;
            let dispatch_message: DispatchMessageWFn = user32
                .get_symbol("DispatchMessageW")
                .map_err(RenderError::BackendUnavailable)?;
            let set_window_text: SetWindowTextWFn = user32
                .get_symbol("SetWindowTextW")
                .map_err(RenderError::BackendUnavailable)?;
            let def_window_proc: DefWindowProcWFn = user32
                .get_symbol("DefWindowProcW")
                .map_err(RenderError::BackendUnavailable)?;
            let get_key_state: GetKeyStateFn = user32
                .get_symbol("GetKeyState")
                .map_err(RenderError::BackendUnavailable)?;
            let get_module_handle: GetModuleHandleWFn = kernel32
                .get_symbol("GetModuleHandleW")
                .map_err(RenderError::BackendUnavailable)?;
            let choose_pixel_format: ChoosePixelFormatFn = gdi32
                .get_symbol("ChoosePixelFormat")
                .map_err(RenderError::BackendUnavailable)?;
            let set_pixel_format: SetPixelFormatFn = gdi32
                .get_symbol("SetPixelFormat")
                .map_err(RenderError::BackendUnavailable)?;
            let swap_buffers: SwapBuffersFn = gdi32
                .get_symbol("SwapBuffers")
                .map_err(RenderError::BackendUnavailable)?;
            let wgl_create_context: WglCreateContextFn = opengl32
                .get_symbol("wglCreateContext")
                .map_err(RenderError::BackendUnavailable)?;
            let wgl_make_current: WglMakeCurrentFn = opengl32
                .get_symbol("wglMakeCurrent")
                .map_err(RenderError::BackendUnavailable)?;
            let wgl_delete_context: WglDeleteContextFn = opengl32
                .get_symbol("wglDeleteContext")
                .map_err(RenderError::BackendUnavailable)?;
            let wgl_get_proc_address: WglGetProcAddressFn = opengl32
                .get_symbol("wglGetProcAddress")
                .map_err(RenderError::BackendUnavailable)?;

            DEF_WINDOW_PROC_FN.with(|slot| *slot.borrow_mut() = Some(def_window_proc));
            GET_KEY_STATE_FN.with(|slot| *slot.borrow_mut() = Some(get_key_state));

            let h_instance = get_module_handle(ptr::null());
            let class_name = to_wide_nul("ParycrWindowClass");
            let wc = WndClassW {
                style: CS_OWNDC,
                lpfn_wnd_proc: Some(wnd_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance,
                h_icon: ptr::null_mut(),
                h_cursor: ptr::null_mut(),
                hbr_background: ptr::null_mut(),
                lpsz_menu_name: ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
            };
            let _ = register_class(&wc);

            let style = if config.resizable {
                WS_OVERLAPPEDWINDOW
            } else {
                WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
            };
            let title_w = to_wide_nul(&config.title);
            let hwnd = create_window(
                0,
                class_name.as_ptr(),
                title_w.as_ptr(),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                config.width as c_int,
                config.height as c_int,
                ptr::null_mut(),
                ptr::null_mut(),
                h_instance,
                ptr::null_mut(),
            );
            if hwnd.is_null() {
                return Err(RenderError::SurfaceError(
                    "CreateWindowExW returned null".to_string(),
                ));
            }
            let hdc = get_dc(hwnd);
            if hdc.is_null() {
                let _ = destroy_window(hwnd);
                return Err(RenderError::SurfaceError("GetDC returned null".to_string()));
            }

            let pfd = PixelFormatDescriptor {
                n_size: mem::size_of::<PixelFormatDescriptor>() as u16,
                n_version: 1,
                dw_flags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                i_pixel_type: PFD_TYPE_RGBA,
                c_color_bits: 32,
                c_red_bits: 0,
                c_red_shift: 0,
                c_green_bits: 0,
                c_green_shift: 0,
                c_blue_bits: 0,
                c_blue_shift: 0,
                c_alpha_bits: 8,
                c_alpha_shift: 0,
                c_accum_bits: 0,
                c_accum_red_bits: 0,
                c_accum_green_bits: 0,
                c_accum_blue_bits: 0,
                c_accum_alpha_bits: 0,
                c_depth_bits: 0,
                c_stencil_bits: 0,
                c_aux_buffers: 0,
                i_layer_type: PFD_MAIN_PLANE,
                b_reserved: 0,
                dw_layer_mask: 0,
                dw_visible_mask: 0,
                dw_damage_mask: 0,
            };
            let pf = choose_pixel_format(hdc, &pfd);
            if pf == 0 || set_pixel_format(hdc, pf, &pfd) == 0 {
                let _ = release_dc(hwnd, hdc);
                let _ = destroy_window(hwnd);
                return Err(RenderError::SurfaceError(
                    "failed to configure Win32 pixel format".to_string(),
                ));
            }

            let legacy = wgl_create_context(hdc);
            if legacy.is_null() || wgl_make_current(hdc, legacy) == 0 {
                if !legacy.is_null() {
                    let _ = wgl_delete_context(legacy);
                }
                let _ = release_dc(hwnd, hdc);
                let _ = destroy_window(hwnd);
                return Err(RenderError::SurfaceError(
                    "wglCreateContext/wglMakeCurrent failed".to_string(),
                ));
            }

            let mut hglrc = legacy;
            let arb_name = CString::new("wglCreateContextAttribsARB").expect("static name");
            let arb_ptr = wgl_get_proc_address(arb_name.as_ptr());
            if !arb_ptr.is_null() {
                let create_attribs: WglCreateContextAttribsArbFn = mem::transmute(arb_ptr);
                let attribs = [
                    WGL_CONTEXT_MAJOR_VERSION_ARB,
                    3,
                    WGL_CONTEXT_MINOR_VERSION_ARB,
                    3,
                    WGL_CONTEXT_PROFILE_MASK_ARB,
                    WGL_CONTEXT_CORE_PROFILE_BIT_ARB,
                    0,
                ];
                let core = create_attribs(hdc, ptr::null_mut(), attribs.as_ptr());
                if !core.is_null() && wgl_make_current(hdc, core) != 0 {
                    let _ = wgl_delete_context(legacy);
                    hglrc = core;
                }
            }

            let swap_name = CString::new("wglSwapIntervalEXT").expect("static name");
            let swap_ptr = wgl_get_proc_address(swap_name.as_ptr());
            let swap_interval_ext = if !swap_ptr.is_null() {
                Some(mem::transmute::<*mut c_void, WglSwapIntervalExtFn>(swap_ptr))
            } else {
                None
            };
            if let Some(f) = swap_interval_ext {
                let _ = f(match config.present_mode {
                    PresentMode::Fifo => 1,
                    PresentMode::Mailbox | PresentMode::Immediate => 0,
                });
            }

            let pipeline = GlShaderPipeline::new(false, |name| {
                let cname = CString::new(name).ok();
                let ext = cname
                    .as_ref()
                    .map(|c| wgl_get_proc_address(c.as_ptr()))
                    .unwrap_or(ptr::null_mut());
                if !ext.is_null() && ext as usize != 1 && ext as usize != 2 && ext as usize != 3 {
                    ext
                } else {
                    opengl32.get_raw_symbol(name).unwrap_or(ptr::null_mut())
                }
            })
            .inspect_err(|_| {
                let _ = wgl_make_current(ptr::null_mut(), ptr::null_mut());
                let _ = wgl_delete_context(hglrc);
                let _ = release_dc(hwnd, hdc);
                let _ = destroy_window(hwnd);
            })?;

            let _ = show_window(hwnd, SW_SHOW);

            Ok(Self {
                _user32: user32,
                _gdi32: gdi32,
                _opengl32: opengl32,
                _kernel32: kernel32,
                hwnd,
                hdc,
                hglrc,
                width: config.width,
                height: config.height,
                pipeline: mem::ManuallyDrop::new(pipeline),
                destroy_window,
                release_dc,
                peek_message,
                translate_message,
                dispatch_message,
                set_window_text,
                swap_buffers,
                wgl_make_current,
                wgl_delete_context,
                swap_interval_ext,
            })
        }
    }

    pub fn poll_events(&mut self) -> Vec<WindowEvent> {
        let mut msg = Msg {
            hwnd: ptr::null_mut(),
            message: 0,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: Point { x: 0, y: 0 },
        };
        // SAFETY: Drains Win32 message queue on the owning thread without blocking.
        unsafe {
            while (self.peek_message)(&mut msg, self.hwnd, 0, 0, PM_REMOVE) != 0 {
                let _ = (self.translate_message)(&msg);
                let _ = (self.dispatch_message)(&msg);
            }
        }
        let events = PENDING_EVENTS.with(|q| std::mem::take(&mut *q.borrow_mut()));
        for ev in &events {
            if let WindowEvent::Resized { width, height } = *ev {
                if width > 0 && height > 0 {
                    self.width = width;
                    self.height = height;
                }
            }
        }
        events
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
        // SAFETY: Valid active HDC with double-buffered WGL context.
        if unsafe { (self.swap_buffers)(self.hdc) } == 0 {
            Err(RenderError::SurfaceError("SwapBuffers failed".to_string()))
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
        if unsafe { (self.swap_buffers)(self.hdc) } == 0 {
            Err(RenderError::SurfaceError("SwapBuffers failed".to_string()))
        } else {
            Ok(())
        }
    }

    pub fn set_title(&mut self, title: &str) {
        let wide = to_wide_nul(title);
        // SAFETY: Valid HWND and NUL-terminated UTF-16 string.
        unsafe {
            let _ = (self.set_window_text)(self.hwnd, wide.as_ptr());
        }
    }

    pub fn set_present_mode(&mut self, mode: PresentMode) {
        if let Some(f) = self.swap_interval_ext {
            let interval = match mode {
                PresentMode::Fifo => 1,
                PresentMode::Mailbox | PresentMode::Immediate => 0,
            };
            // SAFETY: Valid WGL context current on calling thread.
            unsafe {
                let _ = f(interval);
            }
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn window_system(&self) -> WindowSystem {
        WindowSystem::Win32
    }

    pub fn active_backend(&self) -> GraphicsBackend {
        GraphicsBackend::OpenGl
    }

    pub fn read_pixels_rgba(&self) -> Result<Vec<u8>, RenderError> {
        Ok(self.pipeline.read_pixels_rgba(self.width, self.height))
    }
}

impl Drop for PlatformWindow {
    fn drop(&mut self) {
        // SAFETY: Release GL objects while WGL context is current, then tear down WGL, DC, and HWND.
        unsafe {
            let _ = (self.wgl_make_current)(self.hdc, self.hglrc);
            mem::ManuallyDrop::drop(&mut self.pipeline);
            let _ = (self.wgl_make_current)(ptr::null_mut(), ptr::null_mut());
            let _ = (self.wgl_delete_context)(self.hglrc);
            let _ = (self.release_dc)(self.hwnd, self.hdc);
            let _ = (self.destroy_window)(self.hwnd);
        }
    }
}
