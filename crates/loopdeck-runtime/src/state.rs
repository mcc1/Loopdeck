//! Pure state machine turning hardware events, foreground app changes, and ticks into RuntimeEffects.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use loopdeck_proto::{ControlCode, DeviceEvent, TouchKind};
use loopdeck_render::{
    parse_hex_color, rainbow_led_colors, starfield_frame_rgb565_le, LifeBoard, Rgb, SnowScene, TileSpec,
};

use crate::config::{
    canonical_params, ActionSpec, ButtonConfig, ConfigStore, EncoderConfig, PageConfig, RoundButtonBinding,
    ScreensaverMode,
};

/// Dynamic visual overrides pushed by an out-of-process `loopdeck-ipc` plugin.
#[derive(Debug, Clone, Default)]
pub struct PluginTileOverride {
    pub label: Option<String>,
    pub sublabel: Option<String>,
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub accent: Option<Rgb>,
    pub badge: Option<String>,
    pub icon_bytes: Option<Vec<u8>>,
}

/// Outputs emitted by [`RuntimeState`] for the daemon loop to execute or draw.
#[derive(Debug, Clone)]
pub enum RuntimeEffect {
    ExecuteAction {
        action: ActionSpec,
        clicks: i32,
    },
    InvokePluginAction {
        plugin: String,
        action: String,
        params: serde_json::Value,
        event: &'static str,
    },
    InvokePluginAdjustment {
        plugin: String,
        adjustment: String,
        params: serde_json::Value,
        delta: i32,
    },
    RequestPluginTileRender {
        plugin: String,
        action: String,
        params: serde_json::Value,
    },
    /// Stop and restart the plugin's child process (`internal.plugin.restart`).
    RestartPlugin {
        plugin: String,
    },
    RenderTiles(Vec<(u8, TileSpec)>),
    SetLeds([(u8, u8, u8, u8); 4]),
    SetBacklight(u8),
    BlankScreen,
    /// One full `480x270` RGB565 LE screensaver frame, sent as a single `0x10 UpdateImage`.
    /// The daemon must call [`RuntimeState::screensaver_frame_done`] once the write finished.
    ScreensaverFrame(Vec<u8>),
    Vibrate(u8),
}

/// Animation state of an idle screensaver that is currently running.
struct Screensaver {
    mode: ScreensaverMode,
    seed: u64,
    /// Number of frames emitted so far (the next frame renders this step).
    step: u64,
    life: Option<LifeBoard>,
    snow: Option<SnowScene>,
    next_frame_at: Instant,
    /// A `ScreensaverFrame` was emitted and the daemon has not yet reported the write done.
    frame_in_flight: bool,
}

/// A plugin action whose `press` was already sent on touch-down; its `release` is still owed.
#[derive(Debug, Clone)]
struct PluginPress {
    plugin: String,
    action: String,
    params: serde_json::Value,
}

impl PluginPress {
    fn effect(&self, event: &'static str) -> RuntimeEffect {
        RuntimeEffect::InvokePluginAction {
            plugin: self.plugin.clone(),
            action: self.action.clone(),
            params: self.params.clone(),
            event,
        }
    }

    /// Ends a gesture that must not count as a tap: `cancel`, then the owed `release`.
    fn cancelled(&self) -> [RuntimeEffect; 2] {
        [self.effect("cancel"), self.effect("release")]
    }

    /// A complete tap from a control without its own up event (dials) or decided on release.
    fn tap(&self) -> [RuntimeEffect; 2] {
        [self.effect("press"), self.effect("release")]
    }
}

/// A round button that is currently held down.
#[derive(Debug, Clone)]
struct RoundPress {
    at: Instant,
    press: Option<PluginPress>,
    /// The long press already fired while held; letting go must not act again.
    long_fired: bool,
}

/// Per-(plugin, name) state keyed by canonical params; `None` params = every button of that name.
type ParamKey = (String, String, Option<String>);

fn param_insert<T>(
    map: &mut HashMap<ParamKey, T>,
    plugin: &str,
    name: &str,
    params: Option<&serde_json::Value>,
    value: T,
) {
    match params {
        Some(p) => {
            map.insert(
                (plugin.to_owned(), name.to_owned(), Some(canonical_params(p))),
                value,
            );
        }
        None => {
            // An update without params targets every button: drop narrower entries.
            map.retain(|(pl, n, _), _| !(pl == plugin && n == name));
            map.insert((plugin.to_owned(), name.to_owned(), None), value);
        }
    }
}

fn param_get<'a, T>(
    map: &'a HashMap<ParamKey, T>,
    plugin: &str,
    name: &str,
    params: &serde_json::Value,
) -> Option<&'a T> {
    map.get(&(plugin.to_owned(), name.to_owned(), Some(canonical_params(params))))
        .or_else(|| map.get(&(plugin.to_owned(), name.to_owned(), None)))
}

/// Seed taken from the wall clock for screensavers (tests pin it with `set_screensaver_seed`).
fn clock_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5EED)
}

/// Scales one LED channel by the backlight `level` (`0..=10`).
fn scale_led(channel: u8, level: u8) -> u8 {
    ((channel as f32) * (level.min(10) as f32) / 10.0).round() as u8
}

#[derive(Debug, Clone)]
struct ActiveTouch {
    /// The plugin action of the touched tile. The plugin hears of it only when the finger turns
    /// out to tap or hold: a swipe begins like a tap, and `press` cannot be taken back.
    press: Option<PluginPress>,
    touch_id: u8,
    start_x: u16,
    start_y: u16,
    last_x: u16,
    last_y: u16,
    start_slot: Option<u8>,
    started_at: Instant,
    /// The long press already fired while held; letting go must not act again.
    long_fired: bool,
}

/// How long a dial or round button keeps switching profiles after it last did, whatever the
/// profile it arrived in binds to it. Without this, the first detent would be the only one.
const PROFILE_STEP_GRACE: Duration = Duration::from_millis(1500);

/// The control that is switching profiles, with its binding from where that began.
#[derive(Debug, Clone)]
enum Stepping {
    Dial(EncoderConfig),
    Round(u8, RoundButtonBinding),
}

/// Core runtime state managing active profile, page/folder navigation, gestures, and screensaver.
pub struct RuntimeState {
    config: ConfigStore,
    active_profile: String,
    page_index: usize,
    folder_stack: Vec<String>,
    app_locked: bool,
    /// The user opened the active profile; programs without a profile of their own leave it.
    opened_by_hand: bool,
    stepping: Option<(Stepping, Instant)>,
    /// Runtime override of `runtime.follow_active_app` (`internal.follow_app.*`); survives reloads.
    follow_app_override: Option<bool>,
    brightness: u8,
    sleeping: bool,
    /// Asleep after the idle timeout, not by the sleep action.
    idle: bool,
    /// The idle settings changed while idle: the next `tick` applies them.
    idle_changed: bool,
    /// Present only while an idle screensaver other than `blank` runs (implies `sleeping`).
    saver: Option<Screensaver>,
    /// Fixed screensaver seed (tests); `None` seeds from the wall clock.
    saver_seed: Option<u64>,
    last_input: Instant,
    active_touch: Option<ActiveTouch>,
    round_press_times: HashMap<u8, RoundPress>,
    current_foreground_app: Option<String>,
    plugin_tiles: HashMap<ParamKey, PluginTileOverride>,
    adjustment_values: HashMap<ParamKey, String>,
    faulted_plugins: HashSet<String>,
}

impl RuntimeState {
    pub fn new(config: ConfigStore, now: Instant) -> Self {
        let active_profile = config.app.runtime.default_profile.clone();
        let brightness = config.app.device.brightness.min(10);
        Self {
            config,
            active_profile,
            page_index: 0,
            folder_stack: Vec::new(),
            app_locked: false,
            opened_by_hand: false,
            stepping: None,
            follow_app_override: None,
            brightness,
            sleeping: false,
            idle: false,
            idle_changed: false,
            saver: None,
            saver_seed: None,
            last_input: now,
            active_touch: None,
            round_press_times: HashMap::new(),
            current_foreground_app: None,
            plugin_tiles: HashMap::new(),
            adjustment_values: HashMap::new(),
            faulted_plugins: HashSet::new(),
        }
    }

    pub fn active_profile(&self) -> &str {
        &self.active_profile
    }

    /// Whether profiles currently follow the foreground app (config value unless overridden).
    pub fn follow_app_enabled(&self) -> bool {
        self.follow_app_override
            .unwrap_or(self.config.app.runtime.follow_active_app)
    }

    pub fn current_foreground_app(&self) -> Option<&str> {
        self.current_foreground_app.as_deref()
    }

    /// Clear gestures that cannot survive a serial disconnect and redraw on reconnect.
    pub fn handle_device_connected(&mut self, now: Instant) -> Vec<RuntimeEffect> {
        self.last_input = now;
        self.sleeping = false;
        self.saver = None;
        // Plugins must not be left holding a button the disconnected device can no longer release.
        let mut effects = self.release_active_touch();
        let mut held: Vec<RoundPress> = self.round_press_times.drain().map(|(_, v)| v).collect();
        held.sort_by_key(|h| h.at);
        effects.extend(held.iter().filter_map(|h| h.press.as_ref()).flat_map(|p| p.cancelled()));
        effects.extend(self.initial_effects());
        effects
    }

    /// Takes the in-flight touch and returns the `release` it still owes after a long press.
    fn release_active_touch(&mut self) -> Vec<RuntimeEffect> {
        self.active_touch
            .take()
            .filter(|t| t.long_fired)
            .and_then(|t| t.press)
            .map(|p| p.cancelled().to_vec())
            .unwrap_or_default()
    }

    /// Fires long presses as soon as `long_press_ms` elapsed, while the control is still held.
    /// The daemon calls this on every loop pass.
    pub fn poll_long_press(&mut self, now: Instant) -> Vec<RuntimeEffect> {
        let hold = Duration::from_millis(self.config.app.runtime.long_press_ms);
        let threshold = self.config.app.runtime.swipe_threshold_px as i32;
        let mut effects = Vec::new();

        let due_touch = self.active_touch.as_ref().is_some_and(|t| {
            !t.long_fired
                && now.saturating_duration_since(t.started_at) >= hold
                && (t.last_x as i32 - t.start_x as i32).abs() < threshold
                && (t.last_y as i32 - t.start_y as i32).abs() < threshold
        });
        if due_touch {
            let (press, slot) = self
                .active_touch
                .as_ref()
                .map(|t| (t.press.clone(), t.start_slot))
                .unwrap_or_default();
            let long_action = slot
                .and_then(|s| self.button_for_slot(s))
                .and_then(|b| b.long_press_action.clone());
            if press.is_some() || long_action.is_some() {
                if let Some(t) = self.active_touch.as_mut() {
                    t.long_fired = true;
                }
            }
            if let Some(p) = press {
                effects.extend([p.effect("press"), p.effect("long_press")]);
            } else if let Some(action) = long_action {
                effects.extend(self.dispatch_button_action(action, true, now));
            }
        }

        let mut due_round: Vec<u8> = self
            .round_press_times
            .iter()
            .filter(|(_, h)| !h.long_fired && now.saturating_duration_since(h.at) >= hold)
            .map(|(idx, _)| *idx)
            .collect();
        due_round.sort_unstable();
        for idx in due_round {
            let press = self.round_press_times.get(&idx).and_then(|h| h.press.clone());
            let long_action = self
                .round_binding(idx)
                .and_then(|b| b.long_press_action)
                .or((idx == 0).then_some(ActionSpec::InternalProfileToggleLock));
            if press.is_none() && long_action.is_none() {
                continue;
            }
            if let Some(h) = self.round_press_times.get_mut(&idx) {
                h.long_fired = true;
            }
            if let Some(p) = press {
                effects.push(p.effect("long_press"));
            } else if let Some(action) = long_action {
                effects.extend(self.dispatch_button_action(action, true, now));
            }
        }
        effects
    }

    /// Initial effects pushed when connecting or waking the device.
    pub fn initial_effects(&self) -> Vec<RuntimeEffect> {
        let mut effects = vec![
            RuntimeEffect::SetBacklight(self.brightness),
            RuntimeEffect::SetLeds(self.build_leds()),
            RuntimeEffect::RenderTiles(self.build_all_tiles()),
        ];
        effects.extend(self.visible_plugin_render_requests(None));
        effects
    }

    /// Applies an out-of-process plugin `tile.update` and re-renders any matching visible slots.
    pub fn handle_plugin_tile_update(
        &mut self,
        plugin: &str,
        action: &str,
        ov: PluginTileOverride,
    ) -> Vec<RuntimeEffect> {
        self.handle_plugin_tile_update_for(plugin, action, None, ov)
    }

    /// Like [`Self::handle_plugin_tile_update`], but a `Some(params)` update only targets the
    /// buttons whose canonical `params` match; `None` updates every button of the action.
    pub fn handle_plugin_tile_update_for(
        &mut self,
        plugin: &str,
        action: &str,
        params: Option<&serde_json::Value>,
        ov: PluginTileOverride,
    ) -> Vec<RuntimeEffect> {
        self.faulted_plugins.remove(plugin);
        param_insert(&mut self.plugin_tiles, plugin, action, params, ov);
        if self.sleeping {
            return Vec::new();
        }
        let canon = params.map(canonical_params);
        let updates = self.matching_visible_plugin_tiles(plugin, Some(action), canon.as_deref());
        if updates.is_empty() {
            Vec::new()
        } else {
            vec![RuntimeEffect::RenderTiles(updates)]
        }
    }

    /// Stores a plugin `adjustment.value` and redraws visible buttons whose `value_from` matches.
    /// `params = None` applies to every `value_from` button of that adjustment.
    pub fn handle_adjustment_value(
        &mut self,
        plugin: &str,
        adjustment: &str,
        params: Option<&serde_json::Value>,
        display_value: &str,
    ) -> Vec<RuntimeEffect> {
        let canon = params.map(canonical_params);
        let unchanged = match &canon {
            Some(c) => {
                self.adjustment_values
                    .get(&(plugin.to_owned(), adjustment.to_owned(), Some(c.clone())))
                    .map(String::as_str)
                    == Some(display_value)
            }
            None => {
                let narrower = self
                    .adjustment_values
                    .keys()
                    .any(|(p, a, k)| p == plugin && a == adjustment && k.is_some());
                !narrower
                    && self
                        .adjustment_values
                        .get(&(plugin.to_owned(), adjustment.to_owned(), None))
                        .map(String::as_str)
                        == Some(display_value)
            }
        };
        if unchanged {
            return Vec::new();
        }
        param_insert(
            &mut self.adjustment_values,
            plugin,
            adjustment,
            params,
            display_value.to_owned(),
        );
        if self.sleeping {
            return Vec::new();
        }
        let updates: Vec<(u8, TileSpec)> = self
            .current_page()
            .buttons
            .iter()
            .filter(|b| b.slot < 15)
            .filter(|b| {
                b.value_from.as_ref().is_some_and(|vf| {
                    vf.plugin == plugin
                        && vf.adjustment == adjustment
                        && canon.as_deref().is_none_or(|c| c == canonical_params(&vf.params))
                })
            })
            .filter_map(|b| self.tile_for_slot(b.slot, false).map(|t| (b.slot, t)))
            .collect();
        if updates.is_empty() {
            Vec::new()
        } else {
            vec![RuntimeEffect::RenderTiles(updates)]
        }
    }

    /// Forgets every plugin fault so reloaded plugins get a fresh chance (no redraw; callers
    /// follow with [`Self::reload_config`]).
    pub fn clear_plugin_faults(&mut self) {
        self.faulted_plugins.clear();
    }

    /// Clears any prior fault badge for `plugin` and asks it to render any visible slots.
    pub fn handle_plugin_connected(&mut self, plugin: &str) -> Vec<RuntimeEffect> {
        let cleared = self.faulted_plugins.remove(plugin);
        let mut effects = Vec::new();
        if cleared && !self.sleeping {
            let updates = self.matching_visible_plugin_tiles(plugin, None, None);
            if !updates.is_empty() {
                effects.push(RuntimeEffect::RenderTiles(updates));
            }
        }
        effects.extend(self.visible_plugin_render_requests(Some(plugin)));
        effects
    }

    /// Marks `plugin` as faulted and adds an `"ERR"` badge to any matching visible slots.
    pub fn handle_plugin_fault(&mut self, plugin: &str) -> Vec<RuntimeEffect> {
        self.faulted_plugins.insert(plugin.to_owned());
        if self.sleeping {
            return Vec::new();
        }
        let updates = self.matching_visible_plugin_tiles(plugin, None, None);
        if updates.is_empty() {
            Vec::new()
        } else {
            vec![RuntimeEffect::RenderTiles(updates)]
        }
    }

    /// Processes a hardware input event and returns resulting actions and display updates.
    pub fn handle_event(&mut self, event: &DeviceEvent, now: Instant) -> Vec<RuntimeEffect> {
        // Only physical input counts as activity; device logs, MIDI and unknown frames must
        // neither reset the idle timer nor wake the screen.
        if matches!(
            event,
            DeviceEvent::Log(_) | DeviceEvent::Midi(_) | DeviceEvent::Unknown { .. }
        ) {
            return Vec::new();
        }
        self.last_input = now;
        if self.sleeping {
            self.sleeping = false;
            self.saver = None;
            return self.initial_effects();
        }

        self.end_stepping(event, now);

        match event {
            DeviceEvent::Touch {
                kind,
                touch_id,
                x,
                y,
                slot,
                ..
            } => self.handle_touch(*kind, *touch_id, *x, *y, *slot, now),
            DeviceEvent::Encoder { control, delta } => {
                self.handle_encoder_turn(*control, *delta, now)
            }
            DeviceEvent::Button { control, pressed } => {
                self.handle_button(*control, *pressed, now)
            }
            DeviceEvent::Log(_) | DeviceEvent::Midi(_) | DeviceEvent::Unknown { .. } => Vec::new(),
        }
    }

    /// Updates active profile when the Windows foreground process changes.
    pub fn handle_foreground_app(
        &mut self,
        process_name: Option<&str>,
        now: Instant,
    ) -> Vec<RuntimeEffect> {
        self.current_foreground_app = process_name.map(str::to_owned);
        if !self.follow_app_enabled() || self.app_locked {
            return Vec::new();
        }
        let own = process_name.and_then(|p| self.config.find_profile_for_process(p));
        if own.is_none() && self.opened_by_hand {
            return Vec::new();
        }
        let target = own.unwrap_or(&self.config.app.runtime.default_profile).to_owned();
        self.opened_by_hand = false;

        if target != self.active_profile {
            return self.switch_profile(&target, now);
        }
        Vec::new()
    }

    /// Fixes the screensaver seed so animations are reproducible (tests); `None` uses the clock.
    pub fn set_screensaver_seed(&mut self, seed: Option<u64>) {
        self.saver_seed = seed;
    }

    /// Whether an animated idle screensaver is running.
    pub fn screensaver_active(&self) -> bool {
        self.saver.is_some()
    }

    /// The daemon finished writing the last `ScreensaverFrame`; the next one is due one
    /// interval from `now`. Frames are never queued: slow writes simply lower the frame rate.
    pub fn screensaver_frame_done(&mut self, now: Instant) {
        let interval = self.config.app.device.screensaver_interval();
        if let Some(saver) = self.saver.as_mut() {
            saver.frame_in_flight = false;
            // Snow keeps its pace: the time of the write counts as part of the interval.
            if saver.mode != ScreensaverMode::Snow {
                saver.next_frame_at = now + interval;
            }
        }
    }

    /// Checks the idle timeout and enters the configured screensaver; while an animated one runs,
    /// emits the next frame once its interval elapsed and the previous write finished.
    pub fn tick(&mut self, now: Instant) -> Vec<RuntimeEffect> {
        let timeout_sec = self.config.app.device.screensaver_timeout_sec;
        if !self.sleeping
            && timeout_sec > 0
            && now.saturating_duration_since(self.last_input) >= Duration::from_secs(timeout_sec)
        {
            return self.enter_idle_screensaver(now);
        }
        if std::mem::take(&mut self.idle_changed) && self.sleeping && self.idle {
            if timeout_sec > 0 {
                return self.enter_idle_screensaver(now);
            }
            self.sleeping = false;
            self.saver = None;
            return self.initial_effects();
        }
        if self
            .saver
            .as_ref()
            .is_some_and(|s| !s.frame_in_flight && now >= s.next_frame_at)
        {
            return self.next_screensaver_frame(now);
        }
        Vec::new()
    }

    fn enter_idle_screensaver(&mut self, now: Instant) -> Vec<RuntimeEffect> {
        self.sleeping = true;
        self.idle = true;
        self.saver = None;
        let mode = self.config.app.device.screensaver_mode;
        let mut effects = self.release_active_touch();
        if mode == ScreensaverMode::Blank {
            effects.extend([
                RuntimeEffect::SetBacklight(0),
                RuntimeEffect::SetLeds(self.build_leds()),
                RuntimeEffect::BlankScreen,
            ]);
            return effects;
        }
        let seed = self.saver_seed.unwrap_or_else(clock_seed);
        self.saver = Some(Screensaver {
            mode,
            seed,
            step: 0,
            life: None,
            snow: None,
            next_frame_at: now,
            frame_in_flight: false,
        });
        match mode {
            ScreensaverMode::LedRainbow => {
                effects.extend([RuntimeEffect::SetBacklight(0), RuntimeEffect::BlankScreen]);
            }
            _ => {
                let dim = self.config.app.device.screensaver_dim_level.min(10);
                effects.extend([
                    RuntimeEffect::SetBacklight(dim),
                    RuntimeEffect::SetLeds(self.build_leds()),
                ]);
            }
        }
        effects.extend(self.next_screensaver_frame(now));
        effects
    }

    fn next_screensaver_frame(&mut self, now: Instant) -> Vec<RuntimeEffect> {
        let interval = self.config.app.device.screensaver_interval();
        let snow_speed = self.config.app.device.snow_speed();
        let Some(saver) = self.saver.as_mut() else {
            return Vec::new();
        };
        let step = saver.step;
        saver.step += 1;
        saver.next_frame_at = now + interval;
        match saver.mode {
            ScreensaverMode::Blank => Vec::new(),
            ScreensaverMode::LedRainbow => vec![RuntimeEffect::SetLeds(self.build_leds())],
            ScreensaverMode::Starfield => {
                saver.frame_in_flight = true;
                vec![RuntimeEffect::ScreensaverFrame(starfield_frame_rgb565_le(
                    saver.seed, step,
                ))]
            }
            ScreensaverMode::Life => {
                let seed = saver.seed;
                let board = saver.life.get_or_insert_with(|| LifeBoard::new(seed));
                if step > 0 {
                    board.advance();
                }
                let frame = board.render_rgb565_le();
                saver.frame_in_flight = true;
                vec![RuntimeEffect::ScreensaverFrame(frame)]
            }
            ScreensaverMode::Snow => {
                let seed = saver.seed;
                let scene = saver.snow.get_or_insert_with(|| SnowScene::new(seed));
                scene.advance(interval.as_secs_f32(), snow_speed);
                let frame = scene.render_rgb565_le();
                saver.frame_in_flight = true;
                vec![RuntimeEffect::ScreensaverFrame(frame)]
            }
        }
    }

    /// Hot-reloads configuration while preserving brightness/lock state if still valid.
    pub fn reload_config(&mut self, new_store: ConfigStore, _now: Instant) -> Vec<RuntimeEffect> {
        // Other edits leave the level that a dial or button set.
        if new_store.app.device.brightness != self.config.app.device.brightness {
            self.brightness = new_store.app.device.brightness.min(10);
        }
        if !new_store.profiles.contains_key(&self.active_profile) {
            self.active_profile = new_store.app.runtime.default_profile.clone();
            self.opened_by_hand = false;
            self.page_index = 0;
            self.folder_stack.clear();
        } else {
            let page_count = new_store.profiles[&self.active_profile].pages.len();
            if self.page_index >= page_count {
                self.page_index = 0;
            }
            self.folder_stack.retain(|fid| {
                new_store.profiles[&self.active_profile]
                    .folders
                    .iter()
                    .any(|f| &f.id == fid)
            });
        }
        let (old, new) = (&self.config.app.device, &new_store.app.device);
        let never = |d: &crate::config::DeviceConfig| d.screensaver_timeout_sec == 0;
        self.idle_changed |= old.screensaver_mode != new.screensaver_mode || never(old) != never(new);
        let dim = new.screensaver_dim_level.min(10);
        let dimmed = dim != old.screensaver_dim_level.min(10)
            && self.saver.as_ref().is_some_and(|s| s.mode != ScreensaverMode::LedRainbow);
        self.config = new_store;
        if self.sleeping && dimmed {
            vec![RuntimeEffect::SetBacklight(dim)]
        } else if self.sleeping {
            Vec::new()
        } else {
            self.initial_effects()
        }
    }

    fn handle_touch(
        &mut self,
        kind: TouchKind,
        touch_id: u8,
        x: u16,
        y: u16,
        slot: Option<u8>,
        now: Instant,
    ) -> Vec<RuntimeEffect> {
        let mut effects = Vec::new();
        match kind {
            TouchKind::Down => {
                if let Some(active) = self.active_touch.as_mut() {
                    if active.touch_id == touch_id {
                        active.last_x = x;
                        active.last_y = y;
                    }
                    return effects;
                }
                self.active_touch = Some(ActiveTouch {
                    press: slot.and_then(|s| self.plugin_press_for_slot(s)),
                    touch_id,
                    start_x: x,
                    start_y: y,
                    last_x: x,
                    last_y: y,
                    start_slot: slot,
                    started_at: now,
                    long_fired: false,
                });
                if let Some(s) = slot {
                    if let Some(tile) = self.tile_for_slot(s, true) {
                        effects.push(RuntimeEffect::RenderTiles(vec![(s, tile)]));
                    }
                }
            }
            TouchKind::Up => {
                let Some(active) = self.active_touch.take() else {
                    return effects;
                };

                let end_x = if x == active.start_x { active.last_x } else { x };
                let end_y = if y == active.start_y { active.last_y } else { y };
                let dx = end_x as i32 - active.start_x as i32;
                let dy = end_y as i32 - active.start_y as i32;
                let threshold = self.config.app.runtime.swipe_threshold_px as i32;

                let mut action_effects = Vec::new();
                if !active.long_fired && dx.abs() >= threshold && dx.abs() > dy.abs() {
                    // A swipe is not a tap: the tile where it began does nothing.
                    let page = self.current_page();
                    let (bound, default) = if dx < 0 {
                        (page.on_swipe_left.clone(), ActionSpec::InternalPageNext)
                    } else {
                        (page.on_swipe_right.clone(), ActionSpec::InternalPagePrev)
                    };
                    action_effects = self.dispatch_button_action(bound.unwrap_or(default), false, now);
                } else if let Some(press) = &active.press {
                    let same_slot = slot.is_none() || slot == active.start_slot;
                    if active.long_fired {
                        action_effects.push(press.effect("release"));
                    } else if same_slot {
                        action_effects.push(press.effect("press"));
                        let held = now.saturating_duration_since(active.started_at);
                        if held >= Duration::from_millis(self.config.app.runtime.long_press_ms) {
                            action_effects.push(press.effect("long_press"));
                        }
                        action_effects.push(press.effect("release"));
                    }
                } else if let Some(s) = active.start_slot.filter(|_| !active.long_fired) {
                    let same_slot = slot.is_none() || slot == Some(s);
                    if same_slot {
                        let long_press = now.saturating_duration_since(active.started_at)
                            >= Duration::from_millis(self.config.app.runtime.long_press_ms);
                        if let Some(btn) = self.button_for_slot(s).cloned() {
                            let chosen = if long_press {
                                btn.long_press_action.or(btn.action)
                            } else {
                                btn.action
                            };
                            if let Some(action) = chosen {
                                action_effects =
                                    self.dispatch_button_action(action, long_press, now);
                            }
                        }
                    }
                }

                let has_full_redraw = action_effects.iter().any(|effect| {
                    matches!(effect, RuntimeEffect::BlankScreen | RuntimeEffect::ScreensaverFrame(_))
                        || matches!(effect, RuntimeEffect::RenderTiles(v) if v.len() > 1)
                });
                if !has_full_redraw {
                    if let Some(s) = active.start_slot {
                        if let Some(tile) = self.tile_for_slot(s, false) {
                            effects.push(RuntimeEffect::RenderTiles(vec![(s, tile)]));
                        }
                    }
                }
                effects.extend(action_effects);
            }
        }
        effects
    }

    /// The plugin action on `slot` that handles its own long press; `None` for a tile with a
    /// `long_press_action`.
    fn plugin_press_for_slot(&self, slot: u8) -> Option<PluginPress> {
        let btn = self.button_for_slot(slot)?;
        if btn.long_press_action.is_some() {
            return None;
        }
        match btn.action.as_ref()? {
            ActionSpec::PluginAction {
                plugin,
                action,
                params,
            } => Some(PluginPress {
                plugin: plugin.clone(),
                action: action.clone(),
                params: params.clone(),
            }),
            _ => None,
        }
    }

    fn handle_encoder_turn(
        &mut self,
        control: ControlCode,
        delta: i8,
        now: Instant,
    ) -> Vec<RuntimeEffect> {
        let Some(index) = encoder_index(control) else {
            return Vec::new();
        };
        let prof = &self.config.profiles[&self.active_profile];
        let enc = match &self.stepping {
            Some((Stepping::Dial(enc), _)) => enc.clone(),
            _ => match prof.encoders.iter().find(|e| e.index == index) {
                Some(enc) => enc.clone(),
                None => return Vec::new(),
            },
        };

        // `signed` keeps the rotation direction (used by `on_rotate`); cw/ccw bindings already
        // encode the direction, so they use the absolute detent count.
        let (action, signed) = if let Some(action) = &enc.on_rotate {
            (action.clone(), true)
        } else if delta > 0 && enc.on_rotate_cw.is_some() {
            (enc.on_rotate_cw.clone().unwrap(), false)
        } else if delta < 0 && enc.on_rotate_ccw.is_some() {
            (enc.on_rotate_ccw.clone().unwrap(), false)
        } else {
            return Vec::new();
        };
        let detents = (delta as i32).abs();
        if detents == 0 {
            return Vec::new();
        }
        let clicks = if signed { delta as i32 } else { detents };
        if let ActionSpec::InternalProfileStep { .. } = action {
            self.stepping = Some((Stepping::Dial(enc), now));
        }
        self.dispatch_encoder_action(action, clicks, detents, now)
    }

    /// Routes an encoder rotation: internal actions run through `apply_internal` once per
    /// detent, `plugin.action` fires one press + release per detent, everything else becomes an effect.
    fn dispatch_encoder_action(
        &mut self,
        action: ActionSpec,
        clicks: i32,
        detents: i32,
        now: Instant,
    ) -> Vec<RuntimeEffect> {
        match action {
            ActionSpec::PluginAdjustment {
                plugin,
                adjustment,
                params,
            } => vec![RuntimeEffect::InvokePluginAdjustment {
                plugin,
                adjustment,
                params,
                delta: clicks,
            }],
            ActionSpec::PluginAction {
                plugin,
                action,
                params,
            } => {
                let press = PluginPress {
                    plugin,
                    action,
                    params,
                };
                (0..detents).flat_map(|_| press.tap()).collect()
            }
            ActionSpec::InternalBrightnessStep { delta: step } => {
                // Scale the configured step by the (signed) rotation in a single application.
                let total = (step as i32 * clicks).clamp(i8::MIN as i32, i8::MAX as i32) as i8;
                self.apply_internal(&ActionSpec::InternalBrightnessStep { delta: total }, now)
            }
            // One redraw, however fast the dial turns.
            ActionSpec::InternalProfileStep { delta: step } => self.step_profile(i32::from(step) * clicks, now),
            ref a if is_internal_action(a) => {
                let mut effects = Vec::new();
                for _ in 0..detents {
                    effects.extend(self.apply_internal(a, now));
                }
                effects
            }
            other => vec![RuntimeEffect::ExecuteAction {
                action: other,
                clicks,
            }],
        }
    }

    fn handle_button(
        &mut self,
        control: ControlCode,
        pressed: bool,
        now: Instant,
    ) -> Vec<RuntimeEffect> {
        if let Some(index) = encoder_index(control) {
            if pressed {
                let prof = &self.config.profiles[&self.active_profile];
                if let Some(action) = prof
                    .encoders
                    .iter()
                    .find(|e| e.index == index)
                    .and_then(|e| e.on_press.clone())
                {
                    return self.dispatch_action(action, 1, now);
                }
            }
            return Vec::new();
        }

        if let Some(round_idx) = round_button_index(control) {
            if pressed {
                // Round 1 keeps legacy behaviour: its long press is the profile lock.
                let press = if round_idx == 0 {
                    None
                } else {
                    self.round_early_press(round_idx)
                };
                let mut effects = Vec::new();
                if let Some(p) = &press {
                    effects.push(p.effect("press"));
                }
                self.round_press_times
                    .insert(round_idx, RoundPress { at: now, press, long_fired: false });
                return effects;
            }
            let held = self.round_press_times.remove(&round_idx);
            let long_fired = held.as_ref().is_some_and(|h| h.long_fired);
            let started = held.as_ref().map_or(now, |h| h.at);
            let long_press = now.saturating_duration_since(started)
                >= Duration::from_millis(self.config.app.runtime.long_press_ms);
            if let Some(press) = held.and_then(|h| h.press) {
                let mut effects = Vec::new();
                if long_press && !long_fired {
                    effects.push(press.effect("long_press"));
                }
                effects.push(press.effect("release"));
                return effects;
            }
            if long_fired {
                return Vec::new();
            }

            let binding = self.round_binding(round_idx);
            let action = match (round_idx, binding, long_press) {
                (0, Some(b), true) => b
                    .long_press_action
                    .or(Some(ActionSpec::InternalProfileToggleLock)),
                (0, Some(b), false) => b.action.or(Some(ActionSpec::InternalFolderBack)),
                (0, None, true) => Some(ActionSpec::InternalProfileToggleLock),
                (0, None, false) => Some(ActionSpec::InternalFolderBack),
                (_, Some(b), true) => b.long_press_action.or(b.action),
                (_, Some(b), false) => b.action,
                (_, None, _) => None,
            };

            if let Some(act) = action {
                if let (ActionSpec::InternalProfileStep { .. }, Some(binding)) = (&act, self.round_binding(round_idx)) {
                    self.stepping = Some((Stepping::Round(round_idx, binding), now));
                }
                return self.dispatch_button_action(act, long_press, now);
            }
        }

        Vec::new()
    }

    /// `press`-on-down plugin action of round button `idx` (needs no `long_press_action`).
    fn round_early_press(&self, idx: u8) -> Option<PluginPress> {
        let binding = self.round_binding(idx)?;
        if binding.long_press_action.is_some() {
            return None;
        }
        match binding.action? {
            ActionSpec::PluginAction {
                plugin,
                action,
                params,
            } => Some(PluginPress {
                plugin,
                action,
                params,
            }),
            _ => None,
        }
    }

    fn dispatch_button_action(
        &mut self,
        action: ActionSpec,
        long_press: bool,
        now: Instant,
    ) -> Vec<RuntimeEffect> {
        if let ActionSpec::PluginAction {
            plugin,
            action,
            params,
        } = action
        {
            let press = PluginPress {
                plugin,
                action,
                params,
            };
            return if long_press {
                vec![press.effect("long_press")]
            } else {
                press.tap().to_vec()
            };
        }
        self.dispatch_action(action, 1, now)
    }

    fn dispatch_action(
        &mut self,
        action: ActionSpec,
        clicks: i32,
        now: Instant,
    ) -> Vec<RuntimeEffect> {
        if is_internal_action(&action) {
            self.apply_internal(&action, now)
        } else if let ActionSpec::PluginAction {
            plugin,
            action,
            params,
        } = action
        {
            PluginPress {
                plugin,
                action,
                params,
            }
            .tap()
            .to_vec()
        } else {
            vec![RuntimeEffect::ExecuteAction { action, clicks }]
        }
    }

    fn page_redraw_effects(&self) -> Vec<RuntimeEffect> {
        let mut effects = vec![RuntimeEffect::RenderTiles(self.build_all_tiles())];
        effects.extend(self.visible_plugin_render_requests(None));
        effects
    }

    fn apply_internal(&mut self, action: &ActionSpec, _now: Instant) -> Vec<RuntimeEffect> {
        match action {
            ActionSpec::InternalPageNext => {
                if !self.folder_stack.is_empty() {
                    return Vec::new();
                }
                let count = self.config.profiles[&self.active_profile].pages.len();
                if count > 1 {
                    self.page_index = (self.page_index + 1) % count;
                    return self.page_redraw_effects();
                }
                Vec::new()
            }
            ActionSpec::InternalPagePrev => {
                if !self.folder_stack.is_empty() {
                    return Vec::new();
                }
                let count = self.config.profiles[&self.active_profile].pages.len();
                if count > 1 {
                    self.page_index = (self.page_index + count - 1) % count;
                    return self.page_redraw_effects();
                }
                Vec::new()
            }
            ActionSpec::InternalPageGoto { page } => {
                self.folder_stack.clear();
                let pages = &self.config.profiles[&self.active_profile].pages;
                if let Some(pos) = pages.iter().position(|p| &p.id == page) {
                    self.page_index = pos;
                    return self.page_redraw_effects();
                }
                Vec::new()
            }
            ActionSpec::InternalFolderOpen { folder } => {
                let exists = self.config.profiles[&self.active_profile]
                    .folders
                    .iter()
                    .any(|f| &f.id == folder);
                if exists {
                    self.folder_stack.push(folder.clone());
                    return self.page_redraw_effects();
                }
                Vec::new()
            }
            ActionSpec::InternalFolderBack => {
                if self.folder_stack.pop().is_some() {
                    return self.page_redraw_effects();
                }
                if self.page_index != 0 {
                    self.page_index = 0;
                    return self.page_redraw_effects();
                }
                Vec::new()
            }
            ActionSpec::InternalProfileSwitch { profile } => {
                if self.config.profiles.contains_key(profile) {
                    let profile = profile.clone();
                    return self.open_profile(&profile, _now);
                }
                Vec::new()
            }
            ActionSpec::InternalProfileStep { delta } => self.step_profile(i32::from(*delta), _now),
            ActionSpec::InternalProfileToggleLock => {
                self.app_locked = !self.app_locked;
                vec![
                    RuntimeEffect::SetLeds(self.build_leds()),
                    RuntimeEffect::Vibrate(1),
                ]
            }
            ActionSpec::InternalFollowAppToggle => {
                self.set_follow_app(!self.follow_app_enabled(), _now)
            }
            ActionSpec::InternalFollowAppSet { enabled } => self.set_follow_app(*enabled, _now),
            ActionSpec::InternalBrightnessStep { delta } => {
                let next = (self.brightness as i16 + *delta as i16).clamp(1, 10) as u8;
                if next != self.brightness {
                    self.brightness = next;
                    // LED colours follow the backlight level.
                    return vec![
                        RuntimeEffect::SetBacklight(self.brightness),
                        RuntimeEffect::SetLeds(self.build_leds()),
                    ];
                }
                Vec::new()
            }
            ActionSpec::InternalPluginRestart { plugin } => {
                let mut effects = vec![RuntimeEffect::RestartPlugin {
                    plugin: plugin.clone(),
                }];
                if self.faulted_plugins.remove(plugin) && !self.sleeping {
                    let updates = self.matching_visible_plugin_tiles(plugin, None, None);
                    if !updates.is_empty() {
                        effects.push(RuntimeEffect::RenderTiles(updates));
                    }
                }
                effects.push(RuntimeEffect::Vibrate(1));
                effects
            }
            ActionSpec::InternalSleep => {
                // The manual sleep action always blanks, whatever `screensaver_mode` says.
                self.sleeping = true;
                self.idle = false;
                self.saver = None;
                let mut effects = self.release_active_touch();
                effects.extend([
                    RuntimeEffect::SetBacklight(0),
                    RuntimeEffect::SetLeds(self.build_leds()),
                    RuntimeEffect::BlankScreen,
                ]);
                effects
            }
            _ => Vec::new(),
        }
    }

    fn set_follow_app(&mut self, enabled: bool, now: Instant) -> Vec<RuntimeEffect> {
        self.follow_app_override = Some(enabled);
        let mut effects = vec![RuntimeEffect::Vibrate(1)];
        if enabled {
            // Catch up with the app that is already in the foreground.
            let fg = self.current_foreground_app.clone();
            effects.extend(self.handle_foreground_app(fg.as_deref(), now));
        }
        effects
    }

    /// Opens a profile for the user. It stays until a program with a profile of its own comes to
    /// the front; the default profile goes back to following every program.
    fn open_profile(&mut self, profile: &str, now: Instant) -> Vec<RuntimeEffect> {
        self.opened_by_hand = profile != self.config.app.runtime.default_profile;
        self.switch_profile(profile, now)
    }

    fn step_profile(&mut self, by: i32, now: Instant) -> Vec<RuntimeEffect> {
        let order = self.config.profile_order();
        let at = order.iter().position(|name| *name == self.active_profile).unwrap_or(0);
        let next = order[(at as i32 + by).rem_euclid(order.len() as i32) as usize].to_owned();
        if next == self.active_profile {
            return Vec::new();
        }
        self.open_profile(&next, now)
    }

    /// Any other control, or a pause, gives the control back to the profile on screen.
    fn end_stepping(&mut self, event: &DeviceEvent, now: Instant) {
        let Some((stepping, last)) = &self.stepping else { return };
        let in_time = now.saturating_duration_since(*last) < PROFILE_STEP_GRACE;
        let goes_on = match (stepping, event) {
            (Stepping::Dial(enc), DeviceEvent::Encoder { control, .. }) => {
                in_time && encoder_index(*control) == Some(enc.index)
            }
            (Stepping::Round(idx, _), DeviceEvent::Button { control, pressed }) => {
                // A press that began in time may be let go later.
                round_button_index(*control) == Some(*idx) && (in_time || !*pressed)
            }
            // Letting go of something else says nothing.
            (_, DeviceEvent::Button { pressed: false, .. }) => true,
            _ => false,
        };
        if !goes_on {
            self.stepping = None;
        }
    }

    fn switch_profile(&mut self, profile: &str, _now: Instant) -> Vec<RuntimeEffect> {
        self.active_profile = profile.to_owned();
        self.page_index = 0;
        self.folder_stack.clear();
        let mut effects = self.release_active_touch();
        effects.extend([
            RuntimeEffect::SetLeds(self.build_leds()),
            RuntimeEffect::RenderTiles(self.build_all_tiles()),
        ]);
        effects.extend(self.visible_plugin_render_requests(None));
        effects
    }

    fn current_page(&self) -> &PageConfig {
        let prof = &self.config.profiles[&self.active_profile];
        if let Some(folder_id) = self.folder_stack.last() {
            if let Some(folder) = prof.folders.iter().find(|f| &f.id == folder_id) {
                return folder;
            }
        }
        &prof.pages[self.page_index.min(prof.pages.len() - 1)]
    }

    fn button_for_slot(&self, slot: u8) -> Option<&ButtonConfig> {
        self.current_page().buttons.iter().find(|b| b.slot == slot)
    }

    fn tile_for_slot(&self, slot: u8, pressed: bool) -> Option<TileSpec> {
        if slot >= 15 {
            return None;
        }
        let spec = match self.button_for_slot(slot) {
            Some(btn) => {
                let mut spec = TileSpec {
                    pressed,
                    ..btn.tile_spec()
                };
                if let Some(ActionSpec::PluginAction {
                    plugin,
                    action,
                    params,
                }) = btn.action.as_ref()
                {
                    if let Some(ov) = param_get(&self.plugin_tiles, plugin, action, params) {
                        if let Some(label) = &ov.label {
                            spec.label = label.clone();
                        }
                        if let Some(sub) = &ov.sublabel {
                            spec.sublabel = if sub.is_empty() {
                                None
                            } else {
                                Some(sub.clone())
                            };
                        }
                        if let Some(fg) = ov.fg {
                            spec.fg = fg;
                        }
                        if let Some(bg) = ov.bg {
                            spec.bg = bg;
                        }
                        if let Some(accent) = ov.accent {
                            spec.accent = Some(accent);
                        }
                        if let Some(badge) = &ov.badge {
                            spec.badge = if badge.is_empty() {
                                None
                            } else {
                                Some(badge.clone())
                            };
                        }
                        if let Some(bytes) = &ov.icon_bytes {
                            spec.icon_bytes = Some(bytes.clone());
                        }
                    }
                    if self.faulted_plugins.contains(plugin) {
                        spec.badge = Some("ERR".to_owned());
                        spec.accent = Some(Rgb::new(239, 68, 68));
                    }
                }
                if let Some(vf) = &btn.value_from {
                    if let Some(value) =
                        param_get(&self.adjustment_values, &vf.plugin, &vf.adjustment, &vf.params)
                    {
                        spec.sublabel = if value.is_empty() {
                            None
                        } else {
                            Some(value.clone())
                        };
                    }
                }
                spec
            }
            None => TileSpec {
                bg: Rgb::BLACK,
                ..Default::default()
            },
        };
        Some(spec)
    }

    fn visible_plugin_render_requests(&self, filter_plugin: Option<&str>) -> Vec<RuntimeEffect> {
        let mut out = Vec::new();
        for btn in &self.current_page().buttons {
            if btn.slot >= 15 {
                continue;
            }
            if let Some(ActionSpec::PluginAction {
                plugin,
                action,
                params,
            }) = btn.action.as_ref()
            {
                if filter_plugin.is_none_or(|p| p == plugin) {
                    out.push(RuntimeEffect::RequestPluginTileRender {
                        plugin: plugin.clone(),
                        action: action.clone(),
                        params: params.clone(),
                    });
                }
            }
        }
        out
    }

    fn matching_visible_plugin_tiles(
        &self,
        plugin_name: &str,
        action_filter: Option<&str>,
        params_filter: Option<&str>,
    ) -> Vec<(u8, TileSpec)> {
        let mut updates = Vec::new();
        for btn in &self.current_page().buttons {
            if btn.slot >= 15 {
                continue;
            }
            if let Some(ActionSpec::PluginAction {
                plugin,
                action,
                params,
            }) = btn.action.as_ref()
            {
                if plugin == plugin_name
                    && action_filter.is_none_or(|a| a == action)
                    && params_filter.is_none_or(|p| p == canonical_params(params))
                {
                    if let Some(tile) = self.tile_for_slot(btn.slot, false) {
                        updates.push((btn.slot, tile));
                    }
                }
            }
        }
        updates
    }

    pub fn build_all_tiles(&self) -> Vec<(u8, TileSpec)> {
        (0u8..15)
            .filter_map(|s| self.tile_for_slot(s, false).map(|t| (s, t)))
            .collect()
    }

    /// The LED colours as they should be right now.
    pub fn leds_effect(&self) -> RuntimeEffect {
        RuntimeEffect::SetLeds(self.build_leds())
    }

    /// Round-button LED colours scaled by the backlight level; all off while the screen sleeps.
    fn build_leds(&self) -> [(u8, u8, u8, u8); 4] {
        if self.sleeping {
            if let Some(saver) = self.saver.as_ref().filter(|s| s.mode == ScreensaverMode::LedRainbow) {
                // `step` counts emitted frames; the one on the LEDs is the last emitted.
                let colors = rainbow_led_colors(saver.step.saturating_sub(1));
                let level = self.brightness;
                return std::array::from_fn(|i| {
                    let c = colors[i];
                    (7 + i as u8, scale_led(c.r, level), scale_led(c.g, level), scale_led(c.b, level))
                });
            }
            return [(7, 0, 0, 0), (8, 0, 0, 0), (9, 0, 0, 0), (10, 0, 0, 0)];
        }
        let level = self.brightness;
        let leds = &self.config.profiles[&self.active_profile].leds;
        let c = |s: &str| parse_hex_color(s).unwrap_or(Rgb::WHITE);
        let r1 = c(&leds.round1);
        let r2 = c(&leds.round2);
        let r3 = c(&leds.round3);
        let r4 = if self.app_locked {
            Rgb::new(255, 165, 0)
        } else {
            c(&leds.round4)
        };
        let scaled = |code: u8, c: Rgb| {
            (
                code,
                scale_led(c.r, level),
                scale_led(c.g, level),
                scale_led(c.b, level),
            )
        };
        [scaled(7, r1), scaled(8, r2), scaled(9, r3), scaled(10, r4)]
    }

    fn round_binding(&self, idx: u8) -> Option<RoundButtonBinding> {
        if let Some((Stepping::Round(stepping, binding), _)) = &self.stepping {
            if *stepping == idx {
                return Some(binding.clone());
            }
        }
        let rb = &self.config.profiles[&self.active_profile].round_buttons;
        match idx {
            0 => rb.round1.clone(),
            1 => rb.round2.clone(),
            2 => rb.round3.clone(),
            3 => rb.round4.clone(),
            _ => None,
        }
    }
}

fn encoder_index(control: ControlCode) -> Option<u8> {
    match control {
        ControlCode::LeftEncoder1 => Some(0),
        ControlCode::LeftEncoder2 => Some(1),
        _ => None,
    }
}

fn round_button_index(control: ControlCode) -> Option<u8> {
    match control {
        ControlCode::RoundButton1 => Some(0),
        ControlCode::RoundButton2 => Some(1),
        ControlCode::RoundButton3 => Some(2),
        ControlCode::RoundButton4 => Some(3),
        _ => None,
    }
}

fn is_internal_action(action: &ActionSpec) -> bool {
    matches!(
        action,
        ActionSpec::InternalPageNext
            | ActionSpec::InternalPagePrev
            | ActionSpec::InternalPageGoto { .. }
            | ActionSpec::InternalFolderOpen { .. }
            | ActionSpec::InternalFolderBack
            | ActionSpec::InternalProfileSwitch { .. }
            | ActionSpec::InternalProfileStep { .. }
            | ActionSpec::InternalProfileToggleLock
            | ActionSpec::InternalBrightnessStep { .. }
            | ActionSpec::InternalSleep
            | ActionSpec::InternalFollowAppToggle
            | ActionSpec::InternalFollowAppSet { .. }
            | ActionSpec::InternalPluginRestart { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn test_store() -> ConfigStore {
        static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "loopdeck_state_test_{}_{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        crate::config::write_starter_configs(&dir, true).unwrap();
        let store = ConfigStore::load(&dir.join("config.toml")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        store
    }

    #[test]
    fn device_reconnect_discards_gestures_and_clears_sleep() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        st.handle_event(
            &DeviceEvent::Button {
                control: ControlCode::RoundButton1,
                pressed: true,
            },
            t0,
        );
        st.apply_internal(&ActionSpec::InternalSleep, t0);

        let reconnected = t0 + Duration::from_secs(600);
        let effects = st.handle_device_connected(reconnected);
        assert_eq!(st.last_input, reconnected);
        assert!(!st.sleeping);
        assert!(st.round_press_times.is_empty());
        assert!(effects.iter().any(
            |effect| matches!(effect, RuntimeEffect::RenderTiles(tiles) if tiles.len() == 15)
        ));
        assert!(st.tick(reconnected).is_empty());
    }

    #[test]
    fn swipe_changes_page_without_triggering_button() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);

        let down = DeviceEvent::Touch {
            kind: TouchKind::Down,
            touch_id: 0,
            x: 350,
            y: 40,
            slot: Some(3),
            raw_x: 350,
            raw_y: 41,
        };
        assert!(!st.handle_event(&down, t0).is_empty());

        let up_swipe_left = DeviceEvent::Touch {
            kind: TouchKind::Up,
            touch_id: 0,
            x: 150,
            y: 45,
            slot: Some(1),
            raw_x: 150,
            raw_y: 46,
        };
        let eff = st.handle_event(&up_swipe_left, t0 + Duration::from_millis(80));
        assert!(!eff
            .iter()
            .any(|e| matches!(e, RuntimeEffect::ExecuteAction { .. })));
        assert!(eff.iter().any(|e| matches!(e, RuntimeEffect::RenderTiles(_))));
        assert_eq!(st.current_page().id, "system");
    }

    /// Drags a finger over the top row and returns what follows from letting go.
    fn swipe(st: &mut RuntimeState, from: u16, to: u16) -> Vec<RuntimeEffect> {
        let t0 = Instant::now();
        let slot = |x: u16| Some(((x - 15) / 90) as u8);
        let down = st.handle_event(&touch(TouchKind::Down, from, slot(from)), t0);
        assert!(plugin_events(&down).is_empty());
        st.handle_event(&touch(TouchKind::Up, to, slot(to)), t0 + Duration::from_millis(80))
    }

    fn redrawn(effects: &[RuntimeEffect]) -> Vec<usize> {
        effects
            .iter()
            .filter_map(|e| match e {
                RuntimeEffect::RenderTiles(tiles) => Some(tiles.len()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_page_can_bind_swipes_to_a_plugin() {
        let mut st = RuntimeState::new(test_store(), Instant::now());
        // The swipe begins on a tile of a plugin, which must not hear of it.
        set_button(&mut st, 3, Some(plugin_action(serde_json::json!({ "tile": 3 }))), None, None);
        let profile = st.active_profile.clone();
        let page = &mut st.config.profiles.get_mut(&profile).unwrap().pages[0];
        page.on_swipe_left = Some(plugin_action(serde_json::json!({ "step": 1 })));

        let effects = swipe(&mut st, 350, 150);
        assert_eq!(plugin_events(&effects), ["press", "release"]);
        for effect in &effects {
            if let RuntimeEffect::InvokePluginAction { params, .. } = effect {
                assert_eq!(params, &serde_json::json!({ "step": 1 }));
            }
        }
        assert_eq!(redrawn(&effects), [1], "the touched tile no longer looks pressed");
        assert_eq!(st.current_page().id, "main");

        // The other direction still changes the page, and so do swipes on other pages.
        assert!(plugin_events(&swipe(&mut st, 150, 350)).is_empty());
        assert_eq!(st.current_page().id, "system");
        swipe(&mut st, 350, 150);
        assert_eq!(st.current_page().id, "main");
    }

    #[test]
    fn swipes_take_any_action_and_work_in_folders() {
        let mut st = RuntimeState::new(test_store(), Instant::now());
        let profile = st.active_profile.clone();
        let config = st.config.profiles.get_mut(&profile).unwrap();
        config.pages[0].on_swipe_left = Some(ActionSpec::InternalFolderOpen { folder: "tools".into() });
        let folder = config.folders.iter_mut().find(|f| f.id == "tools").unwrap();
        folder.on_swipe_right = Some(ActionSpec::InternalFolderBack);

        swipe(&mut st, 350, 150);
        assert_eq!(st.current_page().id, "tools");
        // Not bound: nothing happens in a folder, but the touched tile is drawn again.
        assert_eq!(redrawn(&swipe(&mut st, 150, 20)), [1]);
        assert_eq!(st.current_page().id, "tools");
        assert_eq!(redrawn(&swipe(&mut st, 20, 150)), [15]);
        assert_eq!(st.current_page().id, "main");
    }

    #[test]
    fn encoder_and_round_button_lock_behave_as_expected() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);

        // Dial 1 (LeftEncoder2) rotation executes app_volume_step
        let enc = DeviceEvent::Encoder {
            control: ControlCode::LeftEncoder2,
            delta: 2,
        };
        let eff = st.handle_event(&enc, t0);
        assert!(matches!(
            eff.as_slice(),
            [RuntimeEffect::ExecuteAction {
                action: ActionSpec::AudioAppVolumeStep { .. },
                clicks: 2
            }]
        ));

        // Long-press RoundButton1 locks profile switching
        let p = DeviceEvent::Button {
            control: ControlCode::RoundButton1,
            pressed: true,
        };
        let r = DeviceEvent::Button {
            control: ControlCode::RoundButton1,
            pressed: false,
        };
        st.handle_event(&p, t0);
        st.handle_event(&r, t0 + Duration::from_millis(600));
        assert!(st.app_locked);

        // Foreground Code.exe should NOT switch while locked
        let fg = st.handle_foreground_app(Some("Code.exe"), t0 + Duration::from_millis(700));
        assert!(fg.is_empty());
        assert_eq!(st.active_profile(), "default");
    }

    #[test]
    fn reload_keeps_the_brightness_unless_its_setting_changed() {
        let store = test_store();
        let now = Instant::now();
        let mut st = RuntimeState::new(store.clone(), now);
        st.brightness = 3;
        st.reload_config(store.clone(), now);
        assert_eq!(st.brightness, 3);
        let mut brighter = store;
        brighter.app.device.brightness = 9;
        st.reload_config(brighter, now);
        assert_eq!(st.brightness, 9);
    }

    /// The default profile and `vscode` as in the starter files, and `mixer` without programs.
    fn three_profiles(now: Instant) -> RuntimeState {
        let mut store = test_store();
        let mut mixer = store.profiles["vscode"].clone();
        mixer.name = "mixer".into();
        mixer.process_names.clear();
        mixer.encoders.clear();
        mixer.round_buttons = Default::default();
        store.profiles.insert("mixer".into(), mixer);
        RuntimeState::new(store, now)
    }

    #[test]
    fn a_profile_opened_by_hand_stays_until_a_program_has_its_own() {
        let t0 = Instant::now();
        let mut st = three_profiles(t0);
        let open = |st: &mut RuntimeState, profile: &str| {
            st.apply_internal(&ActionSpec::InternalProfileSwitch { profile: profile.into() }, t0);
        };
        open(&mut st, "mixer");
        for other in [Some("notepad.exe"), None, Some("explorer.exe")] {
            assert!(st.handle_foreground_app(other, t0).is_empty());
            assert_eq!(st.active_profile(), "mixer");
        }
        st.handle_foreground_app(Some("Code.exe"), t0);
        assert_eq!(st.active_profile(), "vscode");
        st.handle_foreground_app(Some("notepad.exe"), t0);
        assert_eq!(st.active_profile(), "default", "opened by a program, so it goes with it");

        // Going home by hand ends it as well.
        open(&mut st, "vscode");
        open(&mut st, "default");
        st.handle_foreground_app(Some("Code.exe"), t0);
        st.handle_foreground_app(Some("notepad.exe"), t0);
        assert_eq!(st.active_profile(), "default");
    }

    #[test]
    fn a_dial_goes_through_the_profiles_and_then_belongs_to_the_one_on_screen() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut st = three_profiles(t0);
        assert_eq!(st.config.profile_order(), ["default", "mixer", "vscode"]);
        let mut e = enc_cfg(0);
        e.on_rotate = Some(ActionSpec::InternalProfileStep { delta: 1 });
        set_encoder(&mut st, e);
        let turn = |delta| DeviceEvent::Encoder { control: ControlCode::LeftEncoder1, delta };
        st.handle_event(&turn(1), t0);
        assert_eq!(st.active_profile(), "mixer");
        st.handle_event(&turn(1), ms(1400));
        assert_eq!(st.active_profile(), "vscode", "`mixer` has nothing on this dial");
        let fast = st.handle_event(&turn(2), ms(2800));
        assert_eq!(st.active_profile(), "mixer", "around the end");
        assert_eq!(fast.iter().filter(|e| matches!(e, RuntimeEffect::RenderTiles(_))).count(), 1);
        st.handle_event(&turn(-1), ms(2900));
        assert_eq!(st.active_profile(), "default");
        st.handle_event(&turn(1), ms(3000));
        assert!(st.handle_event(&turn(1), ms(4600)).is_empty(), "too late");
        assert_eq!(st.active_profile(), "mixer");

        // Pressing the same dial is for the profile on screen, and ends the switching.
        st.apply_internal(&ActionSpec::InternalProfileSwitch { profile: "default".into() }, t0);
        st.handle_event(&turn(1), ms(5000));
        let press = |pressed| DeviceEvent::Button { control: ControlCode::LeftEncoder1, pressed };
        st.handle_event(&press(true), ms(5100));
        assert!(st.handle_event(&turn(1), ms(5200)).is_empty());
        assert_eq!(st.active_profile(), "mixer");
    }

    #[test]
    fn a_round_button_goes_through_the_profiles() {
        let t0 = Instant::now();
        let mut st = three_profiles(t0);
        let step = |delta| Some(ActionSpec::InternalProfileStep { delta });
        let default = st.config.profiles.get_mut("default").unwrap();
        default.round_buttons.round3 = Some(RoundButtonBinding { action: step(1), long_press_action: step(-1) });
        let tap = |st: &mut RuntimeState, from: u64, to: u64| {
            for (pressed, at) in [(true, from), (false, to)] {
                let event = DeviceEvent::Button { control: ControlCode::RoundButton3, pressed };
                st.handle_event(&event, t0 + Duration::from_millis(at));
            }
            st.active_profile().to_owned()
        };
        assert_eq!(tap(&mut st, 0, 80), "mixer");
        assert_eq!(tap(&mut st, 500, 580), "vscode");
        assert_eq!(tap(&mut st, 1900, 2700), "mixer", "a long press that ends after the pause");
        assert_eq!(tap(&mut st, 4300, 4380), "mixer", "its own button again");
    }

    #[test]
    fn follow_app_switch_disables_and_reenables_profile_following() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        assert!(st.follow_app_enabled());

        st.apply_internal(&ActionSpec::InternalFollowAppToggle, t0);
        assert!(!st.follow_app_enabled());
        assert!(st.handle_foreground_app(Some("Code.exe"), t0).is_empty());
        assert_eq!(st.active_profile(), "default");

        // Re-enabling catches up with the app already in the foreground.
        let eff = st.apply_internal(&ActionSpec::InternalFollowAppSet { enabled: true }, t0);
        assert!(st.follow_app_enabled());
        assert!(eff.iter().any(|e| matches!(e, RuntimeEffect::RenderTiles(_))));
        assert_eq!(st.active_profile(), "vscode");

        // Via the normal dispatch path it is an internal action, not an executor job.
        let eff = st.dispatch_action(ActionSpec::InternalFollowAppSet { enabled: false }, 1, t0);
        assert!(!eff.iter().any(|e| matches!(e, RuntimeEffect::ExecuteAction { .. })));
        assert!(!st.follow_app_enabled());
    }

    #[test]
    fn plugin_tile_update_and_fault_badge_render_on_visible_page() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);

        // Move to page 2 ("system") where `clock` plugin slots live.
        let _ = st.apply_internal(&ActionSpec::InternalPageNext, t0);
        assert_eq!(st.current_page().id, "system");

        let eff = st.handle_plugin_tile_update(
            "clock",
            "clock",
            PluginTileOverride {
                label: Some("14:05:09".to_owned()),
                sublabel: Some("Thu".to_owned()),
                ..Default::default()
            },
        );
        match eff.as_slice() {
            [RuntimeEffect::RenderTiles(tiles)] => {
                assert_eq!(tiles.len(), 1);
                assert_eq!(tiles[0].0, 5);
                assert_eq!(tiles[0].1.label, "14:05:09");
                assert_eq!(tiles[0].1.sublabel.as_deref(), Some("Thu"));
            }
            other => panic!("unexpected effects: {other:?}"),
        }

        let fault_eff = st.handle_plugin_fault("clock");
        match fault_eff.as_slice() {
            [RuntimeEffect::RenderTiles(tiles)] => {
                assert_eq!(tiles.len(), 3);
                assert!(tiles.iter().all(|(_, t)| t.badge.as_deref() == Some("ERR")));
            }
            other => panic!("unexpected fault effects: {other:?}"),
        }
    }

    #[test]
    fn repaired_plugin_loses_err_badge_after_reload_and_updates_again() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        let _ = st.apply_internal(&ActionSpec::InternalPageNext, t0);
        let err_tiles = |eff: &[RuntimeEffect]| {
            eff.iter()
                .filter_map(|e| match e {
                    RuntimeEffect::RenderTiles(t) => Some(t),
                    _ => None,
                })
                .flatten()
                .filter(|(_, t)| t.badge.as_deref() == Some("ERR"))
                .count()
        };
        assert_eq!(err_tiles(&st.handle_plugin_fault("clock")), 3);

        // The daemon's order on a config reload: forget the faults, then redraw everything.
        st.clear_plugin_faults();
        let eff = st.reload_config(test_store(), t0);
        assert!(eff.iter().any(|e| matches!(e, RuntimeEffect::RenderTiles(_))));
        assert_eq!(err_tiles(&eff), 0);
        assert_eq!(st.current_page().id, "system", "a reload keeps the open page");

        // The restarted plugin is asked for its tiles and its next update is drawn.
        let eff = st.handle_plugin_connected("clock");
        assert!(eff.iter().any(|e| matches!(e, RuntimeEffect::RequestPluginTileRender { .. })));
        let ov = PluginTileOverride { label: Some("14:05:10".to_owned()), ..Default::default() };
        let eff = st.handle_plugin_tile_update("clock", "clock", ov);
        assert!(matches!(
            eff.as_slice(),
            [RuntimeEffect::RenderTiles(t)] if t[0].1.label == "14:05:10" && t[0].1.badge.is_none()
        ));
    }

    fn set_encoder(st: &mut RuntimeState, enc: crate::config::EncoderConfig) {
        let prof = st.config.profiles.get_mut("default").unwrap();
        prof.encoders.retain(|e| e.index != enc.index);
        prof.encoders.push(enc);
    }

    fn enc_cfg(index: u8) -> crate::config::EncoderConfig {
        crate::config::EncoderConfig {
            index,
            on_rotate: None,
            on_rotate_cw: None,
            on_rotate_ccw: None,
            on_press: None,
        }
    }

    #[test]
    fn non_input_events_do_not_reset_idle_or_wake() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        st.apply_internal(&ActionSpec::InternalSleep, t0);
        let later = t0 + Duration::from_secs(10);
        for ev in [
            DeviceEvent::Log("x".to_owned()),
            DeviceEvent::Midi(vec![1, 2]),
            DeviceEvent::Unknown {
                msg_type: 0x77,
                tid: 0,
                payload: vec![],
            },
        ] {
            assert!(st.handle_event(&ev, later).is_empty());
            assert!(st.sleeping);
            assert_eq!(st.last_input, t0);
        }
        let btn = DeviceEvent::Button {
            control: ControlCode::RoundButton2,
            pressed: true,
        };
        assert!(!st.handle_event(&btn, later).is_empty());
        assert!(!st.sleeping);
        assert_eq!(st.last_input, later);
    }

    #[test]
    fn encoder_internal_actions_apply_per_detent() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        let mut e = enc_cfg(0);
        e.on_rotate_cw = Some(ActionSpec::InternalPageNext);
        e.on_rotate_ccw = Some(ActionSpec::InternalPagePrev);
        set_encoder(&mut st, e);
        let turn = |delta| DeviceEvent::Encoder {
            control: ControlCode::LeftEncoder1,
            delta,
        };
        let eff = st.handle_event(&turn(1), t0);
        assert!(eff.iter().any(|e| matches!(e, RuntimeEffect::RenderTiles(_))));
        assert!(!eff
            .iter()
            .any(|e| matches!(e, RuntimeEffect::ExecuteAction { .. })));
        assert_eq!(st.current_page().id, "system");
        st.handle_event(&turn(-1), t0);
        assert_eq!(st.current_page().id, "main");
    }

    #[test]
    fn encoder_brightness_scales_by_signed_rotation() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        let mut e = enc_cfg(0);
        e.on_rotate = Some(ActionSpec::InternalBrightnessStep { delta: 1 });
        set_encoder(&mut st, e);
        let start = st.brightness;
        let turn = |delta| DeviceEvent::Encoder {
            control: ControlCode::LeftEncoder1,
            delta,
        };
        let eff = st.handle_event(&turn(-3), t0);
        assert_eq!(st.brightness, start - 3);
        assert!(matches!(
            eff.as_slice(),
            [RuntimeEffect::SetBacklight(b), RuntimeEffect::SetLeds(_)] if *b == start - 3
        ));
        st.handle_event(&turn(2), t0);
        assert_eq!(st.brightness, start - 1);
    }

    #[test]
    fn encoder_plugin_action_fires_press_and_release_per_detent() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        let mut e = enc_cfg(1);
        e.on_rotate = Some(ActionSpec::PluginAction {
            plugin: "p".to_owned(),
            action: "a".to_owned(),
            params: serde_json::Value::Null,
        });
        set_encoder(&mut st, e);
        let eff = st.handle_event(
            &DeviceEvent::Encoder {
                control: ControlCode::LeftEncoder2,
                delta: -2,
            },
            t0,
        );
        assert_eq!(plugin_events(&eff), vec!["press", "release", "press", "release"]);
    }

    fn set_button(
        st: &mut RuntimeState,
        slot: u8,
        action: Option<ActionSpec>,
        long_press_action: Option<ActionSpec>,
        value_from: Option<crate::config::ValueFrom>,
    ) {
        let profile = st.active_profile.clone();
        let idx = st.page_index;
        let page = &mut st.config.profiles.get_mut(&profile).unwrap().pages[idx];
        page.buttons.retain(|b| b.slot != slot);
        page.buttons.push(ButtonConfig {
            slot,
            label: "base".to_owned(),
            sublabel: Some("sub".to_owned()),
            bg: None,
            fg: None,
            accent: None,
            icon: None,
            badge: None,
            action,
            long_press_action,
            value_from,
        });
    }

    fn plugin_action(params: serde_json::Value) -> ActionSpec {
        ActionSpec::PluginAction {
            plugin: "p".to_owned(),
            action: "a".to_owned(),
            params,
        }
    }

    fn touch(kind: TouchKind, x: u16, slot: Option<u8>) -> DeviceEvent {
        DeviceEvent::Touch {
            kind,
            touch_id: 0,
            x,
            y: 100,
            slot,
            raw_x: x,
            raw_y: 101,
        }
    }

    fn plugin_events(effects: &[RuntimeEffect]) -> Vec<&'static str> {
        effects
            .iter()
            .filter_map(|e| match e {
                RuntimeEffect::InvokePluginAction { event, .. } => Some(*event),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn tile_update_with_params_targets_only_the_matching_button() {
        use serde_json::json;
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        set_button(&mut st, 10, Some(plugin_action(json!({"n": 1, "m": 2}))), None, None);
        set_button(&mut st, 11, Some(plugin_action(json!({"n": 2}))), None, None);
        let ov = |label: &str| PluginTileOverride {
            label: Some(label.to_owned()),
            ..Default::default()
        };

        // Key order of the plugin's params does not matter.
        let eff = st.handle_plugin_tile_update_for("p", "a", Some(&json!({"m": 2, "n": 1})), ov("one"));
        match eff.as_slice() {
            [RuntimeEffect::RenderTiles(tiles)] => {
                assert_eq!(tiles.len(), 1);
                assert_eq!((tiles[0].0, tiles[0].1.label.as_str()), (10, "one"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(st.tile_for_slot(11, false).unwrap().label, "base");

        // No params: every button of the action, replacing narrower overrides.
        let eff = st.handle_plugin_tile_update("p", "a", ov("all"));
        match eff.as_slice() {
            [RuntimeEffect::RenderTiles(tiles)] => assert_eq!(tiles.len(), 2),
            other => panic!("{other:?}"),
        }
        assert_eq!(st.tile_for_slot(10, false).unwrap().label, "all");
        assert_eq!(st.tile_for_slot(11, false).unwrap().label, "all");

        // A later specific update wins over the wildcard for its own button only.
        st.handle_plugin_tile_update_for("p", "a", Some(&json!({"n": 2})), ov("two"));
        assert_eq!(st.tile_for_slot(10, false).unwrap().label, "all");
        assert_eq!(st.tile_for_slot(11, false).unwrap().label, "two");
    }

    #[test]
    fn adjustment_value_replaces_sublabel_and_redraws_only_on_change() {
        use serde_json::json;
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        let vf = crate::config::ValueFrom {
            plugin: "p".to_owned(),
            adjustment: "vol".to_owned(),
            params: json!({"app": "x"}),
        };
        set_button(&mut st, 10, None, None, Some(vf));
        assert_eq!(st.tile_for_slot(10, false).unwrap().sublabel.as_deref(), Some("sub"));

        let eff = st.handle_adjustment_value("p", "vol", Some(&json!({"app": "x"})), "42%");
        match eff.as_slice() {
            [RuntimeEffect::RenderTiles(tiles)] => {
                assert_eq!(tiles.len(), 1);
                assert_eq!(tiles[0].1.sublabel.as_deref(), Some("42%"));
            }
            other => panic!("{other:?}"),
        }
        // Same value again and a non-matching params object cause no redraw.
        assert!(st.handle_adjustment_value("p", "vol", Some(&json!({"app": "x"})), "42%").is_empty());
        assert!(st.handle_adjustment_value("p", "vol", Some(&json!({"app": "y"})), "9%").is_empty());
        assert_eq!(st.tile_for_slot(10, false).unwrap().sublabel.as_deref(), Some("42%"));
        // Without params it applies to every value_from button of that adjustment.
        let eff = st.handle_adjustment_value("p", "vol", None, "7%");
        assert!(matches!(eff.as_slice(), [RuntimeEffect::RenderTiles(t)] if t.len() == 1));
        assert_eq!(st.tile_for_slot(10, false).unwrap().sublabel.as_deref(), Some("7%"));
    }

    #[test]
    fn plugin_button_hears_of_a_touch_only_when_it_is_a_tap_or_a_hold() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        set_button(&mut st, 10, Some(plugin_action(serde_json::Value::Null)), None, None);

        let down = st.handle_event(&touch(TouchKind::Down, 100, Some(10)), t0);
        assert!(plugin_events(&down).is_empty(), "it may still become a swipe");
        let up = st.handle_event(&touch(TouchKind::Up, 100, Some(10)), t0 + Duration::from_millis(80));
        assert_eq!(plugin_events(&up), vec!["press", "release"]);

        // Held past long_press_ms, when no poll came in between.
        st.handle_event(&touch(TouchKind::Down, 100, Some(10)), t0);
        let up = st.handle_event(&touch(TouchKind::Up, 100, Some(10)), t0 + Duration::from_millis(900));
        assert_eq!(plugin_events(&up), vec!["press", "long_press", "release"]);

        // Leaving the tile without a swipe is no tap either.
        st.handle_event(&touch(TouchKind::Down, 100, Some(10)), t0);
        let up = st.handle_event(&touch(TouchKind::Up, 110, Some(5)), t0 + Duration::from_millis(80));
        assert!(plugin_events(&up).is_empty());

        // A swipe flips the page, and the plugin never hears of it.
        st.handle_event(&touch(TouchKind::Down, 350, Some(10)), t0);
        let up = st.handle_event(&touch(TouchKind::Up, 100, Some(6)), t0 + Duration::from_millis(80));
        assert!(plugin_events(&up).is_empty());
        assert!(up.iter().any(|e| matches!(e, RuntimeEffect::RenderTiles(_))));
    }

    #[test]
    fn long_press_action_keeps_legacy_press_on_release_only() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        set_button(
            &mut st,
            10,
            Some(plugin_action(serde_json::Value::Null)),
            Some(ActionSpec::InternalPageNext),
            None,
        );
        let down = st.handle_event(&touch(TouchKind::Down, 100, Some(10)), t0);
        assert!(plugin_events(&down).is_empty());
        let up = st.handle_event(&touch(TouchKind::Up, 100, Some(10)), t0 + Duration::from_millis(50));
        assert_eq!(plugin_events(&up), vec!["press", "release"]);
    }

    #[test]
    fn long_press_fires_while_held_and_only_once() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut st = RuntimeState::new(test_store(), t0);
        set_button(&mut st, 10, Some(plugin_action(serde_json::Value::Null)), None, None);
        st.handle_event(&touch(TouchKind::Down, 100, Some(10)), t0);
        assert!(st.poll_long_press(ms(100)).is_empty());
        assert_eq!(plugin_events(&st.poll_long_press(ms(900))), vec!["press", "long_press"]);
        assert!(st.poll_long_press(ms(1000)).is_empty());
        let up = st.handle_event(&touch(TouchKind::Up, 100, Some(10)), ms(1100));
        assert_eq!(plugin_events(&up), vec!["release"]);

        // A finger that already moved like a swipe does not long-press.
        st.handle_event(&touch(TouchKind::Down, 350, Some(10)), t0);
        st.handle_event(&touch(TouchKind::Down, 200, Some(8)), ms(100));
        assert!(st.poll_long_press(ms(900)).is_empty());
        st.handle_event(&touch(TouchKind::Up, 200, Some(8)), ms(950));

        // `long_press_action` also fires while held, and letting go adds nothing.
        set_button(
            &mut st,
            10,
            Some(plugin_action(serde_json::Value::Null)),
            Some(ActionSpec::InternalProfileToggleLock),
            None,
        );
        let locked = st.app_locked;
        st.handle_event(&touch(TouchKind::Down, 100, Some(10)), t0);
        st.poll_long_press(ms(900));
        assert_ne!(st.app_locked, locked);
        let up = st.handle_event(&touch(TouchKind::Up, 100, Some(10)), ms(1000));
        assert!(plugin_events(&up).is_empty());
        assert_ne!(st.app_locked, locked);
    }

    #[test]
    fn round1_long_press_locks_while_held_and_release_does_not_go_back() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        let btn = |pressed| DeviceEvent::Button {
            control: ControlCode::RoundButton1,
            pressed,
        };
        let locked = st.app_locked;
        st.handle_event(&btn(true), t0);
        st.poll_long_press(t0 + Duration::from_millis(900));
        assert_ne!(st.app_locked, locked);
        assert!(st.handle_event(&btn(false), t0 + Duration::from_millis(1000)).is_empty());
        assert_ne!(st.app_locked, locked);
    }

    #[test]
    fn round_button_plugin_action_gets_press_and_release() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        st.config.profiles.get_mut("default").unwrap().round_buttons.round2 = Some(RoundButtonBinding {
            action: Some(plugin_action(serde_json::Value::Null)),
            long_press_action: None,
        });
        let btn = |pressed| DeviceEvent::Button {
            control: ControlCode::RoundButton2,
            pressed,
        };
        assert_eq!(plugin_events(&st.handle_event(&btn(true), t0)), vec!["press"]);
        let up = st.handle_event(&btn(false), t0 + Duration::from_millis(60));
        assert_eq!(plugin_events(&up), vec!["release"]);
    }

    #[test]
    fn reconnect_releases_a_plugin_button_held_during_disconnect() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        set_button(&mut st, 10, Some(plugin_action(serde_json::Value::Null)), None, None);
        // Only touched: the plugin has heard nothing, so nothing is owed.
        st.handle_event(&touch(TouchKind::Down, 100, Some(10)), t0);
        assert!(plugin_events(&st.handle_device_connected(t0)).is_empty());

        st.handle_event(&touch(TouchKind::Down, 100, Some(10)), t0);
        st.poll_long_press(t0 + Duration::from_secs(1));
        let eff = st.handle_device_connected(t0 + Duration::from_secs(5));
        assert_eq!(plugin_events(&eff), vec!["cancel", "release"]);
        assert!(st.active_touch.is_none());
    }

    #[test]
    fn leds_follow_brightness_and_go_dark_while_asleep() {
        assert_eq!(scale_led(255, 10), 255);
        assert_eq!(scale_led(255, 0), 0);
        assert_eq!(scale_led(200, 5), 100);
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        st.brightness = 5;
        let leds = st.build_leds();
        assert_eq!(leds[0], (7, 128, 128, 128)); // #FFFFFF at half brightness
        st.brightness = 10;
        assert_eq!(st.build_leds()[0], (7, 255, 255, 255));

        let eff = st.apply_internal(&ActionSpec::InternalSleep, t0);
        assert!(eff.iter().any(|e| matches!(
            e,
            RuntimeEffect::SetLeds(l) if l.iter().all(|&(_, r, g, b)| r == 0 && g == 0 && b == 0)
        )));
        // Waking restores them at the current level.
        let wake = st.handle_event(
            &DeviceEvent::Button { control: ControlCode::RoundButton2, pressed: true },
            t0 + Duration::from_secs(1),
        );
        assert!(wake.iter().any(|e| matches!(
            e,
            RuntimeEffect::SetLeds(l) if l[0] == (7, 255, 255, 255)
        )));
    }

    #[test]
    fn plugin_restart_action_emits_effect_and_clears_fault() {
        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        st.handle_plugin_fault("clock");
        let eff = st.dispatch_action(
            ActionSpec::InternalPluginRestart { plugin: "clock".to_owned() },
            1,
            t0,
        );
        assert!(eff.iter().any(|e| matches!(
            e,
            RuntimeEffect::RestartPlugin { plugin } if plugin == "clock"
        )));
        assert!(!eff.iter().any(|e| matches!(e, RuntimeEffect::ExecuteAction { .. })));
        assert!(!st.faulted_plugins.contains("clock"));
    }

    fn saver_state(mode: ScreensaverMode, t0: Instant) -> RuntimeState {
        let mut store = test_store();
        store.app.device.screensaver_mode = mode;
        store.app.device.screensaver_timeout_sec = 10;
        let mut st = RuntimeState::new(store, t0);
        st.set_screensaver_seed(Some(1234));
        st
    }

    fn frames(effects: &[RuntimeEffect]) -> usize {
        effects
            .iter()
            .filter(|e| matches!(e, RuntimeEffect::ScreensaverFrame(f) if f.len() == 480 * 270 * 2))
            .count()
    }

    #[test]
    fn screensaver_defaults_keep_blank_behaviour() {
        let d = crate::config::DeviceConfig::default();
        assert_eq!(d.screensaver_mode, ScreensaverMode::Blank);
        assert_eq!(d.screensaver_interval_ms, 1000);
        assert_eq!(d.screensaver_dim_level, 2);
        // An old config without the new keys parses to the defaults.
        let parsed: crate::config::DeviceConfig =
            toml::from_str("brightness = 5\nscreensaver_timeout_sec = 60\n").unwrap();
        assert_eq!(parsed.screensaver_mode, ScreensaverMode::Blank);

        let t0 = Instant::now();
        let mut st = RuntimeState::new(test_store(), t0);
        let eff = st.tick(t0 + Duration::from_secs(301));
        assert!(matches!(
            eff.as_slice(),
            [RuntimeEffect::SetBacklight(0), RuntimeEffect::SetLeds(_), RuntimeEffect::BlankScreen]
        ));
        assert!(st.sleeping && !st.screensaver_active());
        // No frames ever follow a blank sleep.
        assert!(st.tick(t0 + Duration::from_secs(400)).is_empty());
    }

    #[test]
    fn screensaver_interval_has_a_floor() {
        let mut d = crate::config::DeviceConfig::default();
        d.screensaver_interval_ms = 10;
        assert_eq!(d.screensaver_interval(), Duration::from_millis(250));
        d.screensaver_interval_ms = 1500;
        assert_eq!(d.screensaver_interval(), Duration::from_millis(1500));
    }

    #[test]
    fn starfield_idle_wake_cycle_restores_screen_and_leds() {
        let t0 = Instant::now();
        let mut st = saver_state(ScreensaverMode::Starfield, t0);
        // Awake: no frames, however long we tick within the timeout.
        assert!(st.tick(t0 + Duration::from_secs(9)).is_empty());

        let t1 = t0 + Duration::from_secs(10);
        let enter = st.tick(t1);
        assert!(st.sleeping && st.screensaver_active());
        assert!(matches!(enter[0], RuntimeEffect::SetBacklight(2)));
        assert!(enter.iter().any(|e| matches!(
            e,
            RuntimeEffect::SetLeds(l) if l.iter().all(|&(_, r, g, b)| r == 0 && g == 0 && b == 0)
        )));
        assert_eq!(frames(&enter), 1);

        // Previous write still in flight: no new frame however late the tick is.
        assert!(st.tick(t1 + Duration::from_secs(30)).is_empty());
        // Write done: next frame only after the interval.
        st.screensaver_frame_done(t1 + Duration::from_millis(400));
        assert!(st.tick(t1 + Duration::from_millis(1399)).is_empty());
        assert_eq!(frames(&st.tick(t1 + Duration::from_millis(1400))), 1);

        // Any input wakes: backlight, LEDs and the normal tiles come back, saver is gone.
        let wake = st.handle_event(
            &DeviceEvent::Button { control: ControlCode::RoundButton2, pressed: true },
            t1 + Duration::from_secs(2),
        );
        assert!(!st.sleeping && !st.screensaver_active());
        assert!(wake.iter().any(|e| matches!(e, RuntimeEffect::SetBacklight(7))));
        assert!(wake.iter().any(|e| matches!(
            e,
            RuntimeEffect::SetLeds(l) if l[0] == (7, 179, 179, 179)
        )));
        assert!(wake.iter().any(|e| matches!(e, RuntimeEffect::RenderTiles(t) if t.len() == 15)));
        // Frames stop once awake.
        st.screensaver_frame_done(t1 + Duration::from_secs(3));
        assert!(st.tick(t1 + Duration::from_secs(4)).is_empty());
    }

    #[test]
    fn life_screensaver_steps_the_board_per_frame() {
        let t0 = Instant::now();
        let mut st = saver_state(ScreensaverMode::Life, t0);
        let t1 = t0 + Duration::from_secs(10);
        let first = st.tick(t1);
        assert_eq!(frames(&first), 1);
        st.screensaver_frame_done(t1);
        let second = st.tick(t1 + Duration::from_secs(1));
        assert_eq!(frames(&second), 1);
        let f = |e: &[RuntimeEffect]| e.iter().find_map(|e| match e {
            RuntimeEffect::ScreensaverFrame(f) => Some(f.clone()),
            _ => None,
        });
        assert_ne!(f(&first), f(&second));
        // Same seed reproduces the same first frame.
        let mut again = saver_state(ScreensaverMode::Life, t0);
        assert_eq!(f(&again.tick(t1)), f(&first));
    }

    #[test]
    fn saved_idle_settings_apply_while_idle() {
        let t0 = Instant::now();
        let mut st = saver_state(ScreensaverMode::Starfield, t0);
        let mut now = t0 + Duration::from_secs(10);
        st.tick(now);
        // Saved while a frame is being written.
        let mut change = |st: &mut RuntimeState, edit: &dyn Fn(&mut crate::config::DeviceConfig)| {
            let mut store = st.config.clone();
            edit(&mut store.app.device);
            now += Duration::from_millis(10);
            let direct = st.reload_config(store, now);
            assert_eq!(frames(&direct), 0, "frames come from `tick`, which the daemon confirms");
            (direct, st.tick(now))
        };
        let (_, snow) = change(&mut st, &|d| d.screensaver_mode = ScreensaverMode::Snow);
        assert_eq!(frames(&snow), 1);
        assert_eq!(st.saver.as_ref().unwrap().mode, ScreensaverMode::Snow);
        let (dim, more) = change(&mut st, &|d| d.screensaver_dim_level = 6);
        assert!(matches!(dim.as_slice(), [RuntimeEffect::SetBacklight(6)]) && more.is_empty());
        let (_, rainbow) = change(&mut st, &|d| d.screensaver_mode = ScreensaverMode::LedRainbow);
        assert!(matches!(rainbow[0], RuntimeEffect::SetBacklight(0)));
        let (_, blank) = change(&mut st, &|d| d.screensaver_mode = ScreensaverMode::Blank);
        assert!(blank.iter().any(|e| matches!(e, RuntimeEffect::BlankScreen)) && !st.screensaver_active());
        assert!(blank.iter().any(|e| matches!(
            e,
            RuntimeEffect::SetLeds(l) if l.iter().all(|&(_, r, g, b)| r == 0 && g == 0 && b == 0)
        )));
        let (_, again) = change(&mut st, &|d| d.screensaver_mode = ScreensaverMode::Snow);
        assert_eq!(frames(&again), 1);
        // Other settings leave the picture alone.
        let (_, other) = change(&mut st, &|d| d.brightness = 5);
        assert!(other.is_empty() && st.screensaver_active());
        let (_, awake) = change(&mut st, &|d| d.screensaver_timeout_sec = 0);
        assert!(!st.sleeping && awake.iter().any(|e| matches!(e, RuntimeEffect::RenderTiles(_))));

        // A panel that the user put to sleep stays dark.
        st.apply_internal(&ActionSpec::InternalSleep, t0);
        let (_, dark) = change(&mut st, &|d| {
            d.screensaver_mode = ScreensaverMode::Life;
            d.screensaver_timeout_sec = 0;
        });
        assert!(dark.is_empty() && st.sleeping);
    }

    #[test]
    fn snow_runs_smoothly_at_every_speed() {
        let t0 = Instant::now();
        let mut st = saver_state(ScreensaverMode::Snow, t0);
        let t1 = t0 + Duration::from_secs(10);
        let enter = st.tick(t1);
        assert!(matches!(enter[0], RuntimeEffect::SetBacklight(2)));
        assert_eq!(frames(&enter), 1);
        assert!(st.tick(t1 + Duration::from_millis(50)).is_empty(), "still being written");
        st.screensaver_frame_done(t1 + Duration::from_millis(30));
        assert!(st.tick(t1 + Duration::from_millis(49)).is_empty());
        assert_eq!(frames(&st.tick(t1 + Duration::from_millis(50))), 1);
        let mut d = st.config.app.device.clone();
        let speeds = [1000, 500, 250].map(|ms| {
            d.screensaver_interval_ms = ms;
            assert_eq!(d.screensaver_interval(), Duration::from_millis(50));
            d.snow_speed()
        });
        assert!(speeds[0] < 0.7 && speeds[1] == 1.0 && speeds[2] < 1.8, "{speeds:?}");
    }

    #[test]
    fn led_rainbow_turns_screen_off_and_cycles_leds() {
        let t0 = Instant::now();
        let mut st = saver_state(ScreensaverMode::LedRainbow, t0);
        let t1 = t0 + Duration::from_secs(10);
        let enter = st.tick(t1);
        assert!(matches!(enter[0], RuntimeEffect::SetBacklight(0)));
        assert!(enter.iter().any(|e| matches!(e, RuntimeEffect::BlankScreen)));
        assert_eq!(frames(&enter), 0);
        let leds = |e: &[RuntimeEffect]| e.iter().rev().find_map(|e| match e {
            RuntimeEffect::SetLeds(l) => Some(*l),
            _ => None,
        });
        // Step 0, brightness 7: red scaled to 70%.
        assert_eq!(leds(&enter).unwrap()[0], (7, 179, 0, 0));
        let next = st.tick(t1 + Duration::from_secs(1));
        assert_ne!(leds(&next).unwrap(), leds(&enter).unwrap());
        assert!(st.tick(t1 + Duration::from_millis(1500)).is_empty());

        let wake = st.handle_event(
            &DeviceEvent::Button { control: ControlCode::RoundButton2, pressed: true },
            t1 + Duration::from_secs(5),
        );
        assert!(wake.iter().any(|e| matches!(
            e,
            RuntimeEffect::SetLeds(l) if l[0] == (7, 179, 179, 179)
        )));
        assert!(!st.screensaver_active());
    }

    #[test]
    fn manual_sleep_stays_blank_in_animated_mode() {
        let t0 = Instant::now();
        let mut st = saver_state(ScreensaverMode::Starfield, t0);
        let eff = st.apply_internal(&ActionSpec::InternalSleep, t0);
        assert!(eff.iter().any(|e| matches!(e, RuntimeEffect::BlankScreen)));
        assert!(!st.screensaver_active());
        assert!(st.tick(t0 + Duration::from_secs(5)).is_empty());
    }
}
