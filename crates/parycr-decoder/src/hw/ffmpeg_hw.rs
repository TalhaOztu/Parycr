//! Runtime `dlopen` probe and HW device context driver for `libavcodec` + `libavutil`.

use std::ffi::{c_char, c_int, c_void, CString};
use std::ptr;

use crate::dynlib::DynamicLibrary;
use crate::error::DecoderError;
use crate::hw::HwBackendKind;

const AV_HWDEVICE_TYPE_NONE: c_int = 0;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const AVCODEC_CANDIDATES: &[&str] = &["libavcodec.so.61", "libavcodec.so.60", "libavcodec.so.59"];
#[cfg(target_os = "windows")]
const AVCODEC_CANDIDATES: &[&str] = &["avcodec-61.dll", "avcodec-60.dll", "avcodec-59.dll"];
#[cfg(target_os = "macos")]
const AVCODEC_CANDIDATES: &[&str] = &["libavcodec.61.dylib", "libavcodec.60.dylib", "libavcodec.dylib"];
#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "windows",
    target_os = "macos"
)))]
const AVCODEC_CANDIDATES: &[&str] = &[];

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const AVUTIL_CANDIDATES: &[&str] = &["libavutil.so.59", "libavutil.so.58", "libavutil.so.57"];
#[cfg(target_os = "windows")]
const AVUTIL_CANDIDATES: &[&str] = &["avutil-59.dll", "avutil-58.dll", "avutil-57.dll"];
#[cfg(target_os = "macos")]
const AVUTIL_CANDIDATES: &[&str] = &["libavutil.59.dylib", "libavutil.58.dylib", "libavutil.dylib"];
#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "windows",
    target_os = "macos"
)))]
const AVUTIL_CANDIDATES: &[&str] = &[];

const PROBED_HW_TYPES: &[&str] = &["vulkan", "vaapi", "cuda", "d3d11va", "videotoolbox"];

type AvcodecVersionFn = unsafe extern "C" fn() -> u32;
type AvcodecFindDecoderByNameFn = unsafe extern "C" fn(name: *const c_char) -> *const c_void;
type AvHwdeviceFindTypeByNameFn = unsafe extern "C" fn(name: *const c_char) -> c_int;
type AvHwdeviceCtxCreateFn = unsafe extern "C" fn(
    device_ctx: *mut *mut c_void,
    device_type: c_int,
    device: *const c_char,
    opts: *mut c_void,
    flags: c_int,
) -> c_int;
type AvBufferUnrefFn = unsafe extern "C" fn(buf: *mut *mut c_void);

/// Probe status for a single FFmpeg `AVHWDeviceType`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegHwDeviceReport {
    pub name: &'static str,
    pub device_type: i32,
    pub available: bool,
    pub detail: String,
}

/// Summary of runtime-loaded `libavcodec` + `libavutil` and their HW device types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegHwProbeReport {
    pub avcodec_lib: String,
    pub avutil_lib: String,
    pub avcodec_version: (u32, u32, u32),
    pub devices: Vec<FfmpegHwDeviceReport>,
}

/// Loaded FFmpeg HW device driver keeping the shared libraries alive for any context created.
pub struct FfmpegHwDriver {
    _avcodec: DynamicLibrary,
    _avutil: DynamicLibrary,
    avcodec_lib_name: String,
    avutil_lib_name: String,
    avcodec_version_fn: AvcodecVersionFn,
    find_decoder_by_name_fn: AvcodecFindDecoderByNameFn,
    hwdevice_find_type_fn: AvHwdeviceFindTypeByNameFn,
    hwdevice_ctx_create_fn: AvHwdeviceCtxCreateFn,
    buffer_unref_fn: AvBufferUnrefFn,
}

impl FfmpegHwDriver {
    /// Dynamically loads `libavcodec` and `libavutil` and resolves HW device symbols.
    pub fn load() -> Result<Self, DecoderError> {
        let (avcodec, avcodec_name) = DynamicLibrary::open_first(AVCODEC_CANDIDATES)
            .map_err(DecoderError::BackendUnavailable)?;
        let (avutil, avutil_name) = DynamicLibrary::open_first(AVUTIL_CANDIDATES)
            .map_err(DecoderError::BackendUnavailable)?;

        // SAFETY: Signatures match FFmpeg 5/6/7 `libavcodec` and `libavutil` C ABI.
        let (
            avcodec_version_fn,
            find_decoder_by_name_fn,
            hwdevice_find_type_fn,
            hwdevice_ctx_create_fn,
            buffer_unref_fn,
        ) = unsafe {
            let ver = avcodec
                .get_symbol::<AvcodecVersionFn>("avcodec_version")
                .map_err(DecoderError::InitFailed)?;
            let find_dec = avcodec
                .get_symbol::<AvcodecFindDecoderByNameFn>("avcodec_find_decoder_by_name")
                .map_err(DecoderError::InitFailed)?;
            let find_hw = avutil
                .get_symbol::<AvHwdeviceFindTypeByNameFn>("av_hwdevice_find_type_by_name")
                .map_err(DecoderError::InitFailed)?;
            let create_hw = avutil
                .get_symbol::<AvHwdeviceCtxCreateFn>("av_hwdevice_ctx_create")
                .map_err(DecoderError::InitFailed)?;
            let unref = avutil
                .get_symbol::<AvBufferUnrefFn>("av_buffer_unref")
                .map_err(DecoderError::InitFailed)?;
            (ver, find_dec, find_hw, create_hw, unref)
        };

        Ok(Self {
            _avcodec: avcodec,
            _avutil: avutil,
            avcodec_lib_name: avcodec_name.to_string(),
            avutil_lib_name: avutil_name.to_string(),
            avcodec_version_fn,
            find_decoder_by_name_fn,
            hwdevice_find_type_fn,
            hwdevice_ctx_create_fn,
            buffer_unref_fn,
        })
    }

    /// Returns `(major, minor, micro)` for the loaded `libavcodec`.
    pub fn avcodec_version(&self) -> (u32, u32, u32) {
        // SAFETY: Pure version getter with no preconditions.
        let packed = unsafe { (self.avcodec_version_fn)() };
        ((packed >> 16) & 0xFF, (packed >> 8) & 0xFF, packed & 0xFF)
    }

    /// Checks whether a named FFmpeg decoder (e.g. `h264_cuvid`) is registered.
    pub fn has_decoder(&self, name: &str) -> bool {
        let Ok(cname) = CString::new(name) else {
            return false;
        };
        // SAFETY: `cname` is NUL-terminated.
        unsafe { !(self.find_decoder_by_name_fn)(cname.as_ptr()).is_null() }
    }

    /// Probes all known FFmpeg HW device types, safely releasing any created device context.
    pub fn probe_hw_devices(&self) -> FfmpegHwProbeReport {
        let mut devices = Vec::with_capacity(PROBED_HW_TYPES.len());
        for &name in PROBED_HW_TYPES {
            let cname = CString::new(name).expect("static hw name has no NUL");
            // SAFETY: `cname` is a valid NUL-terminated C string.
            let dev_type = unsafe { (self.hwdevice_find_type_fn)(cname.as_ptr()) };
            if dev_type == AV_HWDEVICE_TYPE_NONE {
                devices.push(FfmpegHwDeviceReport {
                    name,
                    device_type: dev_type,
                    available: false,
                    detail: format!("not compiled into {}", self.avutil_lib_name),
                });
                continue;
            }

            let mut ctx: *mut c_void = ptr::null_mut();
            // SAFETY: Passing null device/opts/flags probes the default system device.
            let ret = unsafe {
                (self.hwdevice_ctx_create_fn)(&mut ctx, dev_type, ptr::null(), ptr::null_mut(), 0)
            };
            if ret >= 0 && !ctx.is_null() {
                // SAFETY: Release probed `AVBufferRef` immediately.
                unsafe { (self.buffer_unref_fn)(&mut ctx) };
                devices.push(FfmpegHwDeviceReport {
                    name,
                    device_type: dev_type,
                    available: true,
                    detail: "av_hwdevice_ctx_create succeeded".to_string(),
                });
            } else {
                devices.push(FfmpegHwDeviceReport {
                    name,
                    device_type: dev_type,
                    available: false,
                    detail: format!("av_hwdevice_ctx_create returned {ret}"),
                });
            }
        }

        FfmpegHwProbeReport {
            avcodec_lib: self.avcodec_lib_name.clone(),
            avutil_lib: self.avutil_lib_name.clone(),
            avcodec_version: self.avcodec_version(),
            devices,
        }
    }
}

/// Maps a [`HwBackendKind`] to its FFmpeg `AVHWDeviceType` name.
pub const fn hw_backend_to_ffmpeg_name(kind: HwBackendKind) -> Option<&'static str> {
    match kind {
        HwBackendKind::VulkanVideo => Some("vulkan"),
        HwBackendKind::VaApi => Some("vaapi"),
        HwBackendKind::Nvdec => Some("cuda"),
        HwBackendKind::D3d11Va => Some("d3d11va"),
        HwBackendKind::VideoToolbox => Some("videotoolbox"),
        HwBackendKind::Auto | HwBackendKind::None => None,
    }
}

/// Convenience helper that loads FFmpeg libraries and reports available HW device types.
pub fn probe_ffmpeg_hw() -> Result<FfmpegHwProbeReport, DecoderError> {
    let driver = FfmpegHwDriver::load()?;
    Ok(driver.probe_hw_devices())
}
