//! macOS runtime probing for AppKit and Metal frameworks.

use crate::dynlib::DynamicLibrary;
use crate::platform::{BackendProbeEntry, GpuProbeReport, GraphicsBackend, WindowSystem};

const METAL_FRAMEWORK: &str = "/System/Library/Frameworks/Metal.framework/Metal";
const APPKIT_FRAMEWORK: &str = "/System/Library/Frameworks/AppKit.framework/AppKit";

pub fn detect_window_system() -> WindowSystem {
    if DynamicLibrary::open(APPKIT_FRAMEWORK).is_ok() {
        WindowSystem::AppKit
    } else {
        WindowSystem::Headless
    }
}

pub fn probe_graphics_backends() -> GpuProbeReport {
    let window_system = detect_window_system();
    let metal = match DynamicLibrary::open(METAL_FRAMEWORK) {
        Ok(lib) => {
            let ok = lib.get_raw_symbol("MTLCreateSystemDefaultDevice").is_ok();
            BackendProbeEntry {
                backend: GraphicsBackend::Metal,
                available: ok,
                library: Some(METAL_FRAMEWORK.to_string()),
                detail: if ok {
                    "Metal.framework loaded (MTLCreateSystemDefaultDevice resolved)".to_string()
                } else {
                    "Metal.framework loaded but MTLCreateSystemDefaultDevice missing".to_string()
                },
            }
        }
        Err(e) => BackendProbeEntry {
            backend: GraphicsBackend::Metal,
            available: false,
            library: None,
            detail: e,
        },
    };

    let preferred_backend = if metal.available {
        GraphicsBackend::Metal
    } else {
        GraphicsBackend::Software
    };

    GpuProbeReport {
        window_system,
        wayland_available: false,
        x11_available: false,
        backends: vec![
            metal,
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
