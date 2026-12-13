//! Pure state machine turning hardware events, foreground app changes, and ticks into RuntimeEffects.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use loopdeck_proto::{ControlCode, DeviceEvent, TouchKind};
use loopdeck_render::{parse_hex_color, Rgb, TileSpec};

use crate::config::{ActionSpec, ButtonConfig, ConfigStore, PageConfig, RoundButtonBinding};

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
    RenderTiles(Vec<(u8, TileSpec)>),
    SetLeds([(u8, u8, u8, u8); 4]),
    SetBacklight(u8),
    BlankScreen,
    Vibrate(u8),
}

#[derive(Debug, Clone)]
struct ActiveTouch {
    touch_id: u8,
    start_x: u16,
    start_y: u16,
    last_x: u16,
    last_y: u16,
    start_slot: Option<u8>,
    started_at: Instant,
}

/// Core runtime state managing active profile, page/folder navigation, gestures, and screensaver.
pub struct RuntimeState {
    config: ConfigStore,
    active_profile: String,
    page_index: usize,
    folder_stack: Vec<String>,
    app_locked: bool,
    /// Runtime override of `runtime.follow_active_app` (`internal.follow_app.*`); survives reloads.
    follow_app_override: Option<bool>,
    brightness: u8,
    sleeping: bool,
    last_input: Instant,
    active_touch: Option<ActiveTouch>,
    round_press_times: HashMap<u8, Instant>,
    current_foreground_app: Option<String>,
    plugin_tiles: HashMap<(String, String), PluginTileOverride>,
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
            follow_app_override: None,
            brightness,
            sleeping: false,
            last_input: now,
            active_touch: None,
            round_press_times: HashMap::new(),
            current_foreground_app: None,
            plugin_tiles: HashMap::new(),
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
        self.active_touch = None;
        self.round_press_times.clear();
        self.initial_effects()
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
        self.faulted_plugins.remove(plugin);
        self.plugin_tiles
            .insert((plugin.to_owned(), action.to_owned()), ov);
        if self.sleeping {
            return Vec::new();
        }
        let updates = self.matching_visible_plugin_tiles(plugin, Some(action));
        if updates.is_empty() {
            Vec::new()
        } else {
            vec![RuntimeEffect::RenderTiles(updates)]
        }
    }

    /// Clears any prior fault badge for `plugin` and asks it to render any visible slots.
    pub fn handle_plugin_connected(&mut self, plugin: &str) -> Vec<RuntimeEffect> {
        let cleared = self.faulted_plugins.remove(plugin);
        let mut effects = Vec::new();
        if cleared && !self.sleeping {
            let updates = self.matching_visible_plugin_tiles(plugin, None);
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
        let updates = self.matching_visible_plugin_tiles(plugin, None);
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
            return self.initial_effects();
        }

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
        let target = process_name
            .and_then(|p| self.config.find_profile_for_process(p))
            .unwrap_or(&self.config.app.runtime.default_profile)
            .to_owned();

        if target != self.active_profile {
            return self.switch_profile(&target, now);
        }
        Vec::new()
    }

    /// Checks idle timeout and transitions to blank screen sleep when exceeded.
    pub fn tick(&mut self, now: Instant) -> Vec<RuntimeEffect> {
        let timeout_sec = self.config.app.device.screensaver_timeout_sec;
        if !self.sleeping
            && timeout_sec > 0
            && now.saturating_duration_since(self.last_input) >= Duration::from_secs(timeout_sec)
        {
            self.sleeping = true;
            self.active_touch = None;
            return vec![
                RuntimeEffect::SetBacklight(0),
                RuntimeEffect::SetLeds([(7, 0, 0, 0), (8, 0, 0, 0), (9, 0, 0, 0), (10, 0, 0, 0)]),
                RuntimeEffect::BlankScreen,
            ];
        }
        Vec::new()
    }

    /// Hot-reloads configuration while preserving brightness/lock state if still valid.
    pub fn reload_config(&mut self, new_store: ConfigStore, _now: Instant) -> Vec<RuntimeEffect> {
        self.brightness = new_store.app.device.brightness.min(10);
        if !new_store.profiles.contains_key(&self.active_profile) {
            self.active_profile = new_store.app.runtime.default_profile.clone();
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
        self.config = new_store;
        if self.sleeping {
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
                    touch_id,
                    start_x: x,
                    start_y: y,
                    last_x: x,
                    last_y: y,
                    start_slot: slot,
                    started_at: now,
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

                if dx.abs() >= threshold && dx.abs() > dy.abs() {
                    if dx < 0 {
                        return self.apply_internal(&ActionSpec::InternalPageNext, now);
                    } else {
                        return self.apply_internal(&ActionSpec::InternalPagePrev, now);
                    }
                }

                // Trigger button if tap stayed inside start_slot or up hit the same slot.
                let mut action_effects = Vec::new();
                if let Some(s) = active.start_slot {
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
                    matches!(effect, RuntimeEffect::BlankScreen)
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
        let Some(enc) = prof.encoders.iter().find(|e| e.index == index) else {
            return Vec::new();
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
        self.dispatch_encoder_action(action, clicks, detents, now)
    }

    /// Routes an encoder rotation: internal actions run through `apply_internal` once per
    /// detent, `plugin.action` fires one "press" per detent, everything else becomes an effect.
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
            } => (0..detents)
                .map(|_| RuntimeEffect::InvokePluginAction {
                    plugin: plugin.clone(),
                    action: action.clone(),
                    params: params.clone(),
                    event: "press",
                })
                .collect(),
            ActionSpec::InternalBrightnessStep { delta: step } => {
                // Scale the configured step by the (signed) rotation in a single application.
                let total = (step as i32 * clicks).clamp(i8::MIN as i32, i8::MAX as i32) as i8;
                self.apply_internal(&ActionSpec::InternalBrightnessStep { delta: total }, now)
            }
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
                self.round_press_times.insert(round_idx, now);
                return Vec::new();
            }
            let started = self.round_press_times.remove(&round_idx).unwrap_or(now);
            let long_press = now.saturating_duration_since(started)
                >= Duration::from_millis(self.config.app.runtime.long_press_ms);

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
                return self.dispatch_button_action(act, long_press, now);
            }
        }

        Vec::new()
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
            return vec![RuntimeEffect::InvokePluginAction {
                plugin,
                action,
                params,
                event: if long_press { "long_press" } else { "press" },
            }];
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
            vec![RuntimeEffect::InvokePluginAction {
                plugin,
                action,
                params,
                event: "press",
            }]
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
                    return self.switch_profile(profile, _now);
                }
                Vec::new()
            }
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
                    return vec![RuntimeEffect::SetBacklight(self.brightness)];
                }
                Vec::new()
            }
            ActionSpec::InternalSleep => {
                self.sleeping = true;
                self.active_touch = None;
                vec![
                    RuntimeEffect::SetBacklight(0),
                    RuntimeEffect::SetLeds([(7, 0, 0, 0), (8, 0, 0, 0), (9, 0, 0, 0), (10, 0, 0, 0)]),
                    RuntimeEffect::BlankScreen,
                ]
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

    fn switch_profile(&mut self, profile: &str, _now: Instant) -> Vec<RuntimeEffect> {
        self.active_profile = profile.to_owned();
        self.page_index = 0;
        self.folder_stack.clear();
        self.active_touch = None;
        let mut effects = vec![
            RuntimeEffect::SetLeds(self.build_leds()),
            RuntimeEffect::RenderTiles(self.build_all_tiles()),
        ];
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
                    label: btn.label.clone(),
                    sublabel: btn.sublabel.clone(),
                    bg: btn
                        .bg
                        .as_deref()
                        .and_then(|c| parse_hex_color(c).ok())
                        .unwrap_or_else(|| Rgb::new(22, 26, 34)),
                    fg: btn
                        .fg
                        .as_deref()
                        .and_then(|c| parse_hex_color(c).ok())
                        .unwrap_or(Rgb::WHITE),
                    accent: btn.accent.as_deref().and_then(|c| parse_hex_color(c).ok()),
                    icon_path: btn.icon.clone(),
                    icon_bytes: None,
                    pressed,
                    badge: btn.badge.clone(),
                };
                if let Some(ActionSpec::PluginAction { plugin, action, .. }) = btn.action.as_ref()
                {
                    if let Some(ov) = self.plugin_tiles.get(&(plugin.clone(), action.clone())) {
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
    ) -> Vec<(u8, TileSpec)> {
        let mut updates = Vec::new();
        for btn in &self.current_page().buttons {
            if btn.slot >= 15 {
                continue;
            }
            if let Some(ActionSpec::PluginAction { plugin, action, .. }) = btn.action.as_ref() {
                if plugin == plugin_name && action_filter.is_none_or(|a| a == action) {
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

    fn build_leds(&self) -> [(u8, u8, u8, u8); 4] {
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
        [
            (7, r1.r, r1.g, r1.b),
            (8, r2.r, r2.g, r2.b),
            (9, r3.r, r3.g, r3.b),
            (10, r4.r, r4.g, r4.b),
        ]
    }

    fn round_binding(&self, idx: u8) -> Option<RoundButtonBinding> {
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
            | ActionSpec::InternalProfileToggleLock
            | ActionSpec::InternalBrightnessStep { .. }
            | ActionSpec::InternalSleep
            | ActionSpec::InternalFollowAppToggle
            | ActionSpec::InternalFollowAppSet { .. }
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
        assert!(matches!(eff.as_slice(), [RuntimeEffect::SetBacklight(b)] if *b == start - 3));
        st.handle_event(&turn(2), t0);
        assert_eq!(st.brightness, start - 1);
    }

    #[test]
    fn encoder_plugin_action_fires_press_per_detent() {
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
        assert_eq!(eff.len(), 2);
        assert!(eff.iter().all(|e| matches!(
            e,
            RuntimeEffect::InvokePluginAction { event: "press", .. }
        )));
    }
}
