//! A window to set what the buttons and dials do, instead of editing the profile files.
#![windows_subsystem = "windows"]

mod app;
mod catalog;
mod doc;
mod win;

use std::path::PathBuf;

use catalog::{Lang, T};

slint::include_modules!();

/// Next to the program as installed: `bin\loopdeck-settings.exe` and `config\config.toml`.
fn default_config() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().and_then(|bin| bin.parent()).unwrap_or(&exe).join("config").join("config.toml")
}

fn set_language(ui: &MainWindow, lang: Lang) {
    let theme = ui.global::<Theme>();
    if lang == Lang::Zh {
        let _ = slint::select_bundled_translation("zh_TW");
        theme.set_font("Microsoft JhengHei UI".into());
        theme.set_body(15.0);
        theme.set_small(13.0);
    } else {
        let _ = slint::select_bundled_translation("");
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let mut config = default_config();
    let mut lang = win::language();
    #[cfg(feature = "screenshot")]
    let mut shot = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match (arg.to_str(), args.next()) {
            (Some("--config"), Some(path)) => config = path.into(),
            (Some("--lang"), Some(name)) => lang = if name == "zh" { Lang::Zh } else { Lang::En },
            #[cfg(feature = "screenshot")]
            (Some("--shot"), Some(text)) => shot.push(text.to_string_lossy().into_owned()),
            _ => {}
        }
    }
    let project = match doc::Project::load(&config) {
        Ok(project) => project,
        Err(problem) => {
            let title = T("Loopdeck settings", "Loopdeck 設定").get(lang);
            let text = T("The settings cannot be read:", "無法讀取設定檔:").get(lang);
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title(title)
                .set_description(format!("{text}\n\n{problem}"))
                .show();
            return Ok(());
        }
    };
    if !win::claim(&config) {
        return Ok(());
    }
    let ui = MainWindow::new()?;
    set_language(&ui, lang);
    let _app = app::App::new(&ui, project, lang);
    let mark = slint::Timer::default();
    let marked = std::cell::Cell::new(false);
    mark.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(200), move || {
        if !marked.get() {
            marked.set(win::mark_window(&config));
        }
    });
    #[cfg(feature = "screenshot")]
    app::shots(&ui, shot);
    ui.run()
}
