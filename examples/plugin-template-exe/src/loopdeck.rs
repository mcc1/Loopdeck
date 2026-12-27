//! Loopdeck plugin helper. Copy it, no need to edit it.
//!
//! Tile functions run in their own threads, so a slow request does not block the buttons. Tap,
//! long press and turn functions run one at a time, in order.
#![allow(dead_code)] // a plugin rarely uses all of it

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

const MAX_IMAGE_BYTES: usize = 256 * 1024;

/// What a tile shows. Empty fields fall back to the button in the profile.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tile {
    pub text: String,
    pub subtext: String,
    /// Corner mark, about 3 characters.
    pub badge: String,
    /// Colours look like "#RRGGBB".
    pub fg_color: String,
    pub bg_color: String,
    pub accent_color: String,
    pub image: Option<Image>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Image {
    /// PNG or JPEG bytes.
    Png(Vec<u8>),
    Svg(String),
}

impl Tile {
    fn message(&self) -> Result<Value, String> {
        let mut out = json!({});
        for (name, text) in [("text", &self.text), ("subtext", &self.subtext), ("badge", &self.badge)] {
            if !text.is_empty() {
                out[name] = json!(text);
            }
        }
        for (name, color) in
            [("fg_color", &self.fg_color), ("bg_color", &self.bg_color), ("accent_color", &self.accent_color)]
        {
            if color.is_empty() {
                continue;
            }
            let digits = color.strip_prefix('#').unwrap_or("");
            if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("{name} must look like #RRGGBB, not {color:?}"));
            }
            out[name] = json!(color);
        }
        if let Some(image) = &self.image {
            let (bytes, format) = match image {
                Image::Png(bytes) => (bytes.as_slice(), "png"),
                Image::Svg(text) => (text.as_bytes(), "svg"),
            };
            if bytes.len() > MAX_IMAGE_BYTES {
                return Err(format!("image is {} bytes, the limit is {MAX_IMAGE_BYTES}", bytes.len()));
            }
            out["image_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(bytes));
            out["image_format"] = json!(format);
        }
        Ok(out)
    }
}

type Source = Arc<dyn Fn(&Value) -> Result<Tile, String> + Send + Sync>;
type Press = Box<dyn Fn(&Value, &Handle) + Send>;
type Turn = Box<dyn Fn(&Value, i64, &Handle) -> Option<String> + Send>;

/// Given to tap, long press and turn functions; clone it for your own threads.
#[derive(Clone)]
pub struct Handle(Sender<Event>);

impl Handle {
    /// Reads all tiles of `action` again soon.
    pub fn refresh(&self, action: &str) {
        let _ = self.0.send(Event::Refresh(action.to_owned(), None));
    }

    /// Text for buttons with a matching `value_from`.
    pub fn show_value(&self, adjustment: &str, text: impl Into<String>) {
        let _ = self.0.send(Event::Value(adjustment.to_owned(), Value::Null, text.into()));
    }
}

enum Event {
    Refresh(String, Option<Value>),
    Value(String, Value, String),
    Read(Key, Result<Value, String>),
}

enum Input {
    Press(String, Value),
    LongPress(String, Value),
    Turn(String, Value, i64),
}

/// Action and its `params` as text: the same action with other `params` is another tile.
type Key = (String, String);

fn key(action: &str, params: &Value) -> Key {
    (action.to_owned(), params.to_string())
}

struct Shown {
    params: Value,
    sent: Option<Value>,
    busy: bool,
    again: bool,
    due: Option<Instant>,
}

#[derive(Default)]
struct Presses {
    taps: HashMap<String, Press>,
    holds: HashMap<String, Press>,
    turns: HashMap<String, Turn>,
}

#[derive(Default)]
pub struct Plugin {
    sources: HashMap<String, (Source, Option<Duration>)>,
    presses: Presses,
    values: Vec<(String, String)>,
}

impl Plugin {
    pub fn new() -> Self {
        Self::default()
    }

    /// Data source of a tile; `every` is the refresh interval (None: only when asked).
    pub fn tile(
        &mut self,
        action: &str,
        every: Option<Duration>,
        read: impl Fn(&Value) -> Result<Tile, String> + Send + Sync + 'static,
    ) {
        self.sources.insert(action.to_owned(), (Arc::new(read), every));
    }

    /// Short press of a tile, round button or dial.
    pub fn on_tap(&mut self, action: &str, run: impl Fn(&Value, &Handle) + Send + 'static) {
        self.presses.taps.insert(action.to_owned(), Box::new(run));
    }

    /// Runs while still held; the release is then no tap.
    pub fn on_long_press(&mut self, action: &str, run: impl Fn(&Value, &Handle) + Send + 'static) {
        self.presses.holds.insert(action.to_owned(), Box::new(run));
    }

    /// Return the text to show for the new value, or None.
    pub fn on_turn(
        &mut self,
        adjustment: &str,
        run: impl Fn(&Value, i64, &Handle) -> Option<String> + Send + 'static,
    ) {
        self.presses.turns.insert(adjustment.to_owned(), Box::new(run));
    }

    /// The value of a dial at the start.
    pub fn show_value(&mut self, adjustment: &str, text: impl Into<String>) {
        self.values.push((adjustment.to_owned(), text.into()));
    }

    pub fn run(self) -> ! {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let result = if args.iter().any(|a| a == "--check") {
            check::run(self, &args)
        } else {
            self.serve()
        };
        match result {
            Ok(()) => std::process::exit(0),
            Err(message) => {
                eprintln!("{message}");
                std::process::exit(1)
            }
        }
    }

    fn actions(&self) -> Vec<&String> {
        let mut names: Vec<_> =
            self.sources.keys().chain(self.presses.taps.keys()).chain(self.presses.holds.keys()).collect();
        names.sort();
        names.dedup();
        names
    }

    fn serve(self) -> Result<(), String> {
        let (Ok(url), Ok(token)) = (std::env::var("LOOPDECK_WS_URL"), std::env::var("LOOPDECK_TOKEN")) else {
            return Err("Loopdeck starts this program. To test it by hand, add --check".into());
        };
        let register = json!({
            "token": token, "protocol_version": "1.0",
            "actions": self.actions(), "adjustments": self.presses.turns.keys().collect::<Vec<_>>(),
        });
        let mut link = Link::connect(&url, register)?;
        let (events, inbox) = channel();
        let (inputs, input_queue) = channel();
        let handle = Handle(events.clone());
        for (adjustment, text) in &self.values {
            handle.show_value(adjustment, text);
        }
        let presses = self.presses;
        std::thread::spawn(move || handle_inputs(&presses, &input_queue, &handle));
        let mut state = Tiles { sources: self.sources, shown: BTreeMap::new(), events };
        let mut handled = HashSet::new();
        loop {
            while let Ok(event) = inbox.try_recv() {
                match event {
                    Event::Refresh(action, params) => state.refresh(&action, params.as_ref()),
                    Event::Value(adjustment, params, text) => {
                        let mut message = json!({"adjustment_id": adjustment, "display_value": text});
                        if !params.is_null() {
                            message["params"] = params;
                        }
                        link.notify("adjustment.value", message)?;
                    }
                    Event::Read(key, result) => state.store(&key, result, &mut link)?,
                }
            }
            state.read_due();
            let Some(message) = link.receive()? else { continue };
            let p = &message["params"];
            let (params, text) = (p["params"].clone(), |name: &str| p[name].as_str().unwrap_or("").to_owned());
            match message["method"].as_str() {
                Some("lifecycle.shutdown") => return Ok(()),
                Some("tile.render") => state.show(&text("action_id"), params, &mut link)?,
                Some("adjustment.turn") => {
                    let steps = p["delta"].as_i64().unwrap_or(0);
                    let _ = inputs.send(Input::Turn(text("adjustment_id"), params, steps));
                }
                Some("action.trigger") => {
                    let action = text("action_id");
                    let key = key(&action, &params);
                    match text("event").as_str() {
                        "press" => {
                            handled.remove(&key);
                        }
                        // A swipe or a finger that left the tile: the release is no tap.
                        "cancel" => {
                            handled.insert(key);
                        }
                        "long_press" => {
                            handled.insert(key);
                            let _ = inputs.send(Input::LongPress(action, params));
                        }
                        "release" if !handled.remove(&key) => {
                            let _ = inputs.send(Input::Press(action, params));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

fn handle_inputs(presses: &Presses, queue: &Receiver<Input>, handle: &Handle) {
    for input in queue {
        // A mistake in one function must not stop the buttons; the panic text is in the log.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle_input(presses, input, handle)));
    }
}

fn handle_input(presses: &Presses, input: Input, handle: &Handle) {
    let (table, action, params) = match input {
        Input::Press(action, params) => (&presses.taps, action, params),
        Input::LongPress(action, params) => (&presses.holds, action, params),
        Input::Turn(adjustment, params, steps) => {
            let text = presses.turns.get(&adjustment).and_then(|run| run(&params, steps, handle));
            if let Some(text) = text {
                let _ = handle.0.send(Event::Value(adjustment, params, text));
            }
            return;
        }
    };
    if let Some(run) = table.get(&action) {
        run(&params, handle);
        let _ = handle.0.send(Event::Refresh(action, Some(params)));
    }
}

struct Tiles {
    sources: HashMap<String, (Source, Option<Duration>)>,
    shown: BTreeMap<Key, Shown>,
    events: Sender<Event>,
}

impl Tiles {
    fn show(&mut self, action: &str, params: Value, link: &mut Link) -> Result<(), String> {
        if !self.sources.contains_key(action) {
            return Ok(());
        }
        let tile = self.shown.entry(key(action, &params)).or_insert_with(|| Shown {
            params,
            sent: None,
            busy: false,
            again: false,
            due: Some(Instant::now()),
        });
        match &tile.sent {
            Some(fields) => link.send_tile(action, &tile.params, fields),
            None => Ok(()),
        }
    }

    fn refresh(&mut self, action: &str, params: Option<&Value>) {
        for ((name, _), tile) in &mut self.shown {
            if name == action && params.is_none_or(|p| *p == tile.params) {
                tile.again = tile.busy;
                tile.due = Some(Instant::now());
            }
        }
    }

    fn read_due(&mut self) {
        let now = Instant::now();
        for (key, tile) in &mut self.shown {
            if tile.busy || tile.due.is_none_or(|due| due > now) {
                continue;
            }
            tile.busy = true;
            let (read, params) = (Arc::clone(&self.sources[&key.0].0), tile.params.clone());
            let (events, key) = (self.events.clone(), key.clone());
            std::thread::spawn(move || {
                let read = std::panic::AssertUnwindSafe(|| read(&params).and_then(|tile| tile.message()));
                let result = std::panic::catch_unwind(read).unwrap_or_else(|_| Err("panicked".into()));
                let _ = events.send(Event::Read(key, result));
            });
        }
    }

    fn store(&mut self, key: &Key, result: Result<Value, String>, link: &mut Link) -> Result<(), String> {
        let every = self.sources[&key.0].1;
        let Some(tile) = self.shown.get_mut(key) else { return Ok(()) };
        let fields = result.unwrap_or_else(|message| {
            eprintln!("tile {} {}: {message}", key.0, key.1);
            // Keep the last good reading on the tile, marked as failed.
            let mut fields = tile.sent.clone().unwrap_or_else(|| json!({}));
            fields["badge"] = json!("ERR");
            fields
        });
        tile.busy = false;
        tile.due = if std::mem::take(&mut tile.again) {
            Some(Instant::now())
        } else {
            every.map(|every| Instant::now() + every)
        };
        if tile.sent.as_ref() != Some(&fields) {
            link.send_tile(&key.0, &tile.params, &fields)?;
            tile.sent = Some(fields);
        }
        Ok(())
    }
}

struct Link(WebSocket<MaybeTlsStream<TcpStream>>);

impl Link {
    fn connect(url: &str, register: Value) -> Result<Self, String> {
        let (socket, _) = tungstenite::connect(url).map_err(|e| format!("cannot connect: {e}"))?;
        let mut link = Self(socket);
        link.send(json!({"jsonrpc": "2.0", "id": 1, "method": "plugin.register", "params": register}))?;
        let reply = loop {
            if let Some(reply) = link.receive()? {
                break reply;
            }
        };
        if reply.get("result").is_none() {
            return Err(format!("registration refused: {reply}"));
        }
        if let MaybeTlsStream::Plain(tcp) = link.0.get_ref() {
            let _ = tcp.set_nodelay(true);
            // How long finished tile functions can wait before they are sent.
            tcp.set_read_timeout(Some(Duration::from_millis(20))).map_err(|e| e.to_string())?;
        }
        Ok(link)
    }

    fn send(&mut self, message: Value) -> Result<(), String> {
        self.0.send(Message::Text(message.to_string())).map_err(|e| format!("connection lost: {e}"))
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    fn send_tile(&mut self, action: &str, params: &Value, fields: &Value) -> Result<(), String> {
        let mut message = fields.clone();
        message["target_action_id"] = json!(action);
        if !params.is_null() {
            message["params"] = params.clone();
        }
        self.notify("tile.update", message)
    }

    /// None when nothing arrived within the read timeout.
    fn receive(&mut self) -> Result<Option<Value>, String> {
        match self.0.read() {
            Ok(Message::Text(text)) => serde_json::from_str(&text).map(Some).map_err(|e| e.to_string()),
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                Ok(None)
            }
            Err(e) => Err(format!("connection closed: {e}")),
        }
    }
}

/// `my-plugin.exe --check`: runs the tiles of a profile without Loopdeck or a device.
mod check {
    use super::*;

    pub fn run(plugin: Plugin, args: &[String]) -> Result<(), String> {
        let mut profile = "profile.toml".to_owned();
        let mut inputs = Vec::new();
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            let mut next = || rest.next().cloned().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--check" => {}
                "--profile" => profile = next()?,
                "--tap" => inputs.push(Input::Press(next()?, Value::Null)),
                "--long-press" => inputs.push(Input::LongPress(next()?, Value::Null)),
                "--turn" => {
                    let value = next()?;
                    let (name, steps) = value.split_once('=').unwrap_or((&value, "1"));
                    let steps = steps.parse().map_err(|_| format!("--turn {value}: use NAME=STEPS"))?;
                    inputs.push(Input::Turn(name.to_owned(), Value::Null, steps));
                }
                _ => return Err(format!("unknown option {arg}")),
            }
        }
        let read = |path: &str| -> Result<Value, String> {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e} (run it in the plugin folder)"))?;
            toml::from_str(&text).map_err(|e| format!("{path}: {e}"))
        };
        let id = read("plugin.toml")?["id"].as_str().unwrap_or("").to_owned();
        let (mut actions, mut turns) = (BTreeMap::new(), BTreeMap::new());
        find(&read(&profile)?, &id, &mut actions, &mut turns);

        let mut problems = Vec::new();
        if actions.is_empty() && turns.is_empty() {
            problems.push(format!("{profile} has no button or dial for plugin {id:?}"));
        }
        let known = plugin.actions();
        for (name, _) in actions.keys().filter(|(name, _)| !known.contains(&name)) {
            problems.push(format!("the profile uses action {name:?}, main.rs has no such action"));
        }
        for (name, _) in turns.keys().filter(|(name, _)| !plugin.presses.turns.contains_key(name)) {
            problems.push(format!("the profile uses adjustment {name:?}, main.rs has no such adjustment"));
        }
        let mut values: BTreeMap<String, String> = plugin.values.iter().cloned().collect();
        let (events, inbox) = channel();
        let handle = Handle(events);
        show(&plugin, "start", &actions, &values, &mut problems);
        for input in inputs {
            let (when, found) = match input {
                Input::Press(name, _) => {
                    let found = press(&plugin.presses.taps, &name, &actions, &handle);
                    (format!("after tap {name}"), found)
                }
                Input::LongPress(name, _) => {
                    let found = press(&plugin.presses.holds, &name, &actions, &handle);
                    (format!("after long press {name}"), found)
                }
                Input::Turn(name, _, steps) => {
                    let params = turns.iter().find(|((n, _), _)| *n == name).map(|(_, params)| params);
                    let run = plugin.presses.turns.get(&name).zip(params);
                    if let Some(text) = run.and_then(|(run, params)| run(params, steps, &handle)) {
                        values.insert(name.clone(), text);
                    }
                    (format!("after turn {name}={steps}"), run.is_some())
                }
            };
            if !found {
                problems.push(format!("{when}: not in main.rs or not in the profile"));
                continue;
            }
            for event in inbox.try_iter() {
                if let Event::Value(name, _, text) = event {
                    values.insert(name, text);
                }
            }
            show(&plugin, &when, &actions, &values, &mut problems);
        }
        for problem in &problems {
            println!("PROBLEM: {problem}");
        }
        if problems.is_empty() {
            println!("check passed");
            Ok(())
        } else {
            Err("check failed".into())
        }
    }

    fn press(table: &HashMap<String, Press>, name: &str, actions: &BTreeMap<Key, Value>, handle: &Handle) -> bool {
        let params = actions.iter().find(|((n, _), _)| n == name).map(|(_, params)| params);
        let run = table.get(name).zip(params);
        if let Some((run, params)) = run {
            run(params, handle);
        }
        run.is_some()
    }

    fn show(
        plugin: &Plugin,
        when: &str,
        actions: &BTreeMap<Key, Value>,
        values: &BTreeMap<String, String>,
        problems: &mut Vec<String>,
    ) {
        for ((name, text), params) in actions {
            let Some((read, _)) = plugin.sources.get(name) else { continue };
            match read(params).and_then(|tile| tile.message()) {
                Ok(mut fields) => {
                    if let Some(image) = fields["image_base64"].as_str().map(str::len) {
                        fields["image_base64"] = json!(format!("<{image} characters>"));
                    } else {
                        fields.as_object_mut().unwrap().remove("image_base64");
                    }
                    println!("{when}: tile {name} {text} {fields}");
                }
                Err(message) => problems.push(format!("{when}: tile {name} {text}: {message}")),
            }
        }
        for (name, text) in values {
            println!("{when}: value {name} {text}");
        }
    }

    fn find(node: &Value, id: &str, actions: &mut BTreeMap<Key, Value>, turns: &mut BTreeMap<Key, Value>) {
        match node {
            Value::Array(items) => items.iter().for_each(|item| find(item, id, actions, turns)),
            Value::Object(fields) => {
                if node["plugin"] == id {
                    if let Some(name) = node["action"].as_str() {
                        actions.insert(key(name, &node["params"]), node["params"].clone());
                    }
                    if let Some(name) = node["adjustment"].as_str() {
                        turns.insert(key(name, &node["params"]), node["params"].clone());
                    }
                }
                fields.values().for_each(|item| find(item, id, actions, turns));
            }
            _ => {}
        }
    }
}
