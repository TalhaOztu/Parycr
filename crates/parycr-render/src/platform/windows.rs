//! Windows runtime probing for Win32, Direct3D 12, Vulkan, and OpenGL.

use crate::dynlib::DynamicLibrary;
use crate::platform::{BackendProbeEntry, GpuProbeReport, GraphicsBackend, WindowSystem};

pub fn detect_window_system() -> WindowSystem {
    if DynamicLibrary::open("user32.dll").is_ok() {
        WindowSystem::Win32
    } else {
        WindowSystem::Headless
    }
}

fn probe_dll(backend: GraphicsBackend, dll: &str, symbol: &str) -> BackendProbeEntry {
    match DynamicLibrary::open(dll) {
        Ok(lib) => {
            let ok = lib.get_raw_symbol(symbol).is_ok();
            BackendProbeEntry {
                backend,
                available: ok,
                library: Some(dll.to_string()),
                detail: if ok {
                    format!("{dll} loaded ({symbol} resolved)")
                } else {
                    format!("{dll} loaded but missing {symbol}")
                },
            }
        }
        Err(e) => BackendProbeEntry {
            backend,
            available: false,
            library: None,
            detail: e,
        },
    }
}

pub fn probe_graphics_backends() -> GpuProbeReport {
    let window_system = detect_window_system();
    let dx12 = probe_dll(GraphicsBackend::Dx12, "d3d12.dll", "D3D12CreateDevice");
    let vk = probe_dll(
        GraphicsBackend::Vulkan,
        "vulkan-1.dll",
        "vkGetInstanceProcAddr",
    );
    let gl = probe_dll(GraphicsBackend::OpenGl, "opengl32.dll", "wglCreateContext");

    let preferred_backend = if dx12.available {
        GraphicsBackend::Dx12
    } else if vk.available {
        GraphicsBackend::Vulkan
    } else if gl.available {
        GraphicsBackend::OpenGl
    } else {
        GraphicsBackend::Software
    };

    GpuProbeReport {
        window_system,
        wayland_available: false,
        x11_available: false,
        backends: vec![
            dx12,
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
