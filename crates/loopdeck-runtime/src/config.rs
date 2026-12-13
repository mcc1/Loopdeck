//! TOML configuration schema, loader, validator, and starter template generator.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use loopdeck_render::{parse_hex_color, Rgb};
use serde::Deserialize;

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

/// Hardware connection, brightness, font, and idle screen timeout configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    pub port: String,
    pub brightness: u8,
    pub screensaver_timeout_sec: u64,
    pub reconnect_interval_ms: u64,
    pub font_path: Option<PathBuf>,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            port: "auto".to_owned(),
            brightness: 7,
            screensaver_timeout_sec: 300,
            reconnect_interval_ms: 2_000,
            font_path: None,
        }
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
}

/// A named page or folder of 3x5 touch tiles.
#[derive(Debug, Clone, Deserialize)]
pub struct PageConfig {
    pub id: String,
    #[serde(default)]
    pub title: String,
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
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum MacroStep {
    Delay { delay_ms: u64 },
    Action(ActionSpec),
}

/// Action definitions shared between buttons, encoders, round buttons, and macros.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind")]
pub enum ActionSpec {
    #[serde(rename = "builtin.key.shortcut")]
    KeyShortcut { keys: Vec<String> },

    #[serde(rename = "builtin.key.tap")]
    KeyTap { key: String },

    #[serde(rename = "builtin.key.text")]
    KeyText { text: String },

    #[serde(rename = "builtin.mouse.click")]
    MouseClick { button: String },

    #[serde(rename = "builtin.mouse.wheel")]
    MouseWheel { delta: i32 },

    #[serde(rename = "builtin.audio.volume_step")]
    AudioVolumeStep { step: f32 },

    #[serde(rename = "builtin.audio.toggle_mute")]
    AudioToggleMute,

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
    },

    #[serde(rename = "builtin.sys.open_url")]
    SysOpenUrl { url: String },

    #[serde(rename = "builtin.sys.open_path")]
    SysOpenPath { path: String },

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

    #[serde(rename = "internal.profile.toggle_lock")]
    InternalProfileToggleLock,

    #[serde(rename = "internal.brightness.step")]
    InternalBrightnessStep { delta: i8 },

    #[serde(rename = "internal.sleep")]
    InternalSleep,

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
        let mut app: AppConfig = toml::from_str(&raw_app).map_err(|source| RuntimeError::TomlParse {
            path: config_path.to_path_buf(),
            source,
        })?;

        let config_dir = config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();

        if let Some(font) = app.device.font_path.take() {
            app.device.font_path = Some(resolve_rel(&config_dir, &font));
        }
        app.ipc.plugins_dir = resolve_rel(&config_dir, &app.ipc.plugins_dir);

        let profiles_dir = resolve_rel(&config_dir, &app.runtime.profiles_dir);
        if !profiles_dir.is_dir() {
            return Err(RuntimeError::Validation(format!(
                "profiles directory does not exist: {}",
                profiles_dir.display()
            )));
        }

        let mut profiles = HashMap::new();
        for entry in std::fs::read_dir(&profiles_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let raw_prof = std::fs::read_to_string(&path)?;
            let mut profile: ProfileConfig =
                toml::from_str(&raw_prof).map_err(|source| RuntimeError::TomlParse {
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
            if let Some(action) = btn.action.as_ref() {
                validate_action_refs(&profile.name, action, &folder_ids, &page_ids)?;
            }
            if let Some(action) = btn.long_press_action.as_ref() {
                validate_action_refs(&profile.name, action, &folder_ids, &page_ids)?;
            }
        }
    }
    Ok(())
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
        ActionSpec::Macro { steps } => {
            for step in steps {
                if let MacroStep::Action(inner) = step {
                    validate_action_refs(profile_name, inner, folder_ids, page_ids)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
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
screensaver_timeout_sec = 300 # 0 disables idle blanking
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
}
