//! Runtime hardware video decode probes for Linux and FreeBSD (VA-API, Vulkan Video, NVDEC).

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;

use crate::dynlib::DynamicLibrary;
use crate::hw::{HwBackendKind, HwProbeReport};

const O_RDWR: c_int = 2;
#[cfg(target_os = "linux")]
const O_CLOEXEC: c_int = 0x8_0000;
#[cfg(target_os = "freebsd")]
const O_CLOEXEC: c_int = 0x10_0000;

extern "C" {
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
}

const VA_STATUS_SUCCESS: c_int = 0;

type VaGetDisplayDrmFn = unsafe extern "C" fn(fd: c_int) -> *mut c_void;
type VaInitializeFn =
    unsafe extern "C" fn(dpy: *mut c_void, major_version: *mut c_int, minor_version: *mut c_int) -> c_int;
type VaQueryVendorStringFn = unsafe extern "C" fn(dpy: *mut c_void) -> *const c_char;
type VaTerminateFn = unsafe extern "C" fn(dpy: *mut c_void) -> c_int;

const VK_SUCCESS: i32 = 0;
const VK_STRUCTURE_TYPE_APPLICATION_INFO: u32 = 0;
const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
const VK_API_VERSION_1_3: u32 = (1 << 22) | (3 << 12);

const VIDEO_DECODE_EXTS: &[&str] = &[
    "VK_KHR_video_decode_queue",
    "VK_KHR_video_decode_h264",
    "VK_KHR_video_decode_h265",
    "VK_KHR_video_decode_av1",
];

#[repr(C)]
struct VkApplicationInfo {
    s_type: u32,
    p_next: *const c_void,
    p_application_name: *const c_char,
    application_version: u32,
    p_engine_name: *const c_char,
    engine_version: u32,
    api_version: u32,
}

#[repr(C)]
struct VkInstanceCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    p_application_info: *const VkApplicationInfo,
    enabled_layer_count: u32,
    pp_enabled_layer_names: *const *const c_char,
    enabled_extension_count: u32,
    pp_enabled_extension_names: *const *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkExtensionProperties {
    extension_name: [c_char; 256],
    spec_version: u32,
}

type VkCreateInstanceFn = unsafe extern "C" fn(
    p_create_info: *const VkInstanceCreateInfo,
    p_allocator: *const c_void,
    p_instance: *mut *mut c_void,
) -> i32;
type VkDestroyInstanceFn =
    unsafe extern "C" fn(instance: *mut c_void, p_allocator: *const c_void);
type VkEnumeratePhysicalDevicesFn = unsafe extern "C" fn(
    instance: *mut c_void,
    p_physical_device_count: *mut u32,
    p_physical_devices: *mut *mut c_void,
) -> i32;
type VkEnumerateDeviceExtensionPropertiesFn = unsafe extern "C" fn(
    physical_device: *mut c_void,
    p_layer_name: *const c_char,
    p_property_count: *mut u32,
    p_properties: *mut VkExtensionProperties,
) -> i32;

/// Probes VA-API, Vulkan Video, and NVDEC at runtime.
pub fn probe() -> Vec<HwProbeReport> {
    vec![probe_vulkan_video(), probe_vaapi(), probe_nvdec()]
}

fn probe_vaapi() -> HwProbeReport {
    let libva = match DynamicLibrary::open_first(&["libva.so.2", "libva.so"]) {
        Ok((lib, _)) => lib,
        Err(err) => {
            return HwProbeReport {
                kind: HwBackendKind::VaApi,
                available: false,
                detail: err,
            };
        }
    };
    let libva_drm = match DynamicLibrary::open_first(&["libva-drm.so.2", "libva-drm.so"]) {
        Ok((lib, _)) => lib,
        Err(err) => {
            return HwProbeReport {
                kind: HwBackendKind::VaApi,
                available: false,
                detail: err,
            };
        }
    };

    // SAFETY: Signatures match libva / libva-drm C ABI exactly.
    let (va_get_display_drm, va_init, va_vendor, va_term) = unsafe {
        let get_dpy = match libva_drm.get_symbol::<VaGetDisplayDrmFn>("vaGetDisplayDRM") {
            Ok(f) => f,
            Err(err) => {
                return HwProbeReport {
                    kind: HwBackendKind::VaApi,
                    available: false,
                    detail: err,
                };
            }
        };
        let init = match libva.get_symbol::<VaInitializeFn>("vaInitialize") {
            Ok(f) => f,
            Err(err) => {
                return HwProbeReport {
                    kind: HwBackendKind::VaApi,
                    available: false,
                    detail: err,
                };
            }
        };
        let vendor = match libva.get_symbol::<VaQueryVendorStringFn>("vaQueryVendorString") {
            Ok(f) => f,
            Err(err) => {
                return HwProbeReport {
                    kind: HwBackendKind::VaApi,
                    available: false,
                    detail: err,
                };
            }
        };
        let term = match libva.get_symbol::<VaTerminateFn>("vaTerminate") {
            Ok(f) => f,
            Err(err) => {
                return HwProbeReport {
                    kind: HwBackendKind::VaApi,
                    available: false,
                    detail: err,
                };
            }
        };
        (get_dpy, init, vendor, term)
    };

    let render_path = match CString::new("/dev/dri/renderD128") {
        Ok(p) => p,
        Err(_) => unreachable!("static path has no NUL"),
    };
    // SAFETY: `render_path` is a valid NUL-terminated string.
    let fd = unsafe { open(render_path.as_ptr(), O_RDWR | O_CLOEXEC) };
    if fd < 0 {
        return HwProbeReport {
            kind: HwBackendKind::VaApi,
            available: false,
            detail: format!(
                "{} + {} loaded, /dev/dri/renderD128 unavailable",
                libva.name(),
                libva_drm.name()
            ),
        };
    }

    // SAFETY: `fd` is an open DRM render node fd owned by this function.
    let dpy = unsafe { va_get_display_drm(fd) };
    if dpy.is_null() {
        unsafe {
            let _ = close(fd);
        }
        return HwProbeReport {
            kind: HwBackendKind::VaApi,
            available: false,
            detail: "vaGetDisplayDRM returned null".to_string(),
        };
    }

    let mut major: c_int = 0;
    let mut minor: c_int = 0;
    // SAFETY: `dpy` is non-null and output pointers are valid.
    let status = unsafe { va_init(dpy, &mut major, &mut minor) };
    if status != VA_STATUS_SUCCESS {
        unsafe {
            let _ = va_term(dpy);
            let _ = close(fd);
        }
        return HwProbeReport {
            kind: HwBackendKind::VaApi,
            available: false,
            detail: format!("vaInitialize failed with status {status}"),
        };
    }

    // SAFETY: `dpy` is initialized; returned vendor string is borrowed until `vaTerminate`.
    let vendor_str = unsafe {
        let ptr = va_vendor(dpy);
        if ptr.is_null() {
            "unknown vendor".to_string()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };

    // SAFETY: Clean teardown of initialized VA display and fd.
    unsafe {
        let _ = va_term(dpy);
        let _ = close(fd);
    }

    HwProbeReport {
        kind: HwBackendKind::VaApi,
        available: true,
        detail: format!("VA-API {major}.{minor} ({vendor_str})"),
    }
}

fn probe_vulkan_video() -> HwProbeReport {
    let lib = match DynamicLibrary::open_first(&["libvulkan.so.1", "libvulkan.so"]) {
        Ok((lib, _)) => lib,
        Err(err) => {
            return HwProbeReport {
                kind: HwBackendKind::VulkanVideo,
                available: false,
                detail: err,
            };
        }
    };

    // SAFETY: Signatures match the Vulkan 1.3 C loader ABI.
    let (create_inst, destroy_inst, enum_devs, enum_ext) = unsafe {
        let ci = match lib.get_symbol::<VkCreateInstanceFn>("vkCreateInstance") {
            Ok(f) => f,
            Err(err) => {
                return HwProbeReport {
                    kind: HwBackendKind::VulkanVideo,
                    available: false,
                    detail: err,
                };
            }
        };
        let di = match lib.get_symbol::<VkDestroyInstanceFn>("vkDestroyInstance") {
            Ok(f) => f,
            Err(err) => {
                return HwProbeReport {
                    kind: HwBackendKind::VulkanVideo,
                    available: false,
                    detail: err,
                };
            }
        };
        let ed = match lib.get_symbol::<VkEnumeratePhysicalDevicesFn>("vkEnumeratePhysicalDevices")
        {
            Ok(f) => f,
            Err(err) => {
                return HwProbeReport {
                    kind: HwBackendKind::VulkanVideo,
                    available: false,
                    detail: err,
                };
            }
        };
        let ee = match lib.get_symbol::<VkEnumerateDeviceExtensionPropertiesFn>(
            "vkEnumerateDeviceExtensionProperties",
        ) {
            Ok(f) => f,
            Err(err) => {
                return HwProbeReport {
                    kind: HwBackendKind::VulkanVideo,
                    available: false,
                    detail: err,
                };
            }
        };
        (ci, di, ed, ee)
    };

    let app_name = b"parycr\0";
    let engine_name = b"parycr-decoder\0";
    let app_info = VkApplicationInfo {
        s_type: VK_STRUCTURE_TYPE_APPLICATION_INFO,
        p_next: ptr::null(),
        p_application_name: app_name.as_ptr() as *const c_char,
        application_version: 1,
        p_engine_name: engine_name.as_ptr() as *const c_char,
        engine_version: 1,
        api_version: VK_API_VERSION_1_3,
    };
    let create_info = VkInstanceCreateInfo {
        s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        p_next: ptr::null(),
        flags: 0,
        p_application_info: &app_info,
        enabled_layer_count: 0,
        pp_enabled_layer_names: ptr::null(),
        enabled_extension_count: 0,
        pp_enabled_extension_names: ptr::null(),
    };

    let mut instance: *mut c_void = ptr::null_mut();
    // SAFETY: `create_info` and `app_info` remain live across `vkCreateInstance`.
    let res = unsafe { create_inst(&create_info, ptr::null(), &mut instance) };
    if res != VK_SUCCESS || instance.is_null() {
        return HwProbeReport {
            kind: HwBackendKind::VulkanVideo,
            available: false,
            detail: format!("{} loaded, vkCreateInstance returned {res}", lib.name()),
        };
    }

    let mut dev_count: u32 = 0;
    // SAFETY: Querying count with null output pointer.
    let res = unsafe { enum_devs(instance, &mut dev_count, ptr::null_mut()) };
    if res != VK_SUCCESS || dev_count == 0 {
        unsafe { destroy_inst(instance, ptr::null()) };
        return HwProbeReport {
            kind: HwBackendKind::VulkanVideo,
            available: false,
            detail: format!("{} loaded, no Vulkan physical devices (res={res})", lib.name()),
        };
    }

    let mut devices = vec![ptr::null_mut(); dev_count as usize];
    // SAFETY: `devices` has space for `dev_count` handles.
    let _ = unsafe { enum_devs(instance, &mut dev_count, devices.as_mut_ptr()) };
    devices.truncate(dev_count as usize);

    let mut matched: Vec<&'static str> = Vec::new();
    for dev in devices {
        if dev.is_null() {
            continue;
        }
        let mut ext_count: u32 = 0;
        // SAFETY: Querying device extension count.
        if unsafe { enum_ext(dev, ptr::null(), &mut ext_count, ptr::null_mut()) } != VK_SUCCESS
            || ext_count == 0
        {
            continue;
        }
        let mut props = vec![
            VkExtensionProperties {
                extension_name: [0; 256],
                spec_version: 0,
            };
            ext_count as usize
        ];
        // SAFETY: `props` has space for `ext_count` structs.
        if unsafe { enum_ext(dev, ptr::null(), &mut ext_count, props.as_mut_ptr()) } != VK_SUCCESS {
            continue;
        }
        for prop in props.iter().take(ext_count as usize) {
            // SAFETY: Vulkan guarantees NUL-terminated ASCII extension names within 256 bytes.
            let name = unsafe { CStr::from_ptr(prop.extension_name.as_ptr()) }.to_string_lossy();
            for &wanted in VIDEO_DECODE_EXTS {
                if name == wanted && !matched.contains(&wanted) {
                    matched.push(wanted);
                }
            }
        }
    }

    // SAFETY: Instance was created above and is destroyed exactly once.
    unsafe { destroy_inst(instance, ptr::null()) };

    let has_queue = matched.contains(&"VK_KHR_video_decode_queue");
    let has_codec = matched.iter().any(|e| *e != "VK_KHR_video_decode_queue");
    if has_queue && has_codec {
        HwProbeReport {
            kind: HwBackendKind::VulkanVideo,
            available: true,
            detail: format!("Vulkan Video extensions: {}", matched.join(", ")),
        }
    } else if !matched.is_empty() {
        HwProbeReport {
            kind: HwBackendKind::VulkanVideo,
            available: false,
            detail: format!("incomplete Vulkan Video support: {}", matched.join(", ")),
        }
    } else {
        HwProbeReport {
            kind: HwBackendKind::VulkanVideo,
            available: false,
            detail: format!(
                "{} loaded ({dev_count} device(s)), no VK_KHR_video_decode_* extensions",
                lib.name()
            ),
        }
    }
}

fn probe_nvdec() -> HwProbeReport {
    let lib = match DynamicLibrary::open_first(&["libnvcuvid.so.1", "libnvcuvid.so"]) {
        Ok((lib, _)) => lib,
        Err(err) => {
            return HwProbeReport {
                kind: HwBackendKind::Nvdec,
                available: false,
                detail: err,
            };
        }
    };

    match lib.get_raw_symbol("cuvidCreateDecoder") {
        Ok(_) => HwProbeReport {
            kind: HwBackendKind::Nvdec,
            available: true,
            detail: format!("{} loaded with cuvidCreateDecoder", lib.name()),
        },
        Err(err) => HwProbeReport {
            kind: HwBackendKind::Nvdec,
            available: false,
            detail: format!("{} loaded, {err}", lib.name()),
        },
    }
}
