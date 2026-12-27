use super::*;
use crate::catalog::{new_action, Defaults};

/// A copy of the starter configuration in a folder of its own, removed at the end.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("loopdeck_settings_{name}_{}", std::process::id()));
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config");
        std::fs::create_dir_all(dir.join("profiles")).unwrap();
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::copy(from.join("config.toml"), dir.join("config.toml")).unwrap();
        for file in std::fs::read_dir(from.join("profiles")).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), dir.join("profiles").join(file.file_name())).unwrap();
        }
        for plugin in std::fs::read_dir(from.join("plugins")).unwrap() {
            let plugin = plugin.unwrap();
            let to = dir.join("plugins").join(plugin.file_name());
            std::fs::create_dir_all(&to).unwrap();
            std::fs::copy(plugin.path().join("plugin.toml"), to.join("plugin.toml")).unwrap();
        }
        Self(dir)
    }
    pub fn config(&self) -> PathBuf {
        self.0.join("config.toml")
    }
    pub fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.0.join(file)).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const PAGE: PageRef = PageRef { folder: false, index: 0 };

fn default_profile(p: &Project) -> usize {
    p.profiles.iter().position(|f| f.name() == "default").unwrap()
}

#[test]
fn a_program_opens_one_profile() {
    let dir = Folder::new("programs");
    let mut p = Project::load(&dir.config()).unwrap();
    let at = |p: &Project, name: &str| p.profiles.iter().position(|f| f.name() == name).unwrap();
    let (mixer, code) = (at(&p, "plugin-mixer"), at(&p, "vscode"));
    let before = p.programs(code);
    assert!(before.contains(&"Code.exe".to_owned()));
    assert!(p.add_program(mixer, "Spotify.exe").is_empty());
    assert!(p.add_program(mixer, "spotify.EXE").is_empty(), "already there");
    assert_eq!(p.add_program(mixer, "code.exe"), [code]);
    assert_eq!(p.programs(mixer), ["Spotify.exe", "code.exe"]);
    assert!(!p.programs(code).contains(&"Code.exe".to_owned()));
    p.save(false).unwrap();
    let store = ConfigStore::load(&dir.config()).unwrap();
    assert_eq!(store.find_profile_for_process("CODE.exe"), Some("plugin-mixer"));
    assert_eq!(p.undo(), Some(Some(mixer)), "both files at once");
    assert_eq!((p.programs(mixer), p.programs(code)), (vec!["Spotify.exe".to_owned()], before));
    p.remove_program(mixer, 0);
    assert!(p.programs(mixer).is_empty());
    p.undo();
    p.undo();
    assert!(!p.can_undo());

    // A profile without the key gets it among its own settings, not in its last table.
    let path = dir.0.join("profiles/plugin-mixer.toml");
    let text: String = dir.read("profiles/plugin-mixer.toml").lines()
        .filter(|l| !l.starts_with("process_names")).map(|l| format!("{l}\n")).collect();
    std::fs::write(path, text).unwrap();
    let mut p = Project::load(&dir.config()).unwrap();
    p.add_program(mixer, "Spotify.exe");
    p.save(false).unwrap();
    let store = ConfigStore::load(&dir.config()).unwrap();
    assert_eq!(store.find_profile_for_process("spotify.exe"), Some("plugin-mixer"));
}

/// Lines only in the first and only in the second text.
fn changed_lines(old: &str, new: &str) -> (Vec<String>, Vec<String>) {
    let only = |a: &str, b: &str| {
        let mut rest: Vec<&str> = b.lines().collect();
        let mut out = Vec::new();
        for line in a.lines() {
            match rest.iter().position(|l| *l == line) {
                Some(n) => drop(rest.remove(n)),
                None => out.push(line.to_owned()),
            }
        }
        out
    };
    (only(old, new), only(new, old))
}

#[test]
fn loading_changes_nothing() {
    let dir = Folder::new("nothing");
    let mut p = Project::load(&dir.config()).unwrap();
    assert!(!p.is_changed());
    let before = dir.read("profiles/default.toml");
    p.save(false).unwrap();
    assert_eq!(dir.read("profiles/default.toml"), before);
    assert!(!dir.0.join("profiles/default.toml.bak").exists());
}

#[test]
fn an_edit_changes_one_line_and_keeps_comments() {
    let dir = Folder::new("one_line");
    let mut p = Project::load(&dir.config()).unwrap();
    let at = default_profile(&p);
    let before = dir.read("profiles/default.toml");
    p.set_led(at, 1, "#112233");
    p.set_text(at, Control::Tile(PAGE, 0), "label", "新的");
    let turn = ActionRef { control: Control::Dial(0), key: "on_rotate", step: None };
    p.set_field(at, turn, "step", Some(0.05.into()));
    p.save(false).unwrap();
    let after = dir.read("profiles/default.toml");
    let (gone, new) = changed_lines(&before, &after);
    assert_eq!((gone.len(), new.len()), (3, 3), "{gone:?} {new:?}");
    assert!(new.iter().any(|l| l.starts_with("round1 = \"#112233\" # Left button")), "{new:?}");
    assert!(new.contains(&"on_rotate = { kind = \"builtin.audio.volume_step\", step = 0.05 }".to_owned()), "{new:?}");
    assert_eq!(after.contains("\r\n"), before.contains("\r\n"));
    assert_eq!(dir.read("profiles/default.toml.bak"), before);
}

#[test]
fn windows_line_ends_stay() {
    let dir = Folder::new("crlf");
    let path = dir.0.join("profiles/default.toml");
    let text = dir.read("profiles/default.toml").replace("\r\n", "\n").replace('\n', "\r\n");
    std::fs::write(&path, &text).unwrap();
    let mut p = Project::load(&dir.config()).unwrap();
    let at = default_profile(&p);
    p.add_page(at, false, "New");
    p.save(false).unwrap();
    let after = dir.read("profiles/default.toml");
    assert_eq!(after.matches('\n').count(), after.matches("\r\n").count());
    let (gone, new) = changed_lines(&text, &after);
    assert!(gone.is_empty(), "{gone:?}");
    assert_eq!(new.iter().filter(|l| !l.is_empty()).count(), 3, "{new:?}");
}

#[test]
fn a_new_tile_swap_clear_and_undo() {
    let dir = Folder::new("tiles");
    let mut p = Project::load(&dir.config()).unwrap();
    let at = default_profile(&p);
    let original = p.profiles[at].doc.to_string();
    let folder = PageRef { folder: true, index: 0 };
    let slot = Control::Tile(folder, 14);
    assert!(p.copy(at, slot).is_none());
    let action = new_action("builtin.sys.lock_workstation", &Defaults::default());
    p.set_action(at, ActionRef { control: slot, key: "action", step: None }, Some(action));
    p.check().unwrap();
    p.swap(at, folder, 14, 13);
    assert!(p.copy(at, slot).is_none());
    assert!(p.copy(at, Control::Tile(folder, 13)).is_some());
    p.swap(at, PAGE, 0, 1);
    let view = p.profiles[at].view().unwrap();
    let tile = |n| view.pages[0].buttons.iter().find(|b| b.slot == n).unwrap().label.clone();
    assert_eq!((tile(0).as_str(), tile(1).as_str()), ("上一首", "播放/暫停"));
    p.clear(at, Control::Tile(PAGE, 0));
    assert!(p.copy(at, Control::Tile(PAGE, 0)).is_none());
    p.check().unwrap();
    while p.undo().is_some() {}
    assert_eq!(p.profiles[at].doc.to_string(), original);
    assert!(!p.is_changed());
}

#[test]
fn copying_to_another_profile() {
    let dir = Folder::new("copy");
    let mut p = Project::load(&dir.config()).unwrap();
    let at = default_profile(&p);
    let tile = p.copy(at, Control::Tile(PAGE, 0)).unwrap();
    for other in 0..p.profiles.len() {
        p.paste(other, PAGE, 2, &tile);
        let view = p.profiles[other].view().unwrap();
        let pasted = view.pages[0].buttons.iter().find(|b| b.slot == 2).unwrap();
        let source = p.profiles[at].view().unwrap();
        let original = source.pages[0].buttons.iter().find(|b| b.slot == 0).unwrap();
        assert_eq!(pasted.action, original.action);
        assert_eq!(pasted.label, original.label);
    }
    p.check().unwrap();
}

#[test]
fn macro_steps() {
    let dir = Folder::new("macro");
    let mut p = Project::load(&dir.config()).unwrap();
    let at = default_profile(&p);
    let whole = ActionRef { control: Control::Round(4), key: "long_press_action", step: None };
    p.set_action(at, whole, Some(new_action("builtin.macro", &Defaults::default())));
    let step = |n| ActionRef { step: Some(n), ..whole };
    p.set_action(at, step(0), Some(new_action("delay", &Defaults::default())));
    p.set_action(at, step(1), Some(new_action("builtin.key.text", &Defaults::default())));
    p.set_field(at, step(1), "text", Some("hi".into()));
    p.move_step(at, whole, 1, 0);
    p.check().unwrap();
    let line = "long_press_action = { kind = \"builtin.macro\", steps = [{ kind = \"builtin.key.text\", text = \"hi\" }, { delay_ms = 200 }] }";
    let text = p.profiles[at].doc.to_string();
    let squeezed = |s: &str| s.replace(' ', "");
    assert!(squeezed(&text).contains(&squeezed(line)), "{text}");
    p.set_action(at, step(0), None);
    assert!(p.action(at, step(0)).unwrap().get("delay_ms").is_some());
    assert!(p.action(at, step(1)).is_none());
}

#[test]
fn tables_and_missing_sections_can_be_edited() {
    let dir = Folder::new("forms");
    std::fs::write(
        dir.0.join("profiles/other.toml"),
        "name = \"other\"\n\n[[pages]]\nid = \"a\"\nbuttons = [ { slot = 0, label = \"A\" }, { slot = 1 } ] # two\n\n[[pages]]\nid = \"b\"\n[[pages.buttons]]\nslot = 3\n[pages.buttons.action]\nkind = \"builtin.key.tap\"\nkey = \"A\"\n",
    )
    .unwrap();
    let mut p = Project::load(&dir.config()).unwrap();
    let at = p.profiles.iter().position(|f| f.name() == "other").unwrap();
    p.swap(at, PAGE, 0, 5);
    p.set_text(at, Control::Tile(PAGE, 1), "label", "B");
    p.set_text(at, Control::Tile(PAGE, 7), "label", "C");
    let b = PageRef { folder: false, index: 1 };
    let tap = ActionRef { control: Control::Tile(b, 3), key: "action", step: None };
    p.set_field(at, tap, "key", Some("B".into()));
    p.set_action(at, ActionRef { control: Control::Dial(1), key: "on_press", step: None }, Some(new_action("internal.sleep", &Defaults::default())));
    p.set_action(at, ActionRef { control: Control::Round(3), key: "action", step: None }, Some(new_action("internal.sleep", &Defaults::default())));
    p.set_led(at, 2, "#010203");
    let folder = p.add_page(at, true, "F");
    p.set_text(at, Control::Tile(folder, 0), "label", "inside");
    p.set_setting("device", "brightness", Some(4.into()));
    p.check().unwrap();
    p.save(false).unwrap();
    let store = loopdeck_runtime::ConfigStore::load(&dir.config()).unwrap();
    let saved = &store.profiles["other"];
    let labels: Vec<_> = saved.pages[0].buttons.iter().map(|b| (b.slot, b.label.as_str())).collect();
    assert_eq!(labels, [(5, "A"), (1, "B"), (7, "C")]);
    assert!(dir.read("profiles/other.toml").contains("] # two"));
    assert_eq!(saved.encoders[0].index, 1);
    assert!(saved.round_buttons.round3.is_some());
    assert_eq!((saved.leds.round1.as_str(), saved.leds.round2.as_str()), ("#FFFFFF", "#010203"));
    assert_eq!(saved.folders[0].buttons[0].label, "inside");
    assert_eq!(store.app.device.brightness, 4);
}

#[test]
fn basic_settings_keep_their_comments() {
    let dir = Folder::new("basic");
    let before = dir.read("config.toml");
    let mut p = Project::load(&dir.config()).unwrap();
    p.set_setting("device", "screensaver_timeout_sec", Some(60.into()));
    p.set_setting("device", "screensaver_mode", Some("life".into()));
    p.save(false).unwrap();
    let (gone, new) = changed_lines(&before, &dir.read("config.toml"));
    assert_eq!(gone.len(), 1, "{gone:?}");
    assert_eq!(new.len(), 2, "{new:?}");
    assert!(new[0].starts_with("screensaver_timeout_sec = 60 # 0 disables"), "{new:?}");
    let store = loopdeck_runtime::ConfigStore::load(&dir.config()).unwrap();
    assert_eq!(store.app.device.screensaver_mode, loopdeck_runtime::ScreensaverMode::Life);
}

#[test]
fn a_change_by_someone_else_is_not_overwritten() {
    let dir = Folder::new("conflict");
    let mut p = Project::load(&dir.config()).unwrap();
    let at = default_profile(&p);
    let path = dir.0.join("profiles/default.toml");
    let theirs = dir.read("profiles/default.toml") + "\n# theirs\n";
    std::fs::write(&path, &theirs).unwrap();
    p.set_led(at, 1, "#112233");
    assert_eq!(p.save(false), Err(SaveError::ChangedOnDisk(p.profiles[at].path.clone())));
    assert_eq!(dir.read("profiles/default.toml"), theirs);
    p.save(true).unwrap();
    assert!(dir.read("profiles/default.toml").contains("#112233"));
}

#[test]
fn invalid_settings_are_not_written() {
    let dir = Folder::new("invalid");
    let mut p = Project::load(&dir.config()).unwrap();
    let at = default_profile(&p);
    let before = dir.read("profiles/default.toml");
    p.set_text(at, Control::Tile(PAGE, 0), "bg", "#12");
    assert!(matches!(p.save(false), Err(SaveError::Other(_))));
    assert_eq!(dir.read("profiles/default.toml"), before);
    p.undo();
    p.remove_page(at, PageRef { folder: true, index: 0 });
    assert!(p.check().unwrap_err().contains("unknown folder"));
}

#[test]
fn typing_is_one_undo_step() {
    let dir = Folder::new("typing");
    let mut p = Project::load(&dir.config()).unwrap();
    let at = default_profile(&p);
    let tile = Control::Tile(PAGE, 0);
    for text in ["a", "ab", "abc"] {
        p.set_text(at, tile, "label", text);
    }
    p.end_step();
    p.set_text(at, tile, "label", "abcd");
    p.undo();
    assert_eq!(p.text(at, tile, "label"), "abc");
    p.undo();
    assert_eq!(p.text(at, tile, "label"), "播放/暫停");
    assert!(!p.can_undo());
}

#[test]
fn saving_keeps_the_swipes_of_a_page() {
    let dir = Folder::new("swipes");
    let path = dir.0.join("profiles/default.toml");
    let line = "on_swipe_left = { kind = \"internal.page.goto\", page = \"main\" } # by hand";
    let text = std::fs::read_to_string(&path).unwrap().replacen("[[pages]]", &format!("[[pages]]\n{line}"), 1);
    std::fs::write(&path, text).unwrap();

    let mut p = Project::load(&dir.config()).unwrap();
    let profile = default_profile(&p);
    p.set_page_title(profile, PAGE, "Renamed");
    p.save(false).unwrap();
    let saved = dir.read("profiles/default.toml");
    assert!(saved.contains("Renamed") && saved.contains(line), "{saved}");
}
