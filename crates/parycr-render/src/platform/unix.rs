//! Linux/FreeBSD runtime probing for Wayland, X11, Vulkan, and EGL + OpenGL,
//! plus a headless EGL context wrapper, persistent GL planar texture manager,
//! and GLSL shader compiler helper.

use std::env;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::ptr;

use parycr_decoder::{DecodedFrame, PixelFormat};

use crate::dynlib::DynamicLibrary;
use crate::platform::{BackendProbeEntry, GpuProbeReport, GraphicsBackend, WindowSystem};
use crate::RenderError;

type EglDisplay = *mut c_void;
type EglConfig = *mut c_void;
type EglContext = *mut c_void;
type EglSurface = *mut c_void;
type EglBoolean = c_uint;
type EglEnum = c_uint;
type EglInt = c_int;
type GLenum = c_uint;
type GLint = c_int;
type GLuint = c_uint;
type GLsizei = c_int;
type GLchar = c_char;

const EGL_FALSE: EglBoolean = 0;
const EGL_NONE: EglInt = 0x3038;
const EGL_ALPHA_SIZE: EglInt = 0x3021;
const EGL_BLUE_SIZE: EglInt = 0x3022;
const EGL_GREEN_SIZE: EglInt = 0x3023;
const EGL_RED_SIZE: EglInt = 0x3024;
const EGL_SURFACE_TYPE: EglInt = 0x3033;
const EGL_PBUFFER_BIT: EglInt = 0x0001;
const EGL_RENDERABLE_TYPE: EglInt = 0x3040;
const EGL_OPENGL_BIT: EglInt = 0x0008;
const EGL_OPENGL_ES3_BIT: EglInt = 0x0040;
const EGL_WIDTH: EglInt = 0x3057;
const EGL_HEIGHT: EglInt = 0x3056;
const EGL_OPENGL_ES_API: EglEnum = 0x30A0;
const EGL_OPENGL_API: EglEnum = 0x30A2;
const EGL_CONTEXT_MAJOR_VERSION: EglInt = 0x3098;
const EGL_CONTEXT_MINOR_VERSION: EglInt = 0x30FB;
const EGL_CONTEXT_OPENGL_PROFILE_MASK: EglInt = 0x30FD;
const EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT: EglInt = 0x0000_0001;

const GL_VERTEX_SHADER: GLenum = 0x8B31;
const GL_FRAGMENT_SHADER: GLenum = 0x8B30;
const GL_COMPILE_STATUS: GLenum = 0x8B81;
const GL_LINK_STATUS: GLenum = 0x8B82;
const GL_INFO_LOG_LENGTH: GLenum = 0x8B84;
const GL_TEXTURE_2D: GLenum = 0x0DE1;
const GL_TEXTURE0: GLenum = 0x84C0;
const GL_TEXTURE_MIN_FILTER: GLenum = 0x2801;
const GL_TEXTURE_MAG_FILTER: GLenum = 0x2800;
const GL_TEXTURE_WRAP_S: GLenum = 0x2802;
const GL_TEXTURE_WRAP_T: GLenum = 0x2803;
const GL_LINEAR: GLint = 0x2601;
const GL_CLAMP_TO_EDGE: GLint = 0x812F;
const GL_RED: GLenum = 0x1903;
const GL_RG: GLenum = 0x8227;
const GL_R8: GLint = 0x8229;
const GL_RG8: GLint = 0x822B;
const GL_UNSIGNED_BYTE: GLenum = 0x1401;
const GL_UNPACK_ALIGNMENT: GLenum = 0x0CF5;
const GL_UNPACK_ROW_LENGTH: GLenum = 0x0CF2;

type EglGetDisplayFn = unsafe extern "C" fn(*mut c_void) -> EglDisplay;
type EglInitializeFn = unsafe extern "C" fn(EglDisplay, *mut EglInt, *mut EglInt) -> EglBoolean;
type EglTerminateFn = unsafe extern "C" fn(EglDisplay) -> EglBoolean;
type EglBindApiFn = unsafe extern "C" fn(EglEnum) -> EglBoolean;
type EglChooseConfigFn =
    unsafe extern "C" fn(EglDisplay, *const EglInt, *mut EglConfig, EglInt, *mut EglInt) -> EglBoolean;
type EglCreatePbufferSurfaceFn =
    unsafe extern "C" fn(EglDisplay, EglConfig, *const EglInt) -> EglSurface;
type EglDestroySurfaceFn = unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBoolean;
type EglCreateContextFn =
    unsafe extern "C" fn(EglDisplay, EglConfig, EglContext, *const EglInt) -> EglContext;
type EglDestroyContextFn = unsafe extern "C" fn(EglDisplay, EglContext) -> EglBoolean;
type EglMakeCurrentFn =
    unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContext) -> EglBoolean;
type EglSwapIntervalFn = unsafe extern "C" fn(EglDisplay, EglInt) -> EglBoolean;
type EglSwapBuffersFn = unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBoolean;
type EglGetProcAddressFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;

type GlCreateShaderFn = unsafe extern "C" fn(GLenum) -> GLuint;
type GlShaderSourceFn =
    unsafe extern "C" fn(GLuint, GLsizei, *const *const GLchar, *const GLint);
type GlCompileShaderFn = unsafe extern "C" fn(GLuint);
type GlGetShaderivFn = unsafe extern "C" fn(GLuint, GLenum, *mut GLint);
type GlGetShaderInfoLogFn = unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut GLchar);
type GlDeleteShaderFn = unsafe extern "C" fn(GLuint);
type GlCreateProgramFn = unsafe extern "C" fn() -> GLuint;
type GlAttachShaderFn = unsafe extern "C" fn(GLuint, GLuint);
type GlLinkProgramFn = unsafe extern "C" fn(GLuint);
type GlGetProgramivFn = unsafe extern "C" fn(GLuint, GLenum, *mut GLint);
type GlGetProgramInfoLogFn = unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut GLchar);
type GlDeleteProgramFn = unsafe extern "C" fn(GLuint);
type GlGenTexturesFn = unsafe extern "C" fn(GLsizei, *mut GLuint);
type GlDeleteTexturesFn = unsafe extern "C" fn(GLsizei, *const GLuint);
type GlBindTextureFn = unsafe extern "C" fn(GLenum, GLuint);
type GlActiveTextureFn = unsafe extern "C" fn(GLenum);
type GlTexParameteriFn = unsafe extern "C" fn(GLenum, GLenum, GLint);
type GlPixelStoreiFn = unsafe extern "C" fn(GLenum, GLint);
type GlTexImage2DFn =
    unsafe extern "C" fn(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, *const c_void);
type GlTexSubImage2DFn =
    unsafe extern "C" fn(GLenum, GLint, GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, *const c_void);

fn probe_wayland() -> (bool, String) {
    match (
        DynamicLibrary::open("libwayland-client.so.0"),
        DynamicLibrary::open("libwayland-egl.so.1"),
    ) {
        (Ok(wl), Ok(wl_egl)) => {
            let has_connect = wl.get_raw_symbol("wl_display_connect").is_ok();
            let has_egl_win = wl_egl.get_raw_symbol("wl_egl_window_create").is_ok();
            if has_connect && has_egl_win {
                (true, "libwayland-client.so.0 + libwayland-egl.so.1".to_string())
            } else {
                (false, "Wayland libraries loaded but missing core symbols".to_string())
            }
        }
        (Err(e), _) | (_, Err(e)) => (false, e),
    }
}

fn probe_x11() -> (bool, String) {
    match DynamicLibrary::open("libX11.so.6") {
        Ok(x11) => {
            if x11.get_raw_symbol("XOpenDisplay").is_ok() {
                (true, "libX11.so.6".to_string())
            } else {
                (false, "libX11.so.6 missing XOpenDisplay".to_string())
            }
        }
        Err(e) => (false, e),
    }
}

fn probe_vulkan() -> BackendProbeEntry {
    match DynamicLibrary::open_first(&["libvulkan.so.1", "libvulkan.so"]) {
        Ok((lib, name)) => {
            let has_sym = lib.get_raw_symbol("vkGetInstanceProcAddr").is_ok();
            BackendProbeEntry {
                backend: GraphicsBackend::Vulkan,
                available: has_sym,
                library: Some(name.to_string()),
                detail: if has_sym {
                    format!("{name} loaded (vkGetInstanceProcAddr resolved)")
                } else {
                    format!("{name} loaded but vkGetInstanceProcAddr missing")
                },
            }
        }
        Err(e) => BackendProbeEntry {
            backend: GraphicsBackend::Vulkan,
            available: false,
            library: None,
            detail: e,
        },
    }
}

fn probe_opengl_egl() -> BackendProbeEntry {
    match (
        DynamicLibrary::open("libEGL.so.1"),
        DynamicLibrary::open_first(&["libGL.so.1", "libGL.so"]),
    ) {
        (Ok(egl), Ok((gl, gl_name))) => {
            let required_egl = [
                "eglGetDisplay",
                "eglInitialize",
                "eglChooseConfig",
                "eglCreatePbufferSurface",
                "eglCreateContext",
                "eglMakeCurrent",
                "eglSwapInterval",
                "eglSwapBuffers",
                "eglGetProcAddress",
            ];
            let missing = required_egl
                .iter()
                .find(|sym| egl.get_raw_symbol(sym).is_err());
            if let Some(sym) = missing {
                BackendProbeEntry {
                    backend: GraphicsBackend::OpenGl,
                    available: false,
                    library: Some(format!("libEGL.so.1 + {gl_name}")),
                    detail: format!("missing EGL symbol {sym}"),
                }
            } else if gl.get_raw_symbol("glGetString").is_err()
                && egl.get_raw_symbol("eglGetProcAddress").is_err()
            {
                BackendProbeEntry {
                    backend: GraphicsBackend::OpenGl,
                    available: false,
                    library: Some(format!("libEGL.so.1 + {gl_name}")),
                    detail: "missing OpenGL symbol loader".to_string(),
                }
            } else {
                BackendProbeEntry {
                    backend: GraphicsBackend::OpenGl,
                    available: true,
                    library: Some(format!("libEGL.so.1 + {gl_name}")),
                    detail: format!("libEGL.so.1 + {gl_name} loaded with all required symbols"),
                }
            }
        }
        (Err(e), _) | (_, Err(e)) => BackendProbeEntry {
            backend: GraphicsBackend::OpenGl,
            available: false,
            library: None,
            detail: e,
        },
    }
}

/// Detects Wayland, X11, or Headless based on environment variables and runtime libraries.
pub fn detect_window_system() -> WindowSystem {
    let wayland_env = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let x11_env = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    let (wl_ok, _) = probe_wayland();
    let (x11_ok, _) = probe_x11();

    if wayland_env && wl_ok {
        WindowSystem::Wayland
    } else if x11_env && x11_ok {
        WindowSystem::X11
    } else {
        WindowSystem::Headless
    }
}

/// Probes Unix windowing and graphics libraries via `dlopen`.
pub fn probe_graphics_backends() -> GpuProbeReport {
    let (wl_ok, _) = probe_wayland();
    let (x11_ok, _) = probe_x11();
    let window_system = detect_window_system();
    let vk = probe_vulkan();
    let gl = probe_opengl_egl();

    let preferred_backend = if vk.available {
        GraphicsBackend::Vulkan
    } else if gl.available {
        GraphicsBackend::OpenGl
    } else {
        GraphicsBackend::Software
    };

    GpuProbeReport {
        window_system,
        wayland_available: wl_ok,
        x11_available: x11_ok,
        backends: vec![
            vk,
            gl,
            BackendProbeEntry {
                backend: GraphicsBackend::Software,
                available: true,
                library: None,
                detail: "built-in CPU reference renderer".to_string(),
            },
        ],
        preferred_backend,
    }
}

struct GlFns {
    create_shader: GlCreateShaderFn,
    shader_source: GlShaderSourceFn,
    compile_shader: GlCompileShaderFn,
    get_shader_iv: GlGetShaderivFn,
    get_shader_info_log: GlGetShaderInfoLogFn,
    delete_shader: GlDeleteShaderFn,
    create_program: GlCreateProgramFn,
    attach_shader: GlAttachShaderFn,
    link_program: GlLinkProgramFn,
    get_program_iv: GlGetProgramivFn,
    get_program_info_log: GlGetProgramInfoLogFn,
    delete_program: GlDeleteProgramFn,
    gen_textures: GlGenTexturesFn,
    delete_textures: GlDeleteTexturesFn,
    bind_texture: GlBindTextureFn,
    active_texture: GlActiveTextureFn,
    tex_parameter_i: GlTexParameteriFn,
    pixel_store_i: GlPixelStoreiFn,
    tex_image_2d: GlTexImage2DFn,
    tex_sub_image_2d: GlTexSubImage2DFn,
}

unsafe fn resolve_gl_fn<T: Copy>(
    gl_lib: &DynamicLibrary,
    egl_get_proc: EglGetProcAddressFn,
    name: &str,
) -> Result<T, RenderError> {
    if std::mem::size_of::<T>() != std::mem::size_of::<*mut c_void>() {
        return Err(RenderError::BackendUnavailable(format!(
            "GL symbol {name} is not pointer-sized"
        )));
    }
    let cname = CString::new(name).map_err(|_| RenderError::BackendUnavailable(name.to_string()))?;
    let ptr = gl_lib
        .get_raw_symbol(name)
        .ok()
        .filter(|p| !p.is_null())
        .unwrap_or_else(|| egl_get_proc(cname.as_ptr()));
    if ptr.is_null() {
        return Err(RenderError::BackendUnavailable(format!(
            "failed to resolve GL symbol {name}"
        )));
    }
    Ok(std::mem::transmute_copy(&ptr))
}

/// Persistent GPU planar texture handles managed for NV12 and YUV420p frame uploads.
pub struct GlPlanarTextures {
    handles: [GLuint; 3],
    width: u32,
    height: u32,
    format: Option<PixelFormat>,
}

/// Headless EGL + OpenGL (3.3 core or ES 3.00) context with GLSL compilation and planar upload helpers.
pub struct EglHeadlessContext {
    _egl_lib: DynamicLibrary,
    _gl_lib: DynamicLibrary,
    display: EglDisplay,
    surface: EglSurface,
    context: EglContext,
    is_gles: bool,
    egl_make_current: EglMakeCurrentFn,
    egl_swap_interval: EglSwapIntervalFn,
    egl_swap_buffers: EglSwapBuffersFn,
    egl_destroy_context: EglDestroyContextFn,
    egl_destroy_surface: EglDestroySurfaceFn,
    egl_terminate: EglTerminateFn,
    gl: GlFns,
}

impl EglHeadlessContext {
    /// Initializes a headless EGL pbuffer context using `EGL_DEFAULT_DISPLAY`,
    /// preferring desktop OpenGL 3.3 core and falling back to OpenGL ES 3.0.
    pub fn new(pbuffer_w: u32, pbuffer_h: u32) -> Result<Self, RenderError> {
        let egl_lib = DynamicLibrary::open("libEGL.so.1")
            .map_err(RenderError::BackendUnavailable)?;
        let (gl_lib, _) = DynamicLibrary::open_first(&["libGL.so.1", "libGL.so"])
            .map_err(RenderError::BackendUnavailable)?;

        // SAFETY: All function signatures match the khronos EGL 1.5 specification.
        let (
            egl_get_display,
            egl_initialize,
            egl_terminate,
            egl_bind_api,
            egl_choose_config,
            egl_create_pbuffer,
            egl_destroy_surface,
            egl_create_context,
            egl_destroy_context,
            egl_make_current,
            egl_swap_interval,
            egl_swap_buffers,
            egl_get_proc_address,
        ) = unsafe {
            (
                egl_lib
                    .get_symbol::<EglGetDisplayFn>("eglGetDisplay")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglInitializeFn>("eglInitialize")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglTerminateFn>("eglTerminate")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglBindApiFn>("eglBindAPI")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglChooseConfigFn>("eglChooseConfig")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglCreatePbufferSurfaceFn>("eglCreatePbufferSurface")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglDestroySurfaceFn>("eglDestroySurface")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglCreateContextFn>("eglCreateContext")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglDestroyContextFn>("eglDestroyContext")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglMakeCurrentFn>("eglMakeCurrent")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglSwapIntervalFn>("eglSwapInterval")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglSwapBuffersFn>("eglSwapBuffers")
                    .map_err(RenderError::BackendUnavailable)?,
                egl_lib
                    .get_symbol::<EglGetProcAddressFn>("eglGetProcAddress")
                    .map_err(RenderError::BackendUnavailable)?,
            )
        };

        // SAFETY: Passing NULL requests EGL_DEFAULT_DISPLAY.
        let display = unsafe { egl_get_display(ptr::null_mut()) };
        if display.is_null() {
            return Err(RenderError::BackendUnavailable(
                "eglGetDisplay(EGL_DEFAULT_DISPLAY) returned EGL_NO_DISPLAY".to_string(),
            ));
        }

        let mut major: EglInt = 0;
        let mut minor: EglInt = 0;
        // SAFETY: `display` is non-null; `major`/`minor` are valid stack pointers.
        if unsafe { egl_initialize(display, &mut major, &mut minor) } == EGL_FALSE {
            return Err(RenderError::BackendUnavailable(
                "eglInitialize failed (no EGL display/driver available)".to_string(),
            ));
        }

        let mut chosen_config: EglConfig = ptr::null_mut();
        let mut context: EglContext = ptr::null_mut();
        let mut is_gles = false;

        // Try desktop OpenGL 3.3 Core first, then fall back to OpenGL ES 3.0.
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
            // SAFETY: `display` is initialized and attribute arrays are EGL_NONE-terminated.
            if unsafe { egl_bind_api(api) } == EGL_FALSE {
                continue;
            }
            let cfg_attribs = [
                EGL_SURFACE_TYPE,
                EGL_PBUFFER_BIT,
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
            if unsafe { egl_choose_config(display, cfg_attribs.as_ptr(), &mut cfg, 1, &mut num_cfg) }
                == EGL_FALSE
                || num_cfg == 0
                || cfg.is_null()
            {
                continue;
            }
            let ctx = unsafe { egl_create_context(display, cfg, ptr::null_mut(), ctx_attribs.as_ptr()) };
            if !ctx.is_null() {
                chosen_config = cfg;
                context = ctx;
                is_gles = gles_flag;
                break;
            }
        }

        if context.is_null() || chosen_config.is_null() {
            // SAFETY: Cleanup initialized display on failure.
            unsafe {
                let _ = egl_terminate(display);
            }
            return Err(RenderError::BackendUnavailable(
                "failed to create OpenGL 3.3 Core or ES 3.0 EGL context".to_string(),
            ));
        }

        let pb_attribs = [
            EGL_WIDTH,
            pbuffer_w.max(1) as EglInt,
            EGL_HEIGHT,
            pbuffer_h.max(1) as EglInt,
            EGL_NONE,
        ];
        // SAFETY: `display` and `chosen_config` are valid; `pb_attribs` is EGL_NONE-terminated.
        let surface = unsafe { egl_create_pbuffer(display, chosen_config, pb_attribs.as_ptr()) };
        if surface.is_null() {
            unsafe {
                let _ = egl_destroy_context(display, context);
                let _ = egl_terminate(display);
            }
            return Err(RenderError::SurfaceError(
                "eglCreatePbufferSurface failed".to_string(),
            ));
        }

        // SAFETY: `display`, `surface`, and `context` are valid handles.
        if unsafe { egl_make_current(display, surface, surface, context) } == EGL_FALSE {
            unsafe {
                let _ = egl_destroy_surface(display, surface);
                let _ = egl_destroy_context(display, context);
                let _ = egl_terminate(display);
            }
            return Err(RenderError::SurfaceError("eglMakeCurrent failed".to_string()));
        }

        // SAFETY: Resolve core GL functions while the context is current.
        let gl = unsafe {
            let load_result = (|| -> Result<GlFns, RenderError> {
                Ok(GlFns {
                    create_shader: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glCreateShader")?,
                    shader_source: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glShaderSource")?,
                    compile_shader: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glCompileShader")?,
                    get_shader_iv: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glGetShaderiv")?,
                    get_shader_info_log: resolve_gl_fn(
                        &gl_lib,
                        egl_get_proc_address,
                        "glGetShaderInfoLog",
                    )?,
                    delete_shader: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glDeleteShader")?,
                    create_program: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glCreateProgram")?,
                    attach_shader: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glAttachShader")?,
                    link_program: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glLinkProgram")?,
                    get_program_iv: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glGetProgramiv")?,
                    get_program_info_log: resolve_gl_fn(
                        &gl_lib,
                        egl_get_proc_address,
                        "glGetProgramInfoLog",
                    )?,
                    delete_program: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glDeleteProgram")?,
                    gen_textures: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glGenTextures")?,
                    delete_textures: resolve_gl_fn(
                        &gl_lib,
                        egl_get_proc_address,
                        "glDeleteTextures",
                    )?,
                    bind_texture: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glBindTexture")?,
                    active_texture: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glActiveTexture")?,
                    tex_parameter_i: resolve_gl_fn(
                        &gl_lib,
                        egl_get_proc_address,
                        "glTexParameteri",
                    )?,
                    pixel_store_i: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glPixelStorei")?,
                    tex_image_2d: resolve_gl_fn(&gl_lib, egl_get_proc_address, "glTexImage2D")?,
                    tex_sub_image_2d: resolve_gl_fn(
                        &gl_lib,
                        egl_get_proc_address,
                        "glTexSubImage2D",
                    )?,
                })
            })();
            match load_result {
                Ok(fns) => fns,
                Err(err) => {
                    let _ = egl_make_current(
                        display,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                    );
                    let _ = egl_destroy_surface(display, surface);
                    let _ = egl_destroy_context(display, context);
                    let _ = egl_terminate(display);
                    return Err(err);
                }
            }
        };

        Ok(Self {
            _egl_lib: egl_lib,
            _gl_lib: gl_lib,
            display,
            surface,
            context,
            is_gles,
            egl_make_current,
            egl_swap_interval,
            egl_swap_buffers,
            egl_destroy_context,
            egl_destroy_surface,
            egl_terminate,
            gl,
        })
    }

    /// Returns `true` when the active context is OpenGL ES 3.0 rather than desktop GL 3.3 Core.
    pub fn is_gles(&self) -> bool {
        self.is_gles
    }

    /// Sets the EGL swap interval (`0` = immediate, `1` = vsync).
    pub fn set_swap_interval(&self, interval: i32) -> Result<(), RenderError> {
        // SAFETY: Context is current on `self.display`.
        if unsafe { (self.egl_swap_interval)(self.display, interval) } == EGL_FALSE {
            Err(RenderError::SurfaceError("eglSwapInterval failed".to_string()))
        } else {
            Ok(())
        }
    }

    /// Swaps the current EGL surface buffers.
    pub fn swap_buffers(&self) -> Result<(), RenderError> {
        // SAFETY: `self.display` and `self.surface` are live handles.
        if unsafe { (self.egl_swap_buffers)(self.display, self.surface) } == EGL_FALSE {
            Err(RenderError::SurfaceError("eglSwapBuffers failed".to_string()))
        } else {
            Ok(())
        }
    }

    fn compile_stage(&self, stage: GLenum, src: &str) -> Result<GLuint, RenderError> {
        let csrc = CString::new(src)
            .map_err(|_| RenderError::ShaderCompileFailed("shader source contains NUL".to_string()))?;
        // SAFETY: Valid active GL context and NUL-terminated GLSL source pointer.
        unsafe {
            let shader = (self.gl.create_shader)(stage);
            if shader == 0 {
                return Err(RenderError::ShaderCompileFailed(
                    "glCreateShader returned 0".to_string(),
                ));
            }
            let ptr = csrc.as_ptr();
            (self.gl.shader_source)(shader, 1, &ptr, ptr::null());
            (self.gl.compile_shader)(shader);

            let mut ok: GLint = 0;
            (self.gl.get_shader_iv)(shader, GL_COMPILE_STATUS, &mut ok);
            if ok == 0 {
                let mut log_len: GLint = 0;
                (self.gl.get_shader_iv)(shader, GL_INFO_LOG_LENGTH, &mut log_len);
                let mut buf = vec![0u8; log_len.max(1) as usize];
                let mut written: GLsizei = 0;
                (self.gl.get_shader_info_log)(
                    shader,
                    buf.len() as GLsizei,
                    &mut written,
                    buf.as_mut_ptr() as *mut GLchar,
                );
                (self.gl.delete_shader)(shader);
                let msg = CStr::from_bytes_until_nul(&buf)
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| String::from_utf8_lossy(&buf[..written.max(0) as usize]).into_owned());
                return Err(RenderError::ShaderCompileFailed(msg));
            }
            Ok(shader)
        }
    }

    /// Compiles and links a GLSL vertex + fragment shader pair into a program object handle.
    pub fn compile_glsl_program(&self, vert_src: &str, frag_src: &str) -> Result<GLuint, RenderError> {
        let vs = self.compile_stage(GL_VERTEX_SHADER, vert_src)?;
        let fs = match self.compile_stage(GL_FRAGMENT_SHADER, frag_src) {
            Ok(id) => id,
            Err(err) => {
                // SAFETY: `vs` was created by this context.
                unsafe { (self.gl.delete_shader)(vs) };
                return Err(err);
            }
        };

        // SAFETY: Both shader objects are valid on the current context.
        unsafe {
            let prog = (self.gl.create_program)();
            if prog == 0 {
                (self.gl.delete_shader)(vs);
                (self.gl.delete_shader)(fs);
                return Err(RenderError::ShaderCompileFailed(
                    "glCreateProgram returned 0".to_string(),
                ));
            }
            (self.gl.attach_shader)(prog, vs);
            (self.gl.attach_shader)(prog, fs);
            (self.gl.link_program)(prog);
            (self.gl.delete_shader)(vs);
            (self.gl.delete_shader)(fs);

            let mut ok: GLint = 0;
            (self.gl.get_program_iv)(prog, GL_LINK_STATUS, &mut ok);
            if ok == 0 {
                let mut log_len: GLint = 0;
                (self.gl.get_program_iv)(prog, GL_INFO_LOG_LENGTH, &mut log_len);
                let mut buf = vec![0u8; log_len.max(1) as usize];
                let mut written: GLsizei = 0;
                (self.gl.get_program_info_log)(
                    prog,
                    buf.len() as GLsizei,
                    &mut written,
                    buf.as_mut_ptr() as *mut GLchar,
                );
                (self.gl.delete_program)(prog);
                let msg = CStr::from_bytes_until_nul(&buf)
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| String::from_utf8_lossy(&buf[..written.max(0) as usize]).into_owned());
                return Err(RenderError::ShaderCompileFailed(msg));
            }
            Ok(prog)
        }
    }

    /// Deletes a GL program object created by [`Self::compile_glsl_program`].
    pub fn delete_program(&self, program: GLuint) {
        if program != 0 {
            // SAFETY: Valid GL context.
            unsafe { (self.gl.delete_program)(program) };
        }
    }

    /// Allocates persistent texture handles for Y, U/UV, and V planes.
    pub fn create_planar_textures(&self) -> GlPlanarTextures {
        let mut handles = [0 as GLuint; 3];
        // SAFETY: Valid current GL context and writable 3-element array.
        unsafe {
            (self.gl.gen_textures)(3, handles.as_mut_ptr());
            for &tex in &handles {
                (self.gl.bind_texture)(GL_TEXTURE_2D, tex);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
        }
        GlPlanarTextures {
            handles,
            width: 0,
            height: 0,
            format: None,
        }
    }

    /// Uploads a `DecodedFrame` into persistent planar textures, reallocating GPU storage
    /// only when frame dimensions or pixel format change.
    pub fn upload_frame(
        &self,
        textures: &mut GlPlanarTextures,
        frame: &DecodedFrame,
    ) -> Result<(), RenderError> {
        let w = frame.width as usize;
        let h = frame.height as usize;
        let chroma_w = w.div_ceil(2);
        let chroma_h = h.div_ceil(2);
        if w == 0 || h == 0 || frame.y.len() < frame.y_stride.saturating_mul(h) {
            return Err(RenderError::InvalidDimensions {
                width: frame.width,
                height: frame.height,
            });
        }
        let reallocate = textures.width != frame.width
            || textures.height != frame.height
            || textures.format != Some(frame.format);

        // SAFETY: Current GL context; pointers and strides validated before upload.
        unsafe {
            (self.gl.pixel_store_i)(GL_UNPACK_ALIGNMENT, 1);

            (self.gl.active_texture)(GL_TEXTURE0);
            (self.gl.bind_texture)(GL_TEXTURE_2D, textures.handles[0]);
            (self.gl.pixel_store_i)(GL_UNPACK_ROW_LENGTH, frame.y_stride as GLint);
            if reallocate {
                (self.gl.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_R8,
                    w as GLsizei,
                    h as GLsizei,
                    0,
                    GL_RED,
                    GL_UNSIGNED_BYTE,
                    frame.y.as_ptr() as *const c_void,
                );
            } else {
                (self.gl.tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    w as GLsizei,
                    h as GLsizei,
                    GL_RED,
                    GL_UNSIGNED_BYTE,
                    frame.y.as_ptr() as *const c_void,
                );
            }

            match frame.format {
                PixelFormat::Nv12 => {
                    let row_pixels = (frame.uv_stride / 2) as GLint;
                    (self.gl.active_texture)(GL_TEXTURE0 + 1);
                    (self.gl.bind_texture)(GL_TEXTURE_2D, textures.handles[1]);
                    (self.gl.pixel_store_i)(GL_UNPACK_ROW_LENGTH, row_pixels);
                    if reallocate {
                        (self.gl.tex_image_2d)(
                            GL_TEXTURE_2D,
                            0,
                            GL_RG8,
                            chroma_w as GLsizei,
                            chroma_h as GLsizei,
                            0,
                            GL_RG,
                            GL_UNSIGNED_BYTE,
                            frame.u_or_uv.as_ptr() as *const c_void,
                        );
                    } else {
                        (self.gl.tex_sub_image_2d)(
                            GL_TEXTURE_2D,
                            0,
                            0,
                            0,
                            chroma_w as GLsizei,
                            chroma_h as GLsizei,
                            GL_RG,
                            GL_UNSIGNED_BYTE,
                            frame.u_or_uv.as_ptr() as *const c_void,
                        );
                    }
                }
                PixelFormat::Yuv420p => {
                    (self.gl.active_texture)(GL_TEXTURE0 + 1);
                    (self.gl.bind_texture)(GL_TEXTURE_2D, textures.handles[1]);
                    (self.gl.pixel_store_i)(GL_UNPACK_ROW_LENGTH, frame.uv_stride as GLint);
                    if reallocate {
                        (self.gl.tex_image_2d)(
                            GL_TEXTURE_2D,
                            0,
                            GL_R8,
                            chroma_w as GLsizei,
                            chroma_h as GLsizei,
                            0,
                            GL_RED,
                            GL_UNSIGNED_BYTE,
                            frame.u_or_uv.as_ptr() as *const c_void,
                        );
                    } else {
                        (self.gl.tex_sub_image_2d)(
                            GL_TEXTURE_2D,
                            0,
                            0,
                            0,
                            chroma_w as GLsizei,
                            chroma_h as GLsizei,
                            GL_RED,
                            GL_UNSIGNED_BYTE,
                            frame.u_or_uv.as_ptr() as *const c_void,
                        );
                    }

                    (self.gl.active_texture)(GL_TEXTURE0 + 2);
                    (self.gl.bind_texture)(GL_TEXTURE_2D, textures.handles[2]);
                    (self.gl.pixel_store_i)(GL_UNPACK_ROW_LENGTH, frame.v_stride as GLint);
                    if reallocate {
                        (self.gl.tex_image_2d)(
                            GL_TEXTURE_2D,
                            0,
                            GL_R8,
                            chroma_w as GLsizei,
                            chroma_h as GLsizei,
                            0,
                            GL_RED,
                            GL_UNSIGNED_BYTE,
                            frame.v.as_ptr() as *const c_void,
                        );
                    } else {
                        (self.gl.tex_sub_image_2d)(
                            GL_TEXTURE_2D,
                            0,
                            0,
                            0,
                            chroma_w as GLsizei,
                            chroma_h as GLsizei,
                            GL_RED,
                            GL_UNSIGNED_BYTE,
                            frame.v.as_ptr() as *const c_void,
                        );
                    }
                }
            }
            (self.gl.pixel_store_i)(GL_UNPACK_ROW_LENGTH, 0);
        }

        textures.width = frame.width;
        textures.height = frame.height;
        textures.format = Some(frame.format);
        Ok(())
    }

    /// Releases GL texture handles allocated by [`Self::create_planar_textures`].
    pub fn destroy_planar_textures(&self, textures: &mut GlPlanarTextures) {
        if textures.handles != [0; 3] {
            // SAFETY: Valid current GL context.
            unsafe {
                (self.gl.delete_textures)(3, textures.handles.as_ptr());
            }
            textures.handles = [0; 3];
            textures.width = 0;
            textures.height = 0;
            textures.format = None;
        }
    }
}

impl Drop for EglHeadlessContext {
    fn drop(&mut self) {
        // SAFETY: Unbind before destroying context, surface, and display in reverse init order.
        unsafe {
            let _ = (self.egl_make_current)(
                self.display,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            let _ = (self.egl_destroy_surface)(self.display, self.surface);
            let _ = (self.egl_destroy_context)(self.display, self.context);
            let _ = (self.egl_terminate)(self.display);
        }
    }
}
