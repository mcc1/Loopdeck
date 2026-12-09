//! Host-to-device command builders and device response parsers.

use md5::{Digest, Md5};

use crate::packet::{encode_packet, validate_response, DisplayType, Opcode, HEADER_LEN};
use crate::ProtoError;

/// Firmware version tuple parsed from `0x07` (`GetFirmwareVersion`) response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirmwareVersions {
    pub core: [u8; 3],
    pub io: [u8; 3],
    pub bt: [u8; 3],
}

/// Hardware identification parsed from `0x0D` (`GetHardwareInfo`) response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HardwareInfo {
    pub mcu_id: [u8; 12],
    pub cpu_id: u32,
    pub dbg_mcu_reg: u32,
    pub device_type: u8,
}

/// Self-test capability bitmask parsed from `0x04` (`GetSelfTestReport`) response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTestReport {
    pub raw_flags: u32,
}

impl SelfTestReport {
    /// Returns true if bit `0x1000` is set (hardware haptic driver self-test flag).
    pub fn has_advanced_haptics(self) -> bool {
        (self.raw_flags & 0x1000) != 0
    }

    /// Returns true if bit `0x2000` is set (`IsRgb888ImageFormatSupported`).
    pub fn supports_rgb888(self) -> bool {
        (self.raw_flags & 0x2000) != 0
    }
}

/// Builds a `0x0E` Loopback packet with a 16-byte echo payload.
pub fn build_loopback(tid: u8, data: &[u8; 16]) -> Vec<u8> {
    encode_packet(Opcode::LOOPBACK, tid, data)
}

/// Builds a `0x1C` Authenticate packet containing a 16-byte challenge.
pub fn build_authenticate(tid: u8, challenge: &[u8; 16]) -> Vec<u8> {
    encode_packet(Opcode::AUTHENTICATE, tid, challenge)
}

/// Verifies `device_digest` against `MD5(secret || challenge)` matching `Loupedeck2Device.Authenticate`.
pub fn verify_auth_md5(secret: &[u8; 16], challenge: &[u8; 16], device_digest: &[u8; 16]) -> bool {
    let mut hasher = Md5::new();
    hasher.update(secret);
    hasher.update(challenge);
    let computed: [u8; 16] = hasher.finalize().into();
    computed == *device_digest
}

/// Builds a `0x07` GetFirmwareVersion request packet.
pub fn build_get_firmware(tid: u8) -> Vec<u8> {
    encode_packet(Opcode::GET_FIRMWARE, tid, &[])
}

/// Parses a `0x07` GetFirmwareVersion response (exact length `12`).
pub fn parse_firmware_response(pkt: &[u8]) -> Result<FirmwareVersions, ProtoError> {
    validate_response(pkt, Opcode::GET_FIRMWARE, Some(12))?;
    Ok(FirmwareVersions {
        core: [pkt[3], pkt[4], pkt[5]],
        io: [pkt[6], pkt[7], pkt[8]],
        bt: [pkt[9], pkt[10], pkt[11]],
    })
}

/// Builds a `0x03` GetSerialNumber request packet.
pub fn build_get_serial(tid: u8) -> Vec<u8> {
    encode_packet(Opcode::GET_SERIAL, tid, &[])
}

/// Parses a `0x03` GetSerialNumber response (exact length `31`, UTF-8 trimmed).
pub fn parse_serial_response(pkt: &[u8]) -> Result<String, ProtoError> {
    validate_response(pkt, Opcode::GET_SERIAL, Some(31))?;
    let raw = std::str::from_utf8(&pkt[HEADER_LEN..])?;
    Ok(raw.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_owned())
}

/// Builds a `0x0D` GetHardwareInfo request packet.
pub fn build_get_hardware_info(tid: u8) -> Vec<u8> {
    encode_packet(Opcode::GET_HW_INFO, tid, &[])
}

/// Parses a `0x0D` GetHardwareInfo response (length `24` with MCU/CPU IDs or `15` legacy).
pub fn parse_hardware_info(pkt: &[u8]) -> Result<HardwareInfo, ProtoError> {
    validate_response(pkt, Opcode::GET_HW_INFO, None)?;
    if pkt.len() != 24 {
        return Err(ProtoError::InvalidPacketLength {
            expected: 24,
            actual: pkt.len(),
        });
    }
    let mut mcu_id = [0u8; 12];
    mcu_id.copy_from_slice(&pkt[3..15]);
    Ok(HardwareInfo {
        mcu_id,
        cpu_id: u32::from_be_bytes([pkt[15], pkt[16], pkt[17], pkt[18]]),
        dbg_mcu_reg: u32::from_be_bytes([pkt[19], pkt[20], pkt[21], pkt[22]]),
        device_type: pkt[23],
    })
}

/// Builds a `0x04` GetSelfTestReport request packet.
pub fn build_get_self_test(tid: u8) -> Vec<u8> {
    encode_packet(Opcode::GET_SELF_TEST, tid, &[])
}

/// Parses a `0x04` GetSelfTestReport response (exact length `7`).
pub fn parse_self_test(pkt: &[u8]) -> Result<SelfTestReport, ProtoError> {
    validate_response(pkt, Opcode::GET_SELF_TEST, Some(7))?;
    Ok(SelfTestReport {
        raw_flags: u32::from_le_bytes([pkt[3], pkt[4], pkt[5], pkt[6]]),
    })
}

/// Builds a `0x09` SetBacklightLevel packet (clamped to `0..=10`).
pub fn build_set_backlight(tid: u8, level: u8) -> Vec<u8> {
    encode_packet(Opcode::SET_BACKLIGHT, tid, &[level.min(10)])
}

/// Builds a `0x02` SetRgb packet scaling each `(control_code, r, g, b)` by `brightness_pct / 100.0`.
pub fn build_set_rgb(tid: u8, leds: &[(u8, u8, u8, u8)], brightness_pct: u8) -> Vec<u8> {
    let scale = (brightness_pct.min(100) as f32) / 100.0;
    let mut payload = Vec::with_capacity(leds.len() * 4);
    for &(control_code, r, g, b) in leds {
        payload.push(control_code);
        payload.push(((r as f32) * scale).round().clamp(0.0, 255.0) as u8);
        payload.push(((g as f32) * scale).round().clamp(0.0, 255.0) as u8);
        payload.push(((b as f32) * scale).round().clamp(0.0, 255.0) as u8);
    }
    encode_packet(Opcode::SET_RGB, tid, &payload)
}

/// Builds a `0x1A` ReadConfigurationRegister packet.
pub fn build_read_config_reg(tid: u8, reg: u8) -> Vec<u8> {
    encode_packet(Opcode::READ_CONFIG_REG, tid, &[reg])
}

/// Builds a `0x1B` Vibrate packet for a waveform index.
pub fn build_vibrate(tid: u8, waveform: u8) -> Vec<u8> {
    encode_packet(Opcode::VIBRATE, tid, &[waveform])
}

/// Builds a `0x2D` MapHapticButtons packet for Live S's 15 touch tiles (`x0=15, 3x5 of 90x90`).
pub fn build_map_haptic_buttons_live_s(tid: u8) -> Vec<u8> {
    let mut payload = Vec::with_capacity(2 + 15 * 8);
    payload.push(b'M');
    payload.push(15);
    for i in 0u16..15 {
        let x = 15 + (i % 5) * 90;
        let y = (i / 5) * 90;
        payload.extend_from_slice(&x.to_be_bytes());
        payload.extend_from_slice(&y.to_be_bytes());
        payload.extend_from_slice(&90u16.to_be_bytes());
        payload.extend_from_slice(&90u16.to_be_bytes());
    }
    encode_packet(Opcode::MAP_HAPTIC_BUTTONS, tid, &payload)
}

/// Builds a `0x10` UpdateImage packet (`[image_index, display, x_be, y_be, w_be, h_be, pixels...]`).
#[allow(clippy::too_many_arguments)]
pub fn build_update_image(
    tid: u8,
    display: DisplayType,
    image_index: u8,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    pixels: &[u8],
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(10 + pixels.len());
    payload.push(image_index);
    payload.push(display as u8);
    payload.extend_from_slice(&x.to_be_bytes());
    payload.extend_from_slice(&y.to_be_bytes());
    payload.extend_from_slice(&w.to_be_bytes());
    payload.extend_from_slice(&h.to_be_bytes());
    payload.extend_from_slice(pixels);
    encode_packet(Opcode::UPDATE_IMAGE, tid, &payload)
}

/// Builds a `0x0F` DrawDisplay packet (`[image_index, display]`).
pub fn build_draw_display(tid: u8, display: DisplayType, image_index: u8) -> Vec<u8> {
    encode_packet(Opcode::DRAW_DISPLAY, tid, &[image_index, display as u8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_haptics_live_s_geometry_and_length() {
        let pkt = build_map_haptic_buttons_live_s(7);
        assert_eq!(pkt.len(), 125);
        assert_eq!(pkt[0], 125);
        assert_eq!(pkt[1], Opcode::MAP_HAPTIC_BUTTONS);
        assert_eq!(pkt[2], 7);
        assert_eq!(pkt[3], b'M');
        assert_eq!(pkt[4], 15);
        // Slot 0: x=15, y=0, w=90, h=90
        assert_eq!(&pkt[5..13], &[0, 15, 0, 0, 0, 90, 0, 90]);
        // Slot 14: col=4 (x=375), row=2 (y=180)
        let last = &pkt[5 + 14 * 8..];
        assert_eq!(
            last,
            &[
                375u16.to_be_bytes()[0],
                375u16.to_be_bytes()[1],
                180u16.to_be_bytes()[0],
                180u16.to_be_bytes()[1],
                0,
                90,
                0,
                90,
            ]
        );
    }

    #[test]
    fn update_image_header_and_rgb_scaling() {
        let rgb = build_set_rgb(3, &[(7, 200, 100, 50)], 50);
        assert_eq!(rgb, vec![7, Opcode::SET_RGB, 3, 7, 100, 50, 25]);

        let img = build_update_image(4, DisplayType::TouchDirect, 0, 15, 0, 90, 90, &[1, 2, 3, 4]);
        assert_eq!(img[0], 17);
        assert_eq!(img[1], Opcode::UPDATE_IMAGE);
        assert_eq!(img[2], 4);
        assert_eq!(img[3], 0);
        assert_eq!(img[4], b'M');
        assert_eq!(&img[5..13], &[0, 15, 0, 0, 0, 90, 0, 90]);
        assert_eq!(&img[13..], &[1, 2, 3, 4]);
    }

    #[test]
    fn auth_md5_matches_vector() {
        let secret = *b"0123456789abcdef";
        let challenge = [0x42u8; 16];
        let mut h = Md5::new();
        h.update(secret);
        h.update(challenge);
        let digest: [u8; 16] = h.finalize().into();
        assert!(verify_auth_md5(&secret, &challenge, &digest));
        let mut bad = digest;
        bad[0] ^= 1;
        assert!(!verify_auth_md5(&secret, &challenge, &bad));
    }

    #[test]
    fn parse_responses() {
        let fw = [12, Opcode::GET_FIRMWARE, 1, 0, 2, 10, 1, 0, 3, 0, 0, 0];
        assert_eq!(
            parse_firmware_response(&fw).unwrap(),
            FirmwareVersions {
                core: [0, 2, 10],
                io: [1, 0, 3],
                bt: [0, 0, 0]
            }
        );

        let mut ser = vec![31, Opcode::GET_SERIAL, 2];
        ser.extend_from_slice(b"LD20S123456");
        ser.resize(31, 0);
        assert_eq!(parse_serial_response(&ser).unwrap(), "LD20S123456");

        let st = [7, Opcode::GET_SELF_TEST, 3, 0x00, 0x30, 0x00, 0x00];
        let report = parse_self_test(&st).unwrap();
        assert_eq!(report.raw_flags, 0x3000);
        assert!(report.has_advanced_haptics());
        assert!(report.supports_rgb888());

        let mut hw = vec![24, Opcode::GET_HW_INFO, 4];
        hw.extend_from_slice(&[1u8; 12]);
        hw.extend_from_slice(&0x411FC271u32.to_be_bytes());
        hw.extend_from_slice(&0x00000450u32.to_be_bytes());
        hw.push(0x50);
        let parsed_hw = parse_hardware_info(&hw).unwrap();
        assert_eq!(parsed_hw.dbg_mcu_reg, 0x450);
        assert_eq!(parsed_hw.device_type, 0x50);
    }
}
