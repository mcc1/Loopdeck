//! Choice A out-of-process plugin: a task switcher listing the Alt+Tab windows on touch tiles.
//!
//! Buttons bind `plugin.action` `window` with `params = { index = N }`; `page_next`, `page_prev`
//! and `refresh` navigate. Press activates a window, long press closes it.

mod icon;
mod model;
mod rpc;
mod win;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::Value;

use model::{ChangeTracker, TileSnapshot, WindowEntry};
use rpc::{Client, Inbound, Poll, Tile};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Fast re-poll after we activated or closed a window.
const SETTLE_DELAY: Duration = Duration::from_millis(250);

struct CachedIcon {
    b64: Option<String>,
    generation: u64,
    fetched: Instant,
}

struct App {
    /// Button index -> the exact `params` object of that button (echoed in `tile.update`).
    slots: BTreeMap<usize, Value>,
    /// Window buttons pressed and not yet decided (tap on release, or long press).
    held: HashSet<usize>,
    per_page_override: Option<usize>,
    page: usize,
    entries: Vec<WindowEntry>,
    entries_at: Option<Instant>,
    icons: HashMap<u64, CachedIcon>,
    next_generation: u64,
    tracker: ChangeTracker<usize>,
    nav_last: Option<String>,
}

fn slot_index(params: &Value) -> Option<usize> {
    params["index"].as_u64().map(|v| v as usize)
}

impl App {
    fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
            held: HashSet::new(),
            per_page_override: None,
            page: 0,
            entries: Vec::new(),
            entries_at: None,
            icons: HashMap::new(),
            next_generation: 1,
            tracker: ChangeTracker::new(),
            nav_last: None,
        }
    }

    fn per_page(&self) -> usize {
        self.per_page_override
            .unwrap_or_else(|| self.slots.keys().next_back().map_or(0, |m| m + 1))
    }

    fn refresh_entries(&mut self) {
        self.entries = model::keep_order(&self.entries, win::enumerate());
        self.entries_at = Some(Instant::now());
        self.page = model::clamp_page(self.page, self.entries.len(), self.per_page());
        let live: std::collections::HashSet<u64> = self.entries.iter().map(|e| e.hwnd).collect();
        self.icons.retain(|h, _| live.contains(h));
        // Fetch icons only for windows visible on the current page; retry a missing one rarely.
        let per_page = self.per_page();
        for slot in 0..per_page {
            let Some(e) = self.entries.get(model::entry_index(self.page, per_page, slot)) else {
                break;
            };
            let stale = self.icons.get(&e.hwnd).is_none_or(|c| {
                c.b64.is_none() && c.fetched.elapsed() > Duration::from_secs(15)
            });
            if stale {
                let b64 = win::window_icon_png(e.hwnd)
                    .map(|png| base64::engine::general_purpose::STANDARD.encode(png));
                let generation = self.next_generation;
                self.next_generation += 1;
                self.icons.insert(
                    e.hwnd,
                    CachedIcon {
                        b64,
                        generation,
                        fetched: Instant::now(),
                    },
                );
            }
        }
    }

    fn snapshot(&self, slot: usize) -> TileSnapshot {
        model::snapshot_for_slot(&self.entries, self.page, self.per_page(), slot, |h| {
            self.icons.get(&h).map_or(0, |c| c.generation)
        })
    }

    fn tile_for(&self, snap: &TileSnapshot) -> Tile {
        match snap.hwnd {
            None => Tile {
                text: Some(String::new()),
                subtext: Some(String::new()),
                badge: Some(String::new()),
                bg: Some("#0B0F17"),
                accent: Some("#1F2937"),
                png_base64: None,
            },
            Some(h) => Tile {
                text: Some(snap.label.clone()),
                subtext: Some(String::new()),
                badge: Some(if snap.minimized { "MIN" } else { "" }.to_owned()),
                bg: Some("#111827"),
                accent: Some(if snap.foreground { "#22C55E" } else { "#38BDF8" }),
                png_base64: self.icons.get(&h).and_then(|c| c.b64.clone()),
            },
        }
    }

    /// Sends window tiles whose content changed (every slot when `force`), then the pager text.
    fn push(&mut self, client: &mut Client, force: bool) -> bool {
        let slots: Vec<(usize, Value)> = self.slots.iter().map(|(i, p)| (*i, p.clone())).collect();
        for (slot, params) in slots {
            let snap = self.snapshot(slot);
            let changed = self.tracker.changed(slot, &snap);
            if changed || force {
                self.tracker.record(slot, &snap);
                let msg = rpc::tile_update_msg("window", &params, &self.tile_for(&snap));
                if !client.send(&msg) {
                    return false;
                }
            }
        }
        let pages = model::page_count(self.entries.len(), self.per_page());
        let nav = format!("{}/{}", self.page + 1, pages);
        if force || self.nav_last.as_deref() != Some(nav.as_str()) {
            self.nav_last = Some(nav.clone());
            let tile = Tile {
                subtext: Some(nav),
                ..Tile::default()
            };
            for action in ["page_next", "page_prev"] {
                if !client.send(&rpc::tile_update_msg(action, &Value::Null, &tile)) {
                    return false;
                }
            }
        }
        true
    }

    /// The window currently shown on button `slot`, as last pushed.
    fn hwnd_at(&self, slot: usize) -> Option<u64> {
        self.tracker.get(&slot).and_then(|s| s.hwnd).or_else(|| self.snapshot(slot).hwnd)
    }

    fn handle(&mut self, client: &mut Client, msg: Inbound) -> Option<bool> {
        match msg {
            Inbound::Shutdown => return None,
            Inbound::Render { action, params } if action == "window" => {
                if let Some(i) = slot_index(&params) {
                    self.slots.insert(i, params);
                    let stale = self.entries_at.is_none_or(|t| t.elapsed() > Duration::from_millis(500));
                    if stale {
                        self.refresh_entries();
                    }
                    self.tracker.forget(&i);
                    return Some(self.push(client, false));
                }
            }
            Inbound::Render { .. } => {
                self.nav_last = None;
                return Some(self.push(client, false));
            }
            Inbound::Trigger { action, params, event } => {
                match (action.as_str(), event.as_str()) {
                    // A tap activates on release, so holding to close never activates first.
                    ("window", "press") => {
                        if let Some(i) = slot_index(&params) {
                            self.held.insert(i);
                        }
                    }
                    ("window", "cancel") => {
                        if let Some(i) = slot_index(&params) {
                            self.held.remove(&i);
                        }
                    }
                    ("window", "release" | "long_press") => {
                        if let Some(i) = slot_index(&params).filter(|i| self.held.remove(i) || event == "long_press") {
                            self.slots.entry(i).or_insert_with(|| params.clone());
                            if let Some(h) = self.hwnd_at(i).filter(|&h| win::window_exists(h)) {
                                let _ = if event == "release" { win::activate(h) } else { win::close(h) };
                            }
                            // Re-poll shortly: the focus (or the window list) just changed.
                            self.entries_at = Instant::now().checked_sub(POLL_INTERVAL - SETTLE_DELAY);
                        }
                    }
                    ("page_next" | "page_prev", "press") => {
                        if let Some(n) = params["per_page"].as_u64().filter(|&n| n > 0) {
                            self.per_page_override = Some(n as usize);
                        }
                        self.refresh_entries();
                        let (total, per) = (self.entries.len(), self.per_page());
                        self.page = if action == "page_next" {
                            model::next_page(self.page, total, per)
                        } else {
                            model::prev_page(self.page, total, per)
                        };
                        self.refresh_entries();
                        return Some(self.push(client, true));
                    }
                    ("refresh", "press") => {
                        self.refresh_entries();
                        return Some(self.push(client, true));
                    }
                    _ => {}
                }
            }
            Inbound::Turn { .. } => {}
        }
        Some(true)
    }

    fn due(&self) -> bool {
        self.entries_at.is_none_or(|t| t.elapsed() >= POLL_INTERVAL)
    }
}

/// `--list`: print what the plugin would show, without connecting to the daemon.
fn list_windows() {
    let entries = win::enumerate();
    println!("{} Alt+Tab windows (z-order, top first)", entries.len());
    for (i, e) in entries.iter().enumerate() {
        let icon = win::window_icon_png(e.hwnd).map_or("no icon".to_owned(), |p| format!("icon png {} bytes", p.len()));
        println!(
            "{i:2} hwnd={:#x} fg={} min={} {} | {}",
            e.hwnd,
            e.foreground,
            e.minimized,
            icon,
            model::trim_title(&e.title, model::MAX_TITLE_WIDTH)
        );
    }
}

fn main() {
    if std::env::args().any(|a| a == "--list") {
        list_windows();
        return;
    }
    let Some(mut client) = Client::connect(
        &["window", "page_next", "page_prev", "refresh"],
        &[],
    ) else {
        eprintln!("loopdeck-plugin-tasks: cannot connect or register (LOOPDECK_WS_URL / LOOPDECK_TOKEN)");
        return;
    };
    let mut app = App::new();
    loop {
        if app.due() && !app.slots.is_empty() {
            app.refresh_entries();
            if !app.push(&mut client, false) {
                break;
            }
        } else if app.due() {
            app.entries_at = Some(Instant::now());
        }
        match client.poll() {
            Poll::Msg(msg) => match app.handle(&mut client, msg) {
                Some(true) => {}
                Some(false) | None => {
                    client.close();
                    break;
                }
            },
            Poll::Idle => {}
            Poll::Closed => break,
        }
    }
}
