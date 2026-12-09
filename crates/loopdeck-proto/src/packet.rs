//! Packet framing, transaction ID generation, opcodes, control codes, and display types.

use crate::ProtoError;

/// Fixed 3-byte packet header size: `[len, msg_type, tid]`.
pub const HEADER_LEN: usize = 3;

/// Generates monotonic non-zero transaction IDs `1..=255` matching `Loupedeck2Device/a.SendMessage`.
#[derive(Debug, Clone, Default)]
pub struct TransactionCounter {
    current: u8,
}

impl TransactionCounter {
    /// Creates a new transaction counter starting before `1`.
    pub fn new() -> Self {
        Self { current: 0 }
    }

    /// Returns the next transaction ID in `1..=255`, wrapping `255 -> 1` and skipping `0`.
    pub fn next(&mut self) -> u8 {
        self.current = if self.current == u8::MAX {
            1
        } else {
            self.current + 1
        };
        self.current
    }
}

/// Encodes a Loupedeck binary packet `[min(3 + payload.len(), 255), msg_type, tid, payload...]`.
pub fn encode_packet(msg_type: u8, tid: u8, payload: &[u8]) -> Vec<u8> {
    let total = HEADER_LEN + payload.len();
    let header_len_byte = total.min(u8::MAX as usize) as u8;
    let mut pkt = Vec::with_capacity(total);
    pkt.push(header_len_byte);
    pkt.push(msg_type);
    pkt.push(tid);
    pkt.extend_from_slice(payload);
    pkt
}

/// Computes the correlation key `(msg_type << 8) | tid` matching `Loupedeck2Device/a.GetMessageId`.
#[inline]
pub fn message_id(msg_type: u8, tid: u8) -> u16 {
    ((msg_type as u16) << 8) | (tid as u16)
}

/// Validates minimum length and optionally exact length & message type of a response packet.
pub fn validate_response(
    pkt: &[u8],
    expected_msg_type: u8,
    expected_len: Option<usize>,
) -> Result<(), ProtoError> {
    if pkt.len() < HEADER_LEN {
        return Err(ProtoError::PacketTooShort {
            expected: HEADER_LEN,
            actual: pkt.len(),
        });
    }
    if pkt[1] != expected_msg_type {
        return Err(ProtoError::UnexpectedMessageType {
            expected: expected_msg_type,
            actual: pkt[1],
        });
    }
    if let Some(len) = expected_len {
        if pkt.len() != len {
            return Err(ProtoError::InvalidPacketLength {
                expected: len,
                actual: pkt.len(),
            });
        }
    }
    Ok(())
}

/// Wire message opcodes for commands and device events.
pub struct Opcode;

impl Opcode {
    pub const SET_RGB: u8 = 0x02;
    pub const GET_SERIAL: u8 = 0x03;
    pub const GET_SELF_TEST: u8 = 0x04;
    pub const RESET_CORE: u8 = 0x06;
    pub const GET_FIRMWARE: u8 = 0x07;
    pub const SET_BACKLIGHT: u8 = 0x09;
    pub const READ_PRODUCTION: u8 = 0x0C;
    pub const GET_HW_INFO: u8 = 0x0D;
    pub const LOOPBACK: u8 = 0x0E;
    pub const DRAW_DISPLAY: u8 = 0x0F;
    pub const UPDATE_IMAGE: u8 = 0x10;
    pub const WRITE_CONFIG_REG: u8 = 0x19;
    pub const READ_CONFIG_REG: u8 = 0x1A;
    pub const VIBRATE: u8 = 0x1B;
    pub const AUTHENTICATE: u8 = 0x1C;
    pub const DRAW_MEM_IMAGE: u8 = 0x23;
    pub const UPLOAD_MEM_IMAGE: u8 = 0x24;
    pub const CLEAR_MEM_IMAGES: u8 = 0x26;
    pub const MAP_HAPTIC_BUTTONS: u8 = 0x2D;
    pub const CONFIG_HAPTICS: u8 = 0x2E;

    // Async device -> host events
    pub const EVT_BUTTON: u8 = 0x00;
    pub const EVT_ENCODER: u8 = 0x01;
    pub const EVT_TOUCH_DOWN: u8 = 0x4D;
    pub const EVT_TOUCH_UP: u8 = 0x6D;
    pub const EVT_WHEEL_DOWN: u8 = 0x52;
    pub const EVT_WHEEL_UP: u8 = 0x72;
    pub const EVT_LOG: u8 = 0x73;
    pub const EVT_MIDI: u8 = 0x74;
}

/// Hardware control identifiers (`Loupedeck2DeviceControlCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlCode {
    TouchWheel,
    LeftEncoder1,
    LeftEncoder2,
    LeftEncoder3,
    RightEncoder1,
    RightEncoder2,
    RightEncoder3,
    RoundButton1,
    RoundButton2,
    RoundButton3,
    RoundButton4,
    RoundButton5,
    RoundButton6,
    RoundButton7,
    RoundButton8,
    LeftButton1,
    LeftButton2,
    LeftButton3,
    LeftButton4,
    LeftButton5,
    LeftButton6,
    RightButton1,
    RightButton2,
    RightButton3,
    RightButton4,
    RightButton5,
    RightButton6,
    PadButton(u8),
    TouchPanel,
    Unknown(u8),
}

impl ControlCode {
    /// Decodes a wire `controlCode` byte into [`ControlCode`].
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::TouchWheel,
            1 => Self::LeftEncoder1,
            2 => Self::LeftEncoder2,
            3 => Self::LeftEncoder3,
            4 => Self::RightEncoder1,
            5 => Self::RightEncoder2,
            6 => Self::RightEncoder3,
            7 => Self::RoundButton1,
            8 => Self::RoundButton2,
            9 => Self::RoundButton3,
            10 => Self::RoundButton4,
            11 => Self::RoundButton5,
            12 => Self::RoundButton6,
            13 => Self::RoundButton7,
            14 => Self::RoundButton8,
            15 => Self::LeftButton1,
            16 => Self::LeftButton2,
            17 => Self::LeftButton3,
            18 => Self::LeftButton4,
            19 => Self::LeftButton5,
            20 => Self::LeftButton6,
            21 => Self::RightButton1,
            22 => Self::RightButton2,
            23 => Self::RightButton3,
            24 => Self::RightButton4,
            25 => Self::RightButton5,
            26 => Self::RightButton6,
            27..=41 => Self::PadButton(v - 26),
            255 => Self::TouchPanel,
            other => Self::Unknown(other),
        }
    }

    /// Converts this [`ControlCode`] back into its wire byte.
    pub fn to_u8(self) -> u8 {
        match self {
            Self::TouchWheel => 0,
            Self::LeftEncoder1 => 1,
            Self::LeftEncoder2 => 2,
            Self::LeftEncoder3 => 3,
            Self::RightEncoder1 => 4,
            Self::RightEncoder2 => 5,
            Self::RightEncoder3 => 6,
            Self::RoundButton1 => 7,
            Self::RoundButton2 => 8,
            Self::RoundButton3 => 9,
            Self::RoundButton4 => 10,
            Self::RoundButton5 => 11,
            Self::RoundButton6 => 12,
            Self::RoundButton7 => 13,
            Self::RoundButton8 => 14,
            Self::LeftButton1 => 15,
            Self::LeftButton2 => 16,
            Self::LeftButton3 => 17,
            Self::LeftButton4 => 18,
            Self::LeftButton5 => 19,
            Self::LeftButton6 => 20,
            Self::RightButton1 => 21,
            Self::RightButton2 => 22,
            Self::RightButton3 => 23,
            Self::RightButton4 => 24,
            Self::RightButton5 => 25,
            Self::RightButton6 => 26,
            Self::PadButton(n) => 26 + n,
            Self::TouchPanel => 255,
            Self::Unknown(other) => other,
        }
    }
}

/// Target display identifier (`Loupedeck2DeviceDisplayType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DisplayType {
    None = 0,
    TouchDirect888 = b'8',
    Touch = b'A',
    TouchCompressed = b'C',
    WheelCompressed = b'D',
    Left = b'L',
    TouchDirect = b'M',
    WheelDirect = b'O',
    Right = b'R',
    Wheel = b'W',
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tid_counter_wraps_skipping_zero() {
        let mut c = TransactionCounter::new();
        assert_eq!(c.next(), 1);
        assert_eq!(c.next(), 2);
        for _ in 0..253 {
            c.next();
        }
        assert_eq!(c.current, 255);
        assert_eq!(c.next(), 1);
    }

    #[test]
    fn encode_packet_clamps_length_byte_at_255() {
        let short = encode_packet(Opcode::LOOPBACK, 5, &[1, 2]);
        assert_eq!(short, vec![5, 0x0E, 5, 1, 2]);

        let long = encode_packet(Opcode::UPDATE_IMAGE, 9, &vec![0u8; 300]);
        assert_eq!(long.len(), 303);
        assert_eq!(long[0], 255);
        assert_eq!(long[1], Opcode::UPDATE_IMAGE);
        assert_eq!(long[2], 9);
    }

    #[test]
    fn control_code_roundtrip() {
        for v in [0u8, 1, 4, 7, 10, 15, 21, 27, 41, 255, 200] {
            assert_eq!(ControlCode::from_u8(v).to_u8(), v);
        }
    }
}
