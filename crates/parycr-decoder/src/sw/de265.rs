//! Runtime-loaded `libde265` software H.265/HEVC decoder (opaque C API).

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;

use parycr_protocol::VideoCodec;

use crate::bitstream::ParameterSetCache;
use crate::dynlib::DynamicLibrary;
use crate::error::DecoderError;
use crate::frame::{ColorInfo, DecodedFrame, FramePool, PixelFormat};
use crate::{ActiveBackend, VideoDecoder};

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const DE265_CANDIDATES: &[&str] = &["libde265.so.0", "libde265.so"];
#[cfg(target_os = "windows")]
const DE265_CANDIDATES: &[&str] = &["de265.dll", "libde265.dll"];
#[cfg(target_os = "macos")]
const DE265_CANDIDATES: &[&str] = &["libde265.0.dylib", "libde265.dylib"];
#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "windows",
    target_os = "macos"
)))]
const DE265_CANDIDATES: &[&str] = &[];

const DE265_ERROR_IMAGE_BUFFER_FULL: c_int = 9;
const DE265_ERROR_WAITING_FOR_INPUT_DATA: c_int = 13;
const DE265_CHROMA_420: c_int = 1;
const DE265_PARAM_BOOL_SUPPRESS_FAULTY_PICTURES: c_int = 6;
const MAX_DECODE_ITERS: usize = 512;
const MAX_FLUSH_FRAMES: usize = 64;

type De265NewDecoderFn = unsafe extern "C" fn() -> *mut c_void;
type De265FreeDecoderFn = unsafe extern "C" fn(ctx: *mut c_void) -> c_int;
type De265StartWorkerThreadsFn = unsafe extern "C" fn(ctx: *mut c_void, n_threads: c_int) -> c_int;
type De265SetParameterBoolFn = unsafe extern "C" fn(ctx: *mut c_void, param: c_int, value: c_int);
type De265PushDataFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    data: *const c_void,
    length: c_int,
    pts: i64,
    user_data: *mut c_void,
) -> c_int;
type De265PushEndOfFrameFn = unsafe extern "C" fn(ctx: *mut c_void);
type De265FlushDataFn = unsafe extern "C" fn(ctx: *mut c_void) -> c_int;
type De265DecodeFn = unsafe extern "C" fn(ctx: *mut c_void, more: *mut c_int) -> c_int;
type De265GetNextPictureFn = unsafe extern "C" fn(ctx: *mut c_void) -> *const c_void;
type De265ReleaseNextPictureFn = unsafe extern "C" fn(ctx: *mut c_void);
type De265GetImageDimFn = unsafe extern "C" fn(img: *const c_void, channel: c_int) -> c_int;
type De265GetChromaFormatFn = unsafe extern "C" fn(img: *const c_void) -> c_int;
type De265GetBitsPerPixelFn = unsafe extern "C" fn(img: *const c_void, channel: c_int) -> c_int;
type De265GetImagePlaneFn =
    unsafe extern "C" fn(img: *const c_void, channel: c_int, out_stride: *mut c_int) -> *const u8;
type De265GetImagePtsFn = unsafe extern "C" fn(img: *const c_void) -> i64;
type De265IsOkFn = unsafe extern "C" fn(err: c_int) -> c_int;
type De265ResetFn = unsafe extern "C" fn(ctx: *mut c_void);
type De265GetErrorTextFn = unsafe extern "C" fn(err: c_int) -> *const c_char;

struct De265Api {
    _lib: DynamicLibrary,
    new_decoder: De265NewDecoderFn,
    free_decoder: De265FreeDecoderFn,
    start_worker_threads: De265StartWorkerThreadsFn,
    set_parameter_bool: De265SetParameterBoolFn,
    push_data: De265PushDataFn,
    push_end_of_frame: De265PushEndOfFrameFn,
    flush_data: De265FlushDataFn,
    decode: De265DecodeFn,
    get_next_picture: De265GetNextPictureFn,
    release_next_picture: De265ReleaseNextPictureFn,
    get_image_width: De265GetImageDimFn,
    get_image_height: De265GetImageDimFn,
    get_chroma_format: De265GetChromaFormatFn,
    get_bits_per_pixel: De265GetBitsPerPixelFn,
    get_image_plane: De265GetImagePlaneFn,
    get_image_pts: De265GetImagePtsFn,
    is_ok: De265IsOkFn,
    reset: De265ResetFn,
    get_error_text: De265GetErrorTextFn,
}

impl De265Api {
    fn load() -> Result<Self, DecoderError> {
        let (lib, _) = DynamicLibrary::open_first(DE265_CANDIDATES)
            .map_err(DecoderError::BackendUnavailable)?;

        // SAFETY: All signatures match libde265's stable opaque C API (`de265.h`).
        unsafe {
            Ok(Self {
                new_decoder: lib
                    .get_symbol("de265_new_decoder")
                    .map_err(DecoderError::InitFailed)?,
                free_decoder: lib
                    .get_symbol("de265_free_decoder")
                    .map_err(DecoderError::InitFailed)?,
                start_worker_threads: lib
                    .get_symbol("de265_start_worker_threads")
                    .map_err(DecoderError::InitFailed)?,
                set_parameter_bool: lib
                    .get_symbol("de265_set_parameter_bool")
                    .map_err(DecoderError::InitFailed)?,
                push_data: lib
                    .get_symbol("de265_push_data")
                    .map_err(DecoderError::InitFailed)?,
                push_end_of_frame: lib
                    .get_symbol("de265_push_end_of_frame")
                    .map_err(DecoderError::InitFailed)?,
                flush_data: lib
                    .get_symbol("de265_flush_data")
                    .map_err(DecoderError::InitFailed)?,
                decode: lib
                    .get_symbol("de265_decode")
                    .map_err(DecoderError::InitFailed)?,
                get_next_picture: lib
                    .get_symbol("de265_get_next_picture")
                    .map_err(DecoderError::InitFailed)?,
                release_next_picture: lib
                    .get_symbol("de265_release_next_picture")
                    .map_err(DecoderError::InitFailed)?,
                get_image_width: lib
                    .get_symbol("de265_get_image_width")
                    .map_err(DecoderError::InitFailed)?,
                get_image_height: lib
                    .get_symbol("de265_get_image_height")
                    .map_err(DecoderError::InitFailed)?,
                get_chroma_format: lib
                    .get_symbol("de265_get_chroma_format")
                    .map_err(DecoderError::InitFailed)?,
                get_bits_per_pixel: lib
                    .get_symbol("de265_get_bits_per_pixel")
                    .map_err(DecoderError::InitFailed)?,
                get_image_plane: lib
                    .get_symbol("de265_get_image_plane")
                    .map_err(DecoderError::InitFailed)?,
                get_image_pts: lib
                    .get_symbol("de265_get_image_PTS")
                    .map_err(DecoderError::InitFailed)?,
                is_ok: lib
                    .get_symbol("de265_isOK")
                    .map_err(DecoderError::InitFailed)?,
                reset: lib
                    .get_symbol("de265_reset")
                    .map_err(DecoderError::InitFailed)?,
                get_error_text: lib
                    .get_symbol("de265_get_error_text")
                    .map_err(DecoderError::InitFailed)?,
                _lib: lib,
            })
        }
    }

    fn error_string(&self, err: c_int) -> String {
        // SAFETY: `de265_get_error_text` returns a static NUL-terminated string.
        let ptr = unsafe { (self.get_error_text)(err) };
        if ptr.is_null() {
            format!("libde265 error {err}")
        } else {
            // SAFETY: Non-null static C string returned by libde265.
            unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
        }
    }
}

/// Software H.265/HEVC decoder backed by runtime-loaded `libde265`.
pub struct LibDe265Decoder {
    api: De265Api,
    ctx: *mut c_void,
    pool: FramePool,
    color: ColorInfo,
    params: ParameterSetCache,
    scratch: Vec<u8>,
}

// SAFETY: `ctx` is an opaque libde265 decoder context uniquely owned by `LibDe265Decoder`
// and never shared across threads without `&mut self`.
unsafe impl Send for LibDe265Decoder {}

impl LibDe265Decoder {
    /// Creates a new `libde265` decoder using optional worker threads (`threads > 1`).
    pub fn new(color: ColorInfo, pool_capacity: usize, threads: u32) -> Result<Self, DecoderError> {
        let api = De265Api::load()?;
        // SAFETY: Creates a fresh opaque libde265 decoder context.
        let ctx = unsafe { (api.new_decoder)() };
        if ctx.is_null() {
            return Err(DecoderError::InitFailed(
                "de265_new_decoder returned null".to_string(),
            ));
        }

        // SAFETY: `ctx` is valid and non-null.
        unsafe {
            (api.set_parameter_bool)(ctx, DE265_PARAM_BOOL_SUPPRESS_FAULTY_PICTURES, 0);
            if threads > 1 {
                let n = threads.min(8) as c_int;
                let _ = (api.start_worker_threads)(ctx, n);
            }
        }

        Ok(Self {
            api,
            ctx,
            pool: FramePool::new(pool_capacity),
            color,
            params: ParameterSetCache::new(VideoCodec::H265),
            scratch: Vec::new(),
        })
    }

    fn copy_plane_into(
        dst: &mut [u8],
        dst_stride: usize,
        src: *const u8,
        src_stride: usize,
        width: usize,
        height: usize,
        bpp: c_int,
    ) -> Result<(), DecoderError> {
        if src.is_null() {
            return Err(DecoderError::DecodeFailed(
                "libde265 returned null image plane".to_string(),
            ));
        }
        if bpp <= 8 {
            if src_stride < width || dst_stride < width {
                return Err(DecoderError::DecodeFailed(
                    "libde265 plane stride smaller than width".to_string(),
                ));
            }
            for row in 0..height {
                // SAFETY: Row offsets are bounded by `height` and `width`.
                unsafe {
                    ptr::copy_nonoverlapping(
                        src.add(row * src_stride),
                        dst.as_mut_ptr().add(row * dst_stride),
                        width,
                    );
                }
            }
        } else {
            let shift = (bpp - 8).clamp(0, 8) as u32;
            let needed_bytes = width.saturating_mul(2);
            if src_stride < needed_bytes || dst_stride < width {
                return Err(DecoderError::DecodeFailed(
                    "libde265 high-bit-depth plane stride smaller than row".to_string(),
                ));
            }
            for row in 0..height {
                // SAFETY: `src` has at least `width * 2` bytes per row.
                let row_bytes =
                    unsafe { std::slice::from_raw_parts(src.add(row * src_stride), needed_bytes) };
                let dst_row = &mut dst[row * dst_stride..row * dst_stride + width];
                for (x, out) in dst_row.iter_mut().enumerate() {
                    let sample = u16::from_le_bytes([row_bytes[x * 2], row_bytes[x * 2 + 1]]);
                    *out = (sample >> shift).min(255) as u8;
                }
            }
        }
        Ok(())
    }

    fn extract_picture(&mut self, img: *const c_void, fallback_key: bool) -> Result<DecodedFrame, DecoderError> {
        // SAFETY: `img` is a valid picture returned by `de265_get_next_picture`.
        let (w_i, h_i, chroma, bpp_y, bpp_u, bpp_v, pts_i) = unsafe {
            (
                (self.api.get_image_width)(img, 0),
                (self.api.get_image_height)(img, 0),
                (self.api.get_chroma_format)(img),
                (self.api.get_bits_per_pixel)(img, 0),
                (self.api.get_bits_per_pixel)(img, 1),
                (self.api.get_bits_per_pixel)(img, 2),
                (self.api.get_image_pts)(img),
            )
        };
        if w_i <= 0 || h_i <= 0 {
            return Err(DecoderError::InvalidDimensions {
                width: w_i.max(0) as u32,
                height: h_i.max(0) as u32,
            });
        }
        if chroma != DE265_CHROMA_420 {
            return Err(DecoderError::DecodeFailed(format!(
                "unsupported libde265 chroma format: {chroma}"
            )));
        }

        let w = w_i as u32;
        let h = h_i as u32;
        let cw = (w as usize).div_ceil(2);
        let ch = (h as usize).div_ceil(2);

        let mut frame = self
            .pool
            .acquire(w, h, PixelFormat::Yuv420p, self.color)?;
        frame.pts_us = pts_i.max(0) as u64;
        frame.key_frame = fallback_key;

        let mut st_y: c_int = 0;
        let mut st_u: c_int = 0;
        let mut st_v: c_int = 0;
        // SAFETY: Valid `img` handle with planar Y/U/V channels 0/1/2.
        let (py, pu, pv) = unsafe {
            (
                (self.api.get_image_plane)(img, 0, &mut st_y),
                (self.api.get_image_plane)(img, 1, &mut st_u),
                (self.api.get_image_plane)(img, 2, &mut st_v),
            )
        };
        if st_y < 0 || st_u < 0 || st_v < 0 {
            self.pool.recycle(frame);
            return Err(DecoderError::DecodeFailed(
                "libde265 returned negative plane stride".to_string(),
            ));
        }

        let copy_res = (|| {
            Self::copy_plane_into(
                &mut frame.y,
                frame.y_stride,
                py,
                st_y as usize,
                w as usize,
                h as usize,
                bpp_y,
            )?;
            Self::copy_plane_into(
                &mut frame.u_or_uv,
                frame.uv_stride,
                pu,
                st_u as usize,
                cw,
                ch,
                bpp_u,
            )?;
            Self::copy_plane_into(
                &mut frame.v,
                frame.v_stride,
                pv,
                st_v as usize,
                cw,
                ch,
                bpp_v,
            )?;
            Ok(())
        })();

        if let Err(err) = copy_res {
            self.pool.recycle(frame);
            return Err(err);
        }

        Ok(frame)
    }

    fn pump_decode(&mut self, key_hint: bool, max_frames: usize) -> Result<Vec<DecodedFrame>, DecoderError> {
        let mut out = Vec::new();
        let mut more: c_int = 1;
        for _ in 0..MAX_DECODE_ITERS {
            // SAFETY: `self.ctx` is valid and `more` points to stack storage.
            let err = unsafe { (self.api.decode)(self.ctx, &mut more) };

            while out.len() < max_frames {
                // SAFETY: Valid `self.ctx`.
                let img = unsafe { (self.api.get_next_picture)(self.ctx) };
                if img.is_null() {
                    break;
                }
                let frame_res = self.extract_picture(img, key_hint);
                // SAFETY: Picture must always be released back to libde265 after inspection.
                unsafe { (self.api.release_next_picture)(self.ctx) };
                out.push(frame_res?);
            }

            if err == DE265_ERROR_WAITING_FOR_INPUT_DATA {
                break;
            }
            if err != DE265_ERROR_IMAGE_BUFFER_FULL {
                // SAFETY: Pure status helper in libde265.
                let ok = unsafe { (self.api.is_ok)(err) != 0 };
                if !ok {
                    return Err(DecoderError::DecodeFailed(self.api.error_string(err)));
                }
            }
            if more == 0 {
                break;
            }
        }
        Ok(out)
    }
}

impl VideoDecoder for LibDe265Decoder {
    fn active_backend(&self) -> ActiveBackend {
        ActiveBackend::LibDe265
    }

    fn codec(&self) -> VideoCodec {
        VideoCodec::H265
    }

    fn set_color_info(&mut self, color: ColorInfo) {
        self.color = color;
    }

    fn configure(&mut self, config_data: &[u8]) -> Result<(), DecoderError> {
        if config_data.is_empty() {
            return Ok(());
        }
        self.params.update_from_bytes(config_data);
        let len = c_int::try_from(config_data.len())
            .map_err(|_| DecoderError::InvalidBitstream("HEVC config exceeds c_int".into()))?;
        // SAFETY: `self.ctx` is valid and `config_data` outlives the synchronous copy call.
        let err = unsafe {
            (self.api.push_data)(
                self.ctx,
                config_data.as_ptr() as *const c_void,
                len,
                0,
                ptr::null_mut(),
            )
        };
        // SAFETY: Pure status helper in libde265.
        if unsafe { (self.api.is_ok)(err) == 0 } {
            return Err(DecoderError::DecodeFailed(self.api.error_string(err)));
        }
        let _ = self.pump_decode(true, MAX_FLUSH_FRAMES)?;
        Ok(())
    }

    fn decode(&mut self, data: &[u8], pts_us: u64) -> Result<Option<DecodedFrame>, DecoderError> {
        if data.is_empty() {
            return Ok(None);
        }
        let is_key = self.params.is_key_frame(data);
        let config_only = self.params.is_config_only(data);
        let payload = self.params.prepare_packet_into(data, is_key, &mut self.scratch);
        let len = c_int::try_from(payload.len())
            .map_err(|_| DecoderError::InvalidBitstream("HEVC packet exceeds c_int".into()))?;

        // SAFETY: `self.ctx` is valid; `de265_push_data` copies bytes synchronously.
        let err = unsafe {
            (self.api.push_data)(
                self.ctx,
                payload.as_ptr() as *const c_void,
                len,
                pts_us.min(i64::MAX as u64) as i64,
                ptr::null_mut(),
            )
        };
        if unsafe { (self.api.is_ok)(err) == 0 } {
            return Err(DecoderError::DecodeFailed(self.api.error_string(err)));
        }
        if !config_only {
            // SAFETY: Marks frame boundary so libde265 outputs pictures promptly without flush.
            unsafe { (self.api.push_end_of_frame)(self.ctx) };
        }

        let mut frames = self.pump_decode(is_key, MAX_FLUSH_FRAMES)?;
        if frames.is_empty() {
            return Ok(None);
        }
        let latest = frames.pop();
        for old in frames {
            self.pool.recycle(old);
        }
        Ok(latest)
    }

    fn flush(&mut self) -> Result<Vec<DecodedFrame>, DecoderError> {
        // SAFETY: Valid `self.ctx`.
        let err = unsafe { (self.api.flush_data)(self.ctx) };
        if unsafe { (self.api.is_ok)(err) == 0 } {
            return Err(DecoderError::DecodeFailed(self.api.error_string(err)));
        }
        let frames = self.pump_decode(false, MAX_FLUSH_FRAMES)?;
        // SAFETY: Reset state after full flush so subsequent keyframes decode cleanly.
        unsafe { (self.api.reset)(self.ctx) };
        Ok(frames)
    }

    fn recycle_frame(&mut self, frame: DecodedFrame) {
        self.pool.recycle(frame);
    }
}

impl Drop for LibDe265Decoder {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            // SAFETY: Unique ownership; release opaque libde265 decoder context once.
            unsafe {
                let _ = (self.api.free_decoder)(self.ctx);
            }
            self.ctx = ptr::null_mut();
        }
    }
}
