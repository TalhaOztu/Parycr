//! Runtime-loaded `dav1d` (API v7) software AV1 decoder.

use std::ffi::{c_int, c_void};
use std::ptr;

use parycr_protocol::VideoCodec;

use crate::bitstream::ParameterSetCache;
use crate::dynlib::DynamicLibrary;
use crate::error::DecoderError;
use crate::frame::{ColorInfo, DecodedFrame, FramePool, PixelFormat};
use crate::{ActiveBackend, VideoDecoder};

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const DAV1D_CANDIDATES: &[&str] = &["libdav1d.so.7", "libdav1d.so"];
#[cfg(target_os = "windows")]
const DAV1D_CANDIDATES: &[&str] = &["dav1d.dll", "libdav1d.dll"];
#[cfg(target_os = "macos")]
const DAV1D_CANDIDATES: &[&str] = &["libdav1d.7.dylib", "libdav1d.dylib"];
#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "windows",
    target_os = "macos"
)))]
const DAV1D_CANDIDATES: &[&str] = &[];

#[cfg(any(target_os = "macos", target_os = "freebsd"))]
const DAV1D_ERR_AGAIN: c_int = -35;
#[cfg(not(any(target_os = "macos", target_os = "freebsd")))]
const DAV1D_ERR_AGAIN: c_int = -11;

const DAV1D_PIXEL_LAYOUT_I420: c_int = 1;
const MAX_FLUSH_FRAMES: usize = 32;

/// Matches `Dav1dSettings` in `dav1d` 1.4.x (API v7, 80 bytes on 64-bit).
#[repr(C)]
struct Dav1dPicAllocator {
    cookie: *mut c_void,
    alloc_picture_callback: *const c_void,
    release_picture_callback: *const c_void,
}

#[repr(C)]
struct Dav1dLogger {
    cookie: *mut c_void,
    callback: *const c_void,
}

#[repr(C)]
struct Dav1dSettings {
    n_threads: c_int,
    max_frame_delay: c_int,
    apply_grain: c_int,
    operating_point: c_int,
    all_layers: c_int,
    frame_size_limit: u32,
    allocator: Dav1dPicAllocator,
    logger: Dav1dLogger,
    strict_std_compliance: c_int,
    output_invisible_frames: c_int,
    inloop_filters: c_int,
    decode_frame_type: c_int,
}

/// Matches `Dav1dUserData` (16 bytes on 64-bit).
#[repr(C)]
struct Dav1dUserData {
    data: *const u8,
    ref_: *mut c_void,
}

/// Matches `Dav1dDataProps` in `dav1d` 1.4.x (48 bytes on 64-bit).
#[repr(C)]
struct Dav1dDataProps {
    timestamp: i64,
    duration: i64,
    offset: i64,
    size: usize,
    user_data: Dav1dUserData,
}

/// Matches `Dav1dData` in `dav1d` 1.4.x (72 bytes on 64-bit).
#[repr(C)]
struct Dav1dData {
    data: *const u8,
    sz: usize,
    ref_: *mut c_void,
    m: Dav1dDataProps,
}

impl Default for Dav1dData {
    fn default() -> Self {
        Self {
            data: ptr::null(),
            sz: 0,
            ref_: ptr::null_mut(),
            m: Dav1dDataProps {
                timestamp: 0,
                duration: 0,
                offset: -1,
                size: 0,
                user_data: Dav1dUserData {
                    data: ptr::null(),
                    ref_: ptr::null_mut(),
                },
            },
        }
    }
}

#[repr(C)]
struct Dav1dPictureParameters {
    w: c_int,
    h: c_int,
    layout: c_int,
    bpc: c_int,
}

/// Matches `Dav1dPicture` in `dav1d` 1.4.x (272 bytes = 0x110 on 64-bit, verified against `dav1d_picture_unref`).
#[repr(C)]
struct Dav1dPicture {
    seq_hdr: *mut c_void,
    frame_hdr: *mut c_void,
    data: [*mut c_void; 3],
    stride: [isize; 2],
    p: Dav1dPictureParameters,
    m: Dav1dDataProps,
    _tail: [usize; 19],
}

impl Default for Dav1dPicture {
    fn default() -> Self {
        Self {
            seq_hdr: ptr::null_mut(),
            frame_hdr: ptr::null_mut(),
            data: [ptr::null_mut(); 3],
            stride: [0; 2],
            p: Dav1dPictureParameters {
                w: 0,
                h: 0,
                layout: 0,
                bpc: 0,
            },
            m: Dav1dDataProps {
                timestamp: 0,
                duration: 0,
                offset: -1,
                size: 0,
                user_data: Dav1dUserData {
                    data: ptr::null(),
                    ref_: ptr::null_mut(),
                },
            },
            _tail: [0; 19],
        }
    }
}

type Dav1dDefaultSettingsFn = unsafe extern "C" fn(s: *mut Dav1dSettings);
type Dav1dOpenFn = unsafe extern "C" fn(c_out: *mut *mut c_void, s: *const Dav1dSettings) -> c_int;
type Dav1dDataCreateFn = unsafe extern "C" fn(data: *mut Dav1dData, sz: usize) -> *mut u8;
type Dav1dDataUnrefFn = unsafe extern "C" fn(data: *mut Dav1dData);
type Dav1dSendDataFn = unsafe extern "C" fn(c: *mut c_void, data: *mut Dav1dData) -> c_int;
type Dav1dGetPictureFn = unsafe extern "C" fn(c: *mut c_void, out: *mut Dav1dPicture) -> c_int;
type Dav1dPictureUnrefFn = unsafe extern "C" fn(pic: *mut Dav1dPicture);
type Dav1dFlushFn = unsafe extern "C" fn(c: *mut c_void);
type Dav1dCloseFn = unsafe extern "C" fn(c_out: *mut *mut c_void);

/// Runtime-loaded `dav1d` software AV1 decoder backed by a reusable [`FramePool`].
pub struct Dav1dDecoder {
    ctx: *mut c_void,
    data_create_fn: Dav1dDataCreateFn,
    data_unref_fn: Dav1dDataUnrefFn,
    send_data_fn: Dav1dSendDataFn,
    get_picture_fn: Dav1dGetPictureFn,
    picture_unref_fn: Dav1dPictureUnrefFn,
    flush_fn: Dav1dFlushFn,
    close_fn: Dav1dCloseFn,
    // Kept alive until after `close_fn` finishes in `Drop`.
    _lib: DynamicLibrary,
    color: ColorInfo,
    pool: FramePool,
    param_cache: ParameterSetCache,
    scratch: Vec<u8>,
    needs_seq_hdr: bool,
}

// SAFETY: Each `Dav1dDecoder` exclusively owns its `Dav1dContext` and requires `&mut self`.
unsafe impl Send for Dav1dDecoder {}

impl Dav1dDecoder {
    /// Dynamically loads `dav1d` and opens a low-delay AV1 decoder context.
    pub fn new(color: ColorInfo, pool_capacity: usize, threads: u32) -> Result<Self, DecoderError> {
        // Guard ABI assumptions at compile time on 64-bit targets.
        const _: () = {
            assert!(std::mem::size_of::<Dav1dSettings>() == 0x50 || cfg!(not(target_pointer_width = "64")));
            assert!(std::mem::size_of::<Dav1dData>() == 0x48 || cfg!(not(target_pointer_width = "64")));
            assert!(std::mem::size_of::<Dav1dPicture>() == 0x110 || cfg!(not(target_pointer_width = "64")));
        };

        let (lib, lib_name) = DynamicLibrary::open_first(DAV1D_CANDIDATES)
            .map_err(DecoderError::BackendUnavailable)?;

        // SAFETY: Symbol signatures match `dav1d` API v7 C headers.
        let (
            default_settings_fn,
            open_fn,
            data_create_fn,
            data_unref_fn,
            send_data_fn,
            get_picture_fn,
            picture_unref_fn,
            flush_fn,
            close_fn,
        ) = unsafe {
            let def = lib
                .get_symbol::<Dav1dDefaultSettingsFn>("dav1d_default_settings")
                .map_err(DecoderError::InitFailed)?;
            let open = lib
                .get_symbol::<Dav1dOpenFn>("dav1d_open")
                .map_err(DecoderError::InitFailed)?;
            let dc = lib
                .get_symbol::<Dav1dDataCreateFn>("dav1d_data_create")
                .map_err(DecoderError::InitFailed)?;
            let du = lib
                .get_symbol::<Dav1dDataUnrefFn>("dav1d_data_unref")
                .map_err(DecoderError::InitFailed)?;
            let sd = lib
                .get_symbol::<Dav1dSendDataFn>("dav1d_send_data")
                .map_err(DecoderError::InitFailed)?;
            let gp = lib
                .get_symbol::<Dav1dGetPictureFn>("dav1d_get_picture")
                .map_err(DecoderError::InitFailed)?;
            let pu = lib
                .get_symbol::<Dav1dPictureUnrefFn>("dav1d_picture_unref")
                .map_err(DecoderError::InitFailed)?;
            let fl = lib
                .get_symbol::<Dav1dFlushFn>("dav1d_flush")
                .map_err(DecoderError::InitFailed)?;
            let cl = lib
                .get_symbol::<Dav1dCloseFn>("dav1d_close")
                .map_err(DecoderError::InitFailed)?;
            (def, open, dc, du, sd, gp, pu, fl, cl)
        };

        let mut settings = Dav1dSettings {
            n_threads: 0,
            max_frame_delay: 0,
            apply_grain: 0,
            operating_point: 0,
            all_layers: 0,
            frame_size_limit: 0,
            allocator: Dav1dPicAllocator {
                cookie: ptr::null_mut(),
                alloc_picture_callback: ptr::null(),
                release_picture_callback: ptr::null(),
            },
            logger: Dav1dLogger {
                cookie: ptr::null_mut(),
                callback: ptr::null(),
            },
            strict_std_compliance: 0,
            output_invisible_frames: 0,
            inloop_filters: 0,
            decode_frame_type: 0,
        };

        // SAFETY: `settings` matches `Dav1dSettings` layout for API v7.
        unsafe { default_settings_fn(&mut settings) };
        settings.n_threads = threads.min(16) as c_int;
        settings.max_frame_delay = 1;

        let mut ctx: *mut c_void = ptr::null_mut();
        // SAFETY: `ctx` and `settings` are valid pointers.
        let rc = unsafe { open_fn(&mut ctx, &settings) };
        if rc != 0 || ctx.is_null() {
            return Err(DecoderError::InitFailed(format!(
                "dav1d_open from {lib_name} failed with code {rc}"
            )));
        }

        Ok(Self {
            ctx,
            data_create_fn,
            data_unref_fn,
            send_data_fn,
            get_picture_fn,
            picture_unref_fn,
            flush_fn,
            close_fn,
            _lib: lib,
            color,
            pool: FramePool::new(pool_capacity),
            param_cache: ParameterSetCache::new(VideoCodec::Av1),
            scratch: Vec::new(),
            needs_seq_hdr: true,
        })
    }

    /// Resets the internal `dav1d` state (discards queued frames and references).
    pub fn reset(&mut self) {
        // SAFETY: `self.ctx` is a valid opened `Dav1dContext`.
        unsafe { (self.flush_fn)(self.ctx) };
        self.needs_seq_hdr = true;
    }

    fn pull_picture(&mut self) -> Result<Option<DecodedFrame>, DecoderError> {
        let mut pic = Dav1dPicture::default();
        // SAFETY: `self.ctx` is initialized and `pic` matches `Dav1dPicture` (0x110 bytes).
        let rc = unsafe { (self.get_picture_fn)(self.ctx, &mut pic) };
        if rc == DAV1D_ERR_AGAIN {
            return Ok(None);
        }
        if rc != 0 {
            return Err(DecoderError::DecodeFailed(format!(
                "dav1d_get_picture failed with code {rc}"
            )));
        }

        let result = self.copy_picture(&pic);
        // SAFETY: Always unref a successfully retrieved `Dav1dPicture`.
        unsafe { (self.picture_unref_fn)(&mut pic) };
        result.map(Some)
    }

    fn copy_picture(&mut self, pic: &Dav1dPicture) -> Result<DecodedFrame, DecoderError> {
        if pic.p.layout != DAV1D_PIXEL_LAYOUT_I420 || pic.p.bpc != 8 {
            return Err(DecoderError::DecodeFailed(format!(
                "unsupported dav1d output layout={} bpc={}",
                pic.p.layout, pic.p.bpc
            )));
        }
        if pic.p.w <= 0 || pic.p.h <= 0 {
            return Err(DecoderError::InvalidDimensions {
                width: pic.p.w.max(0) as u32,
                height: pic.p.h.max(0) as u32,
            });
        }
        if pic.data[0].is_null() || pic.data[1].is_null() || pic.data[2].is_null() {
            return Err(DecoderError::DecodeFailed(
                "dav1d returned null plane pointer".to_string(),
            ));
        }
        if pic.stride[0] < pic.p.w as isize
            || pic.stride[1] < (pic.p.w as usize).div_ceil(2) as isize
        {
            return Err(DecoderError::DecodeFailed(format!(
                "invalid dav1d strides: y={}, uv={}",
                pic.stride[0], pic.stride[1]
            )));
        }

        let width = pic.p.w as u32;
        let height = pic.p.h as u32;
        let mut frame = self
            .pool
            .acquire(width, height, PixelFormat::Yuv420p, self.color)?;
        // SAFETY: Verified non-null plane pointers, 8-bit I420 layout, and valid strides.
        unsafe {
            frame.copy_from_i420_ptrs(
                pic.data[0].cast::<u8>(),
                pic.data[1].cast::<u8>(),
                pic.data[2].cast::<u8>(),
                pic.stride[0] as usize,
                pic.stride[1] as usize,
                pic.stride[1] as usize,
            );
        }
        frame.pts_us = pic.m.timestamp.max(0) as u64;
        frame.key_frame = false;
        Ok(frame)
    }
}

impl VideoDecoder for Dav1dDecoder {
    fn active_backend(&self) -> ActiveBackend {
        ActiveBackend::Dav1d
    }

    fn codec(&self) -> VideoCodec {
        VideoCodec::Av1
    }

    fn set_color_info(&mut self, color: ColorInfo) {
        self.color = color;
    }

    fn configure(&mut self, config_data: &[u8]) -> Result<(), DecoderError> {
        self.param_cache.update_from_bytes(config_data);
        if config_data.is_empty() {
            return Ok(());
        }
        let _ = self.decode(config_data, 0)?;
        self.needs_seq_hdr = false;
        Ok(())
    }

    fn decode(&mut self, data: &[u8], pts_us: u64) -> Result<Option<DecodedFrame>, DecoderError> {
        if data.is_empty() {
            return Ok(None);
        }

        let key_frame = self.param_cache.is_key_frame(data);
        let prepared =
            self.param_cache
                .prepare_packet_into(data, self.needs_seq_hdr, &mut self.scratch);

        let mut ddata = Dav1dData::default();
        // SAFETY: `dav1d_data_create` allocates `prepared.len()` bytes owned by `ddata`.
        let buf = unsafe { (self.data_create_fn)(&mut ddata, prepared.len()) };
        if buf.is_null() {
            return Err(DecoderError::DecodeFailed(
                "dav1d_data_create allocation failed".to_string(),
            ));
        }
        // SAFETY: `buf` is valid for `prepared.len()` bytes and non-overlapping.
        unsafe { ptr::copy_nonoverlapping(prepared.as_ptr(), buf, prepared.len()) };
        ddata.m.timestamp = pts_us as i64;

        // SAFETY: `self.ctx` and `ddata` are valid.
        let mut send_rc = unsafe { (self.send_data_fn)(self.ctx, &mut ddata) };
        let mut pending_frame = None;
        if send_rc == DAV1D_ERR_AGAIN {
            pending_frame = self.pull_picture()?;
            // SAFETY: Retry sending the unconsumed `ddata` after draining one frame.
            send_rc = unsafe { (self.send_data_fn)(self.ctx, &mut ddata) };
        }
        if !ddata.ref_.is_null() {
            // SAFETY: Release unconsumed `Dav1dData` buffer to prevent leaks.
            unsafe { (self.data_unref_fn)(&mut ddata) };
        }
        if send_rc != 0 {
            return Err(DecoderError::DecodeFailed(format!(
                "dav1d_send_data failed with code {send_rc}"
            )));
        }

        self.needs_seq_hdr = false;
        let frame = match pending_frame {
            Some(f) => Some(f),
            None => self.pull_picture()?,
        };
        Ok(frame.map(|mut f| {
            f.key_frame = key_frame;
            f
        }))
    }

    fn flush(&mut self) -> Result<Vec<DecodedFrame>, DecoderError> {
        let mut frames = Vec::new();
        for _ in 0..MAX_FLUSH_FRAMES {
            match self.pull_picture()? {
                Some(frame) => frames.push(frame),
                None => break,
            }
        }
        Ok(frames)
    }

    fn recycle_frame(&mut self, frame: DecodedFrame) {
        self.pool.recycle(frame);
    }
}

impl Drop for Dav1dDecoder {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            // SAFETY: Close `Dav1dContext` before `_lib` is unloaded.
            unsafe { (self.close_fn)(&mut self.ctx) };
            self.ctx = ptr::null_mut();
        }
    }
}
