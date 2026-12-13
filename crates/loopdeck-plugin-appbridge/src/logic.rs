//! Pure plugin logic: action triggers -> client commands, bridge state -> `tile.update` params.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::hub::{Role, Snapshot};

pub const ACTIONS: [&str; 4] = ["chrome", "vscode", "chrome_status", "vscode_status"];

const BG: &str = "#0F172A";
const FG: &str = "#FFFFFF";
const GREY: &str = "#6B7280";
const GREEN: &str = "#22C55E";
const AMBER: &str = "#F59E0B";
const RED: &str = "#EF4444";
const BLUE: &str = "#38BDF8";

pub const CHROME_FIELDS: [&str; 6] = ["title", "host", "tabs", "audio", "connected", "state"];
pub const VSCODE_FIELDS: [&str; 7] = ["branch", "errors", "debug", "file", "workspace", "connected", "state"];

fn fields(role: Role) -> &'static [&'static str] {
    match role {
        Role::Chrome => &CHROME_FIELDS,
        Role::Vscode => &VSCODE_FIELDS,
    }
}

fn status_action(role: Role) -> &'static str {
    match role {
        Role::Chrome => "chrome_status",
        Role::Vscode => "vscode_status",
    }
}

fn command_action(role: Role) -> &'static str {
    role.as_str()
}

/// What to do after an `action.trigger`.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// A JSON message for the client of that role (only when it is connected).
    pub send: Option<(Role, String)>,
    /// `tile.update` params objects to push to the daemon.
    pub tiles: Vec<Value>,
}

#[derive(Default)]
pub struct Core {
    /// Last pushed status tile per key, to avoid redundant redraws.
    sent: HashMap<String, Value>,
    /// Command tiles currently showing offline / error: key -> (action, params).
    marks: HashMap<String, (String, Value)>,
    /// Command id -> tile that issued it.
    pending: HashMap<String, (String, Value)>,
    next_id: u64,
}

fn key(action: &str, params: &Value) -> String {
    format!("{action}|{params}")
}

fn truncate(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        s.to_owned()
    } else {
        let head: String = s.chars().take(max.saturating_sub(3)).collect();
        format!("{head}...")
    }
}

/// Tile content for one status field. Returned object is a complete `tile.update` params value.
pub fn status_tile(role: Role, field: &str, snap: &Snapshot) -> Value {
    let (text, sub, accent, badge): (String, &str, &str, &str) = if !snap.connected {
        ("offline".to_owned(), field_label(field), GREY, "OFF")
    } else {
        let st = &snap.state;
        let s = |k: &str| st.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        let n = |k: &str| st.get(k).and_then(Value::as_u64).unwrap_or(0);
        let b = |k: &str| st.get(k).and_then(Value::as_bool).unwrap_or(false);
        match (role, field) {
            (_, "connected") | (_, "state") => ("online".to_owned(), role.as_str(), GREEN, ""),
            (Role::Chrome, "title") => (dash(truncate(&s("title"), 24)), "title", BLUE, ""),
            (Role::Chrome, "host") => (dash(truncate(&s("host"), 24)), "host", BLUE, ""),
            (Role::Chrome, "tabs") => (n("tabs").to_string(), "tabs", BLUE, ""),
            (Role::Chrome, "audio") => {
                if b("muted") {
                    ("muted".to_owned(), "sound", AMBER, "")
                } else if b("audible") {
                    ("playing".to_owned(), "sound", GREEN, "")
                } else {
                    ("quiet".to_owned(), "sound", GREY, "")
                }
            }
            (Role::Vscode, "branch") => (dash(truncate(&s("branch"), 24)), "branch", BLUE, ""),
            (Role::Vscode, "errors") => {
                let (e, w) = (n("errors"), n("warnings"));
                let accent = if e > 0 {
                    RED
                } else if w > 0 {
                    AMBER
                } else {
                    GREEN
                };
                (format!("E{e} W{w}"), "problems", accent, "")
            }
            (Role::Vscode, "debug") => {
                if b("debug") {
                    ("debugging".to_owned(), "debug", AMBER, "DBG")
                } else {
                    ("idle".to_owned(), "debug", GREY, "")
                }
            }
            (Role::Vscode, "file") => (dash(truncate(&s("file"), 24)), "file", BLUE, ""),
            (Role::Vscode, "workspace") => (dash(truncate(&s("workspace"), 24)), "workspace", BLUE, ""),
            _ => ("?".to_owned(), "unknown", GREY, ""),
        }
    };
    json!({
        "target_action_id": status_action(role),
        "params": { "field": field },
        "text": text,
        "subtext": sub,
        "fg_color": FG,
        "bg_color": BG,
        "accent_color": accent,
        "badge": badge,
    })
}

fn dash(s: String) -> String {
    if s.is_empty() {
        "-".to_owned()
    } else {
        s
    }
}

fn field_label(field: &str) -> &str {
    match field {
        "state" => "connected",
        other => other,
    }
}

/// Builds the JSON line sent to a client, or an error string for a malformed press.
pub fn build_command(role: Role, params: &Value, id: &str) -> Result<String, String> {
    let command = params
        .get("command")
        .and_then(Value::as_str)
        .ok_or("missing command")?;
    if command.is_empty()
        || command.len() > 128
        || !command
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/'))
    {
        return Err(format!("invalid command name '{command}'"));
    }
    let args = match role {
        Role::Chrome => {
            let mut obj: Map<String, Value> = params.as_object().cloned().unwrap_or_default();
            obj.remove("command");
            if command == "open.url" {
                let url = obj.get("url").and_then(Value::as_str).unwrap_or("");
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    return Err("open.url needs an http(s) url".to_owned());
                }
            }
            Value::Object(obj)
        }
        Role::Vscode => match params.get("args") {
            Some(Value::Array(a)) => Value::Array(a.clone()),
            Some(Value::Null) | None => {
                if command == "terminal.run" && params.get("text").is_some() {
                    let mut o = Map::new();
                    o.insert("text".into(), params["text"].clone());
                    if let Some(name) = params.get("name") {
                        o.insert("name".into(), name.clone());
                    }
                    Value::Array(vec![Value::Object(o)])
                } else {
                    Value::Array(vec![])
                }
            }
            Some(_) => return Err("args must be an array".to_owned()),
        },
    };
    Ok(json!({"type": "command", "id": id, "command": command, "args": args}).to_string())
}

impl Core {
    pub fn new() -> Core {
        Core::default()
    }

    /// `tile.update` params that put the status tiles of `role` in sync with `snap`.
    /// With `force == false` only tiles whose content changed are returned.
    pub fn status_tiles(&mut self, role: Role, snap: &Snapshot, force: bool) -> Vec<Value> {
        let mut out = Vec::new();
        for f in fields(role) {
            let tile = status_tile(role, f, snap);
            let k = format!("{}|{f}", status_action(role));
            if force || self.sent.get(&k) != Some(&tile) {
                self.sent.insert(k, tile.clone());
                out.push(tile);
            }
        }
        out
    }

    fn mark_tile(&mut self, action: &str, params: &Value, subtext: &str, badge: &str) -> Value {
        self.marks
            .insert(key(action, params), (action.to_owned(), params.clone()));
        json!({
            "target_action_id": action,
            "params": params,
            "subtext": subtext,
            "badge": badge,
        })
    }

    fn clear_marks_for(&mut self, role: Role) -> Vec<Value> {
        let action = command_action(role);
        let keys: Vec<String> = self
            .marks
            .iter()
            .filter(|(_, (a, _))| a == action)
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::new();
        for k in keys {
            if let Some((a, p)) = self.marks.remove(&k) {
                out.push(json!({"target_action_id": a, "params": p, "subtext": "", "badge": ""}));
            }
        }
        out
    }

    /// Call when the hub reports a change for `role`: refreshes status tiles and, once the
    /// client is connected, clears "offline" marks left on its command tiles.
    pub fn on_changed(&mut self, role: Role, snap: &Snapshot) -> Vec<Value> {
        let mut out = Vec::new();
        if snap.connected {
            out.extend(self.clear_marks_for(role));
        }
        out.extend(self.status_tiles(role, snap, false));
        out
    }

    /// Handles `action.trigger`. Only `press` acts; `release` / `long_press` are ignored.
    pub fn on_trigger(
        &mut self,
        action_id: &str,
        params: &Value,
        event: &str,
        connected: impl Fn(Role) -> bool,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        if event != "press" {
            return outcome;
        }
        let role = match action_id {
            "chrome" => Role::Chrome,
            "vscode" => Role::Vscode,
            _ => return outcome, // status tiles are display only
        };
        if !connected(role) {
            outcome.tiles.push(self.mark_tile(action_id, params, "offline", "OFF"));
            return outcome;
        }
        self.next_id += 1;
        let id = format!("c{}", self.next_id);
        match build_command(role, params, &id) {
            Ok(text) => {
                if self.marks.remove(&key(action_id, params)).is_some() {
                    outcome.tiles.push(json!({
                        "target_action_id": action_id, "params": params, "subtext": "", "badge": ""
                    }));
                }
                if self.pending.len() > 256 {
                    self.pending.clear();
                }
                self.pending.insert(id, (action_id.to_owned(), params.clone()));
                outcome.send = Some((role, text));
            }
            Err(_) => {
                outcome.tiles.push(self.mark_tile(action_id, params, "bad params", "ERR"));
            }
        }
        outcome
    }

    /// A client's answer to a command: failures put an error mark on the issuing tile.
    pub fn on_result(&mut self, id: &str, ok: bool, error: Option<&str>) -> Vec<Value> {
        let Some((action, params)) = self.pending.remove(id) else {
            return vec![];
        };
        if ok {
            if self.marks.remove(&key(&action, &params)).is_some() {
                return vec![json!({
                    "target_action_id": action, "params": params, "subtext": "", "badge": ""
                })];
            }
            return vec![];
        }
        let sub = match error {
            Some(e) if e.contains("not allowed") => "denied",
            _ => "failed",
        };
        vec![self.mark_tile(&action, &params, sub, "ERR")]
    }

    /// `tile.render` request: re-send what the tile should show.
    pub fn on_render(&mut self, action_id: &str, params: &Value, snaps: &dyn Fn(Role) -> Snapshot) -> Vec<Value> {
        match action_id {
            "chrome_status" | "vscode_status" => {
                let role = if action_id == "chrome_status" { Role::Chrome } else { Role::Vscode };
                let field = params.get("field").and_then(Value::as_str).unwrap_or("");
                vec![status_tile(role, field, &snaps(role))]
            }
            "chrome" | "vscode" => {
                if let Some((a, p)) = self.marks.get(&key(action_id, params)) {
                    let state = if snaps(if action_id == "chrome" { Role::Chrome } else { Role::Vscode }).connected {
                        ("", "")
                    } else {
                        ("offline", "OFF")
                    };
                    vec![json!({"target_action_id": a, "params": p, "subtext": state.0, "badge": state.1})]
                } else {
                    vec![]
                }
            }
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn online(state: Value) -> Snapshot {
        Snapshot { connected: true, state }
    }
    fn offline() -> Snapshot {
        Snapshot { connected: false, state: Value::Null }
    }

    #[test]
    fn chrome_state_becomes_status_tiles() {
        let snap = online(json!({"title": "Rust docs", "host": "doc.rust-lang.org", "tabs": 7, "audible": true, "muted": false}));
        let t = status_tile(Role::Chrome, "title", &snap);
        assert_eq!(t["target_action_id"], "chrome_status");
        assert_eq!(t["params"], json!({"field": "title"}));
        assert_eq!(t["text"], "Rust docs");
        assert_eq!(t["badge"], "");
        assert_eq!(status_tile(Role::Chrome, "tabs", &snap)["text"], "7");
        assert_eq!(status_tile(Role::Chrome, "host", &snap)["text"], "doc.rust-lang.org");
        assert_eq!(status_tile(Role::Chrome, "audio", &snap)["text"], "playing");
        assert_eq!(status_tile(Role::Chrome, "connected", &snap)["text"], "online");
    }

    #[test]
    fn vscode_state_becomes_status_tiles() {
        let snap = online(json!({"branch": "main", "errors": 2, "warnings": 5, "debug": true, "file": "a.rs", "workspace": "Loopdeck"}));
        assert_eq!(status_tile(Role::Vscode, "branch", &snap)["text"], "main");
        let e = status_tile(Role::Vscode, "errors", &snap);
        assert_eq!(e["text"], "E2 W5");
        assert_eq!(e["accent_color"], RED);
        assert_eq!(e["target_action_id"], "vscode_status");
        let d = status_tile(Role::Vscode, "debug", &snap);
        assert_eq!(d["text"], "debugging");
        assert_eq!(d["badge"], "DBG");
        assert_eq!(status_tile(Role::Vscode, "workspace", &snap)["text"], "Loopdeck");
    }

    #[test]
    fn disconnected_status_tile_shows_offline() {
        let t = status_tile(Role::Chrome, "title", &offline());
        assert_eq!(t["text"], "offline");
        assert_eq!(t["badge"], "OFF");
    }

    #[test]
    fn status_tiles_are_deduplicated() {
        let mut core = Core::new();
        let snap = online(json!({"tabs": 3}));
        assert_eq!(core.status_tiles(Role::Chrome, &snap, false).len(), CHROME_FIELDS.len());
        assert!(core.status_tiles(Role::Chrome, &snap, false).is_empty());
        let snap2 = online(json!({"tabs": 4}));
        let changed = core.status_tiles(Role::Chrome, &snap2, false);
        assert!(changed.iter().any(|t| t["params"]["field"] == "tabs" && t["text"] == "4"));
    }

    #[test]
    fn offline_press_sends_nothing_and_shows_offline() {
        let mut core = Core::new();
        let params = json!({"command": "tab.new"});
        let out = core.on_trigger("chrome", &params, "press", |_| false);
        assert!(out.send.is_none());
        assert_eq!(out.tiles.len(), 1);
        assert_eq!(out.tiles[0]["params"], params);
        assert_eq!(out.tiles[0]["subtext"], "offline");
        assert_eq!(out.tiles[0]["badge"], "OFF");
        // Connecting clears the mark.
        let cleared = core.on_changed(Role::Chrome, &online(json!({})));
        assert!(cleared.iter().any(|t| t["target_action_id"] == "chrome" && t["badge"] == ""));
    }

    #[test]
    fn online_press_builds_command_for_matching_role_only() {
        let mut core = Core::new();
        let out = core.on_trigger("chrome", &json!({"command": "open.url", "url": "https://example.com"}), "press", |r| r == Role::Chrome);
        let (role, text) = out.send.unwrap();
        assert_eq!(role, Role::Chrome);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["type"], "command");
        assert_eq!(v["command"], "open.url");
        assert_eq!(v["args"], json!({"url": "https://example.com"}));
        // VS Code press while only Chrome is connected is an offline press.
        let out = core.on_trigger("vscode", &json!({"command": "git.pull"}), "press", |r| r == Role::Chrome);
        assert!(out.send.is_none());
    }

    #[test]
    fn release_and_long_press_are_ignored() {
        let mut core = Core::new();
        for ev in ["release", "long_press"] {
            let out = core.on_trigger("chrome", &json!({"command": "tab.new"}), ev, |_| true);
            assert_eq!(out, Outcome::default());
        }
    }

    #[test]
    fn vscode_args_and_terminal_run() {
        let v: Value = serde_json::from_str(
            &build_command(Role::Vscode, &json!({"command": "editor.action.formatDocument", "args": [1, "x"]}), "c1").unwrap(),
        )
        .unwrap();
        assert_eq!(v["args"], json!([1, "x"]));
        let v: Value = serde_json::from_str(
            &build_command(Role::Vscode, &json!({"command": "terminal.run", "text": "cargo test", "name": "t"}), "c2").unwrap(),
        )
        .unwrap();
        assert_eq!(v["args"], json!([{"text": "cargo test", "name": "t"}]));
    }

    #[test]
    fn malformed_commands_are_rejected() {
        assert!(build_command(Role::Chrome, &json!({}), "c").is_err());
        assert!(build_command(Role::Chrome, &json!({"command": "a b"}), "c").is_err());
        assert!(build_command(Role::Chrome, &json!({"command": "open.url", "url": "javascript:alert(1)"}), "c").is_err());
        assert!(build_command(Role::Vscode, &json!({"command": "x", "args": "no"}), "c").is_err());
        let mut core = Core::new();
        let out = core.on_trigger("chrome", &json!({"command": "bad cmd"}), "press", |_| true);
        assert!(out.send.is_none());
        assert_eq!(out.tiles[0]["badge"], "ERR");
    }

    #[test]
    fn failed_result_marks_issuing_tile() {
        let mut core = Core::new();
        let params = json!({"command": "workbench.action.quit"});
        let out = core.on_trigger("vscode", &params, "press", |_| true);
        let id = serde_json::from_str::<Value>(&out.send.unwrap().1).unwrap()["id"].as_str().unwrap().to_owned();
        let tiles = core.on_result(&id, false, Some("command not allowed by loopdeck.allowedCommands"));
        assert_eq!(tiles[0]["subtext"], "denied");
        assert_eq!(tiles[0]["badge"], "ERR");
        assert_eq!(tiles[0]["params"], params);
    }
}
