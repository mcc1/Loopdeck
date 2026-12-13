//! Pure, zero-I/O protocol types and codecs for Loupedeck Live S (`Loupedeck50`).

pub mod commands;
pub mod events;
pub mod image;
pub mod packet;
pub mod ws;

use thiserror::Error;

pub use commands::{
    build_authenticate, build_draw_display, build_get_firmware, build_get_hardware_info,
    build_get_self_test, build_get_serial, build_loopback, build_map_haptic_buttons_live_s,
    build_read_config_reg, build_set_backlight, build_set_rgb, build_update_image, build_vibrate,
    parse_firmware_response, parse_hardware_info, parse_self_test, parse_serial_response,
    verify_auth_md5, FirmwareVersions, HardwareInfo, SelfTestReport,
};
pub use events::{is_async_event, live_s_touch_slot, parse_event, DeviceEvent, TouchKind};
pub use image::{
    encode_solid_rgb565, encode_solid_rgb888, live_s_slot_rect, rgb_to_rgb565_u16, LIVE_S_COLS,
    LIVE_S_HEIGHT, LIVE_S_ROWS, LIVE_S_TILE_SIZE, LIVE_S_WIDTH, LIVE_S_X_OFFSET,
};
pub use packet::{
    encode_packet, message_id, ControlCode, DisplayType, Opcode, TransactionCounter, HEADER_LEN,
};
pub use ws::{
    encode_ws_binary_frame, encode_ws_pong_frame, find_http_header_end, WsDecoder, WsFrame,
    WS_UPGRADE_REQUEST,
};

/// Errors produced while encoding or decoding Loupedeck wire protocol frames and packets.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ProtoError {
    #[error("websocket decoder buffer overflow (capacity {max_bytes}, attempted {attempted})")]
    WsBufferOverflow { max_bytes: usize, attempted: usize },

    #[error("websocket closed by the peer")]
    WsClosed,

    #[error("unsupported websocket opcode 0x{0:02x}")]
    UnsupportedWsOpcode(u8),

    #[error("packet too short: expected at least {expected} bytes, got {actual}")]
    PacketTooShort { expected: usize, actual: usize },

    #[error("unexpected packet length: expected {expected} bytes, got {actual}")]
    InvalidPacketLength { expected: usize, actual: usize },

    #[error("unexpected message type: expected 0x{expected:02x}, got 0x{actual:02x}")]
    UnexpectedMessageType { expected: u8, actual: u8 },

    #[error("invalid utf-8 payload: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),
}
