//! Serial discovery, WebSocket-over-Serial handshake, and transaction/event demuxing for Loupedeck Live S.

pub mod discovery;
pub mod transport;

use thiserror::Error;

pub use discovery::{
    discover_ports, is_supported_usb_ids, DiscoveredPort, PID_LIVE_S, PID_RAZER_1, PID_RAZER_2,
    VID_LOUPEDECK, VID_RAZER,
};
pub use transport::{LiveSConnection, OpenOptions, RawEvent};

/// Errors produced by device discovery, serial transport, or protocol framing.
#[derive(Debug, Error)]
pub enum DeviceError {
    #[error("serial port error: {0}")]
    Serial(#[from] serialport::Error),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("protocol error: {0}")]
    Proto(#[from] loopdeck_proto::ProtoError),

    #[error("websocket upgrade timed out after {0:?}")]
    UpgradeTimeout(std::time::Duration),

    #[error("websocket upgrade response invalid or incomplete")]
    UpgradeFailed,

    #[error("response timeout for msg_type=0x{msg_type:02x} tid={tid} after {timeout:?}")]
    ResponseTimeout {
        msg_type: u8,
        tid: u8,
        timeout: std::time::Duration,
    },

    #[error("reader thread disconnected unexpectedly")]
    Disconnected,
}
