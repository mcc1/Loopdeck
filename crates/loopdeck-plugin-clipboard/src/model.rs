//! Pure logic of the clipboard history: the entry list, paging and tile text.

use crate::picture::Picture;

/// Entries kept; the oldest ones drop out.
pub const MAX_ENTRIES: usize = 50;
/// Longer texts (UTF-16 units) are not recorded, so the history stays small in memory.
pub const MAX_TEXT_UNITS: usize = 512 * 1024;
/// PNG bytes kept for all pictures together; the oldest pictures drop out first.
pub const MAX_PICTURE_BYTES: usize = 96 * 1024 * 1024;
/// Label width budget: three wrapped lines of the 90 px tile.
pub const MAX_LABEL_WIDTH: usize = 36;

#[derive(Debug, PartialEq, Eq)]
pub enum Clip {
    Text(String),
    Picture(Picture),
}

impl Clip {
    fn picture_bytes(&self) -> usize {
        match self {
            Clip::Text(_) => 0,
            Clip::Picture(p) => p.png.len(),
        }
    }
}

#[derive(Debug)]
pub struct Entry {
    pub id: u64,
    pub clip: Clip,
}

/// Copied texts and pictures, newest first. Lives in memory only.
#[derive(Default)]
pub struct History {
    entries: Vec<Entry>,
    next_id: u64,
}

impl History {
    /// Records `clip` as the newest entry and returns its id. One that is already listed moves to
    /// the front instead of appearing twice. Blank text and oversized pictures are not recorded.
    pub fn add(&mut self, clip: Clip) -> Option<u64> {
        let blank = matches!(&clip, Clip::Text(t) if t.trim().is_empty());
        if blank || clip.picture_bytes() > MAX_PICTURE_BYTES {
            return None;
        }
        let entry = match self.entries.iter().position(|e| e.clip == clip) {
            Some(i) => self.entries.remove(i),
            None => {
                self.next_id += 1;
                Entry { id: self.next_id, clip }
            }
        };
        let id = entry.id;
        self.entries.insert(0, entry);
        self.entries.truncate(MAX_ENTRIES);
        let mut total = 0;
        self.entries.retain(|e| {
            total += e.clip.picture_bytes();
            e.clip.picture_bytes() == 0 || total <= MAX_PICTURE_BYTES
        });
        Some(id)
    }

    pub fn get(&self, id: u64) -> Option<&Clip> {
        self.entries.iter().find(|e| e.id == id).map(|e| &e.clip)
    }

    pub fn at(&self, index: usize) -> Option<&Entry> {
        self.entries.get(index)
    }

    pub fn remove(&mut self, id: u64) {
        self.entries.retain(|e| e.id != id);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Whether the source app allows clipboard tools to keep its content. Password managers set these
/// well-known formats; `history_flag` is the DWORD of `CanIncludeInClipboardHistory`, if present.
pub fn may_record(excluded_format_present: bool, history_flag: Option<u32>) -> bool {
    !excluded_format_present && history_flag != Some(0)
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

/// Start of `text` with whitespace runs collapsed, at most `max_width` units, ending in `…` if cut.
pub fn label(text: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    let mut cut_at = 0; // byte length of `out` that still leaves room for the ellipsis
    let mut pending_space = false;
    for c in text.trim().chars() {
        if c.is_whitespace() || c.is_control() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            used += 1;
            pending_space = false;
        }
        used += char_width(c);
        if used > max_width {
            out.truncate(cut_at);
            return format!("{}…", out.trim_end());
        }
        out.push(c);
        if used < max_width {
            cut_at = out.len();
        }
    }
    out
}

/// Sublabel: the number of lines when there is more than one.
pub fn sublabel(text: &str) -> String {
    match text.trim().lines().count() {
        0 | 1 => String::new(),
        n => format!("{n} 行"),
    }
}

/// Number of pages for `total` entries at `per_page` per page (always at least 1).
pub fn page_count(total: usize, per_page: usize) -> usize {
    if per_page == 0 {
        return 1;
    }
    total.div_ceil(per_page).max(1)
}

pub fn clamp_page(page: usize, total: usize, per_page: usize) -> usize {
    page.min(page_count(total, per_page) - 1)
}

/// Page after (`forward`) or before `page`, wrapping around.
pub fn turn_page(page: usize, total: usize, per_page: usize, forward: bool) -> usize {
    let pages = page_count(total, per_page);
    let step = if forward { 1 } else { pages - 1 };
    (clamp_page(page, total, per_page) + step) % pages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Clip {
        Clip::Text(s.to_owned())
    }

    fn picture(png: Vec<u8>) -> Clip {
        Clip::Picture(Picture { png, width: 1, height: 1, thumb: Vec::new() })
    }

    fn texts(h: &History) -> Vec<&str> {
        (0..h.len())
            .map(|i| match &h.at(i).unwrap().clip {
                Clip::Text(t) => t.as_str(),
                Clip::Picture(_) => "<picture>",
            })
            .collect()
    }

    #[test]
    fn newest_first_and_repeats_move_to_the_front() {
        let mut h = History::default();
        let a = h.add(text("a")).unwrap();
        let b = h.add(text("b")).unwrap();
        assert_eq!(texts(&h), ["b", "a"]);
        assert_eq!(h.add(text("a")), Some(a), "same entry, same id");
        assert_eq!(texts(&h), ["a", "b"]);
        assert_eq!(h.add(text(" \r\n\t")), None);
        assert_eq!(h.len(), 2);
        h.remove(b);
        assert_eq!((h.get(a), h.get(b)), (Some(&text("a")), None));
        h.clear();
        assert_eq!(h.len(), 0);
        assert!(h.add(text("c")).unwrap() > b, "ids are never reused");
    }

    #[test]
    fn oldest_entries_drop_out() {
        let mut h = History::default();
        for i in 0..MAX_ENTRIES + 5 {
            h.add(Clip::Text(format!("t{i}")));
        }
        assert_eq!(h.len(), MAX_ENTRIES);
        assert_eq!(h.at(0).unwrap().clip, Clip::Text(format!("t{}", MAX_ENTRIES + 4)));
        assert_eq!(h.at(MAX_ENTRIES - 1).unwrap().clip, text("t5"));
    }

    #[test]
    fn pictures_share_a_memory_budget_and_texts_stay() {
        let mut h = History::default();
        let old = h.add(picture(vec![1; MAX_PICTURE_BYTES / 2])).unwrap();
        h.add(text("a"));
        let new = h.add(picture(vec![2; MAX_PICTURE_BYTES / 2 + 1])).unwrap();
        assert_eq!(texts(&h), ["<picture>", "a"]);
        assert!(h.get(old).is_none());
        assert_eq!(h.add(picture(vec![2; MAX_PICTURE_BYTES / 2 + 1])), Some(new), "same picture");
        assert_eq!(h.add(picture(vec![3; MAX_PICTURE_BYTES + 1])), None);
        assert_eq!(h.len(), 2);
    }

    #[test]
    fn password_manager_marks_are_honoured() {
        assert!(may_record(false, None));
        assert!(may_record(false, Some(1)));
        assert!(!may_record(true, None));
        assert!(!may_record(true, Some(1)));
        assert!(!may_record(false, Some(0)));
    }

    #[test]
    fn labels_collapse_whitespace_and_fit() {
        assert_eq!(label("  a \r\n\t b  ", 10), "a b");
        assert_eq!(label("abcdef", 6), "abcdef");
        assert_eq!(label("abcdefg", 6), "abcde…");
        assert_eq!(label("剪貼簿歷史", 10), "剪貼簿歷史");
        assert_eq!(label("剪貼簿歷史清單", 10), "剪貼簿歷…");
        assert_eq!(label("abc def", 5), "abc…");
        assert_eq!(label("", 5), "");
        assert_eq!(sublabel("one"), "");
        assert_eq!(sublabel("one\r\n"), "");
        assert_eq!(sublabel("one\r\ntwo\nthree"), "3 行");
    }

    #[test]
    fn paging_wraps_and_clamps() {
        assert_eq!(page_count(0, 10), 1);
        assert_eq!(page_count(11, 10), 2);
        assert_eq!(page_count(5, 0), 1);
        assert_eq!(turn_page(1, 11, 10, true), 0);
        assert_eq!(turn_page(0, 11, 10, false), 1);
        assert_eq!(turn_page(9, 0, 10, true), 0);
        assert_eq!(clamp_page(4, 11, 10), 1);
    }
}
