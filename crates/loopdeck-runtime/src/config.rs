//! TOML configuration schema, loader, validator, and starter template generator.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use loopdeck_render::{parse_hex_color, Rgb, TileSpec};
use serde::Deserialize;

use crate::actions::keys::{parse_modifiers, virtual_key_from_name};
use crate::actions::text_ops::ClipboardOp;
use crate::actions::win32_audio::is_wav_path;
use crate::actions::win32_input::parse_mouse_button;
use crate::actions::win32_sys::check_open_uri;
use crate::RuntimeError;

/// Top-level `config.toml` structure.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub device: DeviceConfig,
    pub runtime: RuntimeConfig,
    pub ipc: IpcConfig,
}

fn default_ipc_enabled() -> bool {
    true
}

fn default_ipc_listen() -> String {
    "127.0.0.1:0".to_owned()
}

fn default_plugins_dir() -> PathBuf {
    PathBuf::from("plugins")
}

/// Local WebSocket JSON-RPC 2.0 plugin server configuration (`Choice A`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct IpcConfig {
    #[serde(default = "default_ipc_enabled")]
    pub enabled: bool,
    #[serde(default = "default_ipc_listen")]
    pub listen: String,
    #[serde(default = "default_plugins_dir")]
    pub plugins_dir: PathBuf,
    pub tray_actions: Vec<TrayPluginAction>,
}

/// An optional tray command routed to a local plugin.
#[derive(Debug, Clone, Deserialize)]
pub struct TrayPluginAction {
    pub label: String,
    pub plugin: String,
    pub action: String,
}

impl Default for IpcConfig {
    fn default() -> Self {
        Self {
            enabled: default_ipc_enabled(),
            listen: default_ipc_listen(),
            plugins_dir: default_plugins_dir(),
            tray_actions: Vec::new(),
        }
    }
}

/// What the panel and LEDs do once `screensaver_timeout_sec` of inactivity has passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreensaverMode {
    /// Backlight off, black screen, LEDs off (the original behaviour).
    #[default]
    Blank,
    /// Stars flying outward from the centre, backlight dimmed.
    Starfield,
    /// Conway's Game of Life, backlight dimmed.
    Life,
    /// Christmas scene with falling snow, backlight dimmed.
    Snow,
    /// Screen off, round-button LEDs cycle through hues.
    LedRainbow,
}

/// Smallest accepted `screensaver_interval_ms` (not the frame time of snow).
pub const MIN_SCREENSAVER_INTERVAL_MS: u64 = 250;

/// Time between two frames of the snow. Writing one takes 21 ms on a Live S.
pub const SNOW_FRAME_MS: u64 = 50;

/// Hardware connection, brightness, font, and idle screen timeout configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    pub port: String,
    pub brightness: u8,
    pub screensaver_timeout_sec: u64,
    /// `blank` (default), `starfield`, `life`, `snow` or `led_rainbow`.
    pub screensaver_mode: ScreensaverMode,
    /// Milliseconds between animation frames (min 250). Frames are dropped, never queued.
    pub screensaver_interval_ms: u64,
    /// Backlight level `0..=10` while `starfield`, `life` or `snow` runs.
    pub screensaver_dim_level: u8,
    pub reconnect_interval_ms: u64,
    pub font_path: Option<PathBuf>,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            port: "auto".to_owned(),
            brightness: 7,
            screensaver_timeout_sec: 300,
            screensaver_mode: ScreensaverMode::Blank,
            screensaver_interval_ms: 1_000,
            screensaver_dim_level: 2,
            reconnect_interval_ms: 2_000,
            font_path: None,
        }
    }
}

impl DeviceConfig {
    /// Effective frame interval, never below [`MIN_SCREENSAVER_INTERVAL_MS`]. Snow always
    /// runs smoothly; there the setting changes [`Self::snow_speed`].
    pub fn screensaver_interval(&self) -> std::time::Duration {
        std::time::Duration::from_millis(match self.screensaver_mode {
            ScreensaverMode::Snow => SNOW_FRAME_MS,
            _ => self.screensaver_interval_ms.max(MIN_SCREENSAVER_INTERVAL_MS),
        })
    }

    /// How fast the snow falls: 0.6 at 1000 ms, 1 at 500 ms, 1.7 at 250 ms.
    pub fn snow_speed(&self) -> f32 {
        let interval = self.screensaver_interval_ms.max(MIN_SCREENSAVER_INTERVAL_MS);
        (500.0 / interval as f32).powf(0.75)
    }
}

/// Profile selection, gesture threshold, and profile directory configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    pub default_profile: String,
    pub follow_active_app: bool,
    pub long_press_ms: u64,
    pub swipe_threshold_px: u16,
    pub profiles_dir: PathBuf,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            default_profile: "default".to_owned(),
            follow_active_app: true,
            long_press_ms: 450,
            swipe_threshold_px: 45,
            profiles_dir: PathBuf::from("profiles"),
        }
    }
}

/// LED colors for the 4 physical round buttons (`RoundButton1..4` / `0x07..0x0a`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LedConfig {
    pub round1: String,
    pub round2: String,
    pub round3: String,
    pub round4: String,
}

impl Default for LedConfig {
    fn default() -> Self {
        Self {
            round1: "#FFFFFF".to_owned(),
            round2: "#00AAFF".to_owned(),
            round3: "#00FF88".to_owned(),
            round4: "#FFAA00".to_owned(),
        }
    }
}

/// Optional short/long press action binding for a physical round button.
#[derive(Debug, Clone, Deserialize)]
pub struct RoundButtonBinding {
    pub action: Option<ActionSpec>,
    pub long_press_action: Option<ActionSpec>,
}

/// Physical round button overrides (`round1` = left key, `round2..4` = right top-to-bottom keys).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RoundButtonsConfig {
    pub round1: Option<RoundButtonBinding>,
    pub round2: Option<RoundButtonBinding>,
    pub round3: Option<RoundButtonBinding>,
    pub round4: Option<RoundButtonBinding>,
}

/// Rotary dial binding (`index = 0` for `LeftEncoder1`, `index = 1` for `LeftEncoder2`).
#[derive(Debug, Clone, Deserialize)]
pub struct EncoderConfig {
    pub index: u8,
    pub on_rotate: Option<ActionSpec>,
    pub on_rotate_cw: Option<ActionSpec>,
    pub on_rotate_ccw: Option<ActionSpec>,
    pub on_press: Option<ActionSpec>,
}

/// Single touch button slot inside a page or folder (`slot = 0..15`).
#[derive(Debug, Clone, Deserialize)]
pub struct ButtonConfig {
    pub slot: u8,
    #[serde(default)]
    pub label: String,
    pub sublabel: Option<String>,
    pub bg: Option<String>,
    pub fg: Option<String>,
    pub accent: Option<String>,
    pub icon: Option<PathBuf>,
    pub badge: Option<String>,
    pub action: Option<ActionSpec>,
    pub long_press_action: Option<ActionSpec>,
    /// Shows the latest `adjustment.value` text of a plugin adjustment as this tile's sublabel.
    pub value_from: Option<ValueFrom>,
}

impl ButtonConfig {
    /// The tile as the profile describes it, before any plugin content.
    pub fn tile_spec(&self) -> TileSpec {
        let color = |c: &Option<String>| c.as_deref().and_then(|c| parse_hex_color(c).ok());
        TileSpec {
            label: self.label.clone(),
            sublabel: self.sublabel.clone(),
            bg: color(&self.bg).unwrap_or(Rgb::new(22, 26, 34)),
            fg: color(&self.fg).unwrap_or(Rgb::WHITE),
            accent: color(&self.accent),
            icon_path: self.icon.clone(),
            icon_bytes: None,
            pressed: false,
            badge: self.badge.clone(),
        }
    }
}

/// Source of a live sublabel: the `adjustment.value` a plugin last reported for
/// (`plugin`, `adjustment`, `params`).
#[derive(Debug, Clone, Deserialize)]
pub struct ValueFrom {
    pub plugin: String,
    pub adjustment: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

/// A named page or folder of 3x5 touch tiles.
#[derive(Debug, Clone, Deserialize)]
pub struct PageConfig {
    pub id: String,
    #[serde(default)]
    pub title: String,
    /// Runs when a finger swipes left on this page, instead of showing the next page.
    #[serde(default)]
    pub on_swipe_left: Option<ActionSpec>,
    /// Runs when a finger swipes right on this page, instead of showing the previous page.
    #[serde(default)]
    pub on_swipe_right: Option<ActionSpec>,
    #[serde(default)]
    pub buttons: Vec<ButtonConfig>,
}

/// Complete profile file (`profiles/*.toml`).
#[derive(Debug, Clone, Deserialize)]
pub struct ProfileConfig {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub process_names: Vec<String>,
    #[serde(default)]
    pub leds: LedConfig,
    #[serde(default)]
    pub round_buttons: RoundButtonsConfig,
    #[serde(default)]
    pub encoders: Vec<EncoderConfig>,
    #[serde(default)]
    pub pages: Vec<PageConfig>,
    #[serde(default)]
    pub folders: Vec<PageConfig>,
}

/// Macro step: either a delay in milliseconds or a nested action.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum MacroStep {
    Delay { delay_ms: u64 },
    Action(ActionSpec),
}

fn default_hold_ms() -> u64 {
    100
}

/// Upper bound for `builtin.key.hold` `duration_ms`.
pub const MAX_KEY_HOLD_MS: u64 = 5_000;

fn default_click_count() -> u8 {
    1
}

/// Action definitions shared between buttons, encoders, round buttons, and macros.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind")]
pub enum ActionSpec {
    #[serde(rename = "builtin.key.shortcut")]
    KeyShortcut { keys: Vec<String> },

    #[serde(rename = "builtin.key.tap")]
    KeyTap { key: String },

    /// Presses `key`, waits `duration_ms` (default 100, max 5000), then releases it.
    #[serde(rename = "builtin.key.hold")]
    KeyHold {
        key: String,
        #[serde(default = "default_hold_ms")]
        duration_ms: u64,
    },

    /// Types `text` after expanding `%date%`-style variables; `via_clipboard` pastes with Ctrl+V.
    #[serde(rename = "builtin.key.text")]
    KeyText {
        text: String,
        #[serde(default)]
        via_clipboard: bool,
    },

    #[serde(rename = "builtin.mouse.click")]
    MouseClick {
        button: String,
        /// Clicks per activation, `1..=3`.
        #[serde(default = "default_click_count")]
        count: u8,
        #[serde(default)]
        modifiers: Vec<String>,
    },

    #[serde(rename = "builtin.mouse.wheel")]
    MouseWheel {
        delta: i32,
        #[serde(default)]
        horizontal: bool,
        #[serde(default)]
        modifiers: Vec<String>,
    },

    /// Relative pointer move; scaled by the signed detent count when bound to a dial.
    #[serde(rename = "builtin.mouse.move")]
    MouseMove { dx: i32, dy: i32 },

    #[serde(rename = "builtin.clipboard.transform")]
    ClipboardTransform { op: ClipboardOp },

    #[serde(rename = "builtin.audio.volume_step")]
    AudioVolumeStep { step: f32 },

    #[serde(rename = "builtin.audio.toggle_mute")]
    AudioToggleMute,

    #[serde(rename = "builtin.audio.input_volume_step")]
    AudioInputVolumeStep { delta: f32 },

    #[serde(rename = "builtin.audio.input_toggle_mute")]
    AudioInputToggleMute,

    /// Plays a `.wav` file asynchronously.
    #[serde(rename = "builtin.audio.play_sound")]
    AudioPlaySound { path: String },

    #[serde(rename = "builtin.audio.app_volume_step")]
    AudioAppVolumeStep {
        process: Option<String>,
        step: f32,
    },

    #[serde(rename = "builtin.audio.app_mute")]
    AudioAppMute { process: Option<String> },

    #[serde(rename = "builtin.sys.launch")]
    SysLaunch {
        program: String,
        #[serde(default)]
        args: Vec<String>,
        cwd: Option<String>,
        /// Focus an already running instance (visible top-level window of the same executable)
        /// instead of starting another one.
        #[serde(default)]
        activate_if_running: bool,
    },

    #[serde(rename = "builtin.sys.open_url")]
    SysOpenUrl { url: String },

    #[serde(rename = "builtin.sys.open_path")]
    SysOpenPath { path: String },

    /// Opens an allow-listed URI: `ms-settings:`, `ms-screenclip:`, `shell:`, `calculator:`.
    #[serde(rename = "builtin.sys.open_uri")]
    SysOpenUri { uri: String },

    #[serde(rename = "builtin.sys.lock_workstation")]
    SysLockWorkstation,

    /// Focuses the first visible window of `process` (exe name) whose title contains
    /// `title_contains`.
    #[serde(rename = "builtin.sys.focus_window")]
    SysFocusWindow {
        process: String,
        title_contains: Option<String>,
    },

    #[serde(rename = "builtin.macro")]
    Macro { steps: Vec<MacroStep> },

    #[serde(rename = "internal.page.next")]
    InternalPageNext,

    #[serde(rename = "internal.page.prev")]
    InternalPagePrev,

    #[serde(rename = "internal.page.goto")]
    InternalPageGoto { page: String },

    #[serde(rename = "internal.folder.open")]
    InternalFolderOpen { folder: String },

    #[serde(rename = "internal.folder.back")]
    InternalFolderBack,

    #[serde(rename = "internal.profile.switch")]
    InternalProfileSwitch { profile: String },

    /// Goes `delta` profiles on in [`ConfigStore::profile_order`], around at the ends.
    #[serde(rename = "internal.profile.step")]
    InternalProfileStep { delta: i8 },

    #[serde(rename = "internal.profile.toggle_lock")]
    InternalProfileToggleLock,

    #[serde(rename = "internal.brightness.step")]
    InternalBrightnessStep { delta: i8 },

    #[serde(rename = "internal.sleep")]
    InternalSleep,

    /// Flips automatic profile switching by foreground app (runtime only, config untouched).
    #[serde(rename = "internal.follow_app.toggle")]
    InternalFollowAppToggle,

    #[serde(rename = "internal.follow_app.set")]
    InternalFollowAppSet { enabled: bool },

    /// Stops and restarts a plugin's child process and clears its faulted state.
    #[serde(rename = "internal.plugin.restart")]
    InternalPluginRestart { plugin: String },

    #[serde(rename = "plugin.action")]
    PluginAction {
        plugin: String,
        action: String,
        #[serde(default)]
        params: serde_json::Value,
    },

    #[serde(rename = "plugin.adjustment")]
    PluginAdjustment {
        plugin: String,
        adjustment: String,
        #[serde(default)]
        params: serde_json::Value,
    },
}

/// Validated, in-memory store holding `config.toml` and all loaded profiles.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    pub config_dir: PathBuf,
    pub app: AppConfig,
    pub profiles: HashMap<String, ProfileConfig>,
}

impl ConfigStore {
    /// Loads and validates `config.toml` plus every `*.toml` inside `profiles_dir`.
    pub fn load(config_path: &Path) -> Result<Self, RuntimeError> {
        let raw_app = std::fs::read_to_string(config_path)?;
        let mut profiles = Vec::new();
        for path in Self::profile_paths(config_path, &raw_app)? {
            let raw = std::fs::read_to_string(&path)?;
            profiles.push((path, raw));
        }
        Self::from_sources(config_path, &raw_app, &profiles)
    }

    /// The `*.toml` files in the `profiles_dir` that `raw_app` (the text of `config.toml`) names.
    pub fn profile_paths(config_path: &Path, raw_app: &str) -> Result<Vec<PathBuf>, RuntimeError> {
        let app = parse_app(config_path, raw_app)?;
        let profiles_dir = resolve_rel(&config_dir_of(config_path), &app.runtime.profiles_dir);
        if !profiles_dir.is_dir() {
            return Err(RuntimeError::Validation(format!(
                "profiles directory does not exist: {}",
                profiles_dir.display()
            )));
        }
        let mut paths = Vec::new();
        for entry in std::fs::read_dir(&profiles_dir)? {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                paths.push(path);
            }
        }
        paths.sort();
        Ok(paths)
    }

    /// Like [`ConfigStore::load`] for texts that need not be on disk yet.
    pub fn from_sources(
        config_path: &Path,
        raw_app: &str,
        raw_profiles: &[(PathBuf, String)],
    ) -> Result<Self, RuntimeError> {
        let mut app = parse_app(config_path, raw_app)?;
        let config_dir = config_dir_of(config_path);
        if let Some(font) = app.device.font_path.take() {
            app.device.font_path = Some(resolve_rel(&config_dir, &font));
        }
        app.ipc.plugins_dir = resolve_rel(&config_dir, &app.ipc.plugins_dir);
        let profiles_dir = resolve_rel(&config_dir, &app.runtime.profiles_dir);

        let mut profiles = HashMap::new();
        for (path, raw_prof) in raw_profiles {
            let mut profile: ProfileConfig =
                toml::from_str(raw_prof).map_err(|source| RuntimeError::TomlParse {
                    path: path.clone(),
                    source,
                })?;
            resolve_profile_paths(&config_dir, &mut profile);
            validate_profile(&profile)?;
            if profiles.insert(profile.name.clone(), profile).is_some() {
                return Err(RuntimeError::Validation(format!(
                    "duplicate profile name found while loading {}",
                    path.display()
                )));
            }
        }

        for profile in profiles.values() {
            for action in profile_actions(profile) {
                if let ActionSpec::InternalProfileSwitch { profile: target } = action {
                    if !profiles.contains_key(target) {
                        return Err(RuntimeError::Validation(format!(
                            "profile '{}' switches to unknown profile '{target}'",
                            profile.name
                        )));
                    }
                }
            }
        }

        if !profiles.contains_key(&app.runtime.default_profile) {
            return Err(RuntimeError::Validation(format!(
                "default_profile '{}' not found in {}",
                app.runtime.default_profile,
                profiles_dir.display()
            )));
        }

        Ok(Self {
            config_dir,
            app,
            profiles,
        })
    }

    /// The default profile first, then the others by name.
    pub fn profile_order(&self) -> Vec<&str> {
        let default = self.app.runtime.default_profile.as_str();
        let mut names: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
        names.sort_by_key(|name| (*name != default, *name));
        names
    }

    /// Finds the first profile matching foreground `process_name` (case-insensitive).
    pub fn find_profile_for_process(&self, process_name: &str) -> Option<&str> {
        let mut names: Vec<&String> = self.profiles.keys().collect();
        names.sort();
        for name in names {
            let prof = &self.profiles[name];
            if prof
                .process_names
                .iter()
                .any(|p| p.eq_ignore_ascii_case(process_name))
            {
                return Some(prof.name.as_str());
            }
        }
        None
    }

    /// Plugin ids targeted by `internal.plugin.restart` anywhere in the loaded profiles.
    pub fn plugin_restart_ids(&self) -> std::collections::BTreeSet<String> {
        let mut ids = std::collections::BTreeSet::new();
        for profile in self.profiles.values() {
            for action in profile_actions(profile) {
                if let ActionSpec::InternalPluginRestart { plugin } = action {
                    ids.insert(plugin.clone());
                }
            }
        }
        ids
    }

    /// Non-fatal configuration problems that `validate` and hot reload log as warnings.
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        let dev = &self.app.device;
        if dev.screensaver_interval_ms < MIN_SCREENSAVER_INTERVAL_MS {
            out.push(format!(
                "[device] screensaver_interval_ms = {} is below the minimum; {} ms is used",
                dev.screensaver_interval_ms, MIN_SCREENSAVER_INTERVAL_MS
            ));
        }
        if dev.screensaver_dim_level > 10 {
            out.push(format!(
                "[device] screensaver_dim_level = {} is above 10; 10 is used",
                dev.screensaver_dim_level
            ));
        }
        let mut names: Vec<&String> = self.profiles.keys().collect();
        names.sort();
        for name in names {
            let profile = &self.profiles[name];
            for enc in &profile.encoders {
                if let Some(action) = &enc.on_rotate {
                    if action_ignores_direction(action) {
                        out.push(format!(
                            "profile '{name}' encoder {} on_rotate is bound to {}, which ignores the \
                             rotation direction (counter-clockwise repeats the same action); use \
                             on_rotate_cw / on_rotate_ccw for direction-aware behaviour",
                            enc.index,
                            action_kind(action)
                        ));
                    }
                }
            }
        }
        out
    }

    /// Describes profile and tray references to `plugin_id` actions or adjustments that the plugin
    /// did not register (`registered_actions` / `registered_adjustments`). Sorted and de-duplicated.
    pub fn plugin_ref_problems(
        &self,
        plugin_id: &str,
        registered_actions: &[String],
        registered_adjustments: &[String],
    ) -> Vec<String> {
        let has_action = |a: &str| registered_actions.iter().any(|r| r == a);
        let has_adjustment = |a: &str| registered_adjustments.iter().any(|r| r == a);
        let mut out = Vec::new();
        for profile in self.profiles.values() {
            for action in profile_actions(profile) {
                match action {
                    ActionSpec::PluginAction { plugin, action, .. }
                        if plugin == plugin_id && !has_action(action) =>
                    {
                        out.push(format!(
                            "profile '{}' uses plugin.action '{plugin_id}/{action}' which the plugin did not register",
                            profile.name
                        ));
                    }
                    ActionSpec::PluginAdjustment {
                        plugin, adjustment, ..
                    } if plugin == plugin_id && !has_adjustment(adjustment) => {
                        out.push(format!(
                            "profile '{}' uses plugin.adjustment '{plugin_id}/{adjustment}' which the plugin did not register",
                            profile.name
                        ));
                    }
                    _ => {}
                }
            }
            for page in profile.pages.iter().chain(profile.folders.iter()) {
                for btn in &page.buttons {
                    if let Some(vf) = &btn.value_from {
                        if vf.plugin == plugin_id && !has_adjustment(&vf.adjustment) {
                            out.push(format!(
                                "profile '{}' value_from uses adjustment '{plugin_id}/{}' which the plugin did not register",
                                profile.name, vf.adjustment
                            ));
                        }
                    }
                }
            }
        }
        for entry in &self.app.ipc.tray_actions {
            if entry.plugin == plugin_id && !has_action(&entry.action) {
                out.push(format!(
                    "tray action '{}' targets '{plugin_id}/{}' which the plugin did not register",
                    entry.label, entry.action
                ));
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

/// Canonical text of plugin `params` used to key per-button state: object keys are sorted
/// recursively and `null` equals `{}`, so TOML and JSON spellings of the same params match.
pub fn canonical_params(params: &serde_json::Value) -> String {
    fn write(v: &serde_json::Value, out: &mut String) {
        match v {
            serde_json::Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push('{');
                for (i, k) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::Value::String(k.clone()).to_string());
                    out.push(':');
                    write(&map[k], out);
                }
                out.push('}');
            }
            serde_json::Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    if params.is_null() {
        out.push_str("{}");
    } else {
        write(params, &mut out);
    }
    out
}

/// True when rotating the dial the other way would do exactly the same thing: the executor only
/// scales by the signed detent count for volume, wheel, move, brightness and plugin adjustments.
pub fn action_ignores_direction(action: &ActionSpec) -> bool {
    !matches!(
        action,
        ActionSpec::AudioVolumeStep { .. }
            | ActionSpec::AudioInputVolumeStep { .. }
            | ActionSpec::AudioAppVolumeStep { .. }
            | ActionSpec::MouseWheel { .. }
            | ActionSpec::MouseMove { .. }
            | ActionSpec::InternalBrightnessStep { .. }
            | ActionSpec::InternalProfileStep { .. }
            | ActionSpec::PluginAdjustment { .. }
    )
}

/// The TOML `kind` string of `action`.
pub fn action_kind(action: &ActionSpec) -> &'static str {
    match action {
        ActionSpec::KeyShortcut { .. } => "builtin.key.shortcut",
        ActionSpec::KeyTap { .. } => "builtin.key.tap",
        ActionSpec::KeyHold { .. } => "builtin.key.hold",
        ActionSpec::KeyText { .. } => "builtin.key.text",
        ActionSpec::MouseClick { .. } => "builtin.mouse.click",
        ActionSpec::MouseWheel { .. } => "builtin.mouse.wheel",
        ActionSpec::MouseMove { .. } => "builtin.mouse.move",
        ActionSpec::ClipboardTransform { .. } => "builtin.clipboard.transform",
        ActionSpec::AudioVolumeStep { .. } => "builtin.audio.volume_step",
        ActionSpec::AudioToggleMute => "builtin.audio.toggle_mute",
        ActionSpec::AudioInputVolumeStep { .. } => "builtin.audio.input_volume_step",
        ActionSpec::AudioInputToggleMute => "builtin.audio.input_toggle_mute",
        ActionSpec::AudioPlaySound { .. } => "builtin.audio.play_sound",
        ActionSpec::AudioAppVolumeStep { .. } => "builtin.audio.app_volume_step",
        ActionSpec::AudioAppMute { .. } => "builtin.audio.app_mute",
        ActionSpec::SysLaunch { .. } => "builtin.sys.launch",
        ActionSpec::SysOpenUrl { .. } => "builtin.sys.open_url",
        ActionSpec::SysOpenPath { .. } => "builtin.sys.open_path",
        ActionSpec::SysOpenUri { .. } => "builtin.sys.open_uri",
        ActionSpec::SysLockWorkstation => "builtin.sys.lock_workstation",
        ActionSpec::SysFocusWindow { .. } => "builtin.sys.focus_window",
        ActionSpec::Macro { .. } => "builtin.macro",
        ActionSpec::InternalPageNext => "internal.page.next",
        ActionSpec::InternalPagePrev => "internal.page.prev",
        ActionSpec::InternalPageGoto { .. } => "internal.page.goto",
        ActionSpec::InternalFolderOpen { .. } => "internal.folder.open",
        ActionSpec::InternalFolderBack => "internal.folder.back",
        ActionSpec::InternalProfileSwitch { .. } => "internal.profile.switch",
        ActionSpec::InternalProfileStep { .. } => "internal.profile.step",
        ActionSpec::InternalProfileToggleLock => "internal.profile.toggle_lock",
        ActionSpec::InternalBrightnessStep { .. } => "internal.brightness.step",
        ActionSpec::InternalSleep => "internal.sleep",
        ActionSpec::InternalFollowAppToggle => "internal.follow_app.toggle",
        ActionSpec::InternalFollowAppSet { .. } => "internal.follow_app.set",
        ActionSpec::InternalPluginRestart { .. } => "internal.plugin.restart",
        ActionSpec::PluginAction { .. } => "plugin.action",
        ActionSpec::PluginAdjustment { .. } => "plugin.adjustment",
    }
}

fn parse_app(config_path: &Path, raw: &str) -> Result<AppConfig, RuntimeError> {
    toml::from_str(raw).map_err(|source| RuntimeError::TomlParse {
        path: config_path.to_path_buf(),
        source,
    })
}

fn config_dir_of(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn resolve_rel(base: &Path, target: &Path) -> PathBuf {
    if target.is_absolute() {
        target.to_path_buf()
    } else {
        base.join(target)
    }
}

fn resolve_profile_paths(base: &Path, profile: &mut ProfileConfig) {
    for page in profile.pages.iter_mut().chain(profile.folders.iter_mut()) {
        for btn in &mut page.buttons {
            if let Some(icon) = btn.icon.take() {
                btn.icon = Some(resolve_rel(base, &icon));
            }
        }
    }
}

fn validate_profile(profile: &ProfileConfig) -> Result<(), RuntimeError> {
    if profile.pages.is_empty() {
        return Err(RuntimeError::Validation(format!(
            "profile '{}' must define at least one [[pages]]",
            profile.name
        )));
    }
    let _: [Rgb; 4] = [
        parse_hex_color(&profile.leds.round1)?,
        parse_hex_color(&profile.leds.round2)?,
        parse_hex_color(&profile.leds.round3)?,
        parse_hex_color(&profile.leds.round4)?,
    ];
    for enc in &profile.encoders {
        if enc.index >= 2 {
            return Err(RuntimeError::Validation(format!(
                "profile '{}' encoder index {} out of range (Live S has 0..=1)",
                profile.name, enc.index
            )));
        }
    }
    let folder_ids: HashSet<&str> = profile.folders.iter().map(|f| f.id.as_str()).collect();
    let page_ids: HashSet<&str> = profile.pages.iter().map(|p| p.id.as_str()).collect();

    for page in profile.pages.iter().chain(profile.folders.iter()) {
        let mut seen = HashSet::new();
        for btn in &page.buttons {
            if btn.slot >= 15 {
                return Err(RuntimeError::Validation(format!(
                    "profile '{}' page '{}' slot {} out of range (expected 0..=14)",
                    profile.name, page.id, btn.slot
                )));
            }
            if !seen.insert(btn.slot) {
                return Err(RuntimeError::Validation(format!(
                    "profile '{}' page '{}' defines duplicate slot {}",
                    profile.name, page.id, btn.slot
                )));
            }
            if let Some(bg) = btn.bg.as_deref() {
                parse_hex_color(bg)?;
            }
            if let Some(fg) = btn.fg.as_deref() {
                parse_hex_color(fg)?;
            }
            if let Some(accent) = btn.accent.as_deref() {
                parse_hex_color(accent)?;
            }
            if let Some(vf) = &btn.value_from {
                if vf.plugin.trim().is_empty() || vf.adjustment.trim().is_empty() {
                    return Err(RuntimeError::Validation(format!(
                        "profile '{}' page '{}' slot {} value_from needs a plugin and an adjustment",
                        profile.name, page.id, btn.slot
                    )));
                }
            }
        }
    }

    // Buttons, round buttons, and encoders share the same action checks.
    for action in profile_actions(profile) {
        validate_action_refs(&profile.name, action, &folder_ids, &page_ids)?;
    }
    Ok(())
}

/// Every top-level action bound anywhere in `profile` (buttons, swipes, round buttons, encoders).
fn profile_actions(profile: &ProfileConfig) -> Vec<&ActionSpec> {
    let mut out: Vec<&ActionSpec> = Vec::new();
    for page in profile.pages.iter().chain(profile.folders.iter()) {
        out.extend(page.on_swipe_left.as_ref());
        out.extend(page.on_swipe_right.as_ref());
        for btn in &page.buttons {
            out.extend(btn.action.as_ref());
            out.extend(btn.long_press_action.as_ref());
        }
    }
    let rb = &profile.round_buttons;
    for binding in [&rb.round1, &rb.round2, &rb.round3, &rb.round4]
        .into_iter()
        .flatten()
    {
        out.extend(binding.action.as_ref());
        out.extend(binding.long_press_action.as_ref());
    }
    for enc in &profile.encoders {
        out.extend(enc.on_rotate.as_ref());
        out.extend(enc.on_rotate_cw.as_ref());
        out.extend(enc.on_rotate_ccw.as_ref());
        out.extend(enc.on_press.as_ref());
    }
    out
}

fn validate_action_refs(
    profile_name: &str,
    action: &ActionSpec,
    folder_ids: &HashSet<&str>,
    page_ids: &HashSet<&str>,
) -> Result<(), RuntimeError> {
    match action {
        ActionSpec::InternalFolderOpen { folder } if !folder_ids.contains(folder.as_str()) => {
            Err(RuntimeError::Validation(format!(
                "profile '{profile_name}' references unknown folder '{folder}'"
            )))
        }
        ActionSpec::InternalPageGoto { page } if !page_ids.contains(page.as_str()) => {
            Err(RuntimeError::Validation(format!(
                "profile '{profile_name}' references unknown page '{page}'"
            )))
        }
        ActionSpec::KeyShortcut { keys } => {
            for key in keys {
                check_key_name(profile_name, key)?;
            }
            Ok(())
        }
        ActionSpec::KeyTap { key } => check_key_name(profile_name, key),
        ActionSpec::MouseClick {
            button,
            count,
            modifiers,
        } => {
            if parse_mouse_button(button).is_none() {
                return Err(RuntimeError::Validation(format!(
                    "profile '{profile_name}' uses unsupported mouse button '{button}'"
                )));
            }
            if !(1..=3).contains(count) {
                return Err(RuntimeError::Validation(format!(
                    "profile '{profile_name}' mouse click count {count} out of range (1..=3)"
                )));
            }
            check_modifiers(profile_name, modifiers)
        }
        ActionSpec::MouseWheel { modifiers, .. } => check_modifiers(profile_name, modifiers),
        ActionSpec::KeyHold { key, duration_ms } => {
            check_key_name(profile_name, key)?;
            if *duration_ms > MAX_KEY_HOLD_MS {
                return Err(RuntimeError::Validation(format!(
                    "profile '{profile_name}' key.hold duration_ms {duration_ms} exceeds {MAX_KEY_HOLD_MS}"
                )));
            }
            Ok(())
        }
        ActionSpec::SysOpenUri { uri } => check_open_uri(uri)
            .map(|_| ())
            .map_err(|e| RuntimeError::Validation(format!("profile '{profile_name}': {e}"))),
        ActionSpec::SysFocusWindow { process, .. } if process.trim().is_empty() => {
            Err(RuntimeError::Validation(format!(
                "profile '{profile_name}' sys.focus_window needs a non-empty process"
            )))
        }
        ActionSpec::InternalPluginRestart { plugin } if plugin.trim().is_empty() => {
            Err(RuntimeError::Validation(format!(
                "profile '{profile_name}' internal.plugin.restart needs a non-empty plugin"
            )))
        }
        ActionSpec::AudioPlaySound { path } => {
            if !is_wav_path(path) {
                return Err(RuntimeError::Validation(format!(
                    "profile '{profile_name}' audio.play_sound only supports .wav files: '{path}'"
                )));
            }
            Ok(())
        }
        ActionSpec::AudioInputVolumeStep { delta } if !delta.is_finite() => {
            Err(RuntimeError::Validation(format!(
                "profile '{profile_name}' audio.input_volume_step delta must be finite"
            )))
        }
        ActionSpec::Macro { steps } => {
            for step in steps {
                if let MacroStep::Action(inner) = step {
                    if is_state_or_plugin_action(inner) {
                        return Err(RuntimeError::Validation(format!(
                            "profile '{profile_name}' macro contains an internal.* or plugin.* \
                             step, which the executor cannot run"
                        )));
                    }
                    validate_action_refs(profile_name, inner, folder_ids, page_ids)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn check_key_name(profile_name: &str, key: &str) -> Result<(), RuntimeError> {
    if virtual_key_from_name(key).is_none() {
        return Err(RuntimeError::Validation(format!(
            "profile '{profile_name}' uses unknown key name '{key}'"
        )));
    }
    Ok(())
}

fn check_modifiers(profile_name: &str, modifiers: &[String]) -> Result<(), RuntimeError> {
    parse_modifiers(modifiers)
        .map(|_| ())
        .map_err(|e| RuntimeError::Validation(format!("profile '{profile_name}': {e}")))
}

/// True for actions handled by `RuntimeState` or the IPC layer rather than the executor.
fn is_state_or_plugin_action(action: &ActionSpec) -> bool {
    matches!(
        action,
        ActionSpec::InternalPageNext
            | ActionSpec::InternalPagePrev
            | ActionSpec::InternalPageGoto { .. }
            | ActionSpec::InternalFolderOpen { .. }
            | ActionSpec::InternalFolderBack
            | ActionSpec::InternalProfileSwitch { .. }
            | ActionSpec::InternalProfileToggleLock
            | ActionSpec::InternalBrightnessStep { .. }
            | ActionSpec::InternalProfileStep { .. }
            | ActionSpec::InternalSleep
            | ActionSpec::InternalFollowAppToggle
            | ActionSpec::InternalFollowAppSet { .. }
            | ActionSpec::InternalPluginRestart { .. }
            | ActionSpec::PluginAction { .. }
            | ActionSpec::PluginAdjustment { .. }
    )
}

/// Writes starter `config.toml`, `profiles/default.toml`, and `profiles/vscode.toml`.
pub fn write_starter_configs(dir: &Path, overwrite: bool) -> Result<(), RuntimeError> {
    let profiles_dir = dir.join("profiles");
    std::fs::create_dir_all(&profiles_dir)?;

    let files = [
        (dir.join("config.toml"), STARTER_CONFIG_TOML),
        (profiles_dir.join("default.toml"), STARTER_DEFAULT_PROFILE_TOML),
        (profiles_dir.join("vscode.toml"), STARTER_VSCODE_PROFILE_TOML),
    ];

    for (path, content) in files {
        if path.exists() && !overwrite {
            return Err(RuntimeError::Validation(format!(
                "refusing to overwrite existing file {} (pass --force to overwrite)",
                path.display()
            )));
        }
        std::fs::write(path, content)?;
    }
    Ok(())
}

const STARTER_CONFIG_TOML: &str = r#"# Loopdeck Live S offline daemon configuration
[device]
port = "auto" # or explicit "COM5"
brightness = 7 # 0..=10
screensaver_timeout_sec = 300 # 0 disables the idle screensaver
# screensaver_mode = "blank" # blank | starfield | life | snow | led_rainbow
# screensaver_interval_ms = 1000 # animation frame interval, minimum 250; for snow only the speed
# screensaver_dim_level = 2 # backlight 0..=10 for starfield / life / snow
reconnect_interval_ms = 2000

[runtime]
default_profile = "default"
follow_active_app = true
long_press_ms = 450
swipe_threshold_px = 45
profiles_dir = "profiles"

[ipc]
enabled = true
listen = "127.0.0.1:0"
plugins_dir = "plugins"
"#;

const STARTER_DEFAULT_PROFILE_TOML: &str = r##"# Default fallback profile (used when no process-specific profile matches)
name = "default"
display_name = "Desktop Default"
process_names = []

[leds]
round1 = "#FFFFFF" # Left button: Back / Long-press Lock
round2 = "#00AAFF" # Right top: Page 1
round3 = "#00FF88" # Right mid: Page 2
round4 = "#FF5500" # Right bot: Toggle App Lock

[round_buttons.round1]
action = { kind = "internal.folder.back" }
long_press_action = { kind = "internal.profile.toggle_lock" }

[round_buttons.round2]
action = { kind = "internal.page.goto", page = "main" }

[round_buttons.round3]
action = { kind = "internal.page.goto", page = "system" }

[round_buttons.round4]
action = { kind = "internal.profile.toggle_lock" }

[[encoders]]
index = 0 # LeftEncoder1 (top-left dial)
on_rotate = { kind = "builtin.audio.volume_step", step = 0.02 }
on_press = { kind = "builtin.audio.toggle_mute" }

[[encoders]]
index = 1 # LeftEncoder2 (bottom-left dial)
on_rotate = { kind = "builtin.audio.app_volume_step", step = 0.04 }
on_press = { kind = "builtin.audio.app_mute" }

[[pages]]
id = "main"
title = "Home"

[[pages.buttons]]
slot = 0
label = "播放/暫停"
sublabel = "Media"
bg = "#1D2A3A"
accent = "#38BDF8"
action = { kind = "builtin.key.tap", key = "MediaPlayPause" }

[[pages.buttons]]
slot = 1
label = "上一首"
sublabel = "Prev"
bg = "#1D2A3A"
accent = "#38BDF8"
action = { kind = "builtin.key.tap", key = "MediaPrev" }

[[pages.buttons]]
slot = 2
label = "下一首"
sublabel = "Next"
bg = "#1D2A3A"
accent = "#38BDF8"
action = { kind = "builtin.key.tap", key = "MediaNext" }

[[pages.buttons]]
slot = 3
label = "靜音"
sublabel = "Mute"
bg = "#2A1F2D"
accent = "#F43F5E"
action = { kind = "builtin.audio.toggle_mute" }

[[pages.buttons]]
slot = 4
label = "截圖"
sublabel = "Snip"
bg = "#1F2937"
accent = "#A855F7"
action = { kind = "builtin.key.shortcut", keys = ["Win", "Shift", "S"] }

[[pages.buttons]]
slot = 5
label = "Copy"
sublabel = "Ctrl+C"
bg = "#1E293B"
accent = "#60A5FA"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "C"] }

[[pages.buttons]]
slot = 6
label = "Paste"
sublabel = "Ctrl+V"
bg = "#1E293B"
accent = "#60A5FA"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "V"] }

[[pages.buttons]]
slot = 7
label = "Undo"
sublabel = "Ctrl+Z"
bg = "#1E293B"
accent = "#60A5FA"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "Z"] }

[[pages.buttons]]
slot = 8
label = "工作管理員"
sublabel = "TaskMgr"
bg = "#262626"
accent = "#F59E0B"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "Shift", "Esc"] }

[[pages.buttons]]
slot = 9
label = "工具夾"
badge = "DIR"
bg = "#1B3328"
accent = "#10B981"
action = { kind = "internal.folder.open", folder = "tools" }

[[pages.buttons]]
slot = 10
label = "終端機"
sublabel = "wt"
bg = "#1F242D"
accent = "#22C55E"
action = { kind = "builtin.sys.launch", program = "wt.exe", args = [] }

[[pages.buttons]]
slot = 11
label = "小算盤"
sublabel = "Calc"
bg = "#1F242D"
accent = "#22C55E"
action = { kind = "builtin.sys.launch", program = "calc.exe", args = [] }

[[pages.buttons]]
slot = 12
label = "亮度 -"
bg = "#27272A"
accent = "#EAB308"
action = { kind = "internal.brightness.step", delta = -1 }

[[pages.buttons]]
slot = 13
label = "亮度 +"
bg = "#27272A"
accent = "#EAB308"
action = { kind = "internal.brightness.step", delta = 1 }

[[pages.buttons]]
slot = 14
label = "下一頁 >"
bg = "#1E1B4B"
accent = "#818CF8"
action = { kind = "internal.page.next" }

[[pages]]
id = "system"
title = "System & Browser"

[[pages.buttons]]
slot = 0
label = "< 上一頁"
bg = "#1E1B4B"
accent = "#818CF8"
action = { kind = "internal.page.prev" }

[[pages.buttons]]
slot = 1
label = "記事本"
bg = "#1F242D"
accent = "#22C55E"
action = { kind = "builtin.sys.launch", program = "notepad.exe", args = [] }

[[pages.buttons]]
slot = 2
label = "切視窗"
sublabel = "Alt+Tab"
bg = "#1E293B"
accent = "#38BDF8"
action = { kind = "builtin.key.shortcut", keys = ["Alt", "Tab"] }

[[pages.buttons]]
slot = 3
label = "鎖定 App"
sublabel = "Toggle"
bg = "#3B2618"
accent = "#FB923C"
action = { kind = "internal.profile.toggle_lock" }

[[pages.buttons]]
slot = 4
label = "休眠"
sublabel = "Blank"
bg = "#18181B"
accent = "#71717A"
action = { kind = "internal.sleep" }

[[pages.buttons]]
slot = 5
label = "時鐘"
sublabel = "Plugin"
bg = "#0F172A"
accent = "#38BDF8"
action = { kind = "plugin.action", plugin = "clock", action = "clock" }

[[pages.buttons]]
slot = 6
label = "碼錶"
sublabel = "Plugin"
bg = "#0F172A"
accent = "#22C55E"
action = { kind = "plugin.action", plugin = "clock", action = "stopwatch" }

[[pages.buttons]]
slot = 7
label = "計數器"
sublabel = "Plugin"
bg = "#0F172A"
accent = "#A855F7"
action = { kind = "plugin.action", plugin = "clock", action = "counter" }

[[folders]]
id = "tools"
title = "Quick Tools"

[[folders.buttons]]
slot = 0
label = "< 返回"
badge = "UP"
bg = "#1B3328"
accent = "#10B981"
action = { kind = "internal.folder.back" }

[[folders.buttons]]
slot = 1
label = "全選複製"
sublabel = "Macro"
bg = "#1E293B"
accent = "#38BDF8"
action = { kind = "builtin.macro", steps = [
    { kind = "builtin.key.shortcut", keys = ["Ctrl", "A"] },
    { delay_ms = 40 },
    { kind = "builtin.key.shortcut", keys = ["Ctrl", "C"] }
] }

[[folders.buttons]]
slot = 2
label = "檔案總管"
bg = "#1F242D"
accent = "#F59E0B"
action = { kind = "builtin.sys.launch", program = "explorer.exe", args = [] }
"##;

const STARTER_VSCODE_PROFILE_TOML: &str = r##"# Auto-activated whenever Visual Studio Code (Code.exe) is in the foreground
name = "vscode"
display_name = "VS Code"
process_names = ["Code.exe", "Code - Insiders.exe"]

[leds]
round1 = "#FFFFFF"
round2 = "#007ACC"
round3 = "#00FF88"
round4 = "#FF5500"

[[encoders]]
index = 0
on_rotate = { kind = "builtin.audio.volume_step", step = 0.02 }
on_press = { kind = "builtin.audio.toggle_mute" }

[[encoders]]
index = 1
on_rotate = { kind = "builtin.mouse.wheel", delta = 120 }
on_press = { kind = "builtin.key.shortcut", keys = ["Ctrl", "B"] }

[[pages]]
id = "main"
title = "VS Code"

[[pages.buttons]]
slot = 0
label = "命令面板"
sublabel = "Ctrl+Shift+P"
bg = "#14263C"
accent = "#007ACC"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "Shift", "P"] }

[[pages.buttons]]
slot = 1
label = "快速開檔"
sublabel = "Ctrl+P"
bg = "#14263C"
accent = "#007ACC"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "P"] }

[[pages.buttons]]
slot = 2
label = "終端機"
sublabel = "Ctrl+`"
bg = "#14263C"
accent = "#22C55E"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "`"] }

[[pages.buttons]]
slot = 3
label = "註解切換"
sublabel = "Ctrl+/"
bg = "#1E293B"
accent = "#38BDF8"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "/"] }

[[pages.buttons]]
slot = 4
label = "格式化"
sublabel = "Shift+Alt+F"
bg = "#1E293B"
accent = "#A855F7"
action = { kind = "builtin.key.shortcut", keys = ["Shift", "Alt", "F"] }

[[pages.buttons]]
slot = 5
label = "存檔"
sublabel = "Ctrl+S"
bg = "#1B3328"
accent = "#10B981"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "S"] }

[[pages.buttons]]
slot = 6
label = "建置"
sublabel = "Ctrl+Shift+B"
bg = "#27272A"
accent = "#F59E0B"
action = { kind = "builtin.key.shortcut", keys = ["Ctrl", "Shift", "B"] }

[[pages.buttons]]
slot = 7
label = "開始除錯"
sublabel = "F5"
bg = "#2D1E26"
accent = "#EF4444"
action = { kind = "builtin.key.tap", key = "F5" }

[[pages.buttons]]
slot = 14
label = "回預設頁"
bg = "#33291A"
accent = "#FB923C"
action = { kind = "internal.profile.switch", profile = "default" }
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_configs_generate_and_validate() {
        let dir = std::env::temp_dir().join(format!("loopdeck_cfg_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_starter_configs(&dir, true).unwrap();
        let store = ConfigStore::load(&dir.join("config.toml")).unwrap();
        assert_eq!(store.app.runtime.default_profile, "default");
        assert!(store.profiles.contains_key("default"));
        assert!(store.profiles.contains_key("vscode"));
        assert_eq!(store.find_profile_for_process("code.exe"), Some("vscode"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn load_with_profile(tag: &str, extra: &str) -> Result<ConfigStore, RuntimeError> {
        let dir = std::env::temp_dir().join(format!(
            "loopdeck_cfg_val_{}_{}",
            std::process::id(),
            tag
        ));
        let _ = std::fs::remove_dir_all(&dir);
        write_starter_configs(&dir, true).unwrap();
        let path = dir.join("profiles").join("default.toml");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(extra);
        std::fs::write(&path, text).unwrap();
        let res = ConfigStore::load(&dir.join("config.toml"));
        let _ = std::fs::remove_dir_all(&dir);
        res
    }

    fn err_text(res: Result<ConfigStore, RuntimeError>) -> String {
        res.expect_err("expected validation error").to_string()
    }

    #[test]
    fn rejects_unknown_refs_on_round_buttons_and_encoders() {
        // The first `page = "system"` goto in the starter profile is the round3 binding.
        let mut text_msg = String::new();
        {
            let dir = std::env::temp_dir()
                .join(format!("loopdeck_cfg_val_{}_round", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            write_starter_configs(&dir, true).unwrap();
            let path = dir.join("profiles").join("default.toml");
            let text = std::fs::read_to_string(&path).unwrap().replacen(
                "page = \"system\" }",
                "page = \"nope\" }",
                1,
            );
            std::fs::write(&path, text).unwrap();
            if let Err(e) = ConfigStore::load(&dir.join("config.toml")) {
                text_msg = e.to_string();
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
        assert!(text_msg.contains("default") && text_msg.contains("nope"), "{text_msg}");
        let enc = "\n[[encoders]]\nindex = 0\non_rotate_cw = { kind = \"internal.folder.open\", folder = \"ghost\" }\n";
        let msg = err_text(load_with_profile("enc", enc));
        assert!(msg.contains("default") && msg.contains("ghost"), "{msg}");
    }

    #[test]
    fn rejects_unknown_profile_switch_target() {
        let extra = "\n[[pages.buttons]]\nslot = 13\nlabel = \"x\"\naction = { kind = \"internal.profile.switch\", profile = \"missing\" }\n";
        let msg = err_text(load_with_profile("switch", extra));
        assert!(msg.contains("missing"), "{msg}");
    }

    #[test]
    fn rejects_unknown_key_and_mouse_button_names() {
        let key = "\n[[pages.buttons]]\nslot = 13\nlabel = \"x\"\naction = { kind = \"builtin.key.shortcut\", keys = [\"Ctrl\", \"Bogus\"] }\n";
        let msg = err_text(load_with_profile("key", key));
        assert!(msg.contains("default") && msg.contains("Bogus"), "{msg}");

        let tap = "\n[[pages.buttons]]\nslot = 13\nlabel = \"x\"\naction = { kind = \"builtin.key.tap\", key = \"Nope\" }\n";
        assert!(err_text(load_with_profile("tap", tap)).contains("Nope"));

        let mouse = "\n[[pages.buttons]]\nslot = 13\nlabel = \"x\"\naction = { kind = \"builtin.mouse.click\", button = \"wheel\" }\n";
        assert!(err_text(load_with_profile("mouse", mouse)).contains("wheel"));
    }

    #[test]
    fn new_builtin_actions_parse_with_defaults_and_validate() {
        let ok = r#"
[[pages.buttons]]
slot = 10
action = { kind = "builtin.key.hold", key = "Alt" }
[[pages.buttons]]
slot = 11
action = { kind = "builtin.mouse.wheel", delta = 120, horizontal = true, modifiers = ["ctrl"] }
[[pages.buttons]]
slot = 12
action = { kind = "builtin.mouse.click", button = "left", count = 2, modifiers = ["shift"] }
[[pages.buttons]]
slot = 13
action = { kind = "builtin.mouse.move", dx = 10, dy = -10 }
[[pages.buttons]]
slot = 14
action = { kind = "builtin.macro", steps = [
    { kind = "builtin.clipboard.transform", op = "title" },
    { kind = "builtin.key.text", text = "%date%", via_clipboard = true },
    { kind = "builtin.sys.open_uri", uri = "ms-settings:display" },
    { kind = "builtin.sys.lock_workstation" },
    { kind = "builtin.sys.focus_window", process = "Code.exe", title_contains = "x" },
    { kind = "builtin.audio.input_volume_step", delta = 0.05 },
    { kind = "builtin.audio.input_toggle_mute" },
    { kind = "builtin.audio.play_sound", path = "C:\\a\\b.WAV" },
    { kind = "builtin.mouse.wheel", delta = -120 },
    { kind = "builtin.key.tap", key = "browser_back" },
] }
"#;
        let store = load_with_profile("newok", ok).unwrap();
        let actions = profile_actions(&store.profiles["default"]);
        let hold = actions
            .iter()
            .find_map(|a| match a {
                ActionSpec::KeyHold { duration_ms, .. } => Some(*duration_ms),
                _ => None,
            })
            .unwrap();
        assert_eq!(hold, 100);

        let follow = "\n[[pages.buttons]]\nslot = 13\nlabel = \"x\"\naction = { kind = \"internal.follow_app.set\", enabled = false }\n";
        assert!(load_with_profile("follow", follow).is_ok());
    }

    #[test]
    fn rejects_invalid_new_action_arguments() {
        let bad = |tag: &str, action: &str, needle: &str| {
            let extra = format!("\n[[pages.buttons]]\nslot = 13\nlabel = \"x\"\naction = {action}\n");
            let msg = err_text(load_with_profile(tag, &extra));
            assert!(msg.contains(needle), "{tag}: {msg}");
        };
        bad("hold", r#"{ kind = "builtin.key.hold", key = "A", duration_ms = 5001 }"#, "5001");
        bad("holdkey", r#"{ kind = "builtin.key.hold", key = "Zzz" }"#, "Zzz");
        bad("count", r#"{ kind = "builtin.mouse.click", button = "left", count = 4 }"#, "count");
        bad("mods", r#"{ kind = "builtin.mouse.wheel", delta = 1, modifiers = ["a"] }"#, "modifier");
        bad("uri", r#"{ kind = "builtin.sys.open_uri", uri = "https://example.com" }"#, "open_uri");
        bad("wav", r#"{ kind = "builtin.audio.play_sound", path = "x.mp3" }"#, ".wav");
        bad("focus", r#"{ kind = "builtin.sys.focus_window", process = " " }"#, "process");
        bad("macro", r#"{ kind = "builtin.macro", steps = [ { kind = "internal.follow_app.toggle" } ] }"#, "macro");
    }

    #[test]
    fn rejects_unknown_clipboard_op() {
        let extra = "\n[[pages.buttons]]\nslot = 13\nlabel = \"x\"\naction = { kind = \"builtin.clipboard.transform\", op = \"shout\" }\n";
        assert!(load_with_profile("clipop", extra).is_err());
    }

    #[test]
    fn rejects_internal_or_plugin_steps_in_macros_including_nested() {
        let direct = "\n[[pages.buttons]]\nslot = 13\nlabel = \"x\"\naction = { kind = \"builtin.macro\", steps = [ { kind = \"internal.page.next\" } ] }\n";
        let msg = err_text(load_with_profile("macro1", direct));
        assert!(msg.contains("default") && msg.contains("macro"), "{msg}");

        let nested = "\n[[pages.buttons]]\nslot = 13\nlabel = \"x\"\naction = { kind = \"builtin.macro\", steps = [ { kind = \"builtin.macro\", steps = [ { kind = \"plugin.action\", plugin = \"p\", action = \"a\" } ] } ] }\n";
        assert!(err_text(load_with_profile("macro2", nested)).contains("macro"));
    }

    #[test]
    fn canonical_params_ignore_key_order_and_null_equals_empty() {
        use serde_json::json;
        assert_eq!(
            canonical_params(&json!({"b": 1, "a": {"y": [1, 2], "x": "s"}})),
            canonical_params(&json!({"a": {"x": "s", "y": [1, 2]}, "b": 1}))
        );
        assert_eq!(canonical_params(&serde_json::Value::Null), canonical_params(&json!({})));
        assert_ne!(canonical_params(&json!({"a": 1})), canonical_params(&json!({"a": 2})));
    }

    #[test]
    fn on_rotate_direction_less_actions_warn_but_cw_ccw_and_scaled_ones_do_not() {
        let extra = r#"
[[encoders]]
index = 0
on_rotate = { kind = "builtin.key.tap", key = "F5" }
[[encoders]]
index = 1
on_rotate = { kind = "builtin.mouse.wheel", delta = 120 }
"#;
        let store = load_with_profile("warn1", extra).unwrap();
        let warnings = store.warnings();
        let hits: Vec<&String> = warnings.iter().filter(|w| w.contains("profile 'default'")).collect();
        assert_eq!(hits.len(), 1, "{warnings:?}");
        assert!(hits[0].contains("builtin.key.tap") && hits[0].contains("on_rotate_cw"));

        let cw = "\n[[encoders]]\nindex = 0\non_rotate_cw = { kind = \"builtin.key.tap\", key = \"F5\" }\n";
        let store = load_with_profile("warn2", cw).unwrap();
        assert!(!store.warnings().iter().any(|w| w.contains("profile 'default'")));
    }

    #[test]
    fn value_from_and_restart_and_activate_parse_and_validate() {
        let ok = r#"
[[pages.buttons]]
slot = 10
label = "vol"
value_from = { plugin = "p", adjustment = "vol", params = { app = "x" } }
action = { kind = "internal.plugin.restart", plugin = "p" }
[[pages.buttons]]
slot = 11
action = { kind = "builtin.sys.launch", program = "calc.exe", activate_if_running = true }
"#;
        let store = load_with_profile("vf", ok).unwrap();
        assert_eq!(
            store.plugin_restart_ids().into_iter().collect::<Vec<_>>(),
            vec!["p".to_owned()]
        );
        let bad = "\n[[pages.buttons]]\nslot = 10\nvalue_from = { plugin = \"\", adjustment = \"a\" }\n";
        assert!(err_text(load_with_profile("vfbad", bad)).contains("value_from"));
        let bad2 = "\n[[pages.buttons]]\nslot = 10\naction = { kind = \"internal.plugin.restart\", plugin = \" \" }\n";
        assert!(err_text(load_with_profile("rsbad", bad2)).contains("plugin.restart"));
    }

    #[test]
    fn swipes_are_checked_like_other_actions() {
        let page = |id: &str, action: &str| {
            format!("\n[[pages]]\nid = \"{id}\"\non_swipe_left = {action}\n")
        };
        let goto = |target: &str| format!("{{ kind = \"internal.page.goto\", page = \"{target}\" }}");
        assert!(load_with_profile("swipe_ok", &page("days", &goto("days"))).is_ok());
        let msg = err_text(load_with_profile("swipe_bad", &page("days", &goto("ghost"))));
        assert!(msg.contains("ghost"), "{msg}");

        let plugin = "{ kind = \"plugin.action\", plugin = \"other\", action = \"day\" }";
        let folder = page("days", plugin).replace("pages", "folders");
        let store = load_with_profile("swipe_plugin", &folder).unwrap();
        assert_eq!(store.plugin_ref_problems("other", &[], &[]).len(), 1);
    }

    #[test]
    fn plugin_ref_problems_report_unregistered_ids_only_for_that_plugin() {
        let extra = r#"
[[pages.buttons]]
slot = 10
value_from = { plugin = "clock", adjustment = "ghost_adj" }
action = { kind = "plugin.action", plugin = "clock", action = "ghost" }
[[pages.buttons]]
slot = 11
action = { kind = "plugin.action", plugin = "other", action = "whatever" }
[[encoders]]
index = 0
on_rotate = { kind = "plugin.adjustment", plugin = "clock", adjustment = "counter_step" }
"#;
        let store = load_with_profile("refs", extra).unwrap();
        let actions = vec!["clock".to_owned(), "stopwatch".to_owned(), "counter".to_owned()];
        let adjustments = vec!["counter_step".to_owned()];
        let problems = store.plugin_ref_problems("clock", &actions, &adjustments);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("clock/ghost'")));
        assert!(problems.iter().any(|p| p.contains("ghost_adj")));
        assert!(store.plugin_ref_problems("other", &["whatever".to_owned()], &[]).is_empty());
    }
}
