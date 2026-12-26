//! Runtime hardware video decode probe for macOS (VideoToolbox).

use crate::dynlib::DynamicLibrary;
use crate::hw::{HwBackendKind, HwProbeReport};

const VIDEOTOOLBOX_FRAMEWORK: &str =
    "/System/Library/Frameworks/VideoToolbox.framework/VideoToolbox";

/// Probes VideoToolbox availability at runtime on macOS.
pub fn probe() -> Vec<HwProbeReport> {
    vec![probe_videotoolbox()]
}

fn probe_videotoolbox() -> HwProbeReport {
    let lib = match DynamicLibrary::open(VIDEOTOOLBOX_FRAMEWORK) {
        Ok(lib) => lib,
        Err(err) => {
            return HwProbeReport {
                kind: HwBackendKind::VideoToolbox,
                available: false,
                detail: err,
            };
        }
    };

    match lib.get_raw_symbol("VTDecompressionSessionCreate") {
        Ok(_) => HwProbeReport {
            kind: HwBackendKind::VideoToolbox,
            available: true,
            detail: "VideoToolbox framework loaded with VTDecompressionSessionCreate".to_string(),
        },
        Err(err) => HwProbeReport {
            kind: HwBackendKind::VideoToolbox,
            available: false,
            detail: format!("VideoToolbox loaded, {err}"),
        },
    }
}
