//! Connects the window with the configuration.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use loopdeck_render::{parse_hex_color, TileRenderer, TileSpec};
use loopdeck_runtime::{PageConfig, ProfileConfig};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel};
use toml_edit::{InlineTable, Item, Table, TableLike, Value};

use crate::catalog::{self, Defaults, Field, FieldType, Kind, Lang, Place, T};
use crate::doc::{ActionRef, Control, PageRef, Project, SaveError};
use crate::{ControlView, DialogView, FieldKind, FieldView, Logic, MainWindow, PageTab, Panel, State, TileView};

/// What the dialog on screen asks.
#[derive(Clone, Copy, PartialEq)]
enum Asking {
    Close,
    /// A file was changed by something else; whether the window closes after saving.
    Conflict { close: bool },
}

/// One row of the form: a field of the action, or the ready-made functions of a plugin.
struct Row {
    field: Option<&'static Field>,
    /// The table in `config.toml` of a basic setting.
    section: &'static str,
    /// What the entries of a list stand for in the file.
    values: Vec<String>,
}

struct Recording {
    row: usize,
    /// Keys that were down when it began are not meant.
    armed: bool,
    held: [bool; 4],
}

pub struct App {
    ui: slint::Weak<MainWindow>,
    lang: Lang,
    project: Project,
    view: ProfileConfig,
    renderer: TileRenderer,
    drawn: Vec<Option<(TileSpec, Image)>>,
    plugins: Vec<String>,
    keys: Vec<catalog::KeyName>,
    profile: usize,
    page: PageRef,
    /// The basic settings are shown instead of the device.
    basic: bool,
    selected: Option<Control>,
    trigger: usize,
    /// The choice of the user while a dial has no action that shows it.
    split: Option<bool>,
    step: Option<usize>,
    /// A type chosen before its action, for the action itself and for a step.
    group: [Option<usize>; 2],
    /// Kinds in the two lists.
    kinds: [Vec<&'static str>; 2],
    groups: [Vec<usize>; 2],
    rows: Vec<Row>,
    presets: Vec<InlineTable>,
    copied: Option<Table>,
    asking: Option<Asking>,
    recording: Option<Recording>,
    timer: slint::Timer,
    /// True once the window may close without a question.
    may_close: bool,
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn strings(items: impl IntoIterator<Item = impl Into<SharedString>>) -> ModelRc<SharedString> {
    model(items.into_iter().map(Into::into).collect())
}

fn tile_image(rgb565: &[u8]) -> Image {
    let mut buffer = SharedPixelBuffer::<slint::Rgb8Pixel>::new(90, 90);
    for (pixel, bytes) in buffer.make_mut_slice().iter_mut().zip(rgb565.chunks_exact(2)) {
        let v = u16::from_le_bytes([bytes[0], bytes[1]]);
        let (r, g, b) = ((v >> 11) as u8, (v >> 5 & 63) as u8, (v & 31) as u8);
        *pixel = slint::Rgb8Pixel { r: r << 3 | r >> 2, g: g << 2 | g >> 4, b: b << 3 | b >> 2 };
    }
    Image::from_rgb8(buffer)
}

impl App {
    pub fn new(ui: &MainWindow, project: Project, lang: Lang) -> Rc<RefCell<Self>> {
        let store = project.check().expect("checked when loaded");
        let renderer = TileRenderer::new(store.app.device.font_path.as_deref());
        let mut plugins: Vec<String> =
            loopdeck_ipc::discover_plugins(&store.app.ipc.plugins_dir).into_iter().map(|p| p.manifest.id).collect();
        plugins.sort();
        let default = &store.app.runtime.default_profile;
        let profile = project.profiles.iter().position(|p| &p.name() == default).unwrap_or(0);
        let app = Self {
            ui: ui.as_weak(),
            lang,
            view: project.profiles[profile].view().expect("checked when loaded"),
            project,
            renderer,
            drawn: vec![None; 15],
            plugins,
            keys: catalog::key_names(lang),
            profile,
            page: PageRef { folder: false, index: 0 },
            basic: false,
            selected: None,
            trigger: 0,
            split: None,
            step: None,
            group: [None, None],
            kinds: [Vec::new(), Vec::new()],
            groups: [Vec::new(), Vec::new()],
            rows: Vec::new(),
            presets: Vec::new(),
            copied: None,
            asking: None,
            recording: None,
            timer: slint::Timer::default(),
            may_close: false,
        };
        let state = ui.global::<State>();
        state.set_headings(strings(catalog::BASICS.iter().map(|b| b.0.get(lang))));
        state.set_version(env!("CARGO_PKG_VERSION").into());
        let none = T("(none)", "(無)").get(lang).to_owned();
        state.set_keys(strings(std::iter::once(none).chain(app.keys.iter().map(|k| k.label.clone()))));
        state.set_tiles(model(vec![TileView::default(); 15]));
        let app = Rc::new(RefCell::new(app));
        app.borrow_mut().show_all();
        connect(ui, &app);
        app
    }

    fn t(&self, en: &'static str, zh: &'static str) -> &'static str {
        T(en, zh).get(self.lang)
    }

    fn state<R>(&self, use_it: impl FnOnce(State<'_>) -> R) -> R {
        let ui = self.ui.upgrade().expect("the window outlives its callbacks");
        use_it(ui.global::<State>())
    }

    // --- what is selected ---

    fn pages(&self) -> Vec<(PageRef, &PageConfig)> {
        let refs = |folder| move |(index, page)| (PageRef { folder, index }, page);
        let pages = self.view.pages.iter().enumerate().map(refs(false));
        pages.chain(self.view.folders.iter().enumerate().map(refs(true))).collect()
    }

    fn select(&mut self, selected: Option<Control>) {
        self.basic = false;
        self.selected = selected;
        self.trigger = 0;
        self.split = None;
        self.step = None;
        self.group = [None, None];
        self.stop_recording();
        self.project.end_step();
    }

    fn select_page(&mut self, page: PageRef) {
        self.page = page;
        self.select(None);
    }

    fn is_split(&self) -> bool {
        let Some(control @ Control::Dial(_)) = self.selected else { return false };
        let has = |key| self.project.action(self.profile, ActionRef { control, key, step: None }).is_some();
        self.split.unwrap_or_else(|| !has("on_rotate") && (has("on_rotate_cw") || has("on_rotate_ccw")))
    }

    fn trigger_keys(&self) -> &'static [&'static str] {
        match self.selected {
            Some(Control::Dial(_)) if self.is_split() => &["on_rotate_cw", "on_rotate_ccw", "on_press"],
            Some(Control::Dial(_)) => &["on_rotate", "on_press"],
            _ => &["action", "long_press_action"],
        }
    }

    fn trigger_name(&self, key: &str) -> &'static str {
        match key {
            "on_rotate" => self.t("Turn", "轉動"),
            "on_rotate_cw" => self.t("Turn right", "右轉"),
            "on_rotate_ccw" => self.t("Turn left", "左轉"),
            "on_press" => self.t("Press", "按下"),
            "action" => self.t("Tap", "短按"),
            _ => self.t("Long press", "長按"),
        }
    }

    /// The action on screen, or the chosen step of it.
    fn at(&self, step: bool) -> Option<ActionRef> {
        let keys = self.trigger_keys();
        let at = ActionRef { control: self.selected?, key: keys[self.trigger.min(keys.len() - 1)], step: None };
        if step {
            self.step.map(|step| ActionRef { step: Some(step), ..at })
        } else {
            Some(at)
        }
    }

    fn place(&self, step: bool) -> Place {
        match self.at(false) {
            _ if step => Place::MacroStep,
            Some(at) if at.key == "on_rotate" => Place::Turn,
            _ => Place::Press,
        }
    }

    fn action(&self, at: ActionRef) -> Option<&dyn TableLike> {
        self.project.action(self.profile, at)
    }

    fn kind_id(&self, at: ActionRef) -> Option<&str> {
        let action = self.action(at)?;
        if action.get("delay_ms").is_some() {
            return Some(catalog::DELAY);
        }
        action.get("kind")?.as_str()
    }

    fn is_macro(&self) -> bool {
        self.at(false).and_then(|at| self.kind_id(at)) == Some(catalog::MACRO)
    }

    /// Where the fields in the form belong.
    fn form_at(&self) -> Option<ActionRef> {
        self.at(self.is_macro())
    }

    fn control_name(&self, control: Control) -> String {
        match control {
            Control::Tile(_, slot) => match self.lang {
                Lang::En => format!("Button, row {} column {}", slot / 5 + 1, slot % 5 + 1),
                Lang::Zh => format!("按鈕: 第 {} 排第 {} 個", slot / 5 + 1, slot % 5 + 1),
            },
            Control::Dial(0) => self.t("Upper dial", "上方旋鈕").into(),
            Control::Dial(_) => self.t("Lower dial", "下方旋鈕").into(),
            Control::Round(1) => self.t("Round button, left", "圓鈕: 左下").into(),
            Control::Round(2) => self.t("Round button, right top", "圓鈕: 右上").into(),
            Control::Round(3) => self.t("Round button, right middle", "圓鈕: 右中").into(),
            Control::Round(_) => self.t("Round button, right bottom", "圓鈕: 右下").into(),
        }
    }

    // --- drawing ---

    /// After an edit: `form` also builds the fields again, which would take the focus from one
    /// that is being typed in.
    fn refresh(&mut self, form: bool) {
        if let Some(view) = self.project.profiles[self.profile].view() {
            self.view = view;
        }
        let count = if self.page.folder { self.view.folders.len() } else { self.view.pages.len() };
        if self.page.index >= count {
            self.select_page(PageRef { folder: false, index: 0 });
        }
        self.show_device();
        if form {
            self.show_look();
            self.show_action();
        } else {
            self.show_errors();
        }
        self.show_status();
    }

    fn show_all(&mut self) {
        let names: Vec<String> = self
            .project
            .profiles
            .iter()
            .map(|p| p.view().map_or_else(|| p.name(), |v| if v.display_name.is_empty() { v.name } else { v.display_name }))
            .collect();
        self.state(|s| {
            s.set_profiles(strings(names));
            s.set_profile(self.profile as i32);
        });
        self.refresh(true);
    }

    fn describe(&self, at: ActionRef) -> String {
        self.action(at).map(|a| catalog::describe(a, self.lang, |ty, id| self.reference_name(ty, id))).unwrap_or_default()
    }

    fn show_device(&mut self) {
        let pages = self.pages();
        let current = pages.iter().position(|p| p.0 == self.page).unwrap_or(0);
        let tabs = pages.iter().map(|(at, page)| PageTab {
            title: if page.title.is_empty() { &page.id } else { &page.title }.into(),
            folder: at.folder,
        });
        let tabs: Vec<_> = tabs.collect();
        let buttons = pages[current].1.buttons.clone();
        let config_dir = self.project.config_path.parent().map(PathBuf::from).unwrap_or_default();

        for slot in 0..15u8 {
            let button = buttons.iter().find(|b| b.slot == slot);
            let mut spec = button.map(|b| b.tile_spec()).unwrap_or_default();
            if button.is_none() {
                // Darker than any tile, like the device around it.
                spec.bg = loopdeck_render::Rgb::new(8, 9, 11);
            }
            spec.icon_path = spec.icon_path.filter(|p| !p.as_os_str().is_empty()).map(|p| config_dir.join(p));
            let drawn = &mut self.drawn[usize::from(slot)];
            if drawn.as_ref().is_none_or(|d| d.0 != spec) {
                let image = tile_image(&self.renderer.render_tile_rgb565_le(&spec));
                *drawn = Some((spec, image));
            }
            let picture = drawn.as_ref().unwrap().1.clone();
            let at = ActionRef { control: Control::Tile(self.page, slot), key: "action", step: None };
            let mut label = self.control_name(at.control);
            if let Some(b) = button {
                label = format!("{label}: {} {}", b.label, self.describe(at));
            }
            let view = TileView { picture, label: label.trim_end().into(), empty: button.is_none() };
            self.state(|s| {
                if s.get_tiles().row_data(slot.into()).as_ref() != Some(&view) {
                    s.get_tiles().set_row_data(slot.into(), view);
                }
            });
        }

        let mut controls = Vec::new();
        for dial in 0..2 {
            let control = Control::Dial(dial);
            let get = |key| self.describe(ActionRef { control, key, step: None });
            let mut turn = get("on_rotate");
            if turn.is_empty() {
                turn = [get("on_rotate_cw"), get("on_rotate_ccw")].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
            }
            controls.push(ControlView {
                title: self.control_name(control).into(),
                first: turn.into(),
                second: get("on_press").into(),
                ..Default::default()
            });
        }
        let leds = &self.view.leds;
        for (n, led) in (1..).zip([&leds.round1, &leds.round2, &leds.round3, &leds.round4]) {
            let control = Control::Round(n);
            let get = |key| self.describe(ActionRef { control, key, step: None });
            let or = |text: String, other: &str| if text.is_empty() && n == 1 { other.to_owned() } else { text };
            let color = parse_hex_color(led).unwrap_or(loopdeck_render::Rgb::new(60, 60, 60));
            controls.push(ControlView {
                title: self.control_name(control).into(),
                first: or(get("action"), self.default_action("action")).into(),
                second: or(get("long_press_action"), self.default_action("long_press_action")).into(),
                color: slint::Color::from_rgb_u8(color.r, color.g, color.b),
                lit: true,
            });
        }
        let is_default = self.project.setting("runtime", "default_profile").and_then(Item::as_str) == Some(&self.view.name);
        let note = if self.view.process_names.is_empty() && !is_default {
            self.t(
                "Opened by a button or dial. To open it by itself, choose a program.",
                "由按鈕或旋鈕打開. 想自動打開, 按「指定程式」.",
            )
            .to_owned()
        } else if self.view.process_names.is_empty() {
            self.t("Used when no other profile fits the program in front.", "最前面的程式沒有專屬設定檔時使用.").to_owned()
        } else {
            format!("{} {}", self.t("Used in", "使用時機:"), self.view.process_names.join(", "))
        };
        self.state(|s| {
            s.set_profile_note(note.into());
            s.set_pages(model(tabs));
            s.set_page(current as i32);
            s.set_controls(model(controls));
            let (slot, control) = match self.selected {
                Some(Control::Tile(_, slot)) => (i32::from(slot), -1),
                Some(Control::Dial(n)) => (-1, i32::from(n)),
                Some(Control::Round(n)) => (-1, i32::from(n) + 1),
                None => (-1, -1),
            };
            s.set_slot(slot);
            s.set_control(control);
        });
    }

    /// What the left round button does without an action of its own.
    fn default_action(&self, key: &str) -> &'static str {
        if key == "action" {
            catalog::kind("internal.folder.back").unwrap().label.get(self.lang)
        } else {
            catalog::kind("internal.profile.toggle_lock").unwrap().label.get(self.lang)
        }
    }

    fn show_look(&self) {
        if self.basic {
            return self.state(|s| s.set_panel(Panel::Basic));
        }
        let page_id = self.pages().iter().find(|p| p.0 == self.page).map(|p| (p.1.id.clone(), p.1.title.clone()));
        let (id, page_title) = page_id.unwrap_or_default();
        let can_delete = self.page.folder || self.view.pages.len() > 1;
        self.state(|s| {
            s.set_can_paste(self.copied.is_some());
            let text = |control, key| SharedString::from(self.project.text(self.profile, control, key));
            match self.selected {
                None => {
                    s.set_panel(Panel::Page);
                    let title = if self.page.folder { T("Folder", "資料夾頁") } else { T("Page", "頁面") };
                    s.set_title(title.get(self.lang).into());
                    s.set_page_title(page_title.into());
                    s.set_page_id(format!("{} {id}", self.t("Name in the file:", "檔案裡的名稱:")).into());
                    s.set_can_delete_page(can_delete);
                }
                Some(control @ Control::Tile(_, slot)) => {
                    s.set_panel(Panel::Tile);
                    s.set_label(text(control, "label"));
                    s.set_sublabel(text(control, "sublabel"));
                    s.set_icon(text(control, "icon"));
                    s.set_bg(text(control, "bg"));
                    s.set_fg(text(control, "fg"));
                    s.set_accent(text(control, "accent"));
                    let (_, page) = self.pages().into_iter().find(|p| p.0 == self.page).unwrap();
                    let button = page.buttons.iter().find(|b| b.slot == slot);
                    s.set_shows_value(button.is_some_and(|b| b.value_from.is_some()));
                    let at = ActionRef { control, key: "action", step: None };
                    s.set_plugin_tile(self.kind_id(at) == Some("plugin.action"));
                }
                Some(Control::Dial(_)) => s.set_panel(Panel::Dial),
                Some(Control::Round(n)) => {
                    s.set_panel(Panel::Round);
                    s.set_led(self.project.led(self.profile, n).into());
                }
            }
            if let Some(control) = self.selected {
                s.set_title(self.control_name(control).into());
            }
        });
    }

    fn show_action(&mut self) {
        let is_macro = self.is_macro();
        self.show_picker(false);
        self.show_picker(true);
        self.build_rows();
        let views: Vec<FieldView> = (0..self.rows.len()).map(|row| self.field_view(row)).collect();
        let keys = self.trigger_keys();
        let steps: Vec<String> = match self.at(false) {
            Some(at) if is_macro => {
                let count = self.action(at).and_then(|a| a.get("steps")?.as_array()).map_or(0, |a| a.len());
                (0..count).map(|step| self.describe(ActionRef { step: Some(step), ..at })).collect()
            }
            _ => Vec::new(),
        };
        let note = match self.at(false) {
            Some(at @ ActionRef { control: Control::Round(1), .. }) if self.action(at).is_none() => {
                format!("{} {}", self.t("Without an action:", "沒有設定動作時會:"), self.default_action(at.key))
            }
            Some(at @ ActionRef { control: Control::Tile(..), key: "long_press_action", .. })
            | Some(at @ ActionRef { control: Control::Round(_), key: "long_press_action", .. })
                if self.action(at).is_none() =>
            {
                self.t("Without an action, a long press does the same as a tap.", "沒有設定動作時, 長按和短按做一樣的事.").into()
            }
            Some(_) if is_macro && self.step.is_none() && !steps.is_empty() => {
                self.t("Click a step to change it.", "點一個步驟就能修改.").into()
            }
            Some(at) if self.kind_id(at).is_some_and(|id| id != catalog::DELAY && catalog::kind(id).is_none()) => {
                self.t("This window does not know this action and leaves it as it is.", "這個視窗不認得這個動作, 會原樣保留.").into()
            }
            _ => String::new(),
        };
        self.state(|s| {
            s.set_triggers(strings(keys.iter().map(|k| self.trigger_name(k))));
            s.set_trigger(self.trigger.min(keys.len() - 1) as i32);
            s.set_split(self.is_split());
            s.set_is_macro(is_macro);
            s.set_steps(strings(steps));
            s.set_step(self.step.map_or(-1, |n| n as i32));
            s.set_action_text(note.into());
            // Errors first: a row looks its error up when it is made.
            s.set_errors(strings(self.errors()));
            s.set_fields(model(views));
        });
    }

    fn show_picker(&mut self, step: bool) {
        let which = usize::from(step);
        let at = if step && !self.is_macro() { None } else { self.at(step) };
        let id = at.and_then(|at| self.kind_id(at)).map(str::to_owned);
        if at.is_none() || step && id.as_deref() == Some(catalog::DELAY) {
            self.groups[which].clear();
            self.kinds[which].clear();
            if step {
                self.state(|s| {
                    s.set_step_groups(strings([""; 0]));
                    s.set_step_kinds(strings([""; 0]));
                });
            }
            return;
        }
        let place = self.place(step);
        let current = id.as_deref().and_then(catalog::kind);
        let shown = |k: &&Kind| catalog::offered(k, place) || current.is_some_and(|c| c.id == k.id);
        let groups: Vec<usize> =
            (0..catalog::GROUPS.len()).filter(|g| catalog::KINDS.iter().filter(shown).any(|k| k.group == *g)).collect();
        let group = self.group[which].or(current.map(|k| k.group));
        let kinds: Vec<&'static Kind> =
            catalog::KINDS.iter().filter(shown).filter(|k| Some(k.group) == group).collect();
        let kind = current.and_then(|c| kinds.iter().position(|k| k.id == c.id));

        let first = match (&id, current, step) {
            (Some(id), None, _) => id.clone(),
            (_, _, true) => self.t("(choose)", "(請選擇)").to_owned(),
            _ => self.t("Nothing", "沒有動作").to_owned(),
        };
        let group_names = strings(
            std::iter::once(first).chain(groups.iter().map(|g| catalog::GROUPS[*g].get(self.lang).to_owned())),
        );
        // Without a choice the list begins with a line that says so.
        let choose = kind.is_none().then(|| self.t("(choose)", "(請選擇)"));
        let kind_names = if kinds.is_empty() {
            strings([""; 0])
        } else {
            strings(choose.into_iter().chain(kinds.iter().map(|k| k.label.get(self.lang))))
        };
        let group_index = group.and_then(|g| groups.iter().position(|x| *x == g)).map_or(0, |n| n as i32 + 1);
        let kind_index = kind.unwrap_or(0) as i32;
        self.kinds[which] = choose.iter().map(|_| "").chain(kinds.iter().map(|k| k.id)).collect();
        self.groups[which] = groups;
        self.state(|s| {
            if step {
                s.set_step_groups(group_names);
                s.set_step_group(group_index);
                s.set_step_kinds(kind_names);
                s.set_step_kind(kind_index);
            } else {
                s.set_groups(group_names);
                s.set_group(group_index);
                s.set_kinds(kind_names);
                s.set_kind(kind_index);
            }
        });
    }

    fn build_rows(&mut self) {
        self.rows.clear();
        self.presets.clear();
        if self.basic {
            let ids: Vec<String> = self.project.profiles.iter().map(|p| p.name()).collect();
            for (section, field) in catalog::BASICS.iter().flat_map(|b| b.1) {
                let values = match field.ty {
                    FieldType::Choice(options) => options.iter().map(|o| o.0.to_owned()).collect(),
                    FieldType::Profile => ids.clone(),
                    FieldType::Steps(steps) => {
                        let mut values: Vec<String> = steps.iter().map(|s| s.0.to_string()).collect();
                        // One written in the file by hand.
                        let now = self.project.setting(section, field.key).and_then(Item::as_integer);
                        values.extend(now.map(|n| n.to_string()).filter(|n| !values.contains(n)));
                        values
                    }
                    _ => Vec::new(),
                };
                self.rows.push(Row { field: Some(field), section, values });
            }
            return;
        }
        let Some(at) = self.form_at() else { return };
        let Some(id) = self.kind_id(at).map(str::to_owned) else { return };
        let fields = if id == catalog::DELAY {
            &catalog::DELAY_FIELDS[..]
        } else {
            catalog::kind(&id).map_or(&[][..], |k| k.fields)
        };
        let ids = |pages: &[PageConfig]| pages.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        for field in fields {
            let value = catalog::to_text(field, self.action(at).and_then(|a| a.get(field.key)));
            let mut values = match field.ty {
                FieldType::Page => ids(&self.view.pages),
                FieldType::Folder => ids(&self.view.folders),
                FieldType::Profile => self.project.profiles.iter().map(|p| p.name()).collect(),
                FieldType::Plugin => self.plugins.clone(),
                FieldType::Choice(options) => options.iter().map(|o| o.0.to_owned()).collect(),
                _ => Vec::new(),
            };
            let list = matches!(
                field.ty,
                FieldType::Page | FieldType::Folder | FieldType::Profile | FieldType::Plugin | FieldType::Choice(_)
            );
            // A value the lists do not have stays visible.
            if list && !values.iter().any(|v| v.eq_ignore_ascii_case(&value)) {
                values.insert(0, value);
            }
            self.rows.push(Row { field: Some(field), section: "", values });
        }
        if id.starts_with("plugin.") {
            let plugin = self.action(at).and_then(|a| a.get("plugin")?.as_str()).unwrap_or_default().to_owned();
            self.presets = self.known_functions(&id, &plugin);
            if !self.presets.is_empty() {
                let mut values = vec![self.t("Other", "其他").to_owned()];
                values.extend(self.presets.iter().map(|p| {
                    let name = p.get("action").or(p.get("adjustment")).and_then(Value::as_str).unwrap_or_default();
                    match p.get("params") {
                        Some(params) => format!("{name} {}", params.to_string().trim()),
                        None => name.to_owned(),
                    }
                }));
                self.rows.insert(1, Row { field: None, section: "", values });
            }
        }
    }

    /// Functions of a plugin that a button or dial in any profile already uses.
    fn known_functions(&self, kind: &str, plugin: &str) -> Vec<InlineTable> {
        let mut out: Vec<InlineTable> = Vec::new();
        for profile in 0..self.project.profiles.len() {
            self.project.each_action(profile, |_, action| {
                let is = |key: &str, value: &str| action.get(key).and_then(Item::as_str) == Some(value);
                if !is("kind", kind) || !is("plugin", plugin) {
                    return;
                }
                let mut function = InlineTable::new();
                for key in ["action", "adjustment", "params"] {
                    if let Some(Ok(mut value)) = action.get(key).map(|v| v.clone().into_value()) {
                        value.decor_mut().clear();
                        function.insert(key, value);
                    }
                }
                function.fmt();
                let named = ["action", "adjustment"].iter().any(|k| function.get(k).and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
                if named && !out.iter().any(|o| o.to_string() == function.to_string()) {
                    out.push(function);
                }
            });
        }
        out.sort_by_key(|f| f.to_string());
        out
    }

    fn row_item(&self, row: usize) -> Option<&Item> {
        let Row { field, section, .. } = &self.rows[row];
        if self.basic {
            return self.project.setting(section, (*field)?.key);
        }
        self.action(self.form_at()?)?.get((*field)?.key)
    }

    fn field_view(&self, row: usize) -> FieldView {
        let Row { field, values, .. } = &self.rows[row];
        let Some(field) = *field else {
            let action = self.form_at().and_then(|at| self.action(at));
            let same = |preset: &InlineTable| {
                ["action", "adjustment", "params"].iter().all(|key| {
                    let text = |v: Option<Value>| v.map(|mut v| { v.decor_mut().clear(); v.to_string().replace(' ', "") });
                    text(preset.get(key).cloned()) == text(action.and_then(|a| a.get(key)?.clone().into_value().ok()))
                })
            };
            return FieldView {
                label: self.t("Ready-made", "現成的功能").into(),
                hint: self.t("Taken from all your profiles.", "從你所有的設定檔整理出來的.").into(),
                kind: FieldKind::Choice,
                options: strings(values.iter().map(String::as_str)),
                index: self.presets.iter().position(same).map_or(0, |n| n as i32 + 1),
                ..Default::default()
            };
        };
        let item = self.row_item(row);
        let text = catalog::to_text(field, item);
        let group = catalog::BASICS.iter().position(|b| self.basic && b.1.iter().any(|f| std::ptr::eq(&f.1, field)));
        let mut view = FieldView {
            group: group.unwrap_or(0) as i32,
            disabled: self.is_unused(field.key),
            label: field.label.get(self.lang).into(),
            hint: field.hint.get(self.lang).into(),
            text: text.as_str().into(),
            ..Default::default()
        };
        match field.ty {
            FieldType::Text | FieldType::Words | FieldType::Params | FieldType::PluginItem => view.kind = FieldKind::Text,
            FieldType::Program | FieldType::Sound | FieldType::AnyFile | FieldType::Font => view.kind = FieldKind::File,
            FieldType::Number { min, max, .. } => {
                view.kind = FieldKind::Number;
                view.number = catalog::to_number(field, item);
                view.minimum = min;
                view.maximum = max;
            }
            FieldType::Percent { .. } => {
                view.kind = FieldKind::Number;
                view.number = catalog::to_number(field, item);
                view.minimum = -100;
                view.maximum = 100;
            }
            FieldType::Bool => {
                view.kind = FieldKind::Toggle;
                view.checked = item.and_then(Item::as_bool).unwrap_or(self.basic);
            }
            FieldType::Shortcut | FieldType::Modifiers => match catalog::split_shortcut(&catalog::strings(item)) {
                Some((held, key)) => {
                    view.kind = FieldKind::Keys;
                    view.held = model(held.to_vec());
                    view.with_key = field.ty == FieldType::Shortcut;
                    view.index = self.key_index(key);
                }
                // A form the switches cannot show, such as two ordinary keys.
                None => view.kind = FieldKind::Text,
            },
            FieldType::Key => {
                view.kind = FieldKind::Keys;
                view.with_key = true;
                view.index = self.key_index(loopdeck_runtime::actions::keys::virtual_key_from_name(&text));
            }
            FieldType::Choice(options) => {
                view.kind = FieldKind::Choice;
                let name = |v: &String| {
                    options.iter().find(|o| o.0 == v).map_or(v.as_str(), |o| o.1.get(self.lang)).to_owned()
                };
                view.options = strings(values.iter().map(name));
                view.index = values.iter().position(|v| v.eq_ignore_ascii_case(&text)).unwrap_or(0) as i32;
            }
            FieldType::Steps(steps) => {
                view.kind = FieldKind::Choice;
                let name = |v: &String| {
                    let unit = if field.key.ends_with("_ms") { "ms" } else { "s" };
                    let step = steps.iter().find(|s| s.0.to_string() == *v);
                    step.map_or_else(|| format!("{v} {unit}"), |s| s.1.get(self.lang).to_owned())
                };
                view.options = strings(values.iter().map(name));
                let now = item.and_then(Item::as_integer).map(|n| n.to_string());
                view.index = values.iter().position(|v| Some(v) == now.as_ref()).unwrap_or(0) as i32;
            }
            FieldType::Page | FieldType::Folder | FieldType::Profile | FieldType::Plugin => {
                view.kind = FieldKind::Choice;
                view.options = strings(values.iter().map(|v| self.reference_name(field.ty, v)));
                let text = if self.basic && text.is_empty() { "default" } else { &text };
                view.index = values.iter().position(|v| v == text).unwrap_or(0) as i32;
            }
        }
        view
    }

    /// Whether a basic setting has no effect with the chosen idle animation.
    fn is_unused(&self, key: &str) -> bool {
        let mode = self.project.setting("device", "screensaver_mode").and_then(Item::as_str).unwrap_or("blank");
        match key {
            _ if !self.basic => false,
            "screensaver_dim_level" => !matches!(mode, "starfield" | "life" | "snow"),
            "screensaver_interval_ms" => mode == "blank",
            _ => false,
        }
    }

    /// The title shown for the id of a page, folder or profile.
    fn reference_name(&self, ty: FieldType, id: &str) -> String {
        let title = match ty {
            FieldType::Page | FieldType::Folder => self
                .pages()
                .iter()
                .find(|p| p.0.folder == (ty == FieldType::Folder) && p.1.id == id)
                .map(|p| p.1.title.clone()),
            FieldType::Profile => self
                .project
                .profiles
                .iter()
                .find(|p| p.name() == id)
                .and_then(|p| p.view())
                .map(|v| v.display_name),
            _ => None,
        };
        title.filter(|t| !t.is_empty()).unwrap_or_else(|| id.to_owned())
    }

    fn key_index(&self, vk: Option<u16>) -> i32 {
        vk.and_then(|vk| self.keys.iter().position(|k| k.vk == vk)).map_or(0, |n| n as i32 + 1)
    }

    fn row_error(&self, row: usize) -> Option<T> {
        let field = self.rows[row].field?;
        let item = self.row_item(row);
        // A basic setting that is not in the file has the value Loopdeck begins with.
        if self.basic && item.is_none() {
            return None;
        }
        let text = catalog::to_text(field, item);
        let missing = match field.ty {
            FieldType::Page | FieldType::Folder => {
                let folder = field.ty == FieldType::Folder;
                !self.pages().iter().any(|p| p.0.folder == folder && p.1.id == text)
            }
            FieldType::Profile => !self.project.profiles.iter().any(|p| p.name() == text),
            FieldType::Plugin => !self.plugins.contains(&text),
            _ => false,
        };
        if missing && !text.is_empty() {
            return Some(T("This one does not exist (any more).", "這一個不存在 (或已經刪除)."));
        }
        catalog::problem(field, item)
    }

    fn errors(&self) -> Vec<&'static str> {
        (0..self.rows.len()).map(|row| self.row_error(row).map_or("", |t| t.get(self.lang))).collect()
    }

    fn show_errors(&self) {
        let errors = self.errors();
        self.state(|s| {
            for (row, error) in errors.into_iter().enumerate() {
                if s.get_errors().row_data(row).is_some_and(|old| old != error) {
                    s.get_errors().set_row_data(row, error.into());
                }
            }
        });
    }

    /// The first unfinished action in what was changed, and where it is.
    fn unfinished(&self) -> Option<String> {
        let mut found = None;
        for (index, profile) in self.project.profiles.iter().enumerate().filter(|p| p.1.is_changed()) {
            self.project.each_action(index, |at, action| {
                let kind = action.get("kind").and_then(Item::as_str).and_then(catalog::kind);
                for field in kind.map_or(&[][..], |k| k.fields) {
                    if let (None, Some(problem)) = (&found, catalog::problem(field, action.get(field.key))) {
                        found = Some(format!(
                            "{}, {}, {}: {} - {}",
                            profile.name(),
                            self.control_name(at.control),
                            self.trigger_name(at.key),
                            field.label.get(self.lang),
                            problem.get(self.lang)
                        ));
                    }
                }
            });
        }
        found
    }

    fn show_status(&self) {
        let changed = self.project.is_changed();
        let problem = changed.then(|| self.unfinished().or_else(|| self.project.check().err())).flatten();
        self.state(|s| {
            s.set_changed(changed);
            s.set_can_undo(self.project.can_undo());
            s.set_status_bad(problem.is_some());
            s.set_status_done(false);
            s.set_status(match problem {
                Some(problem) => format!("{} {problem}", self.t("Not ready to save:", "還不能儲存:")).into(),
                None if changed => self.t("There are unsaved changes.", "有尚未儲存的變更.").into(),
                None => "".into(),
            });
        });
    }

    fn say(&self, text: String, bad: bool) {
        self.state(|s| {
            s.set_status(text.into());
            s.set_status_bad(bad);
            s.set_status_done(!bad);
        });
    }

    // --- edits ---

    fn put_action(&mut self, at: ActionRef, action: Option<InlineTable>) {
        // An empty tile gets the name of its action, or nobody could see that it is there.
        let name = match (at.control, &action) {
            (Control::Tile(..), Some(action)) if self.project.copy(self.profile, at.control).is_none() => {
                action.get("kind").and_then(Value::as_str).and_then(catalog::kind).map(|k| k.label.get(self.lang))
            }
            _ => None,
        };
        if let Some(name) = name {
            self.project.set_text(self.profile, at.control, "label", name);
        }
        self.project.set_action(self.profile, at, action);
        if name.is_some() {
            self.project.join_steps();
        }
    }

    fn choose_kind(&mut self, step: bool, id: &str) {
        let Some(at) = self.at(step) else { return };
        self.group[usize::from(step)] = None;
        if self.kind_id(at) != Some(id) && !id.is_empty() {
            let first = |folder| self.pages().iter().find(|p| p.0.folder == folder).map(|p| p.1.id.clone());
            let defaults = Defaults {
                page: first(false).unwrap_or_default(),
                folder: first(true).unwrap_or_default(),
                profile: self.project.profiles[0].name(),
                plugin: self.plugins.first().cloned().unwrap_or_default(),
            };
            let mut action = catalog::new_action(id, &defaults);
            if at.key == "on_rotate_ccw" {
                action = catalog::mirrored(&action).unwrap_or(action);
            }
            if id == catalog::MACRO {
                // What the button did so far becomes the first step.
                let old = self.kind_id(at).and_then(catalog::kind).filter(|k| catalog::offered(k, Place::MacroStep));
                if let (Some(_), Some(old)) = (old, self.action(at)) {
                    let steps = action.get_mut("steps").and_then(Value::as_array_mut).expect("made with steps");
                    steps.push(catalog::to_inline(old));
                }
            }
            self.put_action(at, Some(action));
            if !step {
                self.step = None;
            }
        }
        self.refresh(true);
    }

    fn choose_group(&mut self, step: bool, index: usize) {
        let which = usize::from(step);
        self.stop_recording();
        if index == 0 {
            self.group[which] = None;
            if let Some(at) = self.at(false).filter(|_| !step) {
                self.step = None;
                self.put_action(at, None);
            }
            return self.refresh(true);
        }
        let group = self.groups[which][index - 1];
        let place = self.place(step);
        let kinds: Vec<_> = catalog::KINDS.iter().filter(|k| k.group == group && catalog::offered(k, place)).collect();
        let current = self.at(step).and_then(|at| self.kind_id(at)).and_then(catalog::kind);
        self.group[which] = Some(group).filter(|g| current.map(|k| k.group) != Some(*g));
        match kinds.as_slice() {
            [only] => self.choose_kind(step, only.id),
            _ => self.refresh(true),
        }
    }

    fn set_split(&mut self, split: bool) {
        let Some(control) = self.selected else { return };
        let get = |key| self.action(ActionRef { control, key, step: None }).map(catalog::to_inline);
        let actions = if split {
            let left = get("on_rotate").and_then(|a| catalog::mirrored(&a));
            vec![("on_rotate_cw", get("on_rotate")), ("on_rotate_ccw", left), ("on_rotate", None)]
        } else {
            let both = get("on_rotate_cw").filter(|a| {
                a.get("kind").and_then(Value::as_str).is_some_and(catalog::follows_direction)
            });
            vec![("on_rotate", both), ("on_rotate_cw", None), ("on_rotate_ccw", None)]
        };
        if actions.iter().any(|(key, new)| new.is_some() || get(key).is_some()) {
            self.project.set_actions(self.profile, control, actions);
        }
        self.trigger = 0;
        self.step = None;
        self.group = [None, None];
        self.split = Some(split);
        self.refresh(true);
    }

    fn set_row(&mut self, row: usize, value: Option<Value>, form: bool) {
        let Some(Row { field: Some(field), section, .. }) = self.rows.get(row) else { return };
        if self.basic {
            self.project.set_setting(section, field.key, value);
        } else if let Some(at) = self.form_at() {
            self.project.set_field(self.profile, at, field.key, value);
        }
        self.refresh(form);
    }

    fn field_text(&mut self, row: usize, text: &str) {
        let Some(field) = self.rows.get(row).and_then(|r| r.field) else { return };
        match catalog::from_text(field, text) {
            Ok(value) => self.set_row(row, value, false),
            Err(problem) => {
                self.show_errors();
                self.state(|s| s.get_errors().set_row_data(row, problem.get(self.lang).into()));
            }
        }
    }

    fn field_choice(&mut self, row: usize, index: usize) {
        let Row { field, values, .. } = &self.rows[row];
        match field.map(|f| f.ty) {
            None => {
                let preset = index.checked_sub(1).and_then(|n| self.presets.get(n));
                if let (Some(preset), Some(at)) = (preset, self.form_at()) {
                    let mut action = self.action(at).map(catalog::to_inline).unwrap_or_default();
                    for key in ["action", "adjustment", "params"] {
                        match preset.get(key) {
                            Some(value) => drop(action.insert(key, value.clone())),
                            None => drop(action.remove(key)),
                        }
                    }
                    action.fmt();
                    self.project.set_action(self.profile, at, Some(action));
                }
                self.refresh(true);
            }
            Some(FieldType::Key) => {
                let name = index.checked_sub(1).map_or("", |n| &self.keys[n].name).to_owned();
                self.set_row(row, Some(name.into()), false);
            }
            Some(FieldType::Shortcut) => {
                let held = catalog::split_shortcut(&catalog::strings(self.row_item(row))).map_or([false; 4], |s| s.0);
                let key = index.checked_sub(1).map(|n| self.keys[n].vk);
                self.put_shortcut(row, held, key);
            }
            Some(ty) => {
                let value = match ty {
                    FieldType::Steps(_) => values[index].parse::<i64>().unwrap_or_default().into(),
                    _ => values[index].as_str().into(),
                };
                let others_depend = ty == FieldType::Plugin || self.basic && matches!(ty, FieldType::Choice(_));
                self.set_row(row, Some(value), others_depend);
            }
        }
    }

    fn put_shortcut(&mut self, row: usize, held: [bool; 4], key: Option<u16>) {
        let mut names: Vec<String> =
            catalog::MODIFIER_KEYS.iter().zip(held).filter(|m| m.1).map(|m| m.0 .0.to_owned()).collect();
        names.extend(self.keys.iter().find(|k| Some(k.vk) == key).map(|k| k.name.clone()));
        let optional = self.rows[row].field.is_some_and(|f| !f.required);
        let value = Some(catalog::string_array(&names)).filter(|_| !optional || !names.is_empty());
        self.set_row(row, value, true);
    }

    fn field_held(&mut self, row: usize, which: usize, on: bool) {
        if let Some((mut held, key)) = catalog::split_shortcut(&catalog::strings(self.row_item(row))) {
            held[which] = on;
            self.put_shortcut(row, held, key);
        }
    }

    fn edit_text(&mut self, key: &str, text: &str) {
        match (key, self.selected) {
            ("title", _) => self.project.set_page_title(self.profile, self.page, text),
            ("led", Some(Control::Round(n))) => self.project.set_led(self.profile, n, text.trim()),
            ("bg" | "fg" | "accent" | "icon", Some(control)) => {
                self.project.set_text(self.profile, control, key, text.trim())
            }
            (_, Some(control)) => self.project.set_text(self.profile, control, key, text),
            _ => {}
        }
        self.refresh(false);
    }

    fn show_programs(&self) {
        let programs = self.project.programs(self.profile);
        let mut running = loopdeck_runtime::window_process_names();
        running.retain(|r| !programs.iter().any(|p| p.eq_ignore_ascii_case(r)));
        running.insert(0, self.t("Add a program that is running", "加入正在執行的程式").to_owned());
        let follows = self.project.setting("runtime", "follow_active_app").and_then(Item::as_bool).unwrap_or(true);
        let note = if follows {
            self.t(
                "When the window of one of these programs comes to the front, Loopdeck shows this profile.",
                "這些程式的視窗切到最前面時, 面板會自動換成這個設定檔.",
            )
        } else {
            self.t(
                "This has no effect now: \"Follow the program in front\" is off in the basic settings.",
                "現在不會有作用: 基本設定裡的「依最前面的程式切換」是關的.",
            )
        };
        self.state(|s| {
            s.set_programs(strings(programs));
            s.set_running(strings(running));
            s.set_programs_note(note.into());
        });
    }

    fn add_program(&mut self, program: &str) {
        let moved = self.project.add_program(self.profile, program);
        self.refresh(false);
        self.show_programs();
        if let Some(&from) = moved.first() {
            let from = self.reference_name(FieldType::Profile, &self.project.profiles[from].name());
            let note = match self.lang {
                Lang::En => format!("{program} opened \"{from}\" before. Now it opens this profile."),
                Lang::Zh => format!("{program} 原本會打開「{from}」, 現在改成打開這個設定檔."),
            };
            self.state(|s| s.set_programs_note(note.into()));
        }
    }

    fn delete_page(&mut self) {
        self.project.remove_page(self.profile, self.page);
        self.select_page(PageRef { folder: false, index: 0 });
        self.refresh(true);
    }

    // --- recording a key ---

    fn stop_recording(&mut self) {
        self.recording = None;
        self.timer.stop();
        self.state(|s| s.set_recording(-1));
    }

    /// One look at the keyboard while a field waits for keys.
    fn poll_keys(&mut self, is_down: impl Fn(u16) -> bool) {
        let modifiers = [0x10, 0x11, 0x12, 0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5];
        let key = self.keys.iter().find(|k| !modifiers.contains(&k.vk) && is_down(k.vk)).map(|k| k.vk);
        let held = [0x11, 0x10, 0x12, 0x5B].map(|vk| is_down(vk) || vk == 0x5B && is_down(0x5C));
        let Some(recording) = &mut self.recording else { return };
        let row = recording.row;
        if !recording.armed {
            recording.armed = key.is_none() && held == [false; 4];
            return;
        }
        let single = self.rows.get(row).and_then(|r| r.field).is_some_and(|f| f.ty == FieldType::Key);
        if let Some(vk) = key {
            self.stop_recording();
            if single {
                let name = self.keys.iter().find(|k| k.vk == vk).map(|k| k.name.clone()).unwrap_or_default();
                self.set_row(row, Some(name.into()), true);
            } else {
                self.put_shortcut(row, held, Some(vk));
            }
        } else if held == [false; 4] && recording.held != held {
            // Only modifiers were pressed, and now they are up again.
            let held = recording.held;
            self.stop_recording();
            if single {
                let name = catalog::MODIFIER_KEYS.iter().zip(held).find(|m| m.1).map_or("", |m| m.0 .0);
                self.set_row(row, Some(name.into()), true);
            } else {
                self.put_shortcut(row, held, None);
            }
        } else {
            for (seen, now) in recording.held.iter_mut().zip(held) {
                *seen |= now;
            }
        }
    }

    // --- files and dialogs ---

    /// Returns whether the window may close now.
    fn save(&mut self, overwrite: bool, close: bool) -> bool {
        self.stop_recording();
        if let Some(problem) = self.unfinished() {
            self.say(format!("{} {problem}", self.t("Not saved:", "沒有儲存:")), true);
            return false;
        }
        match self.project.save(overwrite) {
            Ok(()) => {
                self.project.end_step();
                self.show_status();
                self.say(
                    self.t("Saved. Loopdeck uses it at once while it is running.", "已儲存. Loopdeck 執行中的話會立刻套用.").into(),
                    false,
                );
                true
            }
            Err(SaveError::ChangedOnDisk(path)) => {
                self.asking = Some(Asking::Conflict { close });
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.ask(DialogView {
                    title: self.t("The file was changed elsewhere", "檔案在別的地方被改過").into(),
                    text: match self.lang {
                        Lang::En => format!("{name} is different from when this window read it. Saving replaces those changes. Reading it again drops yours."),
                        Lang::Zh => format!("{name} 和這個視窗讀取時不一樣. 儲存會蓋掉那些修改, 重新讀取則會放棄你在這裡的修改."),
                    }
                    .into(),
                    primary: self.t("Save anyway", "仍然儲存").into(),
                    secondary: self.t("Read again", "重新讀取").into(),
                    cancel: self.t("Cancel", "取消").into(),
                });
                false
            }
            Err(SaveError::Other(problem)) => {
                self.say(format!("{} {problem}", self.t("Not saved:", "沒有儲存:")), true);
                false
            }
        }
    }

    fn reload(&mut self) {
        match Project::load(&self.project.config_path) {
            Ok(project) => {
                let name = self.project.profiles[self.profile].name();
                self.profile = project.profiles.iter().position(|p| p.name() == name).unwrap_or(0);
                self.project = project;
                self.select_page(PageRef { folder: false, index: 0 });
                self.show_all();
            }
            Err(problem) => self.say(problem, true),
        }
    }

    fn ask(&self, dialog: DialogView) {
        self.state(|s| s.set_dialog(dialog));
    }

    /// Returns whether the window closes. 0 is cancel, 1 the main button, 2 the other one.
    fn answer(&mut self, button: i32) -> bool {
        self.ask(DialogView::default());
        match (self.asking.take(), button) {
            (Some(Asking::Close), 1) => self.save(false, true),
            (Some(Asking::Close), 2) => true,
            (Some(Asking::Conflict { close }), 1) => self.save(true, close) && close,
            (Some(Asking::Conflict { .. }), 2) => {
                self.reload();
                false
            }
            _ => false,
        }
    }

    /// Whether the window may close, after asking about unsaved changes.
    fn close(&mut self) -> bool {
        if self.may_close || !self.project.is_changed() {
            return true;
        }
        if self.asking.is_none() {
            self.asking = Some(Asking::Close);
            self.ask(DialogView {
                title: self.t("Save the changes?", "要儲存變更嗎?").into(),
                text: self.t("Some settings were changed and not saved yet.", "有設定改過但還沒儲存.").into(),
                primary: self.t("Save", "儲存").into(),
                secondary: self.t("Do not save", "不儲存").into(),
                cancel: self.t("Cancel", "取消").into(),
            });
        }
        false
    }
}

/// The path as the configuration should hold it: short inside the config folder, `/` throughout.
fn config_text(path: PathBuf, base: Option<PathBuf>) -> String {
    let path = base.and_then(|b| path.strip_prefix(b).ok().map(PathBuf::from)).unwrap_or(path);
    path.to_string_lossy().replace('\\', "/")
}

fn pick_file(name: &str, kinds: &[&str]) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    if !kinds.is_empty() {
        dialog = dialog.add_filter(name, kinds);
    }
    dialog.pick_file()
}

fn connect(ui: &MainWindow, app: &Rc<RefCell<App>>) {
    let logic = ui.global::<Logic>();
    /// Runs the body with the app borrowed.
    macro_rules! on {
        ($set:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = Rc::downgrade(app);
            logic.$set(move |$($arg),*| {
                if let Some(shared) = shared.upgrade() {
                    #[allow(unused_mut)]
                    let mut $app = shared.borrow_mut();
                    $body;
                }
            });
        }};
    }
    on!(on_choose_profile, |app, index| {
        app.profile = index as usize;
        app.select_page(PageRef { folder: false, index: 0 });
        app.refresh(true);
    });
    on!(on_choose_page, |app, index| {
        let page = app.pages()[index as usize].0;
        app.select_page(page);
        app.refresh(true);
    });
    on!(on_show_programs, |app| {
        app.stop_recording();
        app.show_programs();
        app.state(|s| s.set_programs_open(true));
    });
    on!(on_add_program, |app, index| {
        let program = app.state(|s| s.get_running().row_data(index as usize));
        if let Some(program) = program.filter(|_| index > 0) {
            app.add_program(&program);
        }
    });
    on!(on_remove_program, |app, index| {
        let profile = app.profile;
        app.project.remove_program(profile, index as usize);
        app.refresh(false);
        app.show_programs();
    });
    let shared = Rc::downgrade(app);
    logic.on_browse_program(move || {
        // Later, as the other file windows: this one must not be borrowed while they are open.
        let shared = shared.clone();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let Some(app) = shared.upgrade() else { return };
            if let Some(name) = pick_file("exe", &["exe"]).and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned())) {
                app.borrow_mut().add_program(&name);
            }
        });
    });
    on!(on_show_basic, |app| {
        let show = !app.basic;
        app.select(None);
        app.basic = show;
        app.refresh(true);
    });
    on!(on_add_page, |app, folder| {
        let title = if folder { app.t("New folder", "新資料夾") } else { app.t("New page", "新頁面") };
        let profile = app.profile;
        let page = app.project.add_page(profile, folder, title);
        app.select_page(page);
        app.refresh(true);
    });
    on!(on_delete_page, |app| app.delete_page());
    on!(on_choose_slot, |app, slot| {
        let control = Control::Tile(app.page, slot as u8);
        app.select(Some(control));
        app.refresh(true);
    });
    on!(on_choose_control, |app, index| {
        let control = if index < 2 { Control::Dial(index as u8) } else { Control::Round(index as u8 - 1) };
        app.select(Some(control));
        app.refresh(true);
    });
    on!(on_swap, |app, from, to| {
        let (profile, page) = (app.profile, app.page);
        app.project.swap(profile, page, from as u8, to as u8);
        app.select(Some(Control::Tile(page, to as u8)));
        app.refresh(true);
    });
    on!(on_copy, |app| {
        if let Some(control @ Control::Tile(..)) = app.selected {
            app.copied = app.project.copy(app.profile, control);
            app.show_look();
        }
    });
    on!(on_paste, |app| {
        if let (Some(Control::Tile(page, slot)), Some(tile)) = (app.selected, app.copied.clone()) {
            let profile = app.profile;
            app.project.paste(profile, page, slot, &tile);
            app.refresh(true);
        }
    });
    on!(on_clear, |app| {
        if let Some(control) = app.selected {
            let profile = app.profile;
            app.project.clear(profile, control);
            app.select(Some(control));
            app.refresh(true);
        }
    });
    on!(on_edit_text, |app, key, text| app.edit_text(&key, &text));
    on!(on_choose_trigger, |app, index| {
        app.trigger = index as usize;
        app.step = None;
        app.group = [None, None];
        app.stop_recording();
        app.refresh(true);
    });
    on!(on_set_split, |app, split| app.set_split(split));
    on!(on_choose_step, |app, index| {
        app.step = Some(index as usize);
        app.group[1] = None;
        app.stop_recording();
        app.refresh(true);
    });
    on!(on_add_step, |app, pause| {
        if let Some(at) = app.at(false) {
            let count = app.action(at).and_then(|a| a.get("steps")?.as_array()).map_or(0, |a| a.len());
            let kind = if pause { catalog::DELAY } else { "builtin.key.shortcut" };
            let profile = app.profile;
            let step = catalog::new_action(kind, &Defaults::default());
            app.project.set_action(profile, ActionRef { step: Some(count), ..at }, Some(step));
            app.step = Some(count);
            app.group[1] = None;
            app.refresh(true);
        }
    });
    on!(on_move_step, |app, by| {
        if let (Some(at), Some(step)) = (app.at(false), app.step) {
            let profile = app.profile;
            let to = step.saturating_add_signed(by as isize);
            app.project.move_step(profile, at, step, to);
            app.step = Some(to);
            app.refresh(true);
        }
    });
    on!(on_delete_step, |app| {
        if let Some(at) = app.at(true) {
            let profile = app.profile;
            app.project.set_action(profile, at, None);
            app.step = None;
            app.refresh(true);
        }
    });
    on!(on_choose_group, |app, step, index| app.choose_group(step, index as usize));
    on!(on_choose_kind, |app, step, index| {
        let id = app.kinds[usize::from(step)][index as usize];
        app.stop_recording();
        app.choose_kind(step, id);
    });
    on!(on_field_text, |app, row, text| app.field_text(row as usize, &text));
    on!(on_field_number, |app, row, number| {
        if let Some(field) = app.rows.get(row as usize).and_then(|r| r.field) {
            app.set_row(row as usize, Some(catalog::from_number(field, number)), false);
        }
    });
    on!(on_field_checked, |app, row, on| {
        let optional = app.rows.get(row as usize).and_then(|r| r.field).is_some_and(|f| !f.required);
        app.set_row(row as usize, Some(on.into()).filter(|_| on || !optional), false);
    });
    on!(on_field_choice, |app, row, index| app.field_choice(row as usize, index as usize));
    on!(on_field_held, |app, row, which, on| app.field_held(row as usize, which as usize, on));
    on!(on_undo, |app| {
        app.stop_recording();
        if let Some(profile) = app.project.undo() {
            match profile {
                None if !app.basic => {
                    app.select(None);
                    app.basic = true;
                }
                Some(profile) if app.basic || profile != app.profile => {
                    app.profile = profile;
                    app.select_page(PageRef { folder: false, index: 0 });
                }
                _ => {}
            }
            app.step = None;
            app.split = None;
            app.group = [None, None];
            app.show_all();
        }
    });
    on!(on_save, |app| {
        if app.project.is_changed() {
            app.save(false, false);
        }
    });
    logic.on_key_down(|| true);

    let shared = Rc::downgrade(app);
    logic.on_record(move |row| {
        let Some(app) = shared.upgrade() else { return };
        let mut state = app.borrow_mut();
        let again = state.recording.as_ref().is_some_and(|r| r.row == row as usize);
        state.stop_recording();
        if again {
            return;
        }
        state.recording = Some(Recording { row: row as usize, armed: false, held: [false; 4] });
        state.state(|s| s.set_recording(row));
        let shared = shared.clone();
        state.timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(10), move || {
            let Some(app) = shared.upgrade() else { return };
            // Never look at what is typed into another program.
            if crate::win::has_focus() {
                app.borrow_mut().poll_keys(crate::win::is_down);
            } else {
                app.borrow_mut().stop_recording();
            }
        });
    });

    // The dialogs of Windows run the event loop, so nothing may be borrowed meanwhile.
    let shared = Rc::downgrade(app);
    logic.on_browse_icon(move || {
        let shared = shared.clone();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let Some(app) = shared.upgrade() else { return };
            let Some(path) = pick_file("PNG, JPEG", &["png", "jpg", "jpeg"]) else { return };
            let mut app = app.borrow_mut();
            let base = app.project.config_path.parent().map(PathBuf::from);
            app.edit_text("icon", &config_text(path, base));
            app.show_look();
        });
    });
    let shared = Rc::downgrade(app);
    logic.on_field_browse(move |row| {
        let shared = shared.clone();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let Some(app) = shared.upgrade() else { return };
            let ty = app.borrow().rows.get(row as usize).and_then(|r| r.field).map(|f| f.ty);
            let picked = match ty {
                Some(FieldType::Sound) => pick_file("WAV", &["wav"]),
                Some(FieldType::Font) => pick_file("TTF, OTF, TTC", &["ttf", "otf", "ttc"]),
                Some(FieldType::Program) => pick_file("exe", &["exe", "bat", "cmd"]),
                _ => pick_file("", &[]),
            };
            if let Some(path) = picked {
                app.borrow_mut().set_row(row as usize, Some(config_text(path, None).into()), true);
            }
        });
    });
    let shared = Rc::downgrade(app);
    logic.on_open_folder(move || {
        if let Some(folder) = shared.upgrade().and_then(|a| a.borrow().project.config_path.parent().map(PathBuf::from)) {
            let _ = std::process::Command::new("explorer.exe").arg(folder).spawn();
        }
    });
    let (shared, weak) = (Rc::downgrade(app), ui.as_weak());
    logic.on_dialog_answer(move |button| {
        let Some(app) = shared.upgrade() else { return };
        let close = app.borrow_mut().answer(button);
        if close {
            app.borrow_mut().may_close = true;
            if let Some(ui) = weak.upgrade() {
                let _ = ui.hide();
            }
        }
    });
    let shared = Rc::downgrade(app);
    ui.window().on_close_requested(move || match shared.upgrade() {
        Some(app) if !app.borrow_mut().close() => slint::CloseRequestResponse::KeepWindowShown,
        _ => slint::CloseRequestResponse::HideWindow,
    });
}

/// Goes through `steps` such as `slot=2`, `dark` or `save=C:/shot.png` and then closes.
#[cfg(feature = "screenshot")]
pub fn shots(ui: &MainWindow, steps: Vec<String>) {
    if steps.is_empty() {
        return;
    }
    let weak = ui.as_weak();
    let mut steps = steps.into_iter();
    let timer = Box::leak(Box::new(slint::Timer::default()));
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(400), move || {
        let ui = weak.unwrap();
        let logic = ui.global::<Logic>();
        let Some(step) = steps.next() else {
            let _ = slint::quit_event_loop();
            return;
        };
        let (name, value) = step.split_once('=').unwrap_or((&step, ""));
        let number = value.parse().unwrap_or(0);
        match name {
            "slot" => logic.invoke_choose_slot(number),
            "control" => logic.invoke_choose_control(number),
            "basic" => logic.invoke_show_basic(),
            "programs" => logic.invoke_show_programs(),
            "program" => logic.invoke_add_program(number),
            "label" => logic.invoke_edit_text("label".into(), value.into()),
            "write" => logic.invoke_save(),
            "number" => logic.invoke_field_number(0, number),
            "page" => logic.invoke_choose_page(number),
            "profile" => logic.invoke_choose_profile(number),
            "trigger" => logic.invoke_choose_trigger(number),
            "group" => logic.invoke_choose_group(false, number),
            "kind" => logic.invoke_choose_kind(false, number),
            "step" => logic.invoke_choose_step(number),
            "add" => logic.invoke_add_step(number == 1),
            "split" => logic.invoke_set_split(true),
            "about" => ui.global::<State>().set_about(true),
            "close" => {
                ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
            }
            "dark" => ui.global::<crate::Palette>().set_color_scheme(slint::language::ColorScheme::Dark),
            "light" => ui.global::<crate::Palette>().set_color_scheme(slint::language::ColorScheme::Light),
            "save" => {
                let shot = ui.window().take_snapshot().unwrap();
                image::save_buffer(value, shot.as_bytes(), shot.width(), shot.height(), image::ColorType::Rgba8).unwrap();
            }
            _ => panic!("unknown step {step}"),
        }
    });
}

#[cfg(test)]
mod tests;
