//! Pure logic of the task switcher: the Alt+Tab filter, paging, title trimming, change detection.

use std::collections::HashMap;

/// Attributes of a top-level window that decide whether Alt+Tab would list it.
#[derive(Debug, Clone, Default)]
pub struct WindowAttrs {
    pub visible: bool,
    /// DWM reports the window as cloaked (other virtual desktop, suspended UWP app, ...).
    pub cloaked: bool,
    pub has_title: bool,
    pub ex_tool_window: bool,
    pub ex_app_window: bool,
    pub ex_no_activate: bool,
    pub has_owner: bool,
    pub own_process: bool,
    pub class_name: String,
}

/// Shell windows that are visible and titled but never in Alt+Tab.
const SHELL_CLASSES: [&str; 5] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
];

/// The Alt+Tab rule: visible, titled, not cloaked, not a tool/no-activate window, and either
/// unowned or explicitly marked `WS_EX_APPWINDOW`.
pub fn is_alt_tab_window(a: &WindowAttrs) -> bool {
    if !a.visible || a.cloaked || !a.has_title || a.own_process {
        return false;
    }
    if SHELL_CLASSES.iter().any(|c| c.eq_ignore_ascii_case(&a.class_name)) {
        return false;
    }
    if a.ex_app_window {
        return true;
    }
    !a.ex_tool_window && !a.ex_no_activate && !a.has_owner
}

/// One listed window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowEntry {
    pub hwnd: u64,
    pub title: String,
    pub foreground: bool,
    pub minimized: bool,
}

/// Keeps every window where it was in `previous`: focusing one does not move its tile. New windows
/// go to the end; closed ones drop out and the windows after them move up.
pub fn keep_order(previous: &[WindowEntry], mut current: Vec<WindowEntry>) -> Vec<WindowEntry> {
    let rank: HashMap<u64, usize> = previous.iter().enumerate().map(|(i, e)| (e.hwnd, i)).collect();
    current.sort_by_key(|e| rank.get(&e.hwnd).copied().unwrap_or(usize::MAX)); // stable sort
    current
}

/// Display width of a char in tile text units (CJK and fullwidth forms count double).
fn char_width(c: char) -> usize {
    match c as u32 {
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6 => 2,
        _ => 1,
    }
}

/// Collapses whitespace runs and cuts the title to `max_width` display units, ending in `…`.
pub fn trim_title(title: &str, max_width: usize) -> String {
    let collapsed = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let total: usize = collapsed.chars().map(char_width).sum();
    if total <= max_width {
        return collapsed;
    }
    let mut out = String::new();
    let mut used = 0;
    for c in collapsed.chars() {
        let w = char_width(c);
        if used + w + 1 > max_width {
            break;
        }
        out.push(c);
        used += w;
    }
    let trimmed = out.trim_end().to_owned();
    format!("{trimmed}…")
}

/// Label width budget: three wrapped lines of the 90 px tile.
pub const MAX_TITLE_WIDTH: usize = 36;

/// Number of pages needed for `total` windows at `per_page` per page (always at least 1).
pub fn page_count(total: usize, per_page: usize) -> usize {
    if per_page == 0 {
        return 1;
    }
    total.div_ceil(per_page).max(1)
}

pub fn clamp_page(page: usize, total: usize, per_page: usize) -> usize {
    page.min(page_count(total, per_page) - 1)
}

/// Next page, wrapping around to the first.
pub fn next_page(page: usize, total: usize, per_page: usize) -> usize {
    (clamp_page(page, total, per_page) + 1) % page_count(total, per_page)
}

/// Previous page, wrapping around to the last.
pub fn prev_page(page: usize, total: usize, per_page: usize) -> usize {
    let pages = page_count(total, per_page);
    (clamp_page(page, total, per_page) + pages - 1) % pages
}

/// Position in the full window list shown by button `slot` on `page`.
pub fn entry_index(page: usize, per_page: usize, slot: usize) -> usize {
    page * per_page + slot
}

/// What one button shows; compared to the previous snapshot to decide whether to resend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileSnapshot {
    pub label: String,
    pub hwnd: Option<u64>,
    pub foreground: bool,
    pub minimized: bool,
    /// Bumped whenever the cached icon of the window changes.
    pub icon_gen: u64,
}

/// Snapshot for button `slot`; an empty tile when no window maps to it.
pub fn snapshot_for_slot(
    entries: &[WindowEntry],
    page: usize,
    per_page: usize,
    slot: usize,
    icon_gen: impl Fn(u64) -> u64,
) -> TileSnapshot {
    match entries.get(entry_index(page, per_page, slot)) {
        Some(e) => TileSnapshot {
            label: trim_title(&e.title, MAX_TITLE_WIDTH),
            hwnd: Some(e.hwnd),
            foreground: e.foreground,
            minimized: e.minimized,
            icon_gen: icon_gen(e.hwnd),
        },
        None => TileSnapshot {
            label: String::new(),
            hwnd: None,
            foreground: false,
            minimized: false,
            icon_gen: 0,
        },
    }
}

/// Remembers the last snapshot sent per key and reports which ones changed.
#[derive(Debug, Default)]
pub struct ChangeTracker<K: std::hash::Hash + Eq> {
    last: HashMap<K, TileSnapshot>,
}

impl<K: std::hash::Hash + Eq> ChangeTracker<K> {
    pub fn new() -> Self {
        Self { last: HashMap::new() }
    }

    /// True (and remembered) when `snap` differs from the last one for `key`.
    pub fn changed(&mut self, key: K, snap: &TileSnapshot) -> bool {
        if self.last.get(&key) == Some(snap) {
            return false;
        }
        self.last.insert(key, snap.clone());
        true
    }

    /// Records `snap` without comparing (used after a forced send).
    pub fn record(&mut self, key: K, snap: &TileSnapshot) {
        self.last.insert(key, snap.clone());
    }

    /// Drops the memory for `key` so the next `changed` call reports a change (used on `tile.render`).
    pub fn forget(&mut self, key: &K) {
        self.last.remove(key);
    }

    pub fn get(&self, key: &K) -> Option<&TileSnapshot> {
        self.last.get(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal() -> WindowAttrs {
        WindowAttrs {
            visible: true,
            has_title: true,
            class_name: "Notepad".into(),
            ..WindowAttrs::default()
        }
    }

    fn entry(n: u64) -> WindowEntry {
        WindowEntry {
            hwnd: n,
            title: format!("Window {n}"),
            foreground: false,
            minimized: false,
        }
    }

    #[test]
    fn alt_tab_filter_rules() {
        assert!(is_alt_tab_window(&normal()));
        assert!(!is_alt_tab_window(&WindowAttrs { visible: false, ..normal() }));
        assert!(!is_alt_tab_window(&WindowAttrs { cloaked: true, ..normal() }));
        assert!(!is_alt_tab_window(&WindowAttrs { has_title: false, ..normal() }));
        assert!(!is_alt_tab_window(&WindowAttrs { own_process: true, ..normal() }));
        assert!(!is_alt_tab_window(&WindowAttrs { ex_tool_window: true, ..normal() }));
        assert!(!is_alt_tab_window(&WindowAttrs { ex_no_activate: true, ..normal() }));
        assert!(!is_alt_tab_window(&WindowAttrs { has_owner: true, ..normal() }));
        assert!(!is_alt_tab_window(&WindowAttrs { class_name: "Progman".into(), ..normal() }));
        assert!(!is_alt_tab_window(&WindowAttrs { class_name: "workerw".into(), ..normal() }));
    }

    #[test]
    fn app_window_style_overrides_owner_and_tool_rules_but_not_visibility() {
        let forced = WindowAttrs {
            ex_app_window: true,
            has_owner: true,
            ex_tool_window: true,
            ..normal()
        };
        assert!(is_alt_tab_window(&forced));
        assert!(!is_alt_tab_window(&WindowAttrs { cloaked: true, ..forced.clone() }));
        assert!(!is_alt_tab_window(&WindowAttrs { visible: false, ..forced }));
    }

    #[test]
    fn titles_are_collapsed_and_trimmed() {
        assert_eq!(trim_title("  a \t b\n c  ", 36), "a b c");
        assert_eq!(trim_title("short", 10), "short");
        let t = trim_title("0123456789abcdef", 10);
        assert_eq!(t, "012345678…");
        assert_eq!(t.chars().count(), 10);
        // CJK counts double: 5 chars = 10 units fits, 6 chars does not.
        assert_eq!(trim_title("一二三四五", 10), "一二三四五");
        let cut = trim_title("一二三四五六", 10);
        assert!(cut.ends_with('…'));
        assert!(cut.chars().map(char_width).sum::<usize>() <= 10);
        assert_eq!(trim_title("", 10), "");
        assert_eq!(trim_title("   ", 10), "");
    }

    #[test]
    fn paging_and_layout() {
        assert_eq!(page_count(0, 6), 1);
        assert_eq!(page_count(6, 6), 1);
        assert_eq!(page_count(7, 6), 2);
        assert_eq!(page_count(5, 0), 1);
        assert_eq!(next_page(0, 7, 6), 1);
        assert_eq!(next_page(1, 7, 6), 0);
        assert_eq!(prev_page(0, 7, 6), 1);
        assert_eq!(prev_page(1, 7, 6), 0);
        assert_eq!(clamp_page(9, 7, 6), 1);
        assert_eq!(next_page(0, 3, 6), 0);
        assert_eq!(entry_index(1, 6, 2), 8);
    }

    #[test]
    fn windows_keep_their_place_when_focus_changes() {
        let ids = |v: &[WindowEntry]| v.iter().map(|e| e.hwnd).collect::<Vec<_>>();
        let first = keep_order(&[], [1, 2, 3].map(entry).to_vec());
        assert_eq!(ids(&first), [1, 2, 3]);
        // Window 3 is focused (top of the z-order): nothing moves, but its state is current.
        let mut z = [3, 1, 2].map(entry).to_vec();
        z[0].foreground = true;
        let focused = keep_order(&first, z);
        assert_eq!(ids(&focused), [1, 2, 3]);
        assert!(focused[2].foreground);
        // Two new windows on top go to the end; a closed one leaves no gap.
        let changed = keep_order(&focused, [5, 4, 3, 1].map(entry).to_vec());
        assert_eq!(ids(&changed), [1, 3, 5, 4]);
    }

    #[test]
    fn snapshots_map_slots_to_windows_per_page() {
        let entries: Vec<_> = (1..=8).map(entry).collect();
        let s = snapshot_for_slot(&entries, 0, 6, 0, |_| 0);
        assert_eq!(s.hwnd, Some(1));
        let s = snapshot_for_slot(&entries, 1, 6, 1, |_| 0);
        assert_eq!(s.hwnd, Some(8));
        let s = snapshot_for_slot(&entries, 1, 6, 2, |_| 0);
        assert_eq!(s.hwnd, None);
        assert_eq!(s.label, "");
    }

    #[test]
    fn change_tracker_reports_only_real_changes() {
        let mut entries: Vec<_> = (1..=3).map(entry).collect();
        let mut tracker = ChangeTracker::new();
        let snap = |entries: &[WindowEntry], slot| snapshot_for_slot(entries, 0, 4, slot, |h| h);
        for slot in 0..4 {
            assert!(tracker.changed(slot, &snap(&entries, slot)), "first send of {slot}");
        }
        for slot in 0..4 {
            assert!(!tracker.changed(slot, &snap(&entries, slot)));
        }
        // Retitle window 2, focus window 3, close window 1 -> shifts everything up.
        entries[1].title = "Renamed".into();
        entries[2].foreground = true;
        assert!(!tracker.changed(0, &snap(&entries, 0)));
        assert!(tracker.changed(1, &snap(&entries, 1)));
        assert!(tracker.changed(2, &snap(&entries, 2)));
        assert!(!tracker.changed(3, &snap(&entries, 3)));
        entries.remove(0);
        assert!(tracker.changed(0, &snap(&entries, 0)));
        assert!(tracker.changed(2, &snap(&entries, 2)), "slot 2 became empty");
        assert!(!tracker.changed(3, &snap(&entries, 3)));
    }

    #[test]
    fn icon_generation_triggers_resend() {
        let entries = vec![entry(1)];
        let mut tracker = ChangeTracker::new();
        assert!(tracker.changed(0, &snapshot_for_slot(&entries, 0, 1, 0, |_| 1)));
        assert!(!tracker.changed(0, &snapshot_for_slot(&entries, 0, 1, 0, |_| 1)));
        assert!(tracker.changed(0, &snapshot_for_slot(&entries, 0, 1, 0, |_| 2)));
    }
}
