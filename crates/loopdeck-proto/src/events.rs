//! Device-to-host asynchronous event parsing and Live S touch grid mapping.

use crate::packet::{ControlCode, Opcode, HEADER_LEN};
use crate::ProtoError;

/// Whether a touch event represents contact/move (`Down`) or release (`Up`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchKind {
    Down,
    Up,
}

/// Decoded asynchronous input or diagnostic event from a Loupedeck device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceEvent {
    Button {
        control: ControlCode,
        pressed: bool,
    },
    Encoder {
        control: ControlCode,
        delta: i8,
    },
    Touch {
        kind: TouchKind,
        touch_id: u8,
        x: u16,
        y: u16,
        slot: Option<u8>,
        raw_x: u16,
        raw_y: u16,
    },
    Log(String),
    Midi(Vec<u8>),
    Unknown {
        msg_type: u8,
        tid: u8,
        payload: Vec<u8>,
    },
}

/// Returns true if `pkt` should be routed to the asynchronous event stream rather than a command waiter.
pub fn is_async_event(pkt: &[u8]) -> bool {
    if pkt.len() < HEADER_LEN {
        return false;
    }
    pkt[2] == 0
}

/// Maps Live S screen coordinates `(x, y)` to a `0..=14` touch button slot index.
pub fn live_s_touch_slot(x: u16, y: u16) -> Option<u8> {
    if x < 15 || x >= 465 || y >= 270 {
        return None;
    }
    let col = (x - 15) / 90;
    let row = y / 90;
    let idx = row * 5 + col;
    if idx < 15 {
        Some(idx as u8)
    } else {
        None
    }
}

/// Parses an asynchronous device event packet.
pub fn parse_event(pkt: &[u8]) -> Result<DeviceEvent, ProtoError> {
    if pkt.len() < HEADER_LEN {
        return Err(ProtoError::PacketTooShort {
            expected: HEADER_LEN,
            actual: pkt.len(),
        });
    }

    match pkt[1] {
        Opcode::EVT_BUTTON => {
            if pkt.len() != 5 {
                return Err(ProtoError::InvalidPacketLength {
                    expected: 5,
                    actual: pkt.len(),
                });
            }
            Ok(DeviceEvent::Button {
                control: ControlCode::from_u8(pkt[3]),
                pressed: pkt[4] == 0,
            })
        }
        Opcode::EVT_ENCODER => {
            if pkt.len() != 5 {
                return Err(ProtoError::InvalidPacketLength {
                    expected: 5,
                    actual: pkt.len(),
                });
            }
            Ok(DeviceEvent::Encoder {
                control: ControlCode::from_u8(pkt[3]),
                delta: if pkt[4] == 1 { 1 } else { -1 },
            })
        }
        Opcode::EVT_TOUCH_DOWN | Opcode::EVT_TOUCH_UP => {
            if pkt.len() != 9 {
                return Err(ProtoError::InvalidPacketLength {
                    expected: 9,
                    actual: pkt.len(),
                });
            }
            let raw_x = u16::from_be_bytes([pkt[4], pkt[5]]);
            let raw_y = u16::from_be_bytes([pkt[6], pkt[7]]);
            let x = raw_x.min(479);
            let y = raw_y.saturating_sub(1).min(269);
            let kind = if pkt[1] == Opcode::EVT_TOUCH_DOWN {
                TouchKind::Down
            } else {
                TouchKind::Up
            };
            Ok(DeviceEvent::Touch {
                kind,
                touch_id: pkt[3],
                x,
                y,
                slot: live_s_touch_slot(x, y),
                raw_x,
                raw_y,
            })
        }
        Opcode::EVT_LOG => Ok(DeviceEvent::Log(
            String::from_utf8_lossy(&pkt[HEADER_LEN..]).into_owned(),
        )),
        Opcode::EVT_MIDI => Ok(DeviceEvent::Midi(pkt[HEADER_LEN..].to_vec())),
        other => Ok(DeviceEvent::Unknown {
            msg_type: other,
            tid: pkt[2],
            payload: pkt[HEADER_LEN..].to_vec(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_button_and_encoder_events() {
        let btn_down = [5, Opcode::EVT_BUTTON, 0, 7, 0];
        assert!(is_async_event(&btn_down));
        assert_eq!(
            parse_event(&btn_down).unwrap(),
            DeviceEvent::Button {
                control: ControlCode::RoundButton1,
                pressed: true
            }
        );

        let btn_up = [5, Opcode::EVT_BUTTON, 0, 10, 1];
        assert_eq!(
            parse_event(&btn_up).unwrap(),
            DeviceEvent::Button {
                control: ControlCode::RoundButton4,
                pressed: false
            }
        );

        let enc_cw = [5, Opcode::EVT_ENCODER, 0, 1, 1];
        assert_eq!(
            parse_event(&enc_cw).unwrap(),
            DeviceEvent::Encoder {
                control: ControlCode::LeftEncoder1,
                delta: 1
            }
        );

        let enc_ccw = [5, Opcode::EVT_ENCODER, 0, 4, 255];
        assert_eq!(
            parse_event(&enc_ccw).unwrap(),
            DeviceEvent::Encoder {
                control: ControlCode::RightEncoder1,
                delta: -1
            }
        );
    }

    #[test]
    fn touch_coordinates_y_minus_one_and_grid_slots() {
        // raw_x=15, raw_y=1 -> x=15, y=0 -> slot 0
        let ev0 = [
            9,
            Opcode::EVT_TOUCH_DOWN,
            0,
            1,
            0,
            15,
            0,
            1,
            255,
        ];
        assert_eq!(
            parse_event(&ev0).unwrap(),
            DeviceEvent::Touch {
                kind: TouchKind::Down,
                touch_id: 1,
                x: 15,
                y: 0,
                slot: Some(0),
                raw_x: 15,
                raw_y: 1,
            }
        );

        // raw_x=464, raw_y=270 -> x=464, y=269 -> slot 14
        let ev14 = [
            9,
            Opcode::EVT_TOUCH_UP,
            0,
            2,
            (464u16 >> 8) as u8,
            (464u16 & 0xFF) as u8,
            (270u16 >> 8) as u8,
            (270u16 & 0xFF) as u8,
            0,
        ];
        assert_eq!(
            parse_event(&ev14).unwrap(),
            DeviceEvent::Touch {
                kind: TouchKind::Up,
                touch_id: 2,
                x: 464,
                y: 269,
                slot: Some(14),
                raw_x: 464,
                raw_y: 270,
            }
        );

        // Margins outside active keys
        assert_eq!(live_s_touch_slot(14, 45), None);
        assert_eq!(live_s_touch_slot(465, 45), None);
    }
}
