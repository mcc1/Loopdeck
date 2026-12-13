//! Chrome / VS Code bridge for Loopdeck: a normal Loopdeck plugin that also hosts a
//! loopback-only, token-authenticated WebSocket server for the two companion extensions.

pub mod logic;
pub mod hub;
pub mod plugin;
pub mod server;
pub mod token;

/// Default bridge port; override with `--port N` (plugin.toml `command`) or `LOOPDECK_APPBRIDGE_PORT`.
pub const DEFAULT_PORT: u16 = 47821;
