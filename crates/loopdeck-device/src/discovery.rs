//! Read-only USB serial port discovery matching `SerialDeviceFilter.IsSupportedSerialDevice`.

use serialport::SerialPortType;

use crate::DeviceError;

pub const VID_LOUPEDECK: u16 = 0x2EC2;
pub const PID_LIVE_S: u16 = 0x0006;

pub const VID_RAZER: u16 = 0x1532;
pub const PID_RAZER_1: u16 = 0x0D06;
pub const PID_RAZER_2: u16 = 0x0D09;

/// Metadata for a discovered Loupedeck / Razer USB CDC-ACM serial port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPort {
    pub port_name: String,
    pub vid: u16,
    pub pid: u16,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial_number: Option<String>,
    pub is_live_s: bool,
}

/// Returns true for USB IDs matched by `LoupedeckService.dll :: SerialDeviceFilter`.
pub fn is_supported_usb_ids(vid: u16, pid: u16) -> bool {
    vid == VID_LOUPEDECK || (vid == VID_RAZER && matches!(pid, PID_RAZER_1 | PID_RAZER_2))
}

/// Enumerates attached USB serial ports matching Loupedeck / Razer VID/PIDs without opening them.
pub fn discover_ports() -> Result<Vec<DiscoveredPort>, DeviceError> {
    let ports = serialport::available_ports()?;
    let mut matches = Vec::new();
    for info in ports {
        if let SerialPortType::UsbPort(usb) = info.port_type {
            if is_supported_usb_ids(usb.vid, usb.pid) {
                matches.push(DiscoveredPort {
                    port_name: info.port_name,
                    vid: usb.vid,
                    pid: usb.pid,
                    manufacturer: usb.manufacturer,
                    product: usb.product,
                    serial_number: usb.serial_number,
                    is_live_s: usb.vid == VID_LOUPEDECK && usb.pid == PID_LIVE_S,
                });
            }
        }
    }
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_filter_matches_expected_ids() {
        assert!(is_supported_usb_ids(VID_LOUPEDECK, PID_LIVE_S));
        assert!(is_supported_usb_ids(VID_LOUPEDECK, 0x0004));
        assert!(is_supported_usb_ids(VID_RAZER, PID_RAZER_1));
        assert!(is_supported_usb_ids(VID_RAZER, PID_RAZER_2));
        assert!(!is_supported_usb_ids(VID_RAZER, 0x9999));
        assert!(!is_supported_usb_ids(0x1234, 0x0001));
    }
}
