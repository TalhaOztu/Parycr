//! Runtime-loaded OpenH264 (`ISVCDecoder`) software H.264 decoder.

use std::ffi::{c_char, c_int, c_long, c_void};
use std::mem;
use std::ptr;

use parycr_protocol::VideoCodec;

use crate::bitstream::ParameterSetCache;
use crate::dynlib::DynamicLibrary;
use crate::error::DecoderError;
use crate::frame::{ColorInfo, DecodedFrame, FramePool, PixelFormat};
use crate::{ActiveBackend, VideoDecoder};

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const OPENH264_CANDIDATES: &[&str] = &["libopenh264.so.7", "libopenh264.so.6", "libopenh264.so"];
#[cfg(target_os = "windows")]
const OPENH264_CANDIDATES: &[&str] = &["openh264.dll", "openh264-7.dll", "openh264-6.dll"];
#[cfg(target_os = "macos")]
const OPENH264_CANDIDATES: &[&str] = &[
    "libopenh264.7.dylib",
    "libopenh264.6.dylib",
    "libopenh264.dylib",
];
#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "windows",
    target_os = "macos"
)))]
const OPENH264_CANDIDATES: &[&str] = &[];

const DECODER_OPTION_TRACE_LEVEL: c_int = 9;
const DECODER_OPTION_NUM_OF_FRAMES_REMAINING_IN_BUFFER: c_int = 0x12;
const WELS_LOG_QUIET: c_int = 0;
const ERROR_CON_SLICE_COPY: c_int = 2;
const VIDEO_BITSTREAM_AVC: c_int = 0;
const VIDEO_FORMAT_I420: c_int = 23;
const DS_ERROR_FREE: c_int = 0;
const MAX_FLUSH_FRAMES: usize = 32;

#[repr(C)]
struct SVideoProperty {
    size: u32,
    e_video_bs_type: c_int,
}

#[repr(C)]
struct SDecodingParam {
    p_file_name_restructed: *mut c_char,
    ui_cpu_load: u32,
    ui_target_dq_layer: u8,
    e_ec_active_idc: c_int,
    b_parse_only: bool,
    s_video_property: SVideoProperty,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SSysMemBuffer {
    i_width: c_int,
    i_height: c_int,
    i_format: c_int,
    i_stride: [c_int; 2],
}

#[repr(C)]
union SBufferInfoUsrData {
    s_system_buffer: SSysMemBuffer,
}

#[repr(C)]
struct SBufferInfo {
    i_buffer_status: c_int,
    ui_in_bs_time_stamp: u64,
    ui_out_yuv_time_stamp: u64,
    usr_data: SBufferInfoUsrData,
    p_dst: [*mut u8; 3],
}

impl Default for SBufferInfo {
    fn default() -> Self {
        Self {
            i_buffer_status: 0,
            ui_in_bs_time_stamp: 0,
            ui_out_yuv_time_stamp: 0,
            usr_data: SBufferInfoUsrData {
                s_system_buffer: SSysMemBuffer::default(),
            },
            p_dst: [ptr::null_mut(); 3],
        }
    }
}

#[repr(C)]
struct ISVCDecoder {
    vtbl: *const ISVCDecoderVtbl,
}

#[repr(C)]
#[allow(non_snake_case)]
struct ISVCDecoderVtbl {
    Initialize:
        unsafe extern "C" fn(this: *mut ISVCDecoder, p_param: *const SDecodingParam) -> c_long,
    Uninitialize: unsafe extern "C" fn(this: *mut ISVCDecoder) -> c_long,
    DecodeFrame: unsafe extern "C" fn(
        this: *mut ISVCDecoder,
        p_src: *const u8,
        i_src_len: c_int,
        pp_dst: *mut *mut u8,
        p_stride: *mut c_int,
        i_width: *mut c_int,
        i_height: *mut c_int,
    ) -> c_int,
    DecodeFrameNoDelay: unsafe extern "C" fn(
        this: *mut ISVCDecoder,
        p_src: *const u8,
        i_src_len: c_int,
        pp_dst: *mut *mut u8,
        p_dst_info: *mut SBufferInfo,
    ) -> c_int,
    DecodeFrame2: unsafe extern "C" fn(
        this: *mut ISVCDecoder,
        p_src: *const u8,
        i_src_len: c_int,
        pp_dst: *mut *mut u8,
        p_dst_info: *mut SBufferInfo,
    ) -> c_int,
    FlushFrame: unsafe extern "C" fn(
        this: *mut ISVCDecoder,
        pp_dst: *mut *mut u8,
        p_dst_info: *mut SBufferInfo,
    ) -> c_int,
    DecodeParser: unsafe extern "C" fn(
        this: *mut ISVCDecoder,
        p_src: *const u8,
        i_src_len: c_int,
        p_dst_info: *mut c_void,
    ) -> c_int,
    DecodeFrameEx: unsafe extern "C" fn(
        this: *mut ISVCDecoder,
        p_src: *const u8,
        i_src_len: c_int,
        p_dst: *mut u8,
        i_dst_stride: c_int,
        i_dst_len: *mut c_int,
        i_width: *mut c_int,
        i_height: *mut c_int,
        i_color_format: *mut c_int,
    ) -> c_int,
    SetOption: unsafe extern "C" fn(
        this: *mut ISVCDecoder,
        e_option_id: c_int,
        p_option: *mut c_void,
    ) -> c_long,
    GetOption: unsafe extern "C" fn(
        this: *mut ISVCDecoder,
        e_option_id: c_int,
        p_option: *mut c_void,
    ) -> c_long,
}

type WelsCreateDecoderFn = unsafe extern "C" fn(pp_decoder: *mut *mut ISVCDecoder) -> c_int;
type WelsDestroyDecoderFn = unsafe extern "C" fn(p_decoder: *mut ISVCDecoder);

/// Runtime-loaded OpenH264 software H.264 decoder backed by a reusable [`FramePool`].
pub struct OpenH264Decoder {
    decoder: *mut ISVCDecoder,
    destroy_fn: WelsDestroyDecoderFn,
    // Kept alive until after `destroy_fn` completes in `Drop`.
    _lib: DynamicLibrary,
    color: ColorInfo,
    pool: FramePool,
    param_cache: ParameterSetCache,
    scratch: Vec<u8>,
    needs_params: bool,
}

// SAFETY: Each `OpenH264Decoder` exclusively owns its `ISVCDecoder` instance and
// requires `&mut self` for every decoder invocation.
unsafe impl Send for OpenH264Decoder {}

impl OpenH264Decoder {
    /// Dynamically loads OpenH264 and initializes a low-delay AVC decoder instance.
    pub fn new(color: ColorInfo, pool_capacity: usize) -> Result<Self, DecoderError> {
        let (lib, lib_name) = DynamicLibrary::open_first(OPENH264_CANDIDATES)
            .map_err(DecoderError::BackendUnavailable)?;

        // SAFETY: Symbol signatures match OpenH264 C API exports.
        let (create_fn, destroy_fn) = unsafe {
            let create = lib
                .get_symbol::<WelsCreateDecoderFn>("WelsCreateDecoder")
                .map_err(DecoderError::InitFailed)?;
            let destroy = lib
                .get_symbol::<WelsDestroyDecoderFn>("WelsDestroyDecoder")
                .map_err(DecoderError::InitFailed)?;
            (create, destroy)
        };

        let mut decoder: *mut ISVCDecoder = ptr::null_mut();
        // SAFETY: `decoder` out-pointer is valid and non-aliased.
        let rc = unsafe { create_fn(&mut decoder) };
        if rc != 0 || decoder.is_null() {
            return Err(DecoderError::InitFailed(format!(
                "WelsCreateDecoder from {lib_name} failed with code {rc}"
            )));
        }

        // SAFETY: `decoder` is non-null with a valid OpenH264 `ISVCDecoderVtbl`.
        let vtbl = unsafe { (*decoder).vtbl };
        if vtbl.is_null() {
            unsafe { destroy_fn(decoder) };
            return Err(DecoderError::InitFailed(
                "OpenH264 returned null ISVCDecoder vtable".to_string(),
            ));
        }

        let mut trace_level: c_int = WELS_LOG_QUIET;
        // SAFETY: Passing pointer to stack `c_int` matching `DECODER_OPTION_TRACE_LEVEL`.
        unsafe {
            let _ = ((*vtbl).SetOption)(
                decoder,
                DECODER_OPTION_TRACE_LEVEL,
                (&mut trace_level as *mut c_int).cast::<c_void>(),
            );
        }

        let param = SDecodingParam {
            p_file_name_restructed: ptr::null_mut(),
            ui_cpu_load: 0,
            ui_target_dq_layer: 0xFF,
            e_ec_active_idc: ERROR_CON_SLICE_COPY,
            b_parse_only: false,
            s_video_property: SVideoProperty {
                size: mem::size_of::<SVideoProperty>() as u32,
                e_video_bs_type: VIDEO_BITSTREAM_AVC,
            },
        };

        // SAFETY: `param` matches `TagSVCDecodingParam` layout and stays live during the call.
        let init_rc = unsafe { ((*vtbl).Initialize)(decoder, &param) };
        if init_rc != 0 {
            unsafe { destroy_fn(decoder) };
            return Err(DecoderError::InitFailed(format!(
                "ISVCDecoder::Initialize failed with code {init_rc}"
            )));
        }

        Ok(Self {
            decoder,
            destroy_fn,
            _lib: lib,
            color,
            pool: FramePool::new(pool_capacity),
            param_cache: ParameterSetCache::new(VideoCodec::H264),
            scratch: Vec::new(),
            needs_params: true,
        })
    }

    fn copy_output_frame(
        &mut self,
        dst: [*mut u8; 3],
        buf_info: &SBufferInfo,
        key_frame: bool,
    ) -> Result<Option<DecodedFrame>, DecoderError> {
        if buf_info.i_buffer_status == 0 {
            return Ok(None);
        }

        // SAFETY: OpenH264 populates `s_system_buffer` whenever `i_buffer_status != 0`.
        let sys = unsafe { buf_info.usr_data.s_system_buffer };
        if sys.i_format != VIDEO_FORMAT_I420 {
            return Err(DecoderError::DecodeFailed(format!(
                "unexpected OpenH264 pixel format: {}",
                sys.i_format
            )));
        }
        if sys.i_width <= 0 || sys.i_height <= 0 {
            return Err(DecoderError::InvalidDimensions {
                width: sys.i_width.max(0) as u32,
                height: sys.i_height.max(0) as u32,
            });
        }
        let width = sys.i_width as u32;
        let height = sys.i_height as u32;
        let y_stride = sys.i_stride[0];
        let uv_stride = sys.i_stride[1];
        if y_stride < sys.i_width || uv_stride < (width as usize).div_ceil(2) as c_int {
            return Err(DecoderError::DecodeFailed(format!(
                "invalid OpenH264 strides: y={y_stride}, uv={uv_stride} for {width}x{height}"
            )));
        }

        let y_ptr = if !dst[0].is_null() {
            dst[0]
        } else {
            buf_info.p_dst[0]
        };
        let u_ptr = if !dst[1].is_null() {
            dst[1]
        } else {
            buf_info.p_dst[1]
        };
        let v_ptr = if !dst[2].is_null() {
            dst[2]
        } else {
            buf_info.p_dst[2]
        };
        if y_ptr.is_null() || u_ptr.is_null() || v_ptr.is_null() {
            return Err(DecoderError::DecodeFailed(
                "OpenH264 reported ready buffer with null plane pointer".to_string(),
            ));
        }

        let mut frame = self
            .pool
            .acquire(width, height, PixelFormat::Yuv420p, self.color)?;
        // SAFETY: We verified `i_buffer_status != 0`, non-null plane pointers,
        // positive dimensions, and minimum row strides matching OpenH264's I420 layout.
        unsafe {
            frame.copy_from_i420_ptrs(
                y_ptr,
                u_ptr,
                v_ptr,
                y_stride as usize,
                uv_stride as usize,
                uv_stride as usize,
            );
        }
        frame.pts_us = buf_info.ui_out_yuv_time_stamp;
        frame.key_frame = key_frame;
        Ok(Some(frame))
    }
}

impl VideoDecoder for OpenH264Decoder {
    fn active_backend(&self) -> ActiveBackend {
        ActiveBackend::OpenH264
    }

    fn codec(&self) -> VideoCodec {
        VideoCodec::H264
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
        self.needs_params = false;
        Ok(())
    }

    fn decode(&mut self, data: &[u8], pts_us: u64) -> Result<Option<DecodedFrame>, DecoderError> {
        if data.is_empty() {
            return Ok(None);
        }
        let key_frame = self.param_cache.is_key_frame(data);
        let config_only = self.param_cache.is_config_only(data);
        let prepared =
            self.param_cache
                .prepare_packet_into(data, self.needs_params, &mut self.scratch);
        let len = c_int::try_from(prepared.len())
            .map_err(|_| DecoderError::InvalidBitstream("packet exceeds c_int length".into()))?;

        let mut dst: [*mut u8; 3] = [ptr::null_mut(); 3];
        let mut buf_info = SBufferInfo {
            ui_in_bs_time_stamp: pts_us,
            ..SBufferInfo::default()
        };

        // SAFETY: `self.decoder` is initialized and `prepared` is valid for `len` bytes.
        let state = unsafe {
            let vtbl = (*self.decoder).vtbl;
            ((*vtbl).DecodeFrameNoDelay)(
                self.decoder,
                prepared.as_ptr(),
                len,
                dst.as_mut_ptr(),
                &mut buf_info,
            )
        };

        if buf_info.i_buffer_status != 0 {
            self.needs_params = false;
            return self.copy_output_frame(dst, &buf_info, key_frame);
        }
        if config_only || state == DS_ERROR_FREE {
            if config_only {
                self.needs_params = false;
            }
            return Ok(None);
        }

        Err(DecoderError::DecodeFailed(format!(
            "OpenH264 DecodeFrameNoDelay returned error mask 0x{state:x}"
        )))
    }

    fn flush(&mut self) -> Result<Vec<DecodedFrame>, DecoderError> {
        let mut remaining: c_int = 0;
        // SAFETY: Passing pointer to `c_int` matching `DECODER_OPTION_NUM_OF_FRAMES_REMAINING_IN_BUFFER`.
        unsafe {
            let vtbl = (*self.decoder).vtbl;
            let _ = ((*vtbl).GetOption)(
                self.decoder,
                DECODER_OPTION_NUM_OF_FRAMES_REMAINING_IN_BUFFER,
                (&mut remaining as *mut c_int).cast::<c_void>(),
            );
        }

        let max_iters = (remaining.max(0) as usize).clamp(0, MAX_FLUSH_FRAMES);
        let mut frames = Vec::with_capacity(max_iters);
        for _ in 0..max_iters {
            let mut dst: [*mut u8; 3] = [ptr::null_mut(); 3];
            let mut buf_info = SBufferInfo::default();
            // SAFETY: `self.decoder` is initialized and output buffers are valid.
            let state = unsafe {
                let vtbl = (*self.decoder).vtbl;
                ((*vtbl).FlushFrame)(self.decoder, dst.as_mut_ptr(), &mut buf_info)
            };
            if state != DS_ERROR_FREE || buf_info.i_buffer_status == 0 {
                break;
            }
            if let Some(frame) = self.copy_output_frame(dst, &buf_info, false)? {
                frames.push(frame);
            }
        }
        Ok(frames)
    }

    fn recycle_frame(&mut self, frame: DecodedFrame) {
        self.pool.recycle(frame);
    }
}

impl Drop for OpenH264Decoder {
    fn drop(&mut self) {
        if !self.decoder.is_null() {
            // SAFETY: `self.decoder` was created and initialized by OpenH264;
            // uninitialize and destroy before `_lib` is dropped.
            unsafe {
                let vtbl = (*self.decoder).vtbl;
                if !vtbl.is_null() {
                    let _ = ((*vtbl).Uninitialize)(self.decoder);
                }
                (self.destroy_fn)(self.decoder);
            }
            self.decoder = ptr::null_mut();
        }
    }
}
