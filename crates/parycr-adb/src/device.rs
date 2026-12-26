use std::fmt;

use crate::error::AdbError;

/// Connection state reported by `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceState {
    Device,
    Offline,
    Unauthorized,
    Bootloader,
    Recovery,
    Unknown(String),
}

impl DeviceState {
    pub fn from_raw(raw: &str) -> Self {
        match raw {
            "device" => Self::Device,
            "offline" => Self::Offline,
            "unauthorized" => Self::Unauthorized,
            "bootloader" => Self::Bootloader,
            "recovery" => Self::Recovery,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Device)
    }
}

impl fmt::Display for DeviceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device => f.write_str("device"),
            Self::Offline => f.write_str("offline"),
            Self::Unauthorized => f.write_str("unauthorized"),
            Self::Bootloader => f.write_str("bootloader"),
            Self::Recovery => f.write_str("recovery"),
            Self::Unknown(s) => f.write_str(s),
        }
    }
}

/// Metadata parsed from a single line of `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    pub state: DeviceState,
    pub model: Option<String>,
    pub product: Option<String>,
    pub transport_id: Option<String>,
}

/// Parses `adb devices -l` stdout into structured device descriptors.
pub fn parse_devices_output(output: &str) -> Vec<AdbDevice> {
    let mut devices = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("List of devices")
            || trimmed.starts_with("* daemon")
        {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state_raw) = parts.next() else {
            continue;
        };
        let mut model = None;
        let mut product = None;
        let mut transport_id = None;
        for token in parts {
            if let Some(v) = token.strip_prefix("model:") {
                model = Some(v.to_string());
            } else if let Some(v) = token.strip_prefix("product:") {
                product = Some(v.to_string());
            } else if let Some(v) = token.strip_prefix("transport_id:") {
                transport_id = Some(v.to_string());
            }
        }
        devices.push(AdbDevice {
            serial: serial.to_string(),
            state: DeviceState::from_raw(state_raw),
            model,
            product,
            transport_id,
        });
    }
    devices
}

/// Selects a single ready device matching an optional serial selector.
pub fn select_device(
    devices: &[AdbDevice],
    requested_serial: Option<&str>,
) -> Result<AdbDevice, AdbError> {
    if let Some(serial) = requested_serial {
        let device = devices
            .iter()
            .find(|d| d.serial == serial)
            .ok_or_else(|| AdbError::DeviceNotFound(serial.to_string()))?;
        if !device.state.is_ready() {
            return Err(AdbError::DeviceUnavailable {
                serial: device.serial.clone(),
                state: device.state.to_string(),
            });
        }
        return Ok(device.clone());
    }

    if devices.is_empty() {
        return Err(AdbError::NoDevices);
    }

    let ready: Vec<&AdbDevice> = devices.iter().filter(|d| d.state.is_ready()).collect();
    match ready.as_slice() {
        [only] => Ok((*only).clone()),
        [] => {
            let first = &devices[0];
            Err(AdbError::DeviceUnavailable {
                serial: first.serial.clone(),
                state: first.state.to_string(),
            })
        }
        many => Err(AdbError::MultipleDevices(
            many.iter().map(|d| d.serial.clone()).collect(),
        )),
    }
}
