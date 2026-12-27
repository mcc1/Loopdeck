//! Choice A out-of-process plugin: clipboard history on touch tiles.
//!
//! Buttons bind `plugin.action` `item` with `params = { index = N }`; `page_next`, `page_prev` and
//! `clear` manage the list. A tap pastes the entry, a long press removes it from the history.
//! The history lives in this process's memory only and is never written or logged.

mod model;
mod picture;
mod rpc;
mod win;

use std::collections::{BTreeMap, HashMap};

use base64::Engine as _;
use serde_json::Value;

use model::{Clip, History};
use rpc::{Client, Inbound, Poll, Tile};
use win::Content;

/// What one button shows; compared with the last one sent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    id: Option<u64>,
    on_clipboard: bool,
}

#[derive(Default)]
struct App {
    history: History,
    /// Entry the clipboard holds now, if it is one of ours.
    current: Option<u64>,
    seen_sequence: Option<u32>,
    /// Button index -> the exact `params` object of that button (echoed in `tile.update`).
    slots: BTreeMap<usize, Value>,
    shown: HashMap<usize, Shown>,
    /// Entry under each finger at touch-down: a copy that shifts the list meanwhile changes nothing.
    held: HashMap<usize, u64>,
    page: usize,
    nav_last: Option<String>,
}

fn slot_index(params: &Value) -> Option<usize> {
    params["index"].as_u64().map(|v| v as usize)
}

impl App {
    fn per_page(&self) -> usize {
        self.slots.keys().next_back().map_or(0, |m| m + 1)
    }

    /// Records a new copy. A busy clipboard is tried again on the next round.
    fn watch(&mut self) {
        if self.seen_sequence == Some(win::sequence()) {
            return;
        }
        let Ok((sequence, content)) = win::read() else {
            return;
        };
        self.seen_sequence = Some(sequence);
        let clip = match content {
            Content::Text(t) => Some(Clip::Text(t)),
            Content::Png(png) => picture::from_png(png).map(Clip::Picture),
            Content::Dib(dib) => picture::from_dib(&dib).map(Clip::Picture),
            Content::Private | Content::Other => None,
        };
        self.current = clip.and_then(|c| self.history.add(c));
    }

    fn state_of(&self, slot: usize) -> Shown {
        let id = self.history.at(self.page * self.per_page() + slot).map(|e| e.id);
        Shown { id, on_clipboard: id.is_some() && id == self.current }
    }

    fn tile_for(&self, state: &Shown) -> Tile {
        let clip = state.id.and_then(|id| self.history.get(id));
        let (text, subtext, thumb) = match clip {
            Some(Clip::Text(t)) => (model::label(t, model::MAX_LABEL_WIDTH), model::sublabel(t), None),
            Some(Clip::Picture(p)) => (String::new(), format!("{}x{}", p.width, p.height), Some(&p.thumb)),
            None => Default::default(),
        };
        Tile {
            text: Some(text),
            subtext: Some(subtext),
            badge: Some(String::new()),
            bg: Some(if clip.is_some() { "#111827" } else { "#0B0F17" }),
            accent: Some(match (clip, state.on_clipboard) {
                (None, _) => "#1F2937",
                (_, true) => "#22C55E",
                (_, false) => "#38BDF8",
            }),
            png_base64: thumb.map(|t| base64::engine::general_purpose::STANDARD.encode(t)),
        }
    }

    /// Sends the tiles and the page number that changed.
    fn push(&mut self, client: &mut Client) -> bool {
        self.page = model::clamp_page(self.page, self.history.len(), self.per_page());
        let slots: Vec<(usize, Value)> = self.slots.iter().map(|(i, p)| (*i, p.clone())).collect();
        for (slot, params) in slots {
            let state = self.state_of(slot);
            if self.shown.get(&slot) != Some(&state) {
                if !client.send(&rpc::tile_update_msg("item", &params, &self.tile_for(&state))) {
                    return false;
                }
                self.shown.insert(slot, state);
            }
        }
        let nav = format!("{}/{}", self.page + 1, model::page_count(self.history.len(), self.per_page()));
        if self.nav_last.as_deref() != Some(nav.as_str()) {
            let tile = Tile { subtext: Some(nav.clone()), ..Tile::default() };
            for action in ["page_next", "page_prev"] {
                if !client.send(&rpc::tile_update_msg(action, &Value::Null, &tile)) {
                    return false;
                }
            }
            self.nav_last = Some(nav);
        }
        true
    }

    /// Puts the entry on the clipboard and pastes it. It stays there, as with Win+V.
    fn paste(&mut self, id: u64) {
        let stored = match self.history.get(id) {
            None => return,
            Some(Clip::Text(t)) => win::set_text(t),
            Some(Clip::Picture(p)) => picture::to_dib(&p.png)
                .ok_or_else(|| "cannot decode the stored picture".to_owned())
                .and_then(|dib| win::set_picture(&p.png, &dib)),
        };
        match stored {
            Ok(sequence) => {
                self.seen_sequence = Some(sequence); // our own change: the list keeps its order
                self.current = Some(id);
                if let Err(e) = win::send_paste() {
                    eprintln!("loopdeck-plugin-clipboard: paste: {e}");
                }
            }
            Err(e) => eprintln!("loopdeck-plugin-clipboard: {e}"),
        }
    }

    /// `false` when the daemon asked us to stop.
    fn handle(&mut self, msg: Inbound) -> bool {
        match msg {
            Inbound::Shutdown => return false,
            Inbound::Render { action, params } if action == "item" => {
                if let Some(i) = slot_index(&params) {
                    self.slots.insert(i, params);
                    self.shown.remove(&i);
                }
            }
            Inbound::Render { .. } => self.nav_last = None,
            Inbound::Trigger { action, params, event } => {
                let slot = slot_index(&params);
                match (action.as_str(), event.as_str(), slot) {
                    ("item", "press", Some(i)) => {
                        self.held.remove(&i);
                        if let Some(id) = self.shown.get(&i).and_then(|s| s.id) {
                            self.held.insert(i, id);
                        }
                    }
                    ("item", "cancel", Some(i)) => {
                        self.held.remove(&i);
                    }
                    // A tap pastes on release, so holding to remove never pastes first.
                    ("item", "release", Some(i)) => {
                        if let Some(id) = self.held.remove(&i) {
                            self.paste(id);
                        }
                    }
                    ("item", "long_press", Some(i)) => {
                        if let Some(id) = self.held.remove(&i) {
                            self.history.remove(id);
                        }
                    }
                    ("page_next" | "page_prev", "press", _) => {
                        let (total, per) = (self.history.len(), self.per_page());
                        self.page = model::turn_page(self.page, total, per, action == "page_next");
                    }
                    ("clear", "press", _) => self.history.clear(),
                    _ => {}
                }
            }
            Inbound::Turn { .. } => {}
        }
        true
    }
}

fn main() {
    let Some(mut client) = Client::connect(&["item", "page_next", "page_prev", "clear"], &[]) else {
        eprintln!("loopdeck-plugin-clipboard: cannot connect or register (LOOPDECK_WS_URL / LOOPDECK_TOKEN)");
        return;
    };
    let mut app = App::default();
    loop {
        app.watch();
        if !app.push(&mut client) {
            break;
        }
        match client.poll() {
            Poll::Msg(msg) => {
                if !app.handle(msg) {
                    client.close();
                    break;
                }
            }
            Poll::Idle => {}
            Poll::Closed => break,
        }
    }
}
