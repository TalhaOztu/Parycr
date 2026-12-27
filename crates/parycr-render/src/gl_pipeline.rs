//! OpenGL 3.3 Core / ES 3.0 planar YUV->RGB + Bicubic/Lanczos3 + AMD CAS shader pipeline.

use std::ffi::{c_char, c_float, c_int, c_uint, c_void, CStr, CString};
use std::ptr;

use parycr_decoder::{ColorInfo, DecodedFrame, PixelFormat};
use parycr_protocol::{ColorMatrix, ColorRange};

use crate::error::RenderError;
use crate::pacer::ViewportRect;
use crate::shaders::{
    cas_frag_glsl, fullscreen_vert_glsl, fullscreen_vert_upright_glsl, yuv_scale_frag_glsl,
};
use crate::ScalerMode;

type GLenum = c_uint;
type GLint = c_int;
type GLuint = c_uint;
type GLsizei = c_int;
type GLchar = c_char;
type GLfloat = c_float;
type GLbitfield = c_uint;

const GL_TRIANGLES: GLenum = 0x0004;
const GL_COLOR_BUFFER_BIT: GLbitfield = 0x0000_4000;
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
const GL_RGBA: GLenum = 0x1908;
const GL_R8: GLint = 0x8229;
const GL_RG8: GLint = 0x822B;
const GL_RGBA8: GLint = 0x8058;
const GL_UNSIGNED_BYTE: GLenum = 0x1401;
const GL_UNPACK_ALIGNMENT: GLenum = 0x0CF5;
const GL_PACK_ALIGNMENT: GLenum = 0x0D05;
const GL_UNPACK_ROW_LENGTH: GLenum = 0x0CF2;
const GL_FRAMEBUFFER: GLenum = 0x8D40;
const GL_COLOR_ATTACHMENT0: GLenum = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: GLenum = 0x8CD5;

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
type GlUseProgramFn = unsafe extern "C" fn(GLuint);
type GlDeleteProgramFn = unsafe extern "C" fn(GLuint);
type GlGetUniformLocationFn = unsafe extern "C" fn(GLuint, *const GLchar) -> GLint;
type GlUniform1iFn = unsafe extern "C" fn(GLint, GLint);
type GlUniform1fFn = unsafe extern "C" fn(GLint, GLfloat);
type GlGenVertexArraysFn = unsafe extern "C" fn(GLsizei, *mut GLuint);
type GlBindVertexArrayFn = unsafe extern "C" fn(GLuint);
type GlDeleteVertexArraysFn = unsafe extern "C" fn(GLsizei, *const GLuint);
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
type GlGenFramebuffersFn = unsafe extern "C" fn(GLsizei, *mut GLuint);
type GlDeleteFramebuffersFn = unsafe extern "C" fn(GLsizei, *const GLuint);
type GlBindFramebufferFn = unsafe extern "C" fn(GLenum, GLuint);
type GlFramebufferTexture2DFn =
    unsafe extern "C" fn(GLenum, GLenum, GLenum, GLuint, GLint);
type GlCheckFramebufferStatusFn = unsafe extern "C" fn(GLenum) -> GLenum;
type GlViewportFn = unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei);
type GlClearColorFn = unsafe extern "C" fn(GLfloat, GLfloat, GLfloat, GLfloat);
type GlClearFn = unsafe extern "C" fn(GLbitfield);
type GlDrawArraysFn = unsafe extern "C" fn(GLenum, GLint, GLsizei);
type GlReadPixelsFn =
    unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, *mut c_void);
type GlFinishFn = unsafe extern "C" fn();

struct GlPipelineFns {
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
    use_program: GlUseProgramFn,
    delete_program: GlDeleteProgramFn,
    get_uniform_location: GlGetUniformLocationFn,
    uniform_1i: GlUniform1iFn,
    uniform_1f: GlUniform1fFn,
    gen_vertex_arrays: GlGenVertexArraysFn,
    bind_vertex_array: GlBindVertexArrayFn,
    delete_vertex_arrays: GlDeleteVertexArraysFn,
    gen_textures: GlGenTexturesFn,
    delete_textures: GlDeleteTexturesFn,
    bind_texture: GlBindTextureFn,
    active_texture: GlActiveTextureFn,
    tex_parameter_i: GlTexParameteriFn,
    pixel_store_i: GlPixelStoreiFn,
    tex_image_2d: GlTexImage2DFn,
    tex_sub_image_2d: GlTexSubImage2DFn,
    gen_framebuffers: GlGenFramebuffersFn,
    delete_framebuffers: GlDeleteFramebuffersFn,
    bind_framebuffer: GlBindFramebufferFn,
    framebuffer_texture_2d: GlFramebufferTexture2DFn,
    check_framebuffer_status: GlCheckFramebufferStatusFn,
    viewport: GlViewportFn,
    clear_color: GlClearColorFn,
    clear: GlClearFn,
    draw_arrays: GlDrawArraysFn,
    read_pixels: GlReadPixelsFn,
    finish: GlFinishFn,
}

unsafe fn resolve_fn<T: Copy>(
    resolver: &mut impl FnMut(&str) -> *mut c_void,
    name: &str,
) -> Result<T, RenderError> {
    if std::mem::size_of::<T>() != std::mem::size_of::<*mut c_void>() {
        return Err(RenderError::BackendUnavailable(format!(
            "GL function {name} is not pointer-sized"
        )));
    }
    let ptr = resolver(name);
    if ptr.is_null() {
        return Err(RenderError::BackendUnavailable(format!(
            "failed to resolve GL symbol {name}"
        )));
    }
    Ok(std::mem::transmute_copy(&ptr))
}

struct ScaleUniformLocs {
    tex_y: GLint,
    tex_u_or_uv: GLint,
    tex_v: GLint,
    pixel_format: GLint,
    color_matrix: GLint,
    color_range: GLint,
    scaler_mode: GLint,
    rotation: GLint,
}

struct CasUniformLocs {
    tex_rgb: GLint,
    sharpness: GLint,
}

/// Complete OpenGL 3.3 Core / ES 3.0 rendering pipeline for NV12/YUV420p frames.
///
/// The caller must ensure the owning OpenGL context is current whenever methods or
/// `Drop` execute.
pub struct GlShaderPipeline {
    gl: GlPipelineFns,
    vao: GLuint,
    scale_program: GLuint,
    cas_program: GLuint,
    scale_locs: ScaleUniformLocs,
    cas_locs: CasUniformLocs,
    planar_textures: [GLuint; 3],
    tex_width: u32,
    tex_height: u32,
    tex_format: Option<PixelFormat>,
    last_color: ColorInfo,
    cas_fbo: GLuint,
    cas_tex: GLuint,
    cas_w: u32,
    cas_h: u32,
}

impl GlShaderPipeline {
    /// Initializes shaders, uniform locations, persistent planar textures, and dummy VAO
    /// on the currently bound OpenGL 3.3 Core or ES 3.0 context.
    pub fn new(
        is_gles: bool,
        mut resolver: impl FnMut(&str) -> *mut c_void,
    ) -> Result<Self, RenderError> {
        // SAFETY: Signatures match OpenGL 3.3 Core and OpenGL ES 3.0 specifications.
        let gl = unsafe {
            GlPipelineFns {
                create_shader: resolve_fn(&mut resolver, "glCreateShader")?,
                shader_source: resolve_fn(&mut resolver, "glShaderSource")?,
                compile_shader: resolve_fn(&mut resolver, "glCompileShader")?,
                get_shader_iv: resolve_fn(&mut resolver, "glGetShaderiv")?,
                get_shader_info_log: resolve_fn(&mut resolver, "glGetShaderInfoLog")?,
                delete_shader: resolve_fn(&mut resolver, "glDeleteShader")?,
                create_program: resolve_fn(&mut resolver, "glCreateProgram")?,
                attach_shader: resolve_fn(&mut resolver, "glAttachShader")?,
                link_program: resolve_fn(&mut resolver, "glLinkProgram")?,
                get_program_iv: resolve_fn(&mut resolver, "glGetProgramiv")?,
                get_program_info_log: resolve_fn(&mut resolver, "glGetProgramInfoLog")?,
                use_program: resolve_fn(&mut resolver, "glUseProgram")?,
                delete_program: resolve_fn(&mut resolver, "glDeleteProgram")?,
                get_uniform_location: resolve_fn(&mut resolver, "glGetUniformLocation")?,
                uniform_1i: resolve_fn(&mut resolver, "glUniform1i")?,
                uniform_1f: resolve_fn(&mut resolver, "glUniform1f")?,
                gen_vertex_arrays: resolve_fn(&mut resolver, "glGenVertexArrays")?,
                bind_vertex_array: resolve_fn(&mut resolver, "glBindVertexArray")?,
                delete_vertex_arrays: resolve_fn(&mut resolver, "glDeleteVertexArrays")?,
                gen_textures: resolve_fn(&mut resolver, "glGenTextures")?,
                delete_textures: resolve_fn(&mut resolver, "glDeleteTextures")?,
                bind_texture: resolve_fn(&mut resolver, "glBindTexture")?,
                active_texture: resolve_fn(&mut resolver, "glActiveTexture")?,
                tex_parameter_i: resolve_fn(&mut resolver, "glTexParameteri")?,
                pixel_store_i: resolve_fn(&mut resolver, "glPixelStorei")?,
                tex_image_2d: resolve_fn(&mut resolver, "glTexImage2D")?,
                tex_sub_image_2d: resolve_fn(&mut resolver, "glTexSubImage2D")?,
                gen_framebuffers: resolve_fn(&mut resolver, "glGenFramebuffers")?,
                delete_framebuffers: resolve_fn(&mut resolver, "glDeleteFramebuffers")?,
                bind_framebuffer: resolve_fn(&mut resolver, "glBindFramebuffer")?,
                framebuffer_texture_2d: resolve_fn(&mut resolver, "glFramebufferTexture2D")?,
                check_framebuffer_status: resolve_fn(&mut resolver, "glCheckFramebufferStatus")?,
                viewport: resolve_fn(&mut resolver, "glViewport")?,
                clear_color: resolve_fn(&mut resolver, "glClearColor")?,
                clear: resolve_fn(&mut resolver, "glClear")?,
                draw_arrays: resolve_fn(&mut resolver, "glDrawArrays")?,
                read_pixels: resolve_fn(&mut resolver, "glReadPixels")?,
                finish: resolve_fn(&mut resolver, "glFinish")?,
            }
        };

        let vs_flip = fullscreen_vert_glsl(is_gles);
        let vs_upright = fullscreen_vert_upright_glsl(is_gles);
        let scale_fs = yuv_scale_frag_glsl(is_gles);
        let cas_fs = cas_frag_glsl(is_gles);

        let scale_program = Self::compile_program(&gl, &vs_flip, &scale_fs)?;
        let cas_program = match Self::compile_program(&gl, &vs_upright, &cas_fs) {
            Ok(prog) => prog,
            Err(err) => {
                // SAFETY: Valid GL context.
                unsafe { (gl.delete_program)(scale_program) };
                return Err(err);
            }
        };

        let scale_locs = ScaleUniformLocs {
            tex_y: Self::uniform_loc(&gl, scale_program, "u_tex_y"),
            tex_u_or_uv: Self::uniform_loc(&gl, scale_program, "u_tex_u_or_uv"),
            tex_v: Self::uniform_loc(&gl, scale_program, "u_tex_v"),
            pixel_format: Self::uniform_loc(&gl, scale_program, "u_pixel_format"),
            color_matrix: Self::uniform_loc(&gl, scale_program, "u_color_matrix"),
            color_range: Self::uniform_loc(&gl, scale_program, "u_color_range"),
            scaler_mode: Self::uniform_loc(&gl, scale_program, "u_scaler_mode"),
            rotation: Self::uniform_loc(&gl, scale_program, "u_rotation"),
        };
        let cas_locs = CasUniformLocs {
            tex_rgb: Self::uniform_loc(&gl, cas_program, "u_tex_rgb"),
            sharpness: Self::uniform_loc(&gl, cas_program, "u_sharpness"),
        };

        let mut vao: GLuint = 0;
        let mut planar_textures = [0 as GLuint; 3];
        // SAFETY: Current GL context; arrays are valid stack storage.
        unsafe {
            (gl.gen_vertex_arrays)(1, &mut vao);
            (gl.gen_textures)(3, planar_textures.as_mut_ptr());
            for &tex in &planar_textures {
                (gl.bind_texture)(GL_TEXTURE_2D, tex);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
        }

        Ok(Self {
            gl,
            vao,
            scale_program,
            cas_program,
            scale_locs,
            cas_locs,
            planar_textures,
            tex_width: 0,
            tex_height: 0,
            tex_format: None,
            last_color: ColorInfo::default(),
            cas_fbo: 0,
            cas_tex: 0,
            cas_w: 0,
            cas_h: 0,
        })
    }

    fn uniform_loc(gl: &GlPipelineFns, program: GLuint, name: &str) -> GLint {
        let cname = CString::new(name).expect("static uniform name contains no NUL");
        // SAFETY: Valid GL program and NUL-terminated string.
        unsafe { (gl.get_uniform_location)(program, cname.as_ptr()) }
    }

    fn compile_stage(
        gl: &GlPipelineFns,
        stage: GLenum,
        src: &str,
    ) -> Result<GLuint, RenderError> {
        let csrc = CString::new(src).map_err(|_| {
            RenderError::ShaderCompileFailed("shader source contains NUL".to_string())
        })?;
        // SAFETY: Valid current GL context and NUL-terminated GLSL source.
        unsafe {
            let shader = (gl.create_shader)(stage);
            if shader == 0 {
                return Err(RenderError::ShaderCompileFailed(
                    "glCreateShader returned 0".to_string(),
                ));
            }
            let ptr = csrc.as_ptr();
            (gl.shader_source)(shader, 1, &ptr, ptr::null());
            (gl.compile_shader)(shader);

            let mut ok: GLint = 0;
            (gl.get_shader_iv)(shader, GL_COMPILE_STATUS, &mut ok);
            if ok == 0 {
                let mut log_len: GLint = 0;
                (gl.get_shader_iv)(shader, GL_INFO_LOG_LENGTH, &mut log_len);
                let mut buf = vec![0u8; log_len.max(1) as usize];
                let mut written: GLsizei = 0;
                (gl.get_shader_info_log)(
                    shader,
                    buf.len() as GLsizei,
                    &mut written,
                    buf.as_mut_ptr() as *mut GLchar,
                );
                (gl.delete_shader)(shader);
                let msg = CStr::from_bytes_until_nul(&buf)
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| {
                        String::from_utf8_lossy(&buf[..written.max(0) as usize]).into_owned()
                    });
                return Err(RenderError::ShaderCompileFailed(msg));
            }
            Ok(shader)
        }
    }

    fn compile_program(
        gl: &GlPipelineFns,
        vert_src: &str,
        frag_src: &str,
    ) -> Result<GLuint, RenderError> {
        let vs = Self::compile_stage(gl, GL_VERTEX_SHADER, vert_src)?;
        let fs = match Self::compile_stage(gl, GL_FRAGMENT_SHADER, frag_src) {
            Ok(id) => id,
            Err(err) => {
                // SAFETY: Valid shader created on current context.
                unsafe { (gl.delete_shader)(vs) };
                return Err(err);
            }
        };

        // SAFETY: Both shader objects belong to current context.
        unsafe {
            let prog = (gl.create_program)();
            if prog == 0 {
                (gl.delete_shader)(vs);
                (gl.delete_shader)(fs);
                return Err(RenderError::ShaderCompileFailed(
                    "glCreateProgram returned 0".to_string(),
                ));
            }
            (gl.attach_shader)(prog, vs);
            (gl.attach_shader)(prog, fs);
            (gl.link_program)(prog);
            (gl.delete_shader)(vs);
            (gl.delete_shader)(fs);

            let mut ok: GLint = 0;
            (gl.get_program_iv)(prog, GL_LINK_STATUS, &mut ok);
            if ok == 0 {
                let mut log_len: GLint = 0;
                (gl.get_program_iv)(prog, GL_INFO_LOG_LENGTH, &mut log_len);
                let mut buf = vec![0u8; log_len.max(1) as usize];
                let mut written: GLsizei = 0;
                (gl.get_program_info_log)(
                    prog,
                    buf.len() as GLsizei,
                    &mut written,
                    buf.as_mut_ptr() as *mut GLchar,
                );
                (gl.delete_program)(prog);
                let msg = CStr::from_bytes_until_nul(&buf)
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| {
                        String::from_utf8_lossy(&buf[..written.max(0) as usize]).into_owned()
                    });
                return Err(RenderError::ShaderCompileFailed(msg));
            }
            Ok(prog)
        }
    }

    fn upload_frame(&mut self, frame: &DecodedFrame) -> Result<(), RenderError> {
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
        let reallocate = self.tex_width != frame.width
            || self.tex_height != frame.height
            || self.tex_format != Some(frame.format);

        // SAFETY: Current GL context; pointers and strides validated above.
        unsafe {
            (self.gl.pixel_store_i)(GL_UNPACK_ALIGNMENT, 1);

            (self.gl.active_texture)(GL_TEXTURE0);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.planar_textures[0]);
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
                    (self.gl.bind_texture)(GL_TEXTURE_2D, self.planar_textures[1]);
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
                    (self.gl.bind_texture)(GL_TEXTURE_2D, self.planar_textures[1]);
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
                    (self.gl.bind_texture)(GL_TEXTURE_2D, self.planar_textures[2]);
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

        self.tex_width = frame.width;
        self.tex_height = frame.height;
        self.tex_format = Some(frame.format);
        self.last_color = frame.color;
        Ok(())
    }

    fn ensure_cas_fbo(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        if self.cas_fbo != 0 && self.cas_tex != 0 && self.cas_w == width && self.cas_h == height {
            return Ok(());
        }
        // SAFETY: Current GL context; lazily allocates or resizes CAS intermediate FBO.
        unsafe {
            if self.cas_fbo == 0 {
                (self.gl.gen_framebuffers)(1, &mut self.cas_fbo);
            }
            if self.cas_tex == 0 {
                (self.gl.gen_textures)(1, &mut self.cas_tex);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.cas_tex);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (self.gl.tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            } else {
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.cas_tex);
            }
            (self.gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8,
                width as GLsizei,
                height as GLsizei,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, self.cas_fbo);
            (self.gl.framebuffer_texture_2d)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                self.cas_tex,
                0,
            );
            let status = (self.gl.check_framebuffer_status)(GL_FRAMEBUFFER);
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(RenderError::SurfaceError(format!(
                    "CAS intermediate framebuffer incomplete: 0x{status:x}"
                )));
            }
        }
        self.cas_w = width;
        self.cas_h = height;
        Ok(())
    }

    fn bind_scale_pass(&self, scaler: ScalerMode, rotation: u8) {
        let Some(format) = self.tex_format else {
            return;
        };
        let fmt_id: GLint = match format {
            PixelFormat::Nv12 => 0,
            PixelFormat::Yuv420p => 1,
        };
        let mat_id: GLint = match self.last_color.matrix {
            ColorMatrix::Bt709 => 0,
            ColorMatrix::Bt601 => 1,
        };
        let range_id: GLint = match self.last_color.range {
            ColorRange::Limited => 0,
            ColorRange::Full => 1,
        };

        // SAFETY: Valid current GL context, compiled program, and live texture handles.
        unsafe {
            (self.gl.use_program)(self.scale_program);
            (self.gl.active_texture)(GL_TEXTURE0);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.planar_textures[0]);
            (self.gl.active_texture)(GL_TEXTURE0 + 1);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.planar_textures[1]);
            (self.gl.active_texture)(GL_TEXTURE0 + 2);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.planar_textures[2]);

            (self.gl.uniform_1i)(self.scale_locs.tex_y, 0);
            (self.gl.uniform_1i)(self.scale_locs.tex_u_or_uv, 1);
            (self.gl.uniform_1i)(self.scale_locs.tex_v, 2);
            (self.gl.uniform_1i)(self.scale_locs.pixel_format, fmt_id);
            (self.gl.uniform_1i)(self.scale_locs.color_matrix, mat_id);
            (self.gl.uniform_1i)(self.scale_locs.color_range, range_id);
            (self.gl.uniform_1i)(self.scale_locs.scaler_mode, scaler.to_uniform_id() as GLint);
            (self.gl.uniform_1i)(self.scale_locs.rotation, (rotation % 4) as GLint);
        }
    }

    /// Uploads `frame` into persistent planar textures and executes the shader pipeline.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_and_draw(
        &mut self,
        frame: &DecodedFrame,
        surface_w: u32,
        surface_h: u32,
        viewport: ViewportRect,
        scaler: ScalerMode,
        cas_strength: f32,
        rotation: u8,
    ) -> Result<(), RenderError> {
        self.upload_frame(frame)?;
        self.draw_current(
            surface_w,
            surface_h,
            viewport,
            scaler,
            cas_strength,
            rotation,
        )
    }

    /// Redraws the most recently uploaded frame from GPU textures without CPU re-upload.
    pub fn draw_current(
        &mut self,
        surface_w: u32,
        surface_h: u32,
        viewport: ViewportRect,
        scaler: ScalerMode,
        cas_strength: f32,
        rotation: u8,
    ) -> Result<(), RenderError> {
        if self.tex_format.is_none() || surface_w == 0 || surface_h == 0 {
            return Ok(());
        }
        if viewport.width == 0 || viewport.height == 0 {
            return Ok(());
        }
        let gl_y = surface_h.saturating_sub(viewport.y.saturating_add(viewport.height)) as GLint;
        let sharp = cas_strength.clamp(0.0, 1.0);

        if sharp > 0.0 {
            self.ensure_cas_fbo(viewport.width, viewport.height)?;
            // SAFETY: Valid current GL context and complete intermediate FBO.
            unsafe {
                (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, self.cas_fbo);
                (self.gl.viewport)(0, 0, viewport.width as GLsizei, viewport.height as GLsizei);
                self.bind_scale_pass(scaler, rotation);
                (self.gl.bind_vertex_array)(self.vao);
                (self.gl.draw_arrays)(GL_TRIANGLES, 0, 3);

                (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
                (self.gl.viewport)(0, 0, surface_w as GLsizei, surface_h as GLsizei);
                (self.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
                (self.gl.clear)(GL_COLOR_BUFFER_BIT);
                (self.gl.viewport)(
                    viewport.x as GLint,
                    gl_y,
                    viewport.width as GLsizei,
                    viewport.height as GLsizei,
                );
                (self.gl.use_program)(self.cas_program);
                (self.gl.active_texture)(GL_TEXTURE0);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.cas_tex);
                (self.gl.uniform_1i)(self.cas_locs.tex_rgb, 0);
                (self.gl.uniform_1f)(self.cas_locs.sharpness, sharp);
                (self.gl.draw_arrays)(GL_TRIANGLES, 0, 3);
            }
        } else {
            // SAFETY: Valid current GL context drawing directly to default framebuffer 0.
            unsafe {
                (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
                (self.gl.viewport)(0, 0, surface_w as GLsizei, surface_h as GLsizei);
                (self.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
                (self.gl.clear)(GL_COLOR_BUFFER_BIT);
                (self.gl.viewport)(
                    viewport.x as GLint,
                    gl_y,
                    viewport.width as GLsizei,
                    viewport.height as GLsizei,
                );
                self.bind_scale_pass(scaler, rotation);
                (self.gl.bind_vertex_array)(self.vao);
                (self.gl.draw_arrays)(GL_TRIANGLES, 0, 3);
            }
        }

        Ok(())
    }

    /// Reads back the default framebuffer as top-down RGBA8 bytes (row 0 = top of window).
    pub fn read_pixels_rgba(&self, width: u32, height: u32) -> Vec<u8> {
        let w = width as usize;
        let h = height as usize;
        let row_bytes = w.saturating_mul(4);
        let mut raw = vec![0u8; row_bytes.saturating_mul(h)];
        if raw.is_empty() {
            return raw;
        }
        // SAFETY: Current GL context; `raw` has exact size `width * height * 4`.
        unsafe {
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.finish)();
            (self.gl.pixel_store_i)(GL_PACK_ALIGNMENT, 1);
            (self.gl.read_pixels)(
                0,
                0,
                width as GLsizei,
                height as GLsizei,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                raw.as_mut_ptr() as *mut c_void,
            );
        }
        // Flip OpenGL bottom-up scanlines to top-down order.
        let mut top_down = vec![0u8; raw.len()];
        for y in 0..h {
            let src_start = (h - 1 - y) * row_bytes;
            let dst_start = y * row_bytes;
            top_down[dst_start..dst_start + row_bytes]
                .copy_from_slice(&raw[src_start..src_start + row_bytes]);
        }
        top_down
    }
}

impl Drop for GlShaderPipeline {
    fn drop(&mut self) {
        // SAFETY: Caller guarantees GL context is still current on drop.
        unsafe {
            if self.cas_fbo != 0 {
                (self.gl.delete_framebuffers)(1, &self.cas_fbo);
            }
            if self.cas_tex != 0 {
                (self.gl.delete_textures)(1, &self.cas_tex);
            }
            if self.planar_textures != [0; 3] {
                (self.gl.delete_textures)(3, self.planar_textures.as_ptr());
            }
            if self.vao != 0 {
                (self.gl.delete_vertex_arrays)(1, &self.vao);
            }
            if self.scale_program != 0 {
                (self.gl.delete_program)(self.scale_program);
            }
            if self.cas_program != 0 {
                (self.gl.delete_program)(self.cas_program);
            }
        }
    }
}
