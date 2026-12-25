//! Choice A out-of-process plugin providing live Clock, Stopwatch, Counter and date tiles
//! (`date`, `week`, `day_of_year`, `moon`).

mod datetime;
mod moon;
mod tiles;

use std::collections::{HashMap, HashSet};
use std::io;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Message};

#[derive(Debug, Deserialize)]
struct RpcMsg {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    #[allow(dead_code)]
    id: Option<Value>,
    method: Option<String>,
    #[serde(default)]
    params: Value,
    result: Option<Value>,
    error: Option<Value>,
}

struct ClockState {
    use_24h: bool,
    sw_running: bool,
    sw_elapsed: Duration,
    sw_started_at: Option<Instant>,
    counter: i64,
    /// Actions pressed and not yet decided: a tap counts on release, a hold as long press.
    held: HashSet<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Gesture {
    Tap,
    LongPress,
}

impl ClockState {
    fn new() -> Self {
        Self {
            use_24h: true,
            sw_running: false,
            sw_elapsed: Duration::ZERO,
            sw_started_at: None,
            counter: 0,
            held: HashSet::new(),
        }
    }

    fn gesture(&mut self, action_id: &str, event: &str) -> Option<Gesture> {
        match event {
            "press" => {
                self.held.insert(action_id.to_owned());
                None
            }
            "release" => self.held.remove(action_id).then_some(Gesture::Tap),
            "long_press" => {
                self.held.remove(action_id);
                Some(Gesture::LongPress)
            }
            _ => {
                self.held.remove(action_id);
                None
            }
        }
    }

    fn current_sw_secs(&self) -> u64 {
        let total = if let Some(started) = self.sw_started_at {
            self.sw_elapsed + started.elapsed()
        } else {
            self.sw_elapsed
        };
        total.as_secs()
    }

    fn toggle_stopwatch(&mut self) {
        if let Some(started) = self.sw_started_at.take() {
            self.sw_elapsed += started.elapsed();
            self.sw_running = false;
        } else {
            self.sw_started_at = Some(Instant::now());
            self.sw_running = true;
        }
    }

    fn reset_stopwatch(&mut self) {
        self.sw_running = false;
        self.sw_elapsed = Duration::ZERO;
        self.sw_started_at = None;
    }

    fn build_tile_update(&self, action_id: &str) -> Option<String> {
        match action_id {
            "clock" => {
                let now = Local::now();
                let time_str = if self.use_24h {
                    now.format("%H:%M:%S").to_string()
                } else {
                    now.format("%I:%M %p").to_string()
                };
                let date_str = now.format("%m/%d %a").to_string();
                Some(tile_update_json(
                    "clock",
                    &time_str,
                    &date_str,
                    "#0F172A",
                    "#38BDF8",
                    if self.use_24h { "24H" } else { "12H" },
                ))
            }
            "stopwatch" => {
                let secs = self.current_sw_secs();
                let mins = secs / 60;
                let rem = secs % 60;
                let text = format!("{mins:02}:{rem:02}");
                let (sub, accent, badge) = if self.sw_running {
                    ("Running", "#22C55E", "RUN")
                } else if secs > 0 {
                    ("Paused", "#F59E0B", "HOLD")
                } else {
                    ("Tap/Hold", "#22C55E", "SW")
                };
                Some(tile_update_json(
                    "stopwatch",
                    &text,
                    sub,
                    "#0F172A",
                    accent,
                    badge,
                ))
            }
            "counter" => Some(tile_update_json(
                "counter",
                &self.counter.to_string(),
                "+1 / Hold 0",
                "#0F172A",
                "#A855F7",
                "CNT",
            )),
            _ => None,
        }
    }
}

/// A date-family tile the daemon showed us (via `tile.render` / `action.trigger`).
struct DateTile {
    action: String,
    params: Value,
    last_sent: Option<String>,
}

/// Tracks every (action, params) pair of date tiles and sends an update only on change.
#[derive(Default)]
struct DateTiles {
    tiles: HashMap<String, DateTile>,
}

impl DateTiles {
    fn current_now() -> tiles::Now {
        let local = Local::now();
        tiles::Now {
            year: local.year(),
            month: local.month(),
            day: local.day(),
            unix_utc: Utc::now().timestamp() as f64,
        }
    }

    /// Remembers a tile; returns its key.
    fn track(&mut self, action: &str, params: &Value) -> String {
        let key = format!("{action}|{params}");
        self.tiles.entry(key.clone()).or_insert_with(|| DateTile {
            action: action.to_owned(),
            params: params.clone(),
            last_sent: None,
        });
        key
    }

    /// Update messages for tiles whose rendering changed (all tracked tiles when `force`).
    fn changed_messages(&mut self, only: Option<&str>, force: bool) -> Vec<String> {
        let now = Self::current_now();
        let mut out = Vec::new();
        for (key, tile) in &mut self.tiles {
            if only.is_some_and(|k| k != key) {
                continue;
            }
            let Some(content) = tiles::build_date_tile(&tile.action, &tile.params, &now) else {
                continue;
            };
            let msg = tiles::tile_update_message(&tile.action, &tile.params, &content);
            if force || tile.last_sent.as_deref() != Some(msg.as_str()) {
                tile.last_sent = Some(msg.clone());
                out.push(msg);
            }
        }
        out
    }
}

fn tile_update_json(
    target_action_id: &str,
    text: &str,
    subtext: &str,
    bg_color: &str,
    accent_color: &str,
    badge: &str,
) -> String {
    json!({
        "jsonrpc": "2.0",
        "method": "tile.update",
        "params": {
            "target_action_id": target_action_id,
            "text": text,
            "subtext": subtext,
            "fg_color": "#FFFFFF",
            "bg_color": bg_color,
            "accent_color": accent_color,
            "badge": badge
        }
    })
    .to_string()
}

fn main() {
    let ws_url = std::env::var("LOOPDECK_WS_URL").expect("LOOPDECK_WS_URL missing");
    let token = std::env::var("LOOPDECK_TOKEN").expect("LOOPDECK_TOKEN missing");

    let (mut ws, _) = connect(&ws_url).expect("failed to connect to loopdeck-ipc");
    if let MaybeTlsStream::Plain(tcp) = ws.get_ref() {
        let _ = tcp.set_nodelay(true);
        let _ = tcp.set_read_timeout(Some(Duration::from_millis(50)));
    }

    let register = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "plugin.register",
        "params": {
            "token": token,
            "protocol_version": "1.0",
            "actions": ["clock", "stopwatch", "counter", "date", "week", "day_of_year", "moon"],
            "adjustments": ["counter_step"]
        }
    })
    .to_string();
    ws.send(Message::Text(register.into()))
        .expect("send plugin.register");

    let reg_reply = loop {
        match ws.read() {
            Ok(Message::Text(txt)) => break txt,
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
            Err(_) => return,
        }
    };
    if let Ok(parsed) = serde_json::from_str::<RpcMsg>(reg_reply.as_ref()) {
        if parsed.error.is_some() || parsed.result.is_none() {
            return;
        }
    }

    let mut state = ClockState::new();
    let mut date_tiles = DateTiles::default();
    let mut last_date_check = Instant::now();
    for action_id in ["clock", "stopwatch", "counter"] {
        if let Some(msg) = state.build_tile_update(action_id) {
            let _ = ws.send(Message::Text(msg.into()));
        }
    }

    let mut last_tick = Instant::now();
    loop {
        // Date-family tiles change at most a few times a day: check every 10 s, send on change.
        if last_date_check.elapsed() >= Duration::from_secs(10) {
            last_date_check = Instant::now();
            for msg in date_tiles.changed_messages(None, false) {
                if ws.send(Message::Text(msg.into())).is_err() {
                    return;
                }
            }
        }
        if last_tick.elapsed() >= Duration::from_secs(1) {
            last_tick = Instant::now();
            if let Some(msg) = state.build_tile_update("clock") {
                if ws.send(Message::Text(msg.into())).is_err() {
                    break;
                }
            }
            if state.sw_running {
                if let Some(msg) = state.build_tile_update("stopwatch") {
                    if ws.send(Message::Text(msg.into())).is_err() {
                        break;
                    }
                }
            }
        }

        match ws.read() {
            Ok(Message::Text(txt)) => {
                let Ok(rpc) = serde_json::from_str::<RpcMsg>(txt.as_ref()) else {
                    continue;
                };
                match rpc.method.as_deref() {
                    Some("action.trigger") => {
                        let action_id = rpc.params["action_id"].as_str().unwrap_or("");
                        let event = rpc.params["event"].as_str().unwrap_or("press");
                        if tiles::is_date_action(action_id) {
                            if event != "press" {
                                continue;
                            }
                            // A press just re-sends the tile (e.g. after a hot reload).
                            let key = date_tiles.track(action_id, &rpc.params["params"]);
                            for msg in date_tiles.changed_messages(Some(&key), true) {
                                let _ = ws.send(Message::Text(msg.into()));
                            }
                            continue;
                        }
                        let Some(gesture) = state.gesture(action_id, event) else {
                            continue;
                        };
                        let long = gesture == Gesture::LongPress;
                        match action_id {
                            "clock" => state.use_24h = !state.use_24h,
                            "stopwatch" if long => state.reset_stopwatch(),
                            "stopwatch" => state.toggle_stopwatch(),
                            "counter" if long => state.counter = 0,
                            "counter" => state.counter = state.counter.saturating_add(1),
                            _ => {}
                        }
                        if let Some(msg) = state.build_tile_update(action_id) {
                            let _ = ws.send(Message::Text(msg.into()));
                        }
                    }
                    Some("adjustment.turn") => {
                        let adj_id = rpc.params["adjustment_id"].as_str().unwrap_or("");
                        let delta = rpc.params["delta"].as_i64().unwrap_or(0);
                        if adj_id == "counter_step" {
                            state.counter = state.counter.saturating_add(delta);
                            if let Some(msg) = state.build_tile_update("counter") {
                                let _ = ws.send(Message::Text(msg.into()));
                            }
                        }
                    }
                    Some("tile.render") => {
                        let action_id = rpc.params["action_id"].as_str().unwrap_or("");
                        if tiles::is_date_action(action_id) {
                            let key = date_tiles.track(action_id, &rpc.params["params"]);
                            for msg in date_tiles.changed_messages(Some(&key), true) {
                                let _ = ws.send(Message::Text(msg.into()));
                            }
                        } else if let Some(msg) = state.build_tile_update(action_id) {
                            let _ = ws.send(Message::Text(msg.into()));
                        }
                    }
                    Some("lifecycle.shutdown") => {
                        let _ = ws.close(None);
                        break;
                    }
                    _ => {}
                }
            }
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_counts_on_release_and_hold_or_cancel_does_not_tap() {
        let mut st = ClockState::new();
        assert_eq!(st.gesture("stopwatch", "press"), None);
        assert_eq!(st.gesture("stopwatch", "release"), Some(Gesture::Tap));

        assert_eq!(st.gesture("stopwatch", "press"), None);
        assert_eq!(st.gesture("stopwatch", "long_press"), Some(Gesture::LongPress));
        assert_eq!(st.gesture("stopwatch", "release"), None);

        assert_eq!(st.gesture("counter", "press"), None);
        assert_eq!(st.gesture("counter", "cancel"), None);
        assert_eq!(st.gesture("counter", "release"), None);
    }
}
