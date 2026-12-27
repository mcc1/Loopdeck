use super::*;
use crate::doc::tests::Folder;

fn open(name: &str) -> (Folder, MainWindow, Rc<RefCell<App>>) {
    i_slint_backend_testing::init_no_event_loop();
    let dir = Folder::new(name);
    let (ui, app) = window(&dir);
    (dir, ui, app)
}

fn window(dir: &Folder) -> (MainWindow, Rc<RefCell<App>>) {
    let ui = MainWindow::new().unwrap();
    crate::set_language(&ui, Lang::En);
    let app = App::new(&ui, Project::load(&dir.config()).unwrap(), Lang::En);
    (ui, app)
}

fn press(ui: &MainWindow, label: &str) {
    let found: Vec<_> = i_slint_backend_testing::ElementHandle::find_by_accessible_label(ui, label).collect();
    assert!(!found.is_empty(), "no {label}");
    found[0].invoke_accessible_default_action();
}

fn choose(ui: &MainWindow, group: &str, kind: &str) {
    let (state, logic) = (ui.global::<State>(), ui.global::<Logic>());
    let find = |list: ModelRc<SharedString>, name: &str| {
        list.iter().position(|x| x == name).unwrap_or_else(|| panic!("no {name}")) as i32
    };
    logic.invoke_choose_group(false, find(state.get_groups(), group));
    if state.get_kinds().row_data(state.get_kind() as usize).unwrap() != kind {
        logic.invoke_choose_kind(false, find(state.get_kinds(), kind));
    }
}

fn saved(dir: &Folder) -> loopdeck_runtime::ProfileConfig {
    loopdeck_runtime::ConfigStore::load(&dir.config()).unwrap().profiles["default"].clone()
}

#[test]
fn set_a_new_button_and_save() {
    let (dir, ui, _app) = open("ui_button");
    let (state, logic) = (ui.global::<State>(), ui.global::<Logic>());
    logic.invoke_choose_page(2);
    press(&ui, "Button, row 3 column 5");
    assert_eq!(state.get_slot(), 14);
    choose(&ui, "Programs and windows", "Start a program");
    assert_eq!(state.get_label(), "Start a program", "an empty tile gets a name");
    assert!(state.get_status_bad() && state.get_errors().row_data(0).unwrap() == "Needs a value.");
    press(&ui, "Save");
    assert!(saved(&dir).folders[0].buttons.iter().all(|b| b.slot != 14), "unfinished is not written");
    logic.invoke_field_text(0, "notepad.exe".into());
    logic.invoke_field_text(1, "-x \"a b\"".into());
    assert!(!state.get_status_bad(), "{}", state.get_status());
    assert!(ui.global::<State>().get_changed());
    press(&ui, "Save");
    assert!(!state.get_changed());
    let profile = saved(&dir);
    let tile = profile.folders[0].buttons.iter().find(|b| b.slot == 14).unwrap();
    let action = format!("{:?}", tile.action);
    assert!(action.contains("notepad.exe") && action.contains("\"a b\""), "{action}");
}

#[test]
fn every_kind_of_action_can_be_chosen() {
    let (_dir, ui, app) = open("ui_kinds");
    let (state, logic) = (ui.global::<State>(), ui.global::<Logic>());
    logic.invoke_choose_slot(0);
    for kind in catalog::KINDS.iter().filter(|k| catalog::offered(k, Place::Press)) {
        choose(&ui, catalog::GROUPS[kind.group].0, kind.label.0);
        assert_eq!(app.borrow().kind_id(app.borrow().at(false).unwrap()), Some(kind.id));
        let known = if kind.id == "plugin.action" { 1 } else { 0 };
        assert_eq!(state.get_fields().row_count(), kind.fields.len() + known, "{}", kind.id);
        assert_eq!(state.get_fields().row_count(), state.get_errors().row_count());
        press(&ui, "Undo");
    }
    assert!(!state.get_changed());
}

#[test]
fn both_directions_of_a_dial() {
    let (dir, ui, _app) = open("ui_dial");
    let (state, logic) = (ui.global::<State>(), ui.global::<Logic>());
    logic.invoke_choose_control(0);
    assert_eq!(state.get_triggers().row_count(), 2);
    logic.invoke_set_split(true);
    assert_eq!(state.get_triggers().row_count(), 3);
    logic.invoke_choose_trigger(1);
    assert_eq!(state.get_fields().row_data(0).unwrap().number, -2);
    press(&ui, "Save");
    let dial = saved(&dir).encoders[0].clone();
    assert!(dial.on_rotate.is_none() && dial.on_rotate_cw.is_some());
    assert!(format!("{:?}", dial.on_rotate_ccw).contains("-0.02"));
    logic.invoke_set_split(false);
    press(&ui, "Save");
    let dial = saved(&dir).encoders[0].clone();
    assert!(dial.on_rotate.is_some() && dial.on_rotate_cw.is_none() && dial.on_rotate_ccw.is_none());
    // An empty dial can be split before it has an action.
    press(&ui, "Clear");
    logic.invoke_set_split(true);
    assert_eq!(state.get_triggers().row_count(), 3);
    logic.invoke_choose_trigger(1);
    choose(&ui, "Mouse", "Scroll");
    assert_eq!(state.get_fields().row_data(0).unwrap().number, -1);
}

#[test]
fn recording_a_shortcut() {
    let (_dir, ui, app) = open("ui_record");
    let (state, logic) = (ui.global::<State>(), ui.global::<Logic>());
    logic.invoke_choose_slot(0);
    choose(&ui, "Keyboard", "Shortcut");
    let keys = |app: &App| catalog::strings(app.row_item(0)).join("+");
    let poll = |down: &'static [u16]| app.borrow_mut().poll_keys(move |vk| down.contains(&vk));
    logic.invoke_record(0);
    assert_eq!(state.get_recording(), 0);
    poll(&[0x20]); // the key that pressed the button is still down
    poll(&[]);
    poll(&[0x11]);
    poll(&[0x11, 0x10]);
    poll(&[0x11, 0x10, 0x53]);
    assert_eq!(keys(&app.borrow()), "Ctrl+Shift+S");
    assert_eq!(state.get_recording(), -1);
    logic.invoke_record(0);
    poll(&[]);
    poll(&[0x5B]);
    poll(&[]);
    assert_eq!(keys(&app.borrow()), "Win");
    logic.invoke_field_held(0, 1, true);
    assert_eq!(keys(&app.borrow()), "Shift+Win");
}

#[test]
fn steps_of_a_macro() {
    let (dir, ui, _app) = open("ui_macro");
    let (state, logic) = (ui.global::<State>(), ui.global::<Logic>());
    logic.invoke_choose_slot(0);
    choose(&ui, "Device and Loopdeck", "Several steps");
    assert_eq!(state.get_steps().row_count(), 1, "the former action is the first step");
    press(&ui, "Add a pause");
    logic.invoke_field_number(0, 350);
    press(&ui, "Move up");
    assert_eq!(state.get_steps().row_data(0).unwrap(), "Wait 350 ms");
    press(&ui, "Save");
    let profile = saved(&dir);
    let tile = profile.pages[0].buttons.iter().find(|b| b.slot == 0).unwrap();
    assert!(format!("{:?}", tile.action).contains("Delay { delay_ms: 350 }"));
}

#[test]
fn plugin_functions_come_from_the_profiles() {
    let (_dir, ui, app) = open("ui_plugin");
    let (state, logic) = (ui.global::<State>(), ui.global::<Logic>());
    logic.invoke_choose_slot(0);
    choose(&ui, "Plugins", "Plugin button");
    let plugins: Vec<_> = state.get_fields().row_data(0).unwrap().options.iter().collect();
    let clock = plugins.iter().position(|p| p == "clock").unwrap();
    logic.invoke_field_choice(0, clock as i32);
    let ready = state.get_fields().row_data(1).unwrap();
    assert_eq!(ready.label, "Ready-made");
    assert!(ready.options.row_count() > 1);
    logic.invoke_field_choice(1, 1);
    let ready = state.get_fields().row_data(1).unwrap();
    assert_eq!(ready.index, 1, "the chosen one is shown");
    assert!(!state.get_fields().row_data(2).unwrap().text.is_empty());
    let last = state.get_fields().row_count() as i32 - 1;
    logic.invoke_field_text(last, "{ a = ".into());
    assert_ne!(state.get_errors().row_data(last as usize).unwrap(), "");
    logic.invoke_field_text(last, "{ a = 1 }".into());
    assert_eq!(state.get_errors().row_data(last as usize).unwrap(), "");
    assert!(app.borrow().project.check().is_ok());
}

#[test]
fn basic_settings() {
    let (dir, ui, _app) = open("ui_basic");
    let (state, logic) = (ui.global::<State>(), ui.global::<Logic>());
    press(&ui, "Basic settings");
    assert!(state.get_errors().iter().all(|e| e.is_empty()));
    let row = |label: &str| state.get_fields().iter().position(|f| f.label == label).unwrap() as i32;
    assert!(state.get_fields().row_data(row("Speed of the animation") as usize).unwrap().disabled);
    logic.invoke_field_choice(row("Idle after"), 1);
    logic.invoke_field_choice(row("While idle"), 1);
    assert!(!state.get_fields().row_data(row("Speed of the animation") as usize).unwrap().disabled);
    logic.invoke_field_checked(row("Follow the program in front"), false);
    press(&ui, "Save");
    let app = loopdeck_runtime::ConfigStore::load(&dir.config()).unwrap().app;
    assert_eq!(app.device.screensaver_timeout_sec, 60);
    assert_eq!(app.device.screensaver_mode, loopdeck_runtime::ScreensaverMode::Starfield);
    assert!(!app.runtime.follow_active_app);
    press(&ui, "Back to the buttons");
    assert_eq!(state.get_panel(), Panel::Page);
    press(&ui, "Undo");
    assert_eq!(state.get_panel(), Panel::Basic, "undo shows what it changed");
}

#[test]
fn programs_that_open_a_profile() {
    let (dir, ui, app) = open("ui_programs");
    let state = ui.global::<State>();
    let at = |name: &str| app.borrow().project.profiles.iter().position(|p| p.name() == name).unwrap();
    let mixer = at("plugin-mixer");
    ui.global::<Logic>().invoke_choose_profile(mixer as i32);
    assert!(state.get_profile_note().starts_with("Opened by a button"));
    press(&ui, "Programs that open this profile");
    assert!(state.get_programs_open());
    app.borrow_mut().add_program("Spotify.exe");
    app.borrow_mut().add_program("Code.exe");
    assert!(state.get_programs_note().starts_with("Code.exe opened"), "{}", state.get_programs_note());
    assert_eq!(state.get_programs().iter().collect::<Vec<_>>(), ["Spotify.exe", "Code.exe"]);
    press(&ui, "Remove Spotify.exe");
    assert_eq!(state.get_programs().row_count(), 1);
    press(&ui, "Close");
    assert!(state.get_profile_note().contains("Code.exe"));
    press(&ui, "Save");
    let store = loopdeck_runtime::ConfigStore::load(&dir.config()).unwrap();
    assert_eq!(store.find_profile_for_process("code.exe"), Some("plugin-mixer"));
}

#[test]
fn a_time_written_by_hand_stays() {
    let (dir, ui, app) = open("ui_time");
    let text = std::fs::read_to_string(dir.config()).unwrap();
    let text: String = text
        .lines()
        .filter(|l| !l.starts_with("screensaver_timeout_sec"))
        .map(|l| if l.trim() == "[device]" { "[device]\nscreensaver_timeout_sec = 45\n".into() } else { format!("{l}\n") })
        .collect();
    std::fs::write(dir.config(), text).unwrap();
    drop((ui, app));
    let (ui, _app) = window(&dir);
    press(&ui, "Basic settings");
    let state = ui.global::<State>();
    let row = state.get_fields().iter().position(|f| f.label == "Idle after").unwrap();
    let field = state.get_fields().row_data(row).unwrap();
    assert_eq!(field.options.row_data(field.index as usize).unwrap(), "45 s");
    assert!(!state.get_changed());
}

#[test]
fn closing_asks_about_unsaved_changes() {
    let (dir, ui, app) = open("ui_close");
    let (state, logic) = (ui.global::<State>(), ui.global::<Logic>());
    assert!(app.borrow_mut().close());
    logic.invoke_choose_slot(0);
    logic.invoke_edit_text("label".into(), "X".into());
    assert!(!app.borrow_mut().close());
    assert_ne!(state.get_dialog().title, "");
    assert!(!app.borrow_mut().answer(0));
    assert_eq!(state.get_dialog().title, "");
    let path = dir.0.join("profiles/default.toml");
    std::fs::write(&path, dir.read("profiles/default.toml") + "# theirs\n").unwrap();
    assert!(!app.borrow_mut().close());
    assert!(!app.borrow_mut().answer(1), "someone else changed the file");
    assert!(state.get_dialog().title.contains("changed elsewhere"));
    assert!(app.borrow_mut().answer(1), "saved anyway, so it closes");
    assert_eq!(saved(&dir).pages[0].buttons.iter().find(|b| b.slot == 0).unwrap().label, "X");
}

#[test]
fn mouse_and_keyboard() {
    use i_slint_backend_testing::ElementRoot;
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    let (_dir, ui, app) = open("ui_input");
    ui.window().set_size(slint::LogicalSize::new(1240.0, 720.0));
    ui.show().unwrap();
    let state = ui.global::<State>();
    let centre = |label: &str| {
        let tile = ui
            .root_element()
            .query_descendants()
            .match_predicate({
                let label = label.to_owned();
                move |e| e.accessible_label().is_some_and(|l| l.starts_with(&label))
            })
            .find_first()
            .unwrap();
        let (at, size) = (tile.absolute_position(), tile.size());
        slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
    };
    let send = |event| ui.window().dispatch_event(event);
    let button = PointerEventButton::Left;
    let key = |text: SharedString| {
        send(WindowEvent::KeyPressed { text: text.clone() });
        send(WindowEvent::KeyReleased { text });
    };
    let label = |slot: u8| {
        let app = app.borrow();
        app.view.pages[0].buttons.iter().find(|b| b.slot == slot).map(|b| b.label.clone())
    };
    let (first, seventh) = (label(0).unwrap(), label(6).unwrap());

    let from = centre("Button, row 1 column 1");
    let to = centre("Button, row 2 column 2");
    send(WindowEvent::PointerMoved { position: from });
    send(WindowEvent::PointerPressed { position: from, button });
    send(WindowEvent::PointerReleased { position: from, button });
    assert_eq!(state.get_slot(), 0, "a click selects");
    assert!(!state.get_changed());
    send(WindowEvent::PointerPressed { position: from, button });
    send(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(from.x + 30.0, from.y) });
    send(WindowEvent::PointerMoved { position: to });
    send(WindowEvent::PointerReleased { position: to, button });
    assert_eq!((label(0).unwrap(), label(6).unwrap()), (seventh.clone(), first.clone()), "a drag exchanges");
    assert_eq!(state.get_slot(), 6);
    // Dropped outside of the tiles: nothing happens.
    send(WindowEvent::PointerPressed { position: to, button });
    send(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(5.0, 5.0) });
    send(WindowEvent::PointerReleased { position: slint::LogicalPosition::new(5.0, 5.0), button });
    assert_eq!(label(6).unwrap(), first);

    key(Key::UpArrow.into());
    key(Key::RightArrow.into());
    assert_eq!(state.get_slot(), 2);
    key(Key::Delete.into());
    assert_eq!(label(2), None);
    send(WindowEvent::KeyPressed { text: Key::Control.into() });
    key("z".into());
    assert!(label(2).is_some(), "Ctrl+Z");
    key("s".into());
    send(WindowEvent::KeyReleased { text: Key::Control.into() });
    assert!(!state.get_changed(), "Ctrl+S");
}
