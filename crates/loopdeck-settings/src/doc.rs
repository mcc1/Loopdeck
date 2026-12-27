//! The configuration on disk as editable text.
//!
//! Edits change only the values they name, so comments, order and settings this window does not
//! know stay as the user wrote them.

use std::path::{Path, PathBuf};

use loopdeck_runtime::{ConfigStore, ProfileConfig};
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value};

/// A page or folder of a profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRef {
    pub folder: bool,
    pub index: usize,
}

impl PageRef {
    fn list(self) -> &'static str {
        if self.folder {
            "folders"
        } else {
            "pages"
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Tile(PageRef, u8),
    /// 0 upper, 1 lower.
    Dial(u8),
    /// 1 to 4 as in `round1`.
    Round(u8),
}

/// Where an action is written: a key of a control, or one step of the macro there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionRef {
    pub control: Control,
    pub key: &'static str,
    pub step: Option<usize>,
}

pub struct ConfigFile {
    pub path: PathBuf,
    /// Exactly what was read or last written.
    on_disk: String,
    /// The same text with `\n` line ends.
    clean: String,
    doc: DocumentMut,
    backed_up: bool,
}

impl ConfigFile {
    fn new(path: PathBuf, on_disk: String) -> Result<Self, String> {
        let clean = on_disk.replace("\r\n", "\n");
        let doc = clean.parse().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self { path, on_disk, clean, doc, backed_up: false })
    }

    pub fn is_changed(&self) -> bool {
        self.doc.to_string() != self.clean
    }

    /// The text to write, with the line ends the file had.
    fn text(&self) -> String {
        let text = self.doc.to_string();
        if self.on_disk.contains("\r\n") {
            text.replace('\n', "\r\n")
        } else {
            text
        }
    }

    pub fn name(&self) -> String {
        self.doc.get("name").and_then(Item::as_str).unwrap_or_default().to_owned()
    }

    pub fn view(&self) -> Option<ProfileConfig> {
        toml::from_str(&self.doc.to_string()).ok()
    }
}

struct Undo {
    /// `None` is `config.toml`.
    profile: Option<usize>,
    text: String,
    /// Edits in a row with the same tag are one undo step.
    tag: String,
    /// Undone together with the entry before it, which is in another file.
    with_last: bool,
}

pub struct Project {
    pub config_path: PathBuf,
    app: ConfigFile,
    pub profiles: Vec<ConfigFile>,
    undo: Vec<Undo>,
}

#[derive(Debug, PartialEq)]
pub enum SaveError {
    /// This file was changed by something else since it was read.
    ChangedOnDisk(PathBuf),
    Other(String),
}

impl Project {
    pub fn load(config_path: &Path) -> Result<Self, String> {
        let show = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
        let app_text = std::fs::read_to_string(config_path).map_err(|e| show(config_path, e))?;
        let paths = ConfigStore::profile_paths(config_path, &app_text).map_err(|e| e.to_string())?;
        let mut profiles = Vec::new();
        for path in paths {
            let text = std::fs::read_to_string(&path).map_err(|e| show(&path, e))?;
            profiles.push(ConfigFile::new(path, text)?);
        }
        let app = ConfigFile::new(config_path.to_owned(), app_text)?;
        let project = Self { config_path: config_path.to_owned(), app, profiles, undo: Vec::new() };
        project.check()?;
        Ok(project)
    }

    /// Applies the rules of Loopdeck itself to the edited texts.
    pub fn check(&self) -> Result<ConfigStore, String> {
        let sources: Vec<_> = self.profiles.iter().map(|p| (p.path.clone(), p.doc.to_string())).collect();
        ConfigStore::from_sources(&self.config_path, &self.app.doc.to_string(), &sources).map_err(|e| e.to_string())
    }

    pub fn is_changed(&self) -> bool {
        self.app.is_changed() || self.profiles.iter().any(ConfigFile::is_changed)
    }

    /// Writes the changed files. `overwrite` ignores changes made by others in the meantime.
    pub fn save(&mut self, overwrite: bool) -> Result<(), SaveError> {
        self.check().map_err(SaveError::Other)?;
        let files = std::iter::once(&mut self.app).chain(&mut self.profiles);
        let mut changed: Vec<&mut ConfigFile> = files.filter(|f| f.is_changed()).collect();
        if !overwrite {
            for file in &changed {
                if std::fs::read_to_string(&file.path).ok().as_deref() != Some(&file.on_disk) {
                    return Err(SaveError::ChangedOnDisk(file.path.clone()));
                }
            }
        }
        for file in &mut changed {
            let text = file.text();
            write_file(file, &text).map_err(|e| SaveError::Other(format!("{}: {e}", file.path.display())))?;
            file.on_disk = text;
            file.clean = file.doc.to_string();
        }
        Ok(())
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Returns the profile that changed, or `Some(None)` for the basic settings.
    pub fn undo(&mut self) -> Option<Option<usize>> {
        let mut shown = None;
        while let Some(step) = self.undo.pop() {
            let file = step.profile.map_or(&mut self.app, |profile| &mut self.profiles[profile]);
            file.doc = step.text.parse().expect("was a valid document");
            shown = shown.or(Some(step.profile));
            if !step.with_last {
                break;
            }
        }
        shown
    }

    /// Makes the last two undo steps one.
    pub fn join_steps(&mut self) {
        self.undo.pop();
    }

    /// Ends the current undo step, so that the next edit starts a new one.
    pub fn end_step(&mut self) {
        if let Some(last) = self.undo.last_mut() {
            last.tag.clear();
        }
    }

    fn edit(&mut self, profile: impl Into<Option<usize>>, tag: String, change: impl FnOnce(&mut DocumentMut)) {
        let profile = profile.into();
        let file = profile.map_or(&mut self.app, |profile| &mut self.profiles[profile]);
        let text = file.doc.to_string();
        change(&mut file.doc);
        let changed = file.doc.to_string() != text;
        let same_step = self.undo.last().is_some_and(|u| !tag.is_empty() && u.tag == tag && u.profile == profile);
        if changed && !same_step {
            self.undo.push(Undo { profile, text, tag, with_last: false });
        }
    }

    // --- basic settings ---

    pub fn setting(&self, section: &str, key: &str) -> Option<&Item> {
        self.app.doc.get(section)?.get(key)
    }

    /// `None` goes back to what Loopdeck does by itself.
    pub fn set_setting(&mut self, section: &str, key: &str, value: Option<Value>) {
        self.edit(None, format!("{section} {key}"), |doc| {
            let table = doc.entry(section).or_insert(Item::Table(Table::new()));
            match (table.as_table_like_mut(), value) {
                (Some(table), Some(value)) => set(table, key, value),
                (Some(table), None) => drop(table.remove(key)),
                _ => {}
            }
        });
    }

    // --- programs that open a profile ---

    pub fn programs(&self, profile: usize) -> Vec<String> {
        let list = self.profiles[profile].doc.get("process_names").and_then(Item::as_array);
        list.into_iter().flatten().filter_map(|v| Some(v.as_str()?.to_owned())).collect()
    }

    fn set_programs(&mut self, profile: usize, programs: Vec<String>) {
        self.edit(profile, String::new(), |doc| {
            set(doc.as_table_mut(), "process_names", Value::Array(programs.into_iter().collect()));
        });
    }

    /// Lets `program` open this profile, and only this one: returns those it opened before.
    pub fn add_program(&mut self, profile: usize, program: &str) -> Vec<usize> {
        let is = |p: &String| p.eq_ignore_ascii_case(program);
        let mut programs = self.programs(profile);
        if programs.iter().any(is) {
            return Vec::new();
        }
        let before = self.undo.len();
        let others: Vec<usize> =
            (0..self.profiles.len()).filter(|&p| p != profile && self.programs(p).iter().any(is)).collect();
        for &other in &others {
            let rest = self.programs(other).into_iter().filter(|p| !is(p)).collect();
            self.set_programs(other, rest);
        }
        programs.push(program.to_owned());
        self.set_programs(profile, programs);
        for step in self.undo.iter_mut().skip(before + 1) {
            step.with_last = true;
        }
        others
    }

    pub fn remove_program(&mut self, profile: usize, index: usize) {
        let mut programs = self.programs(profile);
        if index < programs.len() {
            programs.remove(index);
            self.set_programs(profile, programs);
        }
    }

    // --- pages ---

    pub fn add_page(&mut self, profile: usize, folder: bool, title: &str) -> PageRef {
        let list = if folder { "folders" } else { "pages" };
        let used: Vec<String> = items(self.profiles[profile].doc.get(list))
            .iter()
            .filter_map(|t| Some(t.get("id")?.as_str()?.to_owned()))
            .collect();
        let stem = if folder { "folder" } else { "page" };
        let id = (used.len() + 1..).map(|n| format!("{stem}{n}")).find(|id| !used.contains(id)).unwrap();
        self.edit(profile, String::new(), |doc| {
            let mut page = Table::new();
            page.insert("id", toml_edit::value(id));
            page.insert("title", toml_edit::value(title));
            push(doc.as_table_mut(), list, page);
        });
        PageRef { folder, index: used.len() }
    }

    pub fn remove_page(&mut self, profile: usize, page: PageRef) {
        self.edit(profile, String::new(), |doc| remove(doc.get_mut(page.list()), page.index));
    }

    pub fn set_page_title(&mut self, profile: usize, page: PageRef, title: &str) {
        self.edit(profile, format!("title {page:?}"), |doc| {
            if let Some(table) = nth_mut(doc.get_mut(page.list()), page.index) {
                set(table, "title", title.into());
            }
        });
    }

    // --- controls ---

    fn table(&self, profile: usize, control: Control) -> Option<&dyn TableLike> {
        let doc = &self.profiles[profile].doc;
        match control {
            Control::Tile(page, slot) => {
                let page = *items(doc.get(page.list())).get(page.index)?;
                find(page.get("buttons"), "slot", slot)
            }
            Control::Dial(index) => find(doc.get("encoders"), "index", index),
            Control::Round(n) => doc.get("round_buttons")?.get(format!("round{n}"))?.as_table_like(),
        }
    }

    /// A text setting of a control such as `label` or `bg`.
    pub fn text(&self, profile: usize, control: Control, key: &str) -> String {
        self.table(profile, control).and_then(|t| t.get(key)?.as_str()).unwrap_or_default().to_owned()
    }

    /// Writes a text setting; empty text removes it.
    pub fn set_text(&mut self, profile: usize, control: Control, key: &str, text: &str) {
        self.edit(profile, format!("{control:?} {key}"), |doc| {
            if text.is_empty() && table_mut(doc, control, false).is_none() {
                return;
            }
            let table = table_mut(doc, control, true).expect("created");
            // `label` stays, so that a tile without any text is still a tile.
            if text.is_empty() && key != "label" {
                table.remove(key);
            } else {
                set(table, key, text.into());
            }
        });
    }

    pub fn led(&self, profile: usize, round: u8) -> String {
        let leds = self.profiles[profile].doc.get("leds");
        leds.and_then(|l| l.get(format!("round{round}"))?.as_str()).unwrap_or_default().to_owned()
    }

    pub fn set_led(&mut self, profile: usize, round: u8, color: &str) {
        self.edit(profile, format!("led {round}"), |doc| {
            let leds = doc.entry("leds").or_insert(Item::Table(Table::new()));
            if let Some(leds) = leds.as_table_like_mut() {
                let key = format!("round{round}");
                if color.is_empty() {
                    leds.remove(&key);
                } else {
                    set(leds, &key, color.into());
                }
            }
        });
    }

    /// The settings of a tile, for the clipboard.
    pub fn copy(&self, profile: usize, control: Control) -> Option<Table> {
        let mut copy = Table::new();
        for (key, item) in self.table(profile, control)?.iter() {
            if let Some(value) = item.clone().into_value().ok().filter(|_| key != "slot") {
                copy.insert(key, Item::Value(plain(value)));
            }
        }
        Some(copy)
    }

    pub fn paste(&mut self, profile: usize, page: PageRef, slot: u8, tile: &Table) {
        self.edit(profile, String::new(), |doc| {
            let table = table_mut(doc, Control::Tile(page, slot), true).expect("created");
            let old: Vec<String> = table.iter().map(|(k, _)| k.to_owned()).filter(|k| k != "slot").collect();
            for key in old {
                table.remove(&key);
            }
            for (key, item) in tile.iter() {
                table.insert(key, item.clone());
            }
        });
    }

    pub fn clear(&mut self, profile: usize, control: Control) {
        self.edit(profile, String::new(), |doc| match control {
            Control::Tile(page, slot) => {
                if let Some(page) = nth_mut(doc.get_mut(page.list()), page.index) {
                    let index = position(page.get("buttons"), "slot", slot);
                    remove(page.get_mut("buttons"), index);
                }
            }
            Control::Dial(index) => {
                let at = position(doc.get("encoders"), "index", index);
                remove(doc.get_mut("encoders"), at);
            }
            Control::Round(n) => {
                if let Some(rounds) = doc.get_mut("round_buttons").and_then(Item::as_table_like_mut) {
                    rounds.remove(&format!("round{n}"));
                }
            }
        });
    }

    /// Exchanges two tiles of a page; either may be empty.
    pub fn swap(&mut self, profile: usize, page: PageRef, a: u8, b: u8) {
        self.edit(profile, String::new(), |doc| {
            let Some(buttons) = nth_mut(doc.get_mut(page.list()), page.index).and_then(|p| p.get_mut("buttons"))
            else {
                return;
            };
            for tile in items_mut(Some(buttons)) {
                let slot = tile.get("slot").and_then(Item::as_integer);
                if slot == Some(a.into()) {
                    set(tile, "slot", i64::from(b).into());
                } else if slot == Some(b.into()) {
                    set(tile, "slot", i64::from(a).into());
                }
            }
        });
    }

    // --- actions ---

    pub fn action(&self, profile: usize, at: ActionRef) -> Option<&dyn TableLike> {
        let action = self.table(profile, at.control)?.get(at.key)?;
        match at.step {
            None => action.as_table_like(),
            Some(step) => items(action.get("steps")).get(step).copied(),
        }
    }

    /// Every action and macro step of a profile.
    pub fn each_action(&self, profile: usize, mut visit: impl FnMut(ActionRef, &dyn TableLike)) {
        let doc = &self.profiles[profile].doc;
        let number = |t: &dyn TableLike, key: &str| t.get(key).and_then(Item::as_integer).and_then(|n| n.try_into().ok());
        let mut controls = Vec::new();
        for folder in [false, true] {
            for (index, page) in items(doc.get(if folder { "folders" } else { "pages" })).into_iter().enumerate() {
                for tile in items(page.get("buttons")) {
                    controls.extend(number(tile, "slot").map(|slot| Control::Tile(PageRef { folder, index }, slot)));
                }
            }
        }
        controls.extend(items(doc.get("encoders")).into_iter().filter_map(|d| number(d, "index")).map(Control::Dial));
        controls.extend((1..=4).map(Control::Round));
        for control in controls {
            let keys = match control {
                Control::Dial(_) => &["on_rotate", "on_rotate_cw", "on_rotate_ccw", "on_press"][..],
                _ => &["action", "long_press_action"],
            };
            for key in keys {
                let at = ActionRef { control, key, step: None };
                let Some(action) = self.action(profile, at) else { continue };
                visit(at, action);
                for (step, action) in items(action.get("steps")).into_iter().enumerate() {
                    visit(ActionRef { step: Some(step), ..at }, action);
                }
            }
        }
    }

    /// Replaces the whole action; `None` removes it.
    pub fn set_action(&mut self, profile: usize, at: ActionRef, action: Option<InlineTable>) {
        self.edit(profile, String::new(), |doc| {
            if action.is_none() && table_mut(doc, at.control, false).is_none() {
                return;
            }
            let table = table_mut(doc, at.control, true).expect("created");
            match (at.step, action) {
                (None, Some(action)) => set(table, at.key, Value::InlineTable(action)),
                (None, None) => {
                    table.remove(at.key);
                }
                (Some(step), action) => {
                    let steps = steps_mut(table, at.key);
                    match (steps, action) {
                        (Some(steps), Some(action)) if step < steps.len() => {
                            let mut action = Value::InlineTable(action);
                            *action.decor_mut() = steps.get(step).unwrap().decor().clone();
                            steps.replace_formatted(step, action);
                        }
                        (Some(steps), Some(action)) => steps.push(action),
                        (Some(steps), None) if step < steps.len() => {
                            steps.remove(step);
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    pub fn move_step(&mut self, profile: usize, at: ActionRef, from: usize, to: usize) {
        self.edit(profile, String::new(), |doc| {
            let steps = table_mut(doc, at.control, false).and_then(|t| steps_mut(t, at.key));
            if let Some(steps) = steps.filter(|s| from < s.len() && to < s.len()) {
                let step = steps.remove(from);
                steps.insert_formatted(to, step);
            }
        });
    }

    /// One field of an action; `None` removes it.
    pub fn set_field(&mut self, profile: usize, at: ActionRef, field: &str, value: Option<Value>) {
        self.edit(profile, format!("{at:?} {field}"), |doc| {
            let Some(action) = table_mut(doc, at.control, false).and_then(|t| t.get_mut(at.key)) else { return };
            let action = match at.step {
                None => action.as_table_like_mut(),
                Some(step) => nth_mut(action.get_mut("steps"), step),
            };
            match (action, value) {
                (Some(action), Some(value)) => set(action, field, value),
                (Some(action), None) => {
                    action.remove(field);
                }
                _ => {}
            }
        });
    }

    /// Replaces several actions of a control as one undo step.
    pub fn set_actions(&mut self, profile: usize, control: Control, actions: Vec<(&str, Option<InlineTable>)>) {
        self.edit(profile, String::new(), |doc| {
            let Some(table) = table_mut(doc, control, true) else { return };
            for (key, action) in actions {
                match action {
                    Some(action) => set(table, key, Value::InlineTable(action)),
                    None => {
                        table.remove(key);
                    }
                }
            }
        });
    }
}

/// Never leaves a half-written file: the new text replaces the old file in one step. The version
/// from before the first save stays next to it as `<name>.toml.bak`.
fn write_file(file: &mut ConfigFile, text: &str) -> std::io::Result<()> {
    if !file.backed_up {
        std::fs::write(file.path.with_extension("toml.bak"), &file.on_disk)?;
        file.backed_up = true;
    }
    let temp = file.path.with_extension("toml.tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, &file.path)
}

// --- `[[name]]` tables and `name = [{ ... }]` arrays look the same from here on ---

fn items(item: Option<&Item>) -> Vec<&dyn TableLike> {
    match item {
        Some(Item::ArrayOfTables(tables)) => tables.iter().map(|t| t as &dyn TableLike).collect(),
        Some(Item::Value(Value::Array(array))) => {
            array.iter().filter_map(|v| Some(v.as_inline_table()? as &dyn TableLike)).collect()
        }
        _ => Vec::new(),
    }
}

fn items_mut(item: Option<&mut Item>) -> Vec<&mut dyn TableLike> {
    match item {
        Some(Item::ArrayOfTables(tables)) => tables.iter_mut().map(|t| t as &mut dyn TableLike).collect(),
        Some(Item::Value(Value::Array(array))) => {
            array.iter_mut().filter_map(|v| Some(v.as_inline_table_mut()? as &mut dyn TableLike)).collect()
        }
        _ => Vec::new(),
    }
}

fn nth_mut(item: Option<&mut Item>, index: usize) -> Option<&mut dyn TableLike> {
    items_mut(item).into_iter().nth(index)
}

fn position(item: Option<&Item>, key: &str, number: u8) -> usize {
    let is = |t: &&dyn TableLike| t.get(key).and_then(Item::as_integer) == Some(number.into());
    items(item).iter().position(is).unwrap_or(usize::MAX)
}

fn find<'a>(item: Option<&'a Item>, key: &str, number: u8) -> Option<&'a dyn TableLike> {
    items(item).get(position(item, key, number)).copied()
}

fn push(parent: &mut dyn TableLike, list: &str, table: Table) {
    let empty = parent.get(list).is_none_or(|item| items(Some(item)).is_empty());
    if empty {
        parent.insert(list, Item::ArrayOfTables(ArrayOfTables::new()));
    }
    match parent.get_mut(list) {
        Some(Item::ArrayOfTables(tables)) => tables.push(table),
        Some(Item::Value(Value::Array(array))) => array.push(table.into_inline_table()),
        _ => {}
    }
}

fn remove(item: Option<&mut Item>, index: usize) {
    match item {
        Some(Item::ArrayOfTables(tables)) if index < tables.len() => {
            tables.remove(index);
        }
        Some(Item::Value(Value::Array(array))) if index < array.len() => {
            array.remove(index);
        }
        _ => {}
    }
}

fn table_mut(doc: &mut DocumentMut, control: Control, create: bool) -> Option<&mut dyn TableLike> {
    let root = doc.as_table_mut();
    let (parent, list, key, number): (&mut dyn TableLike, _, _, _) = match control {
        Control::Tile(page, slot) => (nth_mut(root.get_mut(page.list()), page.index)?, "buttons", "slot", slot),
        Control::Dial(index) => (root, "encoders", "index", index),
        Control::Round(n) => {
            let key = format!("round{n}");
            if create && !root.contains_key("round_buttons") {
                let mut rounds = Table::new();
                rounds.set_implicit(true);
                root.insert("round_buttons", Item::Table(rounds));
            }
            let rounds = root.get_mut("round_buttons")?.as_table_like_mut()?;
            if create && rounds.get(&key).is_none() {
                rounds.insert(&key, Item::Table(Table::new()));
            }
            return rounds.get_mut(&key)?.as_table_like_mut();
        }
    };
    let mut index = position(parent.get(list), key, number);
    if index == usize::MAX {
        if !create {
            return None;
        }
        let mut table = Table::new();
        table.insert(key, toml_edit::value(i64::from(number)));
        push(parent, list, table);
        index = items(parent.get(list)).len() - 1;
    }
    nth_mut(parent.get_mut(list), index)
}

fn steps_mut<'a>(table: &'a mut dyn TableLike, key: &str) -> Option<&'a mut Array> {
    let action = table.get_mut(key)?.as_table_like_mut()?;
    if action.get("steps").is_none() {
        action.insert("steps", toml_edit::value(Array::new()));
    }
    action.get_mut("steps")?.as_array_mut()
}

/// Sets a value and keeps the comment and spacing around the old one.
fn set(table: &mut dyn TableLike, key: &str, mut value: Value) {
    if let Some(old) = table.get_mut(key).and_then(Item::as_value_mut) {
        *value.decor_mut() = old.decor().clone();
        *old = value;
    } else {
        table.remove(key);
        table.insert(key, Item::Value(value));
    }
}

/// Without the comments and spacing of the place it was copied from.
fn plain(mut value: Value) -> Value {
    value.decor_mut().clear();
    value
}

#[cfg(test)]
pub mod tests;
