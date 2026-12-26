//! Runtime hardware video decode probes for Windows (D3D11VA, NVDEC, Vulkan Video).

use std::ffi::{c_char, c_void, CStr};
use std::ptr;

use crate::dynlib::DynamicLibrary;
use crate::hw::{HwBackendKind, HwProbeReport};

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

type VkCreateInstanceFn = unsafe extern "system" fn(
    p_create_info: *const VkInstanceCreateInfo,
    p_allocator: *const c_void,
    p_instance: *mut *mut c_void,
) -> i32;
type VkDestroyInstanceFn =
    unsafe extern "system" fn(instance: *mut c_void, p_allocator: *const c_void);
type VkEnumeratePhysicalDevicesFn = unsafe extern "system" fn(
    instance: *mut c_void,
    p_physical_device_count: *mut u32,
    p_physical_devices: *mut *mut c_void,
) -> i32;
type VkEnumerateDeviceExtensionPropertiesFn = unsafe extern "system" fn(
    physical_device: *mut c_void,
    p_layer_name: *const c_char,
    p_property_count: *mut u32,
    p_properties: *mut VkExtensionProperties,
) -> i32;

/// Probes D3D11VA, NVDEC, and Vulkan Video at runtime on Windows.
pub fn probe() -> Vec<HwProbeReport> {
    vec![probe_vulkan_video(), probe_d3d11va(), probe_nvdec()]
}

fn probe_d3d11va() -> HwProbeReport {
    let lib = match DynamicLibrary::open("d3d11.dll") {
        Ok(lib) => lib,
        Err(err) => {
            return HwProbeReport {
                kind: HwBackendKind::D3d11Va,
                available: false,
                detail: err,
            };
        }
    };

    match lib.get_raw_symbol("D3D11CreateDevice") {
        Ok(_) => HwProbeReport {
            kind: HwBackendKind::D3d11Va,
            available: true,
            detail: "d3d11.dll loaded with D3D11CreateDevice".to_string(),
        },
        Err(err) => HwProbeReport {
            kind: HwBackendKind::D3d11Va,
            available: false,
            detail: format!("d3d11.dll loaded, {err}"),
        },
    }
}

fn probe_nvdec() -> HwProbeReport {
    let lib = match DynamicLibrary::open("nvcuvid.dll") {
        Ok(lib) => lib,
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
            detail: "nvcuvid.dll loaded with cuvidCreateDecoder".to_string(),
        },
        Err(err) => HwProbeReport {
            kind: HwBackendKind::Nvdec,
            available: false,
            detail: format!("nvcuvid.dll loaded, {err}"),
        },
    }
}

fn probe_vulkan_video() -> HwProbeReport {
    let lib = match DynamicLibrary::open("vulkan-1.dll") {
        Ok(lib) => lib,
        Err(err) => {
            return HwProbeReport {
                kind: HwBackendKind::VulkanVideo,
                available: false,
                detail: err,
            };
        }
    };

    // SAFETY: Signatures match the Vulkan Windows stdcall loader ABI.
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
    // SAFETY: `create_info` and `app_info` remain live for the duration of the call.
    let res = unsafe { create_inst(&create_info, ptr::null(), &mut instance) };
    if res != VK_SUCCESS || instance.is_null() {
        return HwProbeReport {
            kind: HwBackendKind::VulkanVideo,
            available: false,
            detail: format!("vulkan-1.dll loaded, vkCreateInstance returned {res}"),
        };
    }

    let mut dev_count: u32 = 0;
    let res = unsafe { enum_devs(instance, &mut dev_count, ptr::null_mut()) };
    if res != VK_SUCCESS || dev_count == 0 {
        unsafe { destroy_inst(instance, ptr::null()) };
        return HwProbeReport {
            kind: HwBackendKind::VulkanVideo,
            available: false,
            detail: format!("vulkan-1.dll loaded, no physical devices (res={res})"),
        };
    }

    let mut devices = vec![ptr::null_mut(); dev_count as usize];
    let _ = unsafe { enum_devs(instance, &mut dev_count, devices.as_mut_ptr()) };
    devices.truncate(dev_count as usize);

    let mut matched = Vec::new();
    for dev in devices {
        if dev.is_null() {
            continue;
        }
        let mut ext_count: u32 = 0;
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
        if unsafe { enum_ext(dev, ptr::null(), &mut ext_count, props.as_mut_ptr()) } != VK_SUCCESS {
            continue;
        }
        for prop in props.iter().take(ext_count as usize) {
            let name = unsafe { CStr::from_ptr(prop.extension_name.as_ptr()) }.to_string_lossy();
            for &wanted in VIDEO_DECODE_EXTS {
                if name == wanted && !matched.contains(&wanted) {
                    matched.push(wanted);
                }
            }
        }
    }

    unsafe { destroy_inst(instance, ptr::null()) };

    let has_queue = matched.contains(&"VK_KHR_video_decode_queue");
    let has_codec = matched.iter().any(|e| *e != "VK_KHR_video_decode_queue");
    HwProbeReport {
        kind: HwBackendKind::VulkanVideo,
        available: has_queue && has_codec,
        detail: if matched.is_empty() {
            format!("vulkan-1.dll loaded ({dev_count} device(s)), no VK_KHR_video_decode_* extensions")
        } else {
            format!("Vulkan Video extensions: {}", matched.join(", "))
        },
    }
}
