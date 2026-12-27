//! Cross-platform GPU rendering, scaling shaders, and frame pacing for `parycr`.

pub mod cpu_pipeline;
pub mod dynlib;
pub mod error;
pub mod gl_pipeline;
pub mod pacer;
pub mod platform;
pub mod shaders;
pub mod window;

use std::fmt;
use std::str::FromStr;
use std::time::Instant;

use parycr_decoder::{DecodedFrame, FramePool, MAX_FRAME_DIMENSION};

pub use cpu_pipeline::{
    render_frame_into_surface, render_frame_rgba, yuv_to_rgb, yuv_to_rgb_f32, SurfaceParams,
};
pub use dynlib::DynamicLibrary;
pub use error::RenderError;
pub use gl_pipeline::GlShaderPipeline;
pub use pacer::{
    compute_viewport, physical_size, FramePacer, PresentDecision, PresentMode, RenderStats,
    VideoFrameConsumer, VideoFrameProducer, VideoFrameQueue, ViewportRect, FRAME_QUEUE_CAPACITY,
};
pub use platform::{
    detect_window_system, probe_graphics_backends, BackendProbeEntry, GpuProbeReport,
    GraphicsBackend, WindowSystem,
};
pub use shaders::{
    cas_frag_glsl, fullscreen_vert_glsl, fullscreen_vert_upright_glsl, yuv_scale_frag_glsl,
    CasUniforms, ScaleUniforms, CAS_FRAG_GLSL, CAS_WGSL, FULLSCREEN_VERT_GLSL,
    YUV_SCALE_FRAG_GLSL, YUV_SCALE_WGSL,
};
pub use window::{
    NativeWindow, WindowConfig, WindowEvent, WindowKey, WindowModifiers, WindowMouseButton,
};

/// Scaling filter kernel used when resampling decoded video frames to the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScalerMode {
    Bilinear,
    Bicubic,
    #[default]
    Lanczos3,
}

impl ScalerMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bilinear => "bilinear",
            Self::Bicubic => "bicubic",
            Self::Lanczos3 => "lanczos3",
        }
    }

    pub const fn to_uniform_id(self) -> u32 {
        match self {
            Self::Bilinear => 0,
            Self::Bicubic => 1,
            Self::Lanczos3 => 2,
        }
    }
}

impl fmt::Display for ScalerMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ScalerMode {
    type Err = RenderError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "bilinear" | "linear" => Ok(Self::Bilinear),
            "bicubic" | "catmull-rom" | "catmull_rom" => Ok(Self::Bicubic),
            "lanczos3" | "lanczos" => Ok(Self::Lanczos3),
            _ => Err(RenderError::InvalidConfig(format!(
                "unknown scaler mode: {s}"
            ))),
        }
    }
}

/// Configuration passed to [`Renderer::new`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderConfig {
    pub backend: GraphicsBackend,
    pub scaler: ScalerMode,
    pub cas_strength: f32,
    pub present_mode: PresentMode,
    pub refresh_rate_hz: u32,
    pub width: u32,
    pub height: u32,
    pub rotation: u8,
    pub allow_software_fallback: bool,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            backend: GraphicsBackend::Auto,
            scaler: ScalerMode::Lanczos3,
            cas_strength: 0.0,
            present_mode: PresentMode::Mailbox,
            refresh_rate_hz: 60,
            width: 1280,
            height: 720,
            rotation: 0,
            allow_software_fallback: true,
        }
    }
}

impl RenderConfig {
    /// Validates surface dimensions, refresh rate, and CAS strength range.
    pub fn validate(&self) -> Result<(), RenderError> {
        if self.width == 0
            || self.height == 0
            || self.width > MAX_FRAME_DIMENSION
            || self.height > MAX_FRAME_DIMENSION
        {
            return Err(RenderError::InvalidDimensions {
                width: self.width,
                height: self.height,
            });
        }
        if self.refresh_rate_hz == 0 {
            return Err(RenderError::InvalidConfig(
                "refresh_rate_hz must be >= 1".to_string(),
            ));
        }
        if !self.cas_strength.is_finite() || !(0.0..=1.0).contains(&self.cas_strength) {
            return Err(RenderError::InvalidConfig(format!(
                "cas_strength must be in 0.0..=1.0, got {}",
                self.cas_strength
            )));
        }
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
struct GlUploadState {
    context: platform::unix::EglHeadlessContext,
    textures: platform::unix::GlPlanarTextures,
    scale_program: u32,
    cas_program: u32,
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
impl Drop for GlUploadState {
    fn drop(&mut self) {
        self.context.destroy_planar_textures(&mut self.textures);
        self.context.delete_program(self.scale_program);
        self.context.delete_program(self.cas_program);
    }
}

/// High-level video renderer managing backend selection, persistent buffers,
/// static-frame upload suppression, live resize, and pacing telemetry.
pub struct Renderer {
    config: RenderConfig,
    active_backend: GraphicsBackend,
    pacer: FramePacer,
    rgba_buffer: Vec<u8>,
    cas_scratch: Vec<f32>,
    last_viewport: ViewportRect,
    last_src_dims: (u32, u32),
    last_pts_us: Option<u64>,
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    gl_state: Option<GlUploadState>,
    window: Option<NativeWindow>,
}

impl Renderer {
    /// Initializes a renderer according to `config`, probing runtime libraries and
    /// falling back to the reference CPU pipeline when enabled.
    pub fn new(config: RenderConfig) -> Result<Self, RenderError> {
        config.validate()?;
        let report = probe_graphics_backends();

        let requested = config.backend;
        let selected = if requested == GraphicsBackend::Auto {
            report.preferred_backend
        } else if requested == GraphicsBackend::Software || report.is_available(requested) {
            requested
        } else if config.allow_software_fallback {
            GraphicsBackend::Software
        } else {
            let detail = report
                .find(requested)
                .map(|entry| entry.detail.clone())
                .unwrap_or_else(|| format!("{requested} is not supported on this platform"));
            return Err(RenderError::BackendUnavailable(detail));
        };

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let (active_backend, gl_state) = if selected == GraphicsBackend::OpenGl {
            match platform::unix::EglHeadlessContext::new(config.width, config.height).and_then(
                |ctx| {
                    let is_gles = ctx.is_gles();
                    let vs = fullscreen_vert_glsl(is_gles);
                    let scale_fs = yuv_scale_frag_glsl(is_gles);
                    let cas_fs = cas_frag_glsl(is_gles);
                    let scale_program = ctx.compile_glsl_program(&vs, &scale_fs)?;
                    let cas_program = match ctx.compile_glsl_program(&vs, &cas_fs) {
                        Ok(prog) => prog,
                        Err(err) => {
                            ctx.delete_program(scale_program);
                            return Err(err);
                        }
                    };
                    let textures = ctx.create_planar_textures();
                    Ok(GlUploadState {
                        context: ctx,
                        textures,
                        scale_program,
                        cas_program,
                    })
                },
            ) {
                Ok(state) => (GraphicsBackend::OpenGl, Some(state)),
                Err(err) if config.allow_software_fallback => {
                    let _ = err;
                    (GraphicsBackend::Software, None)
                }
                Err(err) => return Err(err),
            }
        } else {
            (selected, None)
        };

        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let active_backend = selected;

        let pacer = FramePacer::new(config.present_mode, config.refresh_rate_hz);
        Ok(Self {
            config,
            active_backend,
            pacer,
            rgba_buffer: Vec::new(),
            cas_scratch: Vec::new(),
            last_viewport: ViewportRect::default(),
            last_src_dims: (0, 0),
            last_pts_us: None,
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            gl_state,
            window: None,
        })
    }

    /// Initializes a renderer presenting frames directly onto an interactive [`NativeWindow`].
    pub fn with_window(mut config: RenderConfig, window: NativeWindow) -> Result<Self, RenderError> {
        let (w, h) = window.size();
        if w > 0 && h > 0 {
            config.width = w;
            config.height = h;
        }
        config.validate()?;
        let active_backend = window.active_backend();
        let pacer = FramePacer::new(config.present_mode, config.refresh_rate_hz);
        Ok(Self {
            config,
            active_backend,
            pacer,
            rgba_buffer: Vec::new(),
            cas_scratch: Vec::new(),
            last_viewport: ViewportRect::default(),
            last_src_dims: (0, 0),
            last_pts_us: None,
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            gl_state: None,
            window: Some(window),
        })
    }

    /// Returns `true` when attached to an interactive OS window.
    pub fn has_window(&self) -> bool {
        self.window.is_some()
    }

    /// Drains non-blocking events from the attached [`NativeWindow`], if any.
    pub fn poll_window_events(&mut self) -> Vec<WindowEvent> {
        self.window
            .as_mut()
            .map(NativeWindow::poll_events)
            .unwrap_or_default()
    }

    /// Redraws the most recently presented GPU frame without re-uploading from CPU memory.
    pub fn redraw_window(&mut self) -> Result<(), RenderError> {
        let Some(win) = self.window.as_mut() else {
            return Ok(());
        };
        if self.last_src_dims.0 == 0 || self.last_src_dims.1 == 0 {
            return Ok(());
        }
        let vp = compute_viewport(
            self.config.width,
            self.config.height,
            self.last_src_dims.0,
            self.last_src_dims.1,
            self.config.rotation,
        );
        self.last_viewport = vp;
        win.redraw_last(
            vp,
            self.config.scaler,
            self.config.cas_strength,
            self.config.rotation,
        )
    }

    /// Updates the native window title if attached.
    pub fn set_window_title(&mut self, title: &str) {
        if let Some(win) = self.window.as_mut() {
            win.set_title(title);
        }
    }

    /// Reads back RGBA pixels from the attached native window framebuffer.
    pub fn read_window_rgba(&self) -> Result<Vec<u8>, RenderError> {
        let Some(win) = self.window.as_ref() else {
            return Ok(self.rgba_buffer.clone());
        };
        win.read_pixels_rgba()
    }

    /// Returns the backend selected for this renderer instance.
    pub fn active_backend(&self) -> GraphicsBackend {
        self.active_backend
    }

    /// Returns the current configuration.
    pub fn config(&self) -> &RenderConfig {
        &self.config
    }

    /// Returns the most recently computed aspect-ratio-preserving viewport rectangle.
    pub fn last_viewport(&self) -> ViewportRect {
        self.last_viewport
    }

    /// Returns the rendered RGBA8 surface buffer from the CPU reference / readback path.
    pub fn last_rgba(&self) -> &[u8] {
        &self.rgba_buffer
    }

    /// Returns the PTS (in microseconds) of the most recently rendered frame, if any.
    pub fn last_pts_us(&self) -> Option<u64> {
        self.last_pts_us
    }

    /// Returns rolling FPS, frame time, jitter, drop, and static-skip statistics.
    pub fn stats(&self) -> RenderStats {
        self.pacer.stats()
    }

    /// Returns mutable access to the underlying [`FramePacer`].
    pub fn pacer_mut(&mut self) -> &mut FramePacer {
        &mut self.pacer
    }

    /// Updates surface output dimensions and invalidates static-frame upload caching.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        if width == 0 || height == 0 || width > MAX_FRAME_DIMENSION || height > MAX_FRAME_DIMENSION
        {
            return Err(RenderError::InvalidDimensions { width, height });
        }
        self.config.width = width;
        self.config.height = height;
        if self.last_src_dims.0 > 0 && self.last_src_dims.1 > 0 {
            self.last_viewport = compute_viewport(
                width,
                height,
                self.last_src_dims.0,
                self.last_src_dims.1,
                self.config.rotation,
            );
        }
        self.pacer.invalidate_upload();
        Ok(())
    }

    /// Changes the active scaling kernel and forces re-render on the next frame.
    pub fn set_scaler(&mut self, scaler: ScalerMode) {
        if self.config.scaler != scaler {
            self.config.scaler = scaler;
            self.pacer.invalidate_upload();
        }
    }

    /// Updates AMD FidelityFX CAS sharpening strength (`0.0..=1.0`).
    pub fn set_cas_strength(&mut self, strength: f32) -> Result<(), RenderError> {
        if !strength.is_finite() || !(0.0..=1.0).contains(&strength) {
            return Err(RenderError::InvalidConfig(format!(
                "cas_strength must be in 0.0..=1.0, got {strength}"
            )));
        }
        self.config.cas_strength = strength;
        self.pacer.invalidate_upload();
        Ok(())
    }

    /// Updates clockwise quarter-turn rotation (`0..=3`) and invalidates upload caching.
    pub fn set_rotation(&mut self, rotation: u8) {
        let r = rotation % 4;
        if self.config.rotation != r {
            self.config.rotation = r;
            if self.last_src_dims.0 > 0 && self.last_src_dims.1 > 0 {
                self.last_viewport = compute_viewport(
                    self.config.width,
                    self.config.height,
                    self.last_src_dims.0,
                    self.last_src_dims.1,
                    r,
                );
            }
            self.pacer.invalidate_upload();
        }
    }

    /// Renders `frame` with explicit generation ID `frame_gen` (suppressing duplicate uploads).
    /// Returns `Ok(true)` if the frame was uploaded/rendered, or `Ok(false)` if skipped as static.
    pub fn render_frame_with_gen(
        &mut self,
        frame: &DecodedFrame,
        frame_gen: u64,
        dropped_frames: u64,
    ) -> Result<bool, RenderError> {
        if !self.pacer.should_upload(frame_gen) {
            self.pacer.record_static_skip();
            return Ok(false);
        }

        let viewport = compute_viewport(
            self.config.width,
            self.config.height,
            frame.width,
            frame.height,
            self.config.rotation,
        );
        if viewport.width == 0 || viewport.height == 0 {
            return Err(RenderError::InvalidDimensions {
                width: frame.width,
                height: frame.height,
            });
        }

        if let Some(win) = self.window.as_mut() {
            win.present_frame(
                frame,
                viewport,
                self.config.scaler,
                self.config.cas_strength,
                self.config.rotation,
            )?;
        } else {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            if let Some(gl_state) = self.gl_state.as_mut() {
                gl_state
                    .context
                    .upload_frame(&mut gl_state.textures, frame)?;
            }

            let params = SurfaceParams {
                surface_w: self.config.width,
                surface_h: self.config.height,
                viewport,
                scaler: self.config.scaler,
                cas_strength: self.config.cas_strength,
                rotation: self.config.rotation,
            };
            render_frame_into_surface(frame, params, &mut self.rgba_buffer, &mut self.cas_scratch)?;
        }

        self.last_viewport = viewport;
        self.last_src_dims = (frame.width, frame.height);
        self.last_pts_us = Some(frame.pts_us);
        self.pacer.mark_uploaded(frame_gen);
        self.pacer.record_present(Instant::now(), dropped_frames);
        Ok(true)
    }

    /// Drains superseded frames from `consumer` back into `pool`, renders the latest frame,
    /// and always recycles that frame back into `pool` before returning.
    ///
    /// Returns `Ok(true)` if a new frame was rendered, or `Ok(false)` when no new frame was
    /// available (or the frame generation matched the already-uploaded generation).
    pub fn render_next_frame(
        &mut self,
        consumer: &mut VideoFrameConsumer,
        pool: &mut FramePool,
    ) -> Result<bool, RenderError> {
        let Some((frame, seq)) = consumer.take_latest_with_seq(pool) else {
            return Ok(false);
        };
        let dropped = consumer.dropped_frames();
        let result = self.render_frame_with_gen(&frame, seq, dropped);
        pool.recycle(frame);
        result
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use parycr_decoder::{ColorInfo, PixelFormat};
    use parycr_protocol::{ColorMatrix, ColorRange};

    use super::*;

    fn make_solid_frame(
        pool: &mut FramePool,
        size: (u32, u32),
        format: PixelFormat,
        color: ColorInfo,
        yuv: [u8; 3],
        pts_us: u64,
    ) -> DecodedFrame {
        let mut frame = pool.acquire(size.0, size.1, format, color).unwrap();
        frame.pts_us = pts_us;
        frame.y.fill(yuv[0]);
        match format {
            PixelFormat::Nv12 => {
                for chunk in frame.u_or_uv.chunks_exact_mut(2) {
                    chunk[0] = yuv[1];
                    chunk[1] = yuv[2];
                }
            }
            PixelFormat::Yuv420p => {
                frame.u_or_uv.fill(yuv[1]);
                frame.v.fill(yuv[2]);
            }
        }
        frame
    }

    fn rgb_to_yuv_expected(r: u8, g: u8, b: u8, color: ColorInfo) -> (u8, u8, u8) {
        let rf = r as f64 / 255.0;
        let gf = g as f64 / 255.0;
        let bf = b as f64 / 255.0;
        let (kr, kb) = match color.matrix {
            ColorMatrix::Bt709 => (0.2126, 0.0722),
            ColorMatrix::Bt601 => (0.299, 0.114),
        };
        let kg = 1.0 - kr - kb;
        let y = kr * rf + kg * gf + kb * bf;
        let cb = (bf - y) / (2.0 * (1.0 - kb));
        let cr = (rf - y) / (2.0 * (1.0 - kr));
        let (yq, uq, vq) = match color.range {
            ColorRange::Limited => (16.0 + 219.0 * y, 128.0 + 224.0 * cb, 128.0 + 224.0 * cr),
            ColorRange::Full => (255.0 * y, 128.0 + 255.0 * cb, 128.0 + 255.0 * cr),
        };
        (
            yq.round().clamp(0.0, 255.0) as u8,
            uq.round().clamp(0.0, 255.0) as u8,
            vq.round().clamp(0.0, 255.0) as u8,
        )
    }

    #[test]
    fn video_frame_queue_drops_oldest_and_recycles_without_leak() {
        let mut pool = FramePool::new(8);
        let color = ColorInfo::default();
        let (tx, rx) = VideoFrameQueue::channel();

        // Fill capacity 3 using try_push; 4th try_push must reject.
        for pts in 1..=3 {
            let f = make_solid_frame(&mut pool, (8, 8), PixelFormat::Nv12, color, [64, 128, 128], pts);
            assert!(tx.try_push(f).is_ok());
        }
        let extra = make_solid_frame(&mut pool, (8, 8), PixelFormat::Nv12, color, [64, 128, 128], 4);
        let rejected = tx.try_push(extra).expect_err("queue must cap at 3 frames");
        assert_eq!(rejected.pts_us, 4);

        // Track pointer reuse when smart stale-frame eviction recycles oldest into pool.
        assert_eq!(pool.available(), 0);
        let (_, dropped) = tx.push_dropping_oldest(rejected, &mut pool);
        assert!(dropped);
        assert_eq!(tx.dropped_frames(), 1);
        assert_eq!(pool.available(), 1);

        // Push 5 and 6; each acquire reuses the single recycled buffer from `pool`.
        for pts in 5..=6 {
            let f = make_solid_frame(&mut pool, (8, 8), PixelFormat::Nv12, color, [80, 128, 128], pts);
            let (_, d) = tx.push_dropping_oldest(f, &mut pool);
            assert!(d);
        }
        assert_eq!(tx.dropped_frames(), 3);
        assert_eq!(pool.available(), 1);

        // take_latest returns 6 and recycles 4 and 5 (3 total in pool); recycling 6 leaves 4.
        let latest = rx.take_latest(&mut pool).unwrap();
        assert_eq!(latest.pts_us, 6);
        assert_eq!(rx.dropped_frames(), 5);
        pool.recycle(latest);
        assert_eq!(pool.available(), 4);
        assert!(rx.is_empty());

        // Multi-threaded wait-free SPSC stress check with separate producer/consumer pools.
        let (tx2, rx2) = VideoFrameQueue::channel();
        let prod = thread::spawn(move || {
            let mut p_pool = FramePool::new(4);
            for pts in 1..=200u64 {
                let f =
                    make_solid_frame(&mut p_pool, (8, 8), PixelFormat::Nv12, color, [100, 128, 128], pts);
                let _ = tx2.push_dropping_oldest(f, &mut p_pool);
            }
            tx2.dropped_frames()
        });
        let cons = thread::spawn(move || {
            let mut c_pool = FramePool::new(4);
            let mut last_pts = 0u64;
            let mut seen = 0u64;
            while last_pts < 200 {
                if let Some(f) = rx2.take_latest(&mut c_pool) {
                    assert!(
                        f.pts_us > last_pts,
                        "non-monotonic frame pts: {} <= {last_pts}",
                        f.pts_us
                    );
                    last_pts = f.pts_us;
                    seen += 1;
                    c_pool.recycle(f);
                } else {
                    thread::yield_now();
                }
            }
            (seen, rx2.dropped_frames())
        });
        let _ = prod.join().unwrap();
        let (seen, dropped_total) = cons.join().unwrap();
        assert_eq!(seen + dropped_total, 200);
    }

    #[test]
    fn frame_pacer_modes_static_skip_and_viewport_math() {
        let base = Instant::now();

        // Immediate always presents immediately.
        let mut imm = FramePacer::new(PresentMode::Immediate, 60);
        assert_eq!(imm.check_present(base), PresentDecision::PresentNow);
        imm.record_present(base, 0);
        assert_eq!(
            imm.check_present(base + Duration::from_millis(1)),
            PresentDecision::PresentNow
        );

        // Mailbox coalesces to display interval (120 Hz => ~8.333 ms).
        let mut mb = FramePacer::new(PresentMode::Mailbox, 120);
        assert_eq!(mb.check_present(base), PresentDecision::PresentNow);
        mb.record_present(base, 2);
        assert!(matches!(
            mb.check_present(base + Duration::from_millis(2)),
            PresentDecision::Wait(_)
        ));
        assert_eq!(
            mb.check_present(base + Duration::from_millis(9)),
            PresentDecision::PresentNow
        );

        // FIFO schedules fixed intervals (144 Hz => ~6.944 ms) and tracks rolling FPS/jitter.
        let mut fifo = FramePacer::new(PresentMode::Fifo, 144);
        let step = Duration::from_secs_f64(1.0 / 144.0);
        let mut t = base;
        for _ in 0..5 {
            assert_eq!(fifo.check_present(t), PresentDecision::PresentNow);
            fifo.record_present(t, 1);
            assert!(matches!(
                fifo.check_present(t + Duration::from_millis(2)),
                PresentDecision::Wait(_)
            ));
            t += step;
        }
        let stats = fifo.stats();
        assert_eq!(stats.presented_frames, 5);
        assert_eq!(stats.dropped_frames, 1);
        assert!((stats.fps - 144.0).abs() < 1.0, "unexpected fps {}", stats.fps);
        assert!(stats.jitter_ms < 0.05);

        // Static-frame skip tracking.
        assert!(fifo.should_upload(10));
        fifo.mark_uploaded(10);
        assert!(!fifo.should_upload(10));
        fifo.record_static_skip();
        assert_eq!(fifo.stats().skipped_static_frames, 1);
        fifo.invalidate_upload();
        assert!(fifo.should_upload(10));

        // HiDPI physical size helper.
        assert_eq!(physical_size(1280.0, 720.0, 1.5), (1920, 1080));

        // Viewport math: pillarbox, letterbox, 90-degree rotation, and zero safety.
        assert_eq!(
            compute_viewport(1920, 1080, 1080, 1920, 0),
            ViewportRect {
                x: 656,
                y: 0,
                width: 608,
                height: 1080,
            }
        );
        assert_eq!(
            compute_viewport(1080, 1920, 1920, 1080, 0),
            ViewportRect {
                x: 0,
                y: 656,
                width: 1080,
                height: 608,
            }
        );
        // Rotating a 1080x1920 portrait frame by 90° fills a 1920x1080 landscape window exactly.
        assert_eq!(
            compute_viewport(1920, 1080, 1080, 1920, 1),
            ViewportRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }
        );
        assert_eq!(compute_viewport(0, 1080, 1920, 1080, 0), ViewportRect::default());
    }

    #[test]
    fn shader_uniform_layout_entrypoints_and_optional_egl_compile() {
        let su = ScaleUniforms::new(
            (1920, 1080),
            (2560, 1440),
            PixelFormat::Yuv420p,
            ColorInfo {
                matrix: ColorMatrix::Bt601,
                range: ColorRange::Full,
            },
            ScalerMode::Lanczos3,
            3,
        );
        let sbytes = su.to_bytes();
        assert_eq!(sbytes.len(), 64);
        assert_eq!(std::mem::size_of::<ScaleUniforms>(), 64);
        assert_eq!(std::mem::align_of::<ScaleUniforms>(), 16);
        assert_eq!(f32::from_le_bytes(sbytes[0..4].try_into().unwrap()), 1920.0);
        assert_eq!(u32::from_le_bytes(sbytes[32..36].try_into().unwrap()), 1); // Yuv420p
        assert_eq!(u32::from_le_bytes(sbytes[36..40].try_into().unwrap()), 1); // Bt601
        assert_eq!(u32::from_le_bytes(sbytes[40..44].try_into().unwrap()), 1); // Full
        assert_eq!(u32::from_le_bytes(sbytes[44..48].try_into().unwrap()), 2); // Lanczos3
        assert_eq!(u32::from_le_bytes(sbytes[48..52].try_into().unwrap()), 3); // rotation

        let cu = CasUniforms::new(1280, 720, 1.5);
        let cbytes = cu.to_bytes();
        assert_eq!(cbytes.len(), 16);
        assert_eq!(std::mem::size_of::<CasUniforms>(), 16);
        assert_eq!(std::mem::align_of::<CasUniforms>(), 16);
        assert_eq!(f32::from_le_bytes(cbytes[8..12].try_into().unwrap()), 1.0);

        for needle in [
            "@group(0) @binding(0)",
            "@group(0) @binding(1)",
            "@group(0) @binding(2)",
            "@group(0) @binding(3)",
            "@group(0) @binding(4)",
            "@vertex",
            "fn vs_main",
            "@fragment",
            "fn fs_main",
            "catmull_rom",
            "lanczos3",
            "local_min",
            "local_max",
            "1.5748",
            "1.402",
        ] {
            assert!(
                YUV_SCALE_WGSL.contains(needle),
                "YUV_SCALE_WGSL missing {needle}"
            );
        }

        for needle in [
            "@group(0) @binding(0)",
            "@group(0) @binding(1)",
            "@group(0) @binding(2)",
            "@vertex",
            "fn vs_main",
            "@fragment",
            "fn fs_main",
            "sqrt(amp)",
            "mix(8.0, 5.0, sharp)",
        ] {
            assert!(CAS_WGSL.contains(needle), "CAS_WGSL missing {needle}");
        }

        assert!(FULLSCREEN_VERT_GLSL.starts_with("#version 330 core"));
        assert!(YUV_SCALE_FRAG_GLSL.starts_with("#version 330 core"));
        assert!(CAS_FRAG_GLSL.starts_with("#version 330 core"));
        assert!(yuv_scale_frag_glsl(true).starts_with("#version 300 es"));
        assert!(cas_frag_glsl(true).starts_with("#version 300 es"));
        for src in [
            YUV_SCALE_WGSL,
            CAS_WGSL,
            FULLSCREEN_VERT_GLSL,
            YUV_SCALE_FRAG_GLSL,
            CAS_FRAG_GLSL,
        ] {
            assert_eq!(
                src.chars().filter(|&c| c == '{').count(),
                src.chars().filter(|&c| c == '}').count(),
                "unbalanced braces in shader"
            );
            assert_eq!(
                src.chars().filter(|&c| c == '(').count(),
                src.chars().filter(|&c| c == ')').count(),
                "unbalanced parens in shader"
            );
        }

        // Live headless EGL/GLSL compile check when the VM provides a usable EGL display.
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        match platform::unix::EglHeadlessContext::new(16, 16) {
            Ok(ctx) => {
                let is_gles = ctx.is_gles();
                let vs = fullscreen_vert_glsl(is_gles);
                let scale_fs = yuv_scale_frag_glsl(is_gles);
                let cas_fs = cas_frag_glsl(is_gles);
                let p1 = ctx
                    .compile_glsl_program(&vs, &scale_fs)
                    .expect("YUV_SCALE GLSL must compile cleanly");
                let p2 = ctx
                    .compile_glsl_program(&vs, &cas_fs)
                    .expect("CAS GLSL must compile cleanly");
                let mut textures = ctx.create_planar_textures();
                let mut pool = FramePool::new(2);
                let nv12 = make_solid_frame(
                    &mut pool,
                    (16, 16),
                    PixelFormat::Nv12,
                    ColorInfo::default(),
                    [128, 128, 128],
                    1,
                );
                ctx.upload_frame(&mut textures, &nv12).unwrap();
                let i420 = make_solid_frame(
                    &mut pool,
                    (16, 16),
                    PixelFormat::Yuv420p,
                    ColorInfo::default(),
                    [128, 128, 128],
                    2,
                );
                ctx.upload_frame(&mut textures, &i420).unwrap();
                ctx.destroy_planar_textures(&mut textures);
                ctx.delete_program(p1);
                ctx.delete_program(p2);
            }
            Err(err) => {
                eprintln!("skipping live headless EGL shader compile test: {err}");
            }
        }
    }

    #[test]
    fn yuv_to_rgb_colorimetry_bt709_bt601_limited_full_nv12_and_yuv420p() {
        let colors = [
            (255u8, 255u8, 255u8), // white
            (0, 0, 0),             // black
            (255, 0, 0),           // red
            (0, 255, 0),           // green
            (0, 0, 255),           // blue
        ];
        let specs = [
            ColorInfo {
                matrix: ColorMatrix::Bt709,
                range: ColorRange::Limited,
            },
            ColorInfo {
                matrix: ColorMatrix::Bt709,
                range: ColorRange::Full,
            },
            ColorInfo {
                matrix: ColorMatrix::Bt601,
                range: ColorRange::Limited,
            },
            ColorInfo {
                matrix: ColorMatrix::Bt601,
                range: ColorRange::Full,
            },
        ];

        let mut pool = FramePool::new(4);
        let mut rgba_nv12 = Vec::new();
        let mut rgba_i420 = Vec::new();

        for spec in specs {
            for &(er, eg, eb) in &colors {
                let (y, u, v) = rgb_to_yuv_expected(er, eg, eb, spec);
                let f_nv12 =
                    make_solid_frame(&mut pool, (8, 8), PixelFormat::Nv12, spec, [y, u, v], 1);
                let f_i420 =
                    make_solid_frame(&mut pool, (8, 8), PixelFormat::Yuv420p, spec, [y, u, v], 1);

                render_frame_rgba(&f_nv12, 8, 8, ScalerMode::Lanczos3, 0.0, &mut rgba_nv12)
                    .unwrap();
                render_frame_rgba(&f_i420, 8, 8, ScalerMode::Lanczos3, 0.0, &mut rgba_i420)
                    .unwrap();
                assert_eq!(rgba_nv12, rgba_i420, "NV12 and YUV420p output diverged");

                let center = (4 * 8 + 4) * 4;
                let (ar, ag, ab, aa) = (
                    rgba_nv12[center],
                    rgba_nv12[center + 1],
                    rgba_nv12[center + 2],
                    rgba_nv12[center + 3],
                );
                assert_eq!(aa, 255);
                assert!(
                    (ar as i32 - er as i32).abs() <= 2
                        && (ag as i32 - eg as i32).abs() <= 2
                        && (ab as i32 - eb as i32).abs() <= 2,
                    "color mismatch for {spec:?} expected ({er},{eg},{eb}), got ({ar},{ag},{ab})"
                );
                pool.recycle(f_nv12);
                pool.recycle(f_i420);
            }
        }
    }

    #[test]
    fn lanczos3_sharper_than_bilinear_and_anti_ringing_plus_cas() {
        let mut pool = FramePool::new(2);
        let color = ColorInfo {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Full,
        };
        let mut frame = pool.acquire(16, 16, PixelFormat::Yuv420p, color).unwrap();
        let low = 48u8;
        let high = 208u8;
        for row in 0..16usize {
            for col in 0..16usize {
                // Crisp vertical step edge in top half, checkerboard in bottom half.
                let val = if row < 8 {
                    if col < 8 { low } else { high }
                } else if ((row / 2) + (col / 2)) % 2 == 0 {
                    low
                } else {
                    high
                };
                frame.y[row * frame.y_stride + col] = val;
            }
        }
        frame.u_or_uv.fill(128);
        frame.v.fill(128);

        let mut bilinear = Vec::new();
        let mut bicubic = Vec::new();
        let mut lanczos = Vec::new();
        let mut lanczos_cas = Vec::new();

        render_frame_rgba(&frame, 64, 64, ScalerMode::Bilinear, 0.0, &mut bilinear).unwrap();
        render_frame_rgba(&frame, 64, 64, ScalerMode::Bicubic, 0.0, &mut bicubic).unwrap();
        render_frame_rgba(&frame, 64, 64, ScalerMode::Lanczos3, 0.0, &mut lanczos).unwrap();
        render_frame_rgba(&frame, 64, 64, ScalerMode::Lanczos3, 0.7, &mut lanczos_cas).unwrap();

        // Anti-ringing: every pixel in Lanczos3 output must stay strictly within [low, high].
        for px in lanczos.chunks_exact(4) {
            let luma = px[0];
            assert!(
                (low..=high).contains(&luma),
                "Lanczos3 ringing overshoot detected: {luma} outside [{low}, {high}]"
            );
        }

        // Compare maximum horizontal edge gradient across the vertical step edge (row 16).
        let max_grad = |buf: &[u8]| -> i32 {
            let row = 16usize;
            (0..63usize)
                .map(|x| {
                    let a = buf[(row * 64 + x) * 4] as i32;
                    let b = buf[(row * 64 + x + 1) * 4] as i32;
                    (b - a).abs()
                })
                .max()
                .unwrap_or(0)
        };
        let g_bilin = max_grad(&bilinear);
        let g_lanczos = max_grad(&lanczos);
        let g_cas = max_grad(&lanczos_cas);
        assert!(
            g_lanczos > g_bilin,
            "expected Lanczos3 gradient ({g_lanczos}) > Bilinear ({g_bilin})"
        );
        assert!(
            g_cas > g_lanczos,
            "expected CAS gradient ({g_cas}) > Lanczos3 ({g_lanczos})"
        );

        // Verify CAS boosts mid-contrast edge without clipping to 0 or 255.
        for px in lanczos_cas.chunks_exact(4) {
            assert!(
                px[0] > 0 && px[0] < 255,
                "unexpected CAS clipping on mid-contrast edge: {}",
                px[0]
            );
        }
        pool.recycle(frame);
    }

    #[test]
    fn live_probe_graphics_backends_and_renderer_end_to_end() {
        let report = probe_graphics_backends();
        assert!(report.is_available(GraphicsBackend::Software));
        assert!(!report.backends.is_empty());
        for entry in &report.backends {
            assert!(!entry.detail.is_empty());
        }

        #[cfg(target_os = "linux")]
        {
            let cfg = RenderConfig {
                backend: GraphicsBackend::Metal,
                allow_software_fallback: false,
                ..Default::default()
            };
            assert!(matches!(
                Renderer::new(cfg),
                Err(RenderError::BackendUnavailable(_))
            ));
        }

        let cfg = RenderConfig {
            backend: GraphicsBackend::Auto,
            scaler: ScalerMode::Lanczos3,
            cas_strength: 0.25,
            present_mode: PresentMode::Mailbox,
            refresh_rate_hz: 120,
            width: 64,
            height: 64,
            rotation: 0,
            allow_software_fallback: true,
        };
        let mut renderer = Renderer::new(cfg).unwrap();
        let mut pool = FramePool::new(4);
        let (tx, mut rx) = VideoFrameQueue::channel();

        let color = ColorInfo {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Full,
        };
        let f1 = make_solid_frame(&mut pool, (32, 16), PixelFormat::Nv12, color, [255, 128, 128], 100);
        tx.push_dropping_oldest(f1, &mut pool);
        assert!(renderer.render_next_frame(&mut rx, &mut pool).unwrap());
        assert_eq!(renderer.last_pts_us(), Some(100));
        assert_eq!(
            renderer.last_viewport(),
            ViewportRect {
                x: 0,
                y: 16,
                width: 64,
                height: 32,
            }
        );
        // Top letterbox row is opaque black; center pixel is white.
        assert_eq!(&renderer.last_rgba()[0..4], &[0, 0, 0, 255]);
        let center = (32 * 64 + 32) * 4;
        assert_eq!(&renderer.last_rgba()[center..center + 4], &[255, 255, 255, 255]);
        assert_eq!(pool.available(), 1);

        // No new frame available -> false without stalling.
        assert!(!renderer.render_next_frame(&mut rx, &mut pool).unwrap());

        // Static-frame skip when re-submitting same generation ID.
        let same = make_solid_frame(&mut pool, (32, 16), PixelFormat::Nv12, color, [255, 128, 128], 100);
        assert!(!renderer.render_frame_with_gen(&same, 1, 0).unwrap());
        assert_eq!(renderer.stats().skipped_static_frames, 1);

        // Resize invalidates upload cache and recomputes viewport.
        renderer.resize(128, 64).unwrap();
        assert_eq!(
            renderer.last_viewport(),
            ViewportRect {
                x: 0,
                y: 0,
                width: 128,
                height: 64,
            }
        );
        assert!(renderer.render_frame_with_gen(&same, 1, 0).unwrap());
        pool.recycle(same);
        assert_eq!(renderer.stats().presented_frames, 2);
    }

    #[test]
    fn live_x11_egl_window_renders_shaders_and_receives_events() {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display {
            eprintln!("skipping live X11/EGL window test (DISPLAY unset)");
            return;
        }

        let win = NativeWindow::open(WindowConfig {
            title: "parycr-test".to_string(),
            width: 160,
            height: 120,
            present_mode: PresentMode::Immediate,
            resizable: true,
        })
        .expect("NativeWindow should open against active DISPLAY");
        assert_eq!(win.window_system(), WindowSystem::X11);
        assert_eq!(win.active_backend(), GraphicsBackend::OpenGl);

        let cfg = RenderConfig {
            width: 160,
            height: 120,
            scaler: ScalerMode::Lanczos3,
            cas_strength: 0.0,
            ..Default::default()
        };
        let mut renderer = Renderer::with_window(cfg, win).unwrap();
        assert!(renderer.has_window());

        // Top half bright red, bottom half bright blue (BT.709 Limited).
        let color = ColorInfo {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Limited,
        };
        let red_yuv = rgb_to_yuv_expected(255, 0, 0, color);
        let blue_yuv = rgb_to_yuv_expected(0, 0, 255, color);
        let mut pool = FramePool::new(2);
        let mut frame = pool.acquire(64, 64, PixelFormat::Yuv420p, color).unwrap();
        frame.pts_us = 1000;
        for row in 0..64usize {
            let yv = if row < 32 { red_yuv.0 } else { blue_yuv.0 };
            frame.y[row * frame.y_stride..row * frame.y_stride + 64].fill(yv);
        }
        for row in 0..32usize {
            let (uv, vv) = if row < 16 {
                (red_yuv.1, red_yuv.2)
            } else {
                (blue_yuv.1, blue_yuv.2)
            };
            frame.u_or_uv[row * frame.uv_stride..row * frame.uv_stride + 32].fill(uv);
            frame.v[row * frame.v_stride..row * frame.v_stride + 32].fill(vv);
        }

        // Single-pass Lanczos3 YUV->RGB shader.
        assert!(renderer.render_frame_with_gen(&frame, 1, 0).unwrap());
        let px1 = renderer.read_window_rgba().unwrap();
        let idx = |w: usize, x: usize, y: usize| (y * w + x) * 4;
        let top1 = &px1[idx(160, 80, 24)..idx(160, 80, 24) + 4];
        let bot1 = &px1[idx(160, 80, 96)..idx(160, 80, 96) + 4];
        assert!(
            top1[0] > 190 && top1[2] < 60,
            "single-pass top pixel should be red, got {top1:?}"
        );
        assert!(
            bot1[2] > 190 && bot1[0] < 60,
            "single-pass bottom pixel should be blue, got {bot1:?}"
        );

        // Two-pass Lanczos3 + AMD CAS FBO shader (verifies upright orientation & FBO pass).
        renderer.set_cas_strength(0.5).unwrap();
        assert!(renderer.render_frame_with_gen(&frame, 2, 0).unwrap());
        let px2 = renderer.read_window_rgba().unwrap();
        let top2 = &px2[idx(160, 80, 24)..idx(160, 80, 24) + 4];
        let bot2 = &px2[idx(160, 80, 96)..idx(160, 80, 96) + 4];
        assert!(
            top2[0] > 190 && top2[2] < 60,
            "CAS two-pass top pixel should remain red (upright), got {top2:?}"
        );
        assert!(
            bot2[2] > 190 && bot2[0] < 60,
            "CAS two-pass bottom pixel should remain blue (upright), got {bot2:?}"
        );

        // Pillarbox check: verify side bars clear to black on wide viewport (160x120 hosting 64x64 -> x=20..140).
        let left_bar = &px2[idx(160, 4, 60)..idx(160, 4, 60) + 4];
        let right_bar = &px2[idx(160, 155, 60)..idx(160, 155, 60) + 4];
        assert!(
            left_bar[0] < 10 && left_bar[1] < 10 && left_bar[2] < 10,
            "left pillarbox bar should be black, got {left_bar:?}"
        );
        assert!(
            right_bar[0] < 10 && right_bar[1] < 10 && right_bar[2] < 10,
            "right pillarbox bar should be black, got {right_bar:?}"
        );

        // Verify X11 event loop receives KeyPress, PointerButton, and WM_DELETE_WINDOW.
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            renderer
                .window
                .as_ref()
                .unwrap()
                .send_synthetic_test_events();
            let events = renderer.poll_window_events();
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, WindowEvent::Key { key: WindowKey::A, pressed: true, .. })),
                "expected synthetic KeyPress(A) in {events:?}"
            );
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    WindowEvent::PointerButton {
                        button: WindowMouseButton::Left,
                        pressed: true,
                        ..
                    }
                )),
                "expected synthetic left PointerButton in {events:?}"
            );
            assert!(
                events.iter().any(|e| matches!(e, WindowEvent::CloseRequested)),
                "expected synthetic CloseRequested in {events:?}"
            );
        }

        pool.recycle(frame);
    }
}
