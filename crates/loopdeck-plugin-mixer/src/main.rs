//! Choice A out-of-process plugin: a per-application volume mixer (WASAPI) for the Live S.
//!
//! Tiles: `session` (`params = { index }`), `page_next`, `page_prev`, `master_mute`, `mic_mute`.
//! Dial adjustments: `session_volume` (`{ index }`), `selected_volume`, `master_volume`, `mic_volume`.

mod audio;
mod model;
mod rpc;

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use audio::Endpoint;
use model::{ChangeTracker, PressMode, Selection, SessionInfo, SessionSnapshot, TileAction};
use rpc::{Client, Inbound, Poll, Tile};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_STEP: i64 = 2;

fn slot_index(params: &Value) -> Option<usize> {
    params["index"].as_u64().map(|v| v as usize)
}

fn step_of(params: &Value) -> i32 {
    params["step"].as_i64().unwrap_or(DEFAULT_STEP).clamp(1, 25) as i32
}

struct App {
    /// Session tile slot -> its exact `params` (echoed in `tile.update`).
    slots: BTreeMap<usize, Value>,
    /// `master_mute` / `mic_mute` button params as last seen.
    simple: HashMap<&'static str, Value>,
    per_page_override: Option<usize>,
    page: usize,
    sessions: Vec<SessionInfo>,
    master: Option<audio::EndpointState>,
    mic: Option<audio::EndpointState>,
    refreshed_at: Option<Instant>,
    selection: Selection,
    /// Touches in progress: slot -> (mode, when).
    pending: HashMap<usize, (PressMode, Instant)>,
    tiles: ChangeTracker<SessionSnapshot>,
    texts: ChangeTracker<String>,
}

impl App {
    fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
            simple: HashMap::new(),
            per_page_override: None,
            page: 0,
            sessions: Vec::new(),
            master: None,
            mic: None,
            refreshed_at: None,
            selection: Selection::default(),
            pending: HashMap::new(),
            tiles: ChangeTracker::new(),
            texts: ChangeTracker::new(),
        }
    }

    fn per_page(&self) -> usize {
        self.per_page_override
            .unwrap_or_else(|| self.slots.keys().next_back().map_or(0, |m| m + 1))
    }

    fn refresh(&mut self) {
        self.sessions = audio::list_sessions();
        self.master = audio::endpoint_state(Endpoint::Output);
        self.mic = audio::endpoint_state(Endpoint::Mic);
        self.refreshed_at = Some(Instant::now());
        self.page = model::clamp_page(self.page, self.sessions.len(), self.per_page());
        self.pending.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(30));
    }

    fn due(&self) -> bool {
        self.refreshed_at.is_none_or(|t| t.elapsed() >= POLL_INTERVAL)
    }

    fn session_tile(&self, snap: &SessionSnapshot) -> Tile {
        if !snap.present {
            return Tile {
                text: Some(String::new()),
                subtext: Some(String::new()),
                badge: Some(String::new()),
                bg: Some("#0B0F17"),
                accent: Some("#1F2937"),
                png_base64: None,
            };
        }
        Tile {
            text: Some(snap.label.clone()),
            subtext: Some(snap.text.clone()),
            badge: Some(if snap.selected { "SEL" } else { "" }.to_owned()),
            bg: Some(if snap.selected { "#10261C" } else { "#111827" }),
            accent: Some(if snap.muted {
                "#EF4444"
            } else if snap.selected {
                "#22C55E"
            } else {
                "#38BDF8"
            }),
            png_base64: None,
        }
    }

    fn endpoint_text(state: Option<audio::EndpointState>) -> String {
        match state {
            Some(s) => model::level_text(model::scalar_to_percent(s.volume), s.muted),
            None => "N/A".to_owned(),
        }
    }

    fn send(client: &mut Client, msg: &Value) -> bool {
        client.send(msg)
    }

    /// Sends tiles and dial values that changed since the last push.
    fn push(&mut self, client: &mut Client) -> bool {
        let per_page = self.per_page();
        let slots: Vec<(usize, Value)> = self.slots.iter().map(|(i, p)| (*i, p.clone())).collect();
        for (slot, params) in &slots {
            let snap = model::snapshot_for_slot(&self.sessions, &self.selection, self.page, per_page, *slot);
            if self.tiles.changed(&slot.to_string(), &snap)
                && !Self::send(client, &rpc::tile_update_msg("session", params, &self.session_tile(&snap)))
            {
                return false;
            }
        }
        for (action, label, state, accent_ok) in [
            ("master_mute", "Master", self.master, "#38BDF8"),
            ("mic_mute", "Mic", self.mic, "#A855F7"),
        ] {
            let Some(params) = self.simple.get(action).cloned() else {
                continue;
            };
            let text = Self::endpoint_text(state);
            let muted = state.is_some_and(|s| s.muted);
            if self.texts.changed(action, &text) {
                let tile = Tile {
                    text: Some(label.to_owned()),
                    subtext: Some(text),
                    bg: Some("#111827"),
                    accent: Some(if muted { "#EF4444" } else { accent_ok }),
                    ..Tile::default()
                };
                if !Self::send(client, &rpc::tile_update_msg(action, &params, &tile)) {
                    return false;
                }
            }
        }
        let nav = format!("{}/{}", self.page + 1, model::page_count(self.sessions.len(), per_page));
        if self.texts.changed("nav", &nav) {
            let tile = Tile {
                subtext: Some(nav),
                ..Tile::default()
            };
            for action in ["page_next", "page_prev"] {
                if !Self::send(client, &rpc::tile_update_msg(action, &Value::Null, &tile)) {
                    return false;
                }
            }
        }
        self.report_values(client, &slots)
    }

    /// `adjustment.value` for the dials, only when the text changed.
    fn report_values(&mut self, client: &mut Client, slots: &[(usize, Value)]) -> bool {
        let per_page = self.per_page();
        let pct = |s: &SessionInfo| model::level_text(model::scalar_to_percent(s.volume), s.muted);
        let mut reports: Vec<(&str, Value, String)> = Vec::new();
        for (slot, _) in slots {
            let text = model::session_at(&self.sessions, self.page, per_page, *slot)
                .map_or("--".to_owned(), pct);
            reports.push(("session_volume", json!({"index": slot}), text));
        }
        let selected = self.selection.resolve(&self.sessions).map_or("--".to_owned(), pct);
        reports.push(("selected_volume", Value::Null, selected));
        reports.push(("master_volume", Value::Null, Self::endpoint_text(self.master)));
        reports.push(("mic_volume", Value::Null, Self::endpoint_text(self.mic)));
        for (adj, params, text) in reports {
            let key = format!("value|{adj}|{params}");
            if self.texts.changed(&key, &text) {
                let msg = rpc::adjustment_value_msg(adj, &params, &text, None);
                if !Self::send(client, &msg) {
                    return false;
                }
            }
        }
        true
    }

    fn apply_tile_action(&mut self, slot: usize, action: TileAction) {
        let per_page = self.per_page();
        let Some(s) = model::session_at(&self.sessions, self.page, per_page, slot).cloned() else {
            return;
        };
        match action {
            TileAction::Select => self.selection.select(&s.key),
            TileAction::ToggleMute => {
                let _ = audio::set_session_mute(&s.key, !s.muted);
            }
        }
    }

    fn turn_session(&mut self, key: &str, current: f32, detents: i32, step: i32) {
        let next = model::step_percent(model::scalar_to_percent(current), detents, step);
        let _ = audio::set_session_volume(key, model::percent_to_scalar(next));
    }

    fn turn_endpoint(&mut self, which: Endpoint, detents: i32, step: i32) {
        let Some(state) = audio::endpoint_state(which) else {
            return;
        };
        let next = model::step_percent(model::scalar_to_percent(state.volume), detents, step);
        let _ = audio::set_endpoint_volume(which, model::percent_to_scalar(next));
    }

    fn toggle_endpoint(&mut self, which: Endpoint) {
        if let Some(state) = audio::endpoint_state(which) {
            let _ = audio::set_endpoint_mute(which, !state.muted);
        }
    }

    /// Handles one daemon message. `Some(true)` = keep running.
    fn handle(&mut self, client: &mut Client, msg: Inbound) -> Option<bool> {
        match msg {
            Inbound::Shutdown => return None,
            Inbound::Render { action, params } => {
                match action.as_str() {
                    "session" => {
                        if let Some(i) = slot_index(&params) {
                            self.slots.insert(i, params);
                            self.tiles.forget(&i.to_string());
                        }
                    }
                    "master_mute" => {
                        self.simple.insert("master_mute", params);
                        self.texts.forget("master_mute");
                    }
                    "mic_mute" => {
                        self.simple.insert("mic_mute", params);
                        self.texts.forget("mic_mute");
                    }
                    _ => self.texts.forget("nav"),
                }
                if self.refreshed_at.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                    self.refresh();
                }
                return Some(self.push(client));
            }
            Inbound::Trigger { action, params, event } => {
                let mut changed = true;
                match (action.as_str(), event.as_str()) {
                    ("session", "press") => {
                        if let Some(i) = slot_index(&params) {
                            let mode = PressMode::parse(params["mode"].as_str());
                            self.pending.insert(i, (mode, Instant::now()));
                        }
                    }
                    ("session", "cancel") => {
                        if let Some(i) = slot_index(&params) {
                            self.pending.remove(&i);
                        }
                    }
                    ("session", "release" | "long_press") => {
                        if let Some(i) = slot_index(&params) {
                            if let Some((mode, _)) = self.pending.remove(&i) {
                                let act = model::tile_action(mode, event == "long_press");
                                self.apply_tile_action(i, act);
                            }
                        }
                    }
                    ("master_mute", "press") => {
                        self.simple.insert("master_mute", params);
                        self.toggle_endpoint(Endpoint::Output);
                    }
                    ("mic_mute", "press") => {
                        self.simple.insert("mic_mute", params);
                        self.toggle_endpoint(Endpoint::Mic);
                    }
                    ("page_next" | "page_prev", "press") => {
                        if let Some(n) = params["per_page"].as_u64().filter(|&n| n > 0) {
                            self.per_page_override = Some(n as usize);
                        }
                        self.refresh();
                        let (total, per) = (self.sessions.len(), self.per_page());
                        self.page = if action == "page_next" {
                            model::next_page(self.page, total, per)
                        } else {
                            model::prev_page(self.page, total, per)
                        };
                    }
                    _ => changed = false,
                }
                if changed {
                    self.refresh();
                    return Some(self.push(client));
                }
            }
            Inbound::Turn { adjustment, params, delta } => {
                let step = step_of(&params);
                let per_page = self.per_page();
                match adjustment.as_str() {
                    "session_volume" => {
                        if let Some(s) = slot_index(&params)
                            .and_then(|i| model::session_at(&self.sessions, self.page, per_page, i))
                            .cloned()
                        {
                            self.turn_session(&s.key, s.volume, delta, step);
                        }
                    }
                    "selected_volume" => {
                        if let Some(s) = self.selection.resolve(&self.sessions).cloned() {
                            self.turn_session(&s.key, s.volume, delta, step);
                        }
                    }
                    "master_volume" => self.turn_endpoint(Endpoint::Output, delta, step),
                    "mic_volume" => self.turn_endpoint(Endpoint::Mic, delta, step),
                    _ => return Some(true),
                }
                self.refresh();
                return Some(self.push(client));
            }
        }
        Some(true)
    }
}

/// `--list`: print sessions and endpoints (read-only), without connecting to the daemon.
fn list_audio() {
    if let Err(e) = audio::init_com() {
        eprintln!("{e}");
        return;
    }
    let sessions = audio::list_sessions();
    println!("{} audio sessions (default render endpoint)", sessions.len());
    for (i, s) in sessions.iter().enumerate() {
        println!(
            "{i:2} {} pid={} {} {}",
            s.name,
            s.pid,
            model::level_text(model::scalar_to_percent(s.volume), s.muted),
            s.key
        );
    }
    for (name, ep) in [("master", Endpoint::Output), ("mic", Endpoint::Mic)] {
        println!("{name}: {}", App::endpoint_text(audio::endpoint_state(ep)));
    }
}

fn main() {
    if std::env::args().any(|a| a == "--list") {
        list_audio();
        return;
    }
    if let Err(e) = audio::init_com() {
        eprintln!("loopdeck-plugin-mixer: {e}");
        return;
    }
    let Some(mut client) = Client::connect(
        &["session", "page_next", "page_prev", "master_mute", "mic_mute"],
        &["session_volume", "selected_volume", "master_volume", "mic_volume"],
    ) else {
        eprintln!("loopdeck-plugin-mixer: cannot connect or register (LOOPDECK_WS_URL / LOOPDECK_TOKEN)");
        return;
    };
    let mut app = App::new();
    loop {
        if app.due() {
            app.refresh();
            if !app.push(&mut client) {
                break;
            }
        }
        match client.poll() {
            Poll::Msg(msg) => {
                if !matches!(app.handle(&mut client, msg), Some(true)) {
                    client.close();
                    break;
                }
            }
            Poll::Idle => {}
            Poll::Closed => break,
        }
    }
}
