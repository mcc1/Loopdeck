//! Pure logic of the volume mixer: percent maths, session ordering, selection, paging, snapshots.

use std::collections::HashMap;

/// One audio session on the default render endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    /// Stable session instance identifier (survives reordering and paging).
    pub key: String,
    /// Display name: process name without `.exe`, or `System`.
    pub name: String,
    pub pid: u32,
    /// Scalar volume 0.0..=1.0.
    pub volume: f32,
    pub muted: bool,
}

/// Whole percent 0..=100 of a 0.0..=1.0 scalar.
pub fn scalar_to_percent(v: f32) -> i32 {
    if v.is_nan() {
        return 0;
    }
    ((v * 100.0).round() as i32).clamp(0, 100)
}

pub fn percent_to_scalar(p: i32) -> f32 {
    clamp_percent(p) as f32 / 100.0
}

pub fn clamp_percent(p: i32) -> i32 {
    p.clamp(0, 100)
}

/// `45%`, clamped to 0..=100.
pub fn format_percent(p: i32) -> String {
    format!("{}%", clamp_percent(p))
}

/// Dial arithmetic: `detents` signed ticks of `step` percent each, clamped to 0..=100.
/// The step itself is limited to 1..=25 so a bad param cannot make a dial jump the whole range.
pub fn step_percent(current: i32, detents: i32, step: i32) -> i32 {
    let step = step.clamp(1, 25);
    clamp_percent(clamp_percent(current).saturating_add(detents.saturating_mul(step)))
}

/// Text under a tile name: the percent, or `MUTE`.
pub fn level_text(percent: i32, muted: bool) -> String {
    if muted {
        "MUTE".to_owned()
    } else {
        format_percent(percent)
    }
}

/// Process name for display: no directory, no `.exe`.
pub fn display_name(process: &str) -> String {
    let base = process.rsplit(['/', '\\']).next().unwrap_or(process);
    let stem = match base.len().checked_sub(4) {
        Some(i) if base.is_char_boundary(i) && base[i..].eq_ignore_ascii_case(".exe") => &base[..i],
        _ => base,
    };
    stem.trim().to_owned()
}

/// Stable order: by name (case-insensitive), then pid, then key. Keeps tiles from jumping.
pub fn sort_sessions(sessions: &mut [SessionInfo]) {
    sessions.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.pid.cmp(&b.pid))
            .then(a.key.cmp(&b.key))
    });
}

pub fn page_count(total: usize, per_page: usize) -> usize {
    if per_page == 0 {
        return 1;
    }
    total.div_ceil(per_page).max(1)
}

pub fn clamp_page(page: usize, total: usize, per_page: usize) -> usize {
    page.min(page_count(total, per_page) - 1)
}

pub fn next_page(page: usize, total: usize, per_page: usize) -> usize {
    (clamp_page(page, total, per_page) + 1) % page_count(total, per_page)
}

pub fn prev_page(page: usize, total: usize, per_page: usize) -> usize {
    let pages = page_count(total, per_page);
    (clamp_page(page, total, per_page) + pages - 1) % pages
}

/// Position in the session list shown by button `slot` on `page`.
pub fn session_index(page: usize, per_page: usize, slot: usize) -> usize {
    page * per_page + slot
}

/// The session on button `slot`, if any.
pub fn session_at<'a>(
    sessions: &'a [SessionInfo],
    page: usize,
    per_page: usize,
    slot: usize,
) -> Option<&'a SessionInfo> {
    sessions.get(session_index(page, per_page, slot))
}

/// The selected session (the one `selected_volume` controls), remembered by key.
#[derive(Debug, Default, Clone)]
pub struct Selection {
    key: Option<String>,
}

impl Selection {
    pub fn select(&mut self, key: &str) {
        self.key = Some(key.to_owned());
    }

    pub fn is_selected(&self, key: &str) -> bool {
        self.key.as_deref() == Some(key)
    }

    pub fn resolve<'a>(&self, sessions: &'a [SessionInfo]) -> Option<&'a SessionInfo> {
        let key = self.key.as_deref()?;
        sessions.iter().find(|s| s.key == key)
    }
}

/// What a session tile shows; compared to the previous one to decide whether to resend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub present: bool,
    pub label: String,
    pub text: String,
    pub selected: bool,
    pub muted: bool,
}

pub fn snapshot_for_slot(
    sessions: &[SessionInfo],
    selection: &Selection,
    page: usize,
    per_page: usize,
    slot: usize,
) -> SessionSnapshot {
    match session_at(sessions, page, per_page, slot) {
        Some(s) => SessionSnapshot {
            present: true,
            label: s.name.clone(),
            text: level_text(scalar_to_percent(s.volume), s.muted),
            selected: selection.is_selected(&s.key),
            muted: s.muted,
        },
        None => SessionSnapshot {
            present: false,
            label: String::new(),
            text: String::new(),
            selected: false,
            muted: false,
        },
    }
}

/// Remembers the last value sent per key and reports which ones changed.
#[derive(Debug, Default)]
pub struct ChangeTracker<V: PartialEq + Clone> {
    last: HashMap<String, V>,
}

impl<V: PartialEq + Clone> ChangeTracker<V> {
    pub fn new() -> Self {
        Self { last: HashMap::new() }
    }

    /// True (and remembered) when `value` differs from the last one for `key`.
    pub fn changed(&mut self, key: &str, value: &V) -> bool {
        if self.last.get(key) == Some(value) {
            return false;
        }
        self.last.insert(key.to_owned(), value.clone());
        true
    }

    /// Drops the memory for `key` so the next `changed` call reports a change (used on `tile.render`).
    pub fn forget(&mut self, key: &str) {
        self.last.remove(key);
    }
}

/// How a press on a `session` tile behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressMode {
    /// press toggles mute, long press selects.
    Mute,
    /// press selects, long press toggles mute.
    Select,
}

impl PressMode {
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(str::trim) {
            Some(v) if v.eq_ignore_ascii_case("mute") => PressMode::Mute,
            _ => PressMode::Select,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileAction {
    ToggleMute,
    Select,
}

/// Action for a completed touch: `long` is true when the long-press threshold was reached.
pub fn tile_action(mode: PressMode, long: bool) -> TileAction {
    match (mode, long) {
        (PressMode::Mute, false) | (PressMode::Select, true) => TileAction::ToggleMute,
        (PressMode::Mute, true) | (PressMode::Select, false) => TileAction::Select,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(key: &str, name: &str, pid: u32, vol: f32, muted: bool) -> SessionInfo {
        SessionInfo { key: key.into(), name: name.into(), pid, volume: vol, muted }
    }

    fn sample() -> Vec<SessionInfo> {
        let mut v = vec![
            s("k3", "spotify", 30, 0.45, false),
            s("k1", "Chrome", 10, 1.0, false),
            s("k2", "chrome", 5, 0.2, true),
            s("k4", "System", 0, 0.0, false),
        ];
        sort_sessions(&mut v);
        v
    }

    #[test]
    fn percent_formatting_and_clamping() {
        assert_eq!(scalar_to_percent(0.454), 45);
        assert_eq!(scalar_to_percent(0.455), 46);
        assert_eq!(scalar_to_percent(-1.0), 0);
        assert_eq!(scalar_to_percent(3.0), 100);
        assert_eq!(scalar_to_percent(f32::NAN), 0);
        assert_eq!(format_percent(45), "45%");
        assert_eq!(format_percent(-5), "0%");
        assert_eq!(format_percent(250), "100%");
        assert_eq!(percent_to_scalar(50), 0.5);
        assert_eq!(percent_to_scalar(200), 1.0);
        assert_eq!(level_text(45, false), "45%");
        assert_eq!(level_text(45, true), "MUTE");
    }

    #[test]
    fn step_arithmetic() {
        assert_eq!(step_percent(50, 1, 2), 52);
        assert_eq!(step_percent(50, -3, 2), 44);
        assert_eq!(step_percent(99, 5, 2), 100);
        assert_eq!(step_percent(1, -5, 2), 0);
        assert_eq!(step_percent(50, 0, 2), 50);
        // Step is limited to 1..=25, current to 0..=100, overflow cannot panic.
        assert_eq!(step_percent(50, 1, 0), 51);
        assert_eq!(step_percent(50, 1, 1000), 75);
        assert_eq!(step_percent(500, 0, 2), 100);
        assert_eq!(step_percent(50, i32::MAX, 25), 100);
        assert_eq!(step_percent(50, i32::MIN, 25), 0);
    }

    #[test]
    fn names_and_ordering() {
        assert_eq!(display_name("chrome.exe"), "chrome");
        assert_eq!(display_name("C:\\Apps\\Spotify.EXE"), "Spotify");
        assert_eq!(display_name("noext"), "noext");
        assert_eq!(display_name("é"), "é");
        let v = sample();
        let order: Vec<_> = v.iter().map(|x| x.key.as_str()).collect();
        // chrome (pid 5), Chrome (pid 10), spotify, System (case-insensitive by name).
        assert_eq!(order, vec!["k2", "k1", "k3", "k4"]);
    }

    #[test]
    fn paging_maps_slots_to_sessions() {
        let v = sample();
        assert_eq!(page_count(4, 3), 2);
        assert_eq!(session_at(&v, 0, 3, 2).unwrap().key, "k3");
        assert_eq!(session_at(&v, 1, 3, 0).unwrap().key, "k4");
        assert!(session_at(&v, 1, 3, 1).is_none());
        assert_eq!(next_page(0, 4, 3), 1);
        assert_eq!(next_page(1, 4, 3), 0);
        assert_eq!(prev_page(0, 4, 3), 1);
        assert_eq!(clamp_page(5, 4, 3), 1);
        assert_eq!(page_count(0, 3), 1);
    }

    #[test]
    fn selection_follows_the_key_across_paging_and_reordering() {
        let mut sel = Selection::default();
        let mut v = sample();
        assert!(sel.resolve(&v).is_none());
        sel.select("k3");
        assert_eq!(sel.resolve(&v).unwrap().name, "spotify");
        assert!(sel.is_selected("k3") && !sel.is_selected("k1"));
        // A new session sorts before it: the selection still resolves to the same session.
        v.push(s("k0", "aimp", 1, 0.1, false));
        sort_sessions(&mut v);
        assert_eq!(sel.resolve(&v).unwrap().key, "k3");
        // The session disappears: nothing is selected (and nothing else is picked silently).
        v.retain(|x| x.key != "k3");
        assert!(sel.resolve(&v).is_none());
    }

    #[test]
    fn snapshots_and_change_detection() {
        let mut v = sample();
        let mut sel = Selection::default();
        let mut tracker = ChangeTracker::new();
        let snap = |v: &[SessionInfo], sel: &Selection, slot| snapshot_for_slot(v, sel, 0, 3, slot);
        for slot in 0..3 {
            assert!(tracker.changed(&slot.to_string(), &snap(&v, &sel, slot)));
            assert!(!tracker.changed(&slot.to_string(), &snap(&v, &sel, slot)));
        }
        // Volume of slot 1 changes: only slot 1 resends.
        v[1].volume = 0.9;
        assert!(!tracker.changed("0", &snap(&v, &sel, 0)));
        assert!(tracker.changed("1", &snap(&v, &sel, 1)));
        assert!(!tracker.changed("2", &snap(&v, &sel, 2)));
        // Selecting slot 2's session changes only that tile.
        sel.select(&v[2].key.clone());
        assert!(!tracker.changed("1", &snap(&v, &sel, 1)));
        assert!(tracker.changed("2", &snap(&v, &sel, 2)));
        assert!(snap(&v, &sel, 2).selected);
        // Empty slot.
        assert!(!snap(&v, &sel, 5).present);
    }

    #[test]
    fn press_mode_decides_the_action() {
        assert_eq!(PressMode::parse(None), PressMode::Select);
        assert_eq!(PressMode::parse(Some("select")), PressMode::Select);
        assert_eq!(PressMode::parse(Some("mute")), PressMode::Mute);
        assert_eq!(PressMode::parse(Some("bogus")), PressMode::Select);
        assert_eq!(tile_action(PressMode::Mute, false), TileAction::ToggleMute);
        assert_eq!(tile_action(PressMode::Mute, true), TileAction::Select);
        assert_eq!(tile_action(PressMode::Select, false), TileAction::Select);
        assert_eq!(tile_action(PressMode::Select, true), TileAction::ToggleMute);
    }
}
