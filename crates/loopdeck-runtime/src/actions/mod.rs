//! Action executor trait and Windows system implementation.

pub mod keys;
pub mod win32_audio;
pub mod win32_input;
pub mod win32_sys;
pub mod win32_window;

use std::thread;
use std::time::Duration;

use crate::config::{ActionSpec, MacroStep};

pub use win32_window::foreground_process_name;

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
        ActionSpec::KeyText { text } => {
            for _ in 0..repeat {
                win32_input::send_unicode_text(text)?;
            }
            Ok(())
        }
        ActionSpec::MouseClick { button } => {
            for _ in 0..repeat {
                win32_input::send_mouse_click(button)?;
            }
            Ok(())
        }
        ActionSpec::MouseWheel { delta } => {
            let total = delta.saturating_mul(clicks);
            win32_input::send_mouse_wheel(total)
        }
        ActionSpec::AudioVolumeStep { step } => {
            let delta = step * (clicks as f32);
            win32_audio::step_master_volume(delta)
        }
        ActionSpec::AudioToggleMute => win32_audio::toggle_master_mute(),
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
        ActionSpec::SysLaunch { program, args, cwd } => {
            win32_sys::launch_program(program, args, cwd.as_deref())
        }
        ActionSpec::SysOpenUrl { url } => win32_sys::open_url(url),
        ActionSpec::SysOpenPath { path } => win32_sys::open_path(path),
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
        | ActionSpec::InternalProfileToggleLock
        | ActionSpec::InternalBrightnessStep { .. }
        | ActionSpec::InternalSleep
        | ActionSpec::PluginAction { .. }
        | ActionSpec::PluginAdjustment { .. } => Ok(()),
    }
}
