//! Action executor trait and Windows system implementation.

pub mod keys;
pub mod text_ops;
pub mod win32_audio;
pub mod win32_clipboard;
pub mod win32_input;
pub mod win32_sys;
pub mod win32_window;

use std::thread;
use std::time::Duration;

use crate::config::{ActionSpec, MacroStep, MAX_KEY_HOLD_MS};

pub use win32_window::{foreground_process_name, window_process_names};

const MAX_MACRO_DEPTH: usize = 8;

/// Side-effect executor invoked by the daemon worker thread.
pub trait ActionExecutor: Send + Sync {
    fn execute(
        &self,
        action: &ActionSpec,
        clicks: i32,
        foreground_app: Option<&str>,
    ) -> Result<(), String>;
}

/// Default Windows action executor backed by `SendInput`, WASAPI COM, and `std::process::Command`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemActionExecutor;

impl ActionExecutor for SystemActionExecutor {
    fn execute(
        &self,
        action: &ActionSpec,
        clicks: i32,
        foreground_app: Option<&str>,
    ) -> Result<(), String> {
        execute_inner(action, clicks, foreground_app, 0)
    }
}

fn execute_inner(
    action: &ActionSpec,
    clicks: i32,
    foreground_app: Option<&str>,
    depth: usize,
) -> Result<(), String> {
    if depth >= MAX_MACRO_DEPTH {
        return Err(format!("macro recursion limit ({MAX_MACRO_DEPTH}) exceeded"));
    }

    let repeat = clicks.abs().max(1);
    match action {
        ActionSpec::KeyShortcut { keys } => {
            let mut vks = Vec::with_capacity(keys.len());
            for name in keys {
                let vk = keys::virtual_key_from_name(name)
                    .ok_or_else(|| format!("unknown key in shortcut: '{name}'"))?;
                vks.push(vk);
            }
            for _ in 0..repeat {
                win32_input::send_shortcut(&vks)?;
            }
            Ok(())
        }
        ActionSpec::KeyTap { key } => {
            let vk = keys::virtual_key_from_name(key)
                .ok_or_else(|| format!("unknown key in tap: '{key}'"))?;
            for _ in 0..repeat {
                win32_input::send_key_tap(vk)?;
            }
            Ok(())
        }
        ActionSpec::KeyHold { key, duration_ms } => {
            let vk = keys::virtual_key_from_name(key)
                .ok_or_else(|| format!("unknown key in hold: '{key}'"))?;
            // Runs on the daemon's action worker thread, like macro `delay_ms` steps.
            let hold = Duration::from_millis((*duration_ms).min(MAX_KEY_HOLD_MS));
            for _ in 0..repeat {
                win32_input::send_key_down(vk)?;
                thread::sleep(hold);
                win32_input::send_key_up(vk)?;
            }
            Ok(())
        }
        ActionSpec::KeyText {
            text,
            via_clipboard,
        } => {
            let expanded = text_ops::expand_text_variables(text, &win32_sys::local_time()?);
            for _ in 0..repeat {
                if *via_clipboard {
                    paste_via_clipboard(&expanded)?;
                } else {
                    win32_input::send_unicode_text(&expanded)?;
                }
            }
            Ok(())
        }
        ActionSpec::MouseClick {
            button,
            count,
            modifiers,
        } => {
            let mods = keys::parse_modifiers(modifiers)?;
            for _ in 0..repeat {
                win32_input::send_mouse_click(button, (*count).clamp(1, 3), &mods)?;
            }
            Ok(())
        }
        ActionSpec::MouseWheel {
            delta,
            horizontal,
            modifiers,
        } => {
            let mods = keys::parse_modifiers(modifiers)?;
            let total = delta.saturating_mul(clicks);
            win32_input::send_mouse_wheel(total, *horizontal, &mods)
        }
        ActionSpec::MouseMove { dx, dy } => {
            win32_input::send_mouse_move(dx.saturating_mul(clicks), dy.saturating_mul(clicks))
        }
        ActionSpec::ClipboardTransform { op } => match op {
            text_ops::ClipboardOp::Clear => win32_clipboard::clear(),
            _ => {
                let (current, private) = win32_clipboard::get_text()?;
                let current = current.ok_or_else(|| "clipboard does not contain text".to_owned())?;
                win32_clipboard::set_text(&text_ops::transform_text(*op, &current), private)
            }
        },
        ActionSpec::AudioVolumeStep { step } => {
            let delta = step * (clicks as f32);
            win32_audio::step_master_volume(delta)
        }
        ActionSpec::AudioToggleMute => win32_audio::toggle_master_mute(),
        ActionSpec::AudioInputVolumeStep { delta } => {
            win32_audio::step_input_volume(delta * (clicks as f32))
        }
        ActionSpec::AudioInputToggleMute => win32_audio::toggle_input_mute(),
        ActionSpec::AudioPlaySound { path } => win32_audio::play_sound(path.trim()),
        ActionSpec::AudioAppVolumeStep { process, step } => {
            let Some(target) = process.as_deref().or(foreground_app) else {
                return Ok(());
            };
            let delta = step * (clicks as f32);
            win32_audio::step_app_volume(target, delta)
        }
        ActionSpec::AudioAppMute { process } => {
            let Some(target) = process.as_deref().or(foreground_app) else {
                return Ok(());
            };
            win32_audio::toggle_app_mute(target)
        }
        ActionSpec::SysLaunch {
            program,
            args,
            cwd,
            activate_if_running,
        } => {
            if *activate_if_running
                && win32_window::focus_if_running(win32_window::exe_basename(program))?
            {
                return Ok(());
            }
            win32_sys::launch_program(program, args, cwd.as_deref())
        }
        ActionSpec::SysOpenUrl { url } => win32_sys::open_url(url),
        ActionSpec::SysOpenPath { path } => win32_sys::open_path(path),
        ActionSpec::SysOpenUri { uri } => win32_sys::open_uri(uri),
        ActionSpec::SysLockWorkstation => win32_sys::lock_workstation(),
        ActionSpec::SysFocusWindow {
            process,
            title_contains,
        } => win32_window::focus_window(process, title_contains.as_deref().unwrap_or("")),
        ActionSpec::Macro { steps } => {
            for _ in 0..repeat {
                for step in steps {
                    match step {
                        MacroStep::Delay { delay_ms } => {
                            thread::sleep(Duration::from_millis(*delay_ms));
                        }
                        MacroStep::Action(nested) => {
                            execute_inner(nested, 1, foreground_app, depth + 1)?;
                        }
                    }
                }
            }
            Ok(())
        }
        // Internal state transitions are handled synchronously by `RuntimeState`,
        // and plugin actions/adjustments are routed over `loopdeck-ipc`.
        ActionSpec::InternalPageNext
        | ActionSpec::InternalPagePrev
        | ActionSpec::InternalPageGoto { .. }
        | ActionSpec::InternalFolderOpen { .. }
        | ActionSpec::InternalFolderBack
        | ActionSpec::InternalProfileSwitch { .. }
        | ActionSpec::InternalProfileStep { .. }
        | ActionSpec::InternalProfileToggleLock
        | ActionSpec::InternalBrightnessStep { .. }
        | ActionSpec::InternalSleep
        | ActionSpec::InternalFollowAppToggle
        | ActionSpec::InternalFollowAppSet { .. }
        | ActionSpec::InternalPluginRestart { .. }
        | ActionSpec::PluginAction { .. }
        | ActionSpec::PluginAdjustment { .. } => Ok(()),
    }
}

/// Pastes `text` with Ctrl+V: sets the clipboard, sends the shortcut, waits briefly for the target
/// app to read it, then restores the previous clipboard text (or clears it when the clipboard had
/// no text; non-text formats cannot be restored). The pasted text is
/// only passing through, so it is marked private; the restored one keeps the mark it had.
fn paste_via_clipboard(text: &str) -> Result<(), String> {
    const PASTE_SETTLE: Duration = Duration::from_millis(250);
    let previous = win32_clipboard::get_text().unwrap_or((None, false));
    win32_clipboard::set_text(text, true)?;
    let ctrl = keys::virtual_key_from_name("ctrl").expect("ctrl is a known key");
    let v = keys::virtual_key_from_name("v").expect("v is a known key");
    let pasted = win32_input::send_shortcut(&[ctrl, v]);
    thread::sleep(PASTE_SETTLE);
    let restored = match previous {
        (Some(prev), private) => win32_clipboard::set_text(&prev, private),
        (None, _) => win32_clipboard::clear(),
    };
    pasted?;
    restored
}
