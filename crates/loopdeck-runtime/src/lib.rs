//! Local TOML configuration, runtime state machine, and Win32 built-in action execution.

pub mod actions;
pub mod config;
pub mod state;

use thiserror::Error;

pub use actions::{foreground_process_name, window_process_names, ActionExecutor, SystemActionExecutor};
pub use config::{
    action_ignores_direction, action_kind, canonical_params, write_starter_configs, ActionSpec,
    AppConfig, ButtonConfig, ConfigStore, DeviceConfig, EncoderConfig, IpcConfig, LedConfig, ScreensaverMode,
    MacroStep, PageConfig, ProfileConfig, RoundButtonBinding, RoundButtonsConfig, RuntimeConfig,
    TrayPluginAction, ValueFrom,
};
pub use state::{PluginTileOverride, RuntimeEffect, RuntimeState};

/// Errors produced when loading or validating runtime configuration.
#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("toml parse error in {path}: {source}")]
    TomlParse {
        path: std::path::PathBuf,
        source: toml::de::Error,
    },

    #[error("invalid color in config: {0}")]
    Color(#[from] loopdeck_render::RenderError),

    #[error("validation error: {0}")]
    Validation(String),
}
