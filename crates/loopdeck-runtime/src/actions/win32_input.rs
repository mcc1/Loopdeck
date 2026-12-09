//! Win32 `SendInput` wrappers for keyboard shortcuts, Unicode text, mouse clicks, and wheel events.

#[cfg(windows)]
mod imp {
    use std::mem::size_of;

    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
        VIRTUAL_KEY,
    };

    use super::super::keys::is_extended_vk;

    fn key_input(vk: u16, flags: KEYBD_EVENT_FLAGS, scan: u16) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn dispatch(inputs: &[INPUT]) -> Result<(), String> {
        if inputs.is_empty() {
            return Ok(());
        }
        let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            return Err(format!(
                "SendInput sent {sent} of {} events (blocked by UIPI or desktop state)",
                inputs.len()
            ));
        }
        Ok(())
    }

    pub fn send_key_tap(vk: u16) -> Result<(), String> {
        let mut down_flags = KEYBD_EVENT_FLAGS(0);
        let mut up_flags = KEYEVENTF_KEYUP;
        if is_extended_vk(vk) {
            down_flags |= KEYEVENTF_EXTENDEDKEY;
            up_flags |= KEYEVENTF_EXTENDEDKEY;
        }
        dispatch(&[key_input(vk, down_flags, 0), key_input(vk, up_flags, 0)])
    }

    pub fn send_shortcut(vks: &[u16]) -> Result<(), String> {
        if vks.is_empty() {
            return Ok(());
        }
        let mut inputs = Vec::with_capacity(vks.len() * 2);
        for &vk in vks {
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if is_extended_vk(vk) {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            inputs.push(key_input(vk, flags, 0));
        }
        for &vk in vks.iter().rev() {
            let mut flags = KEYEVENTF_KEYUP;
            if is_extended_vk(vk) {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            inputs.push(key_input(vk, flags, 0));
        }
        dispatch(&inputs)
    }

    pub fn send_unicode_text(text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let mut inputs = Vec::with_capacity(utf16.len() * 2);
        for unit in utf16 {
            inputs.push(key_input(0, KEYEVENTF_UNICODE, unit));
            inputs.push(key_input(0, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, unit));
        }
        dispatch(&inputs)
    }

    pub fn send_mouse_click(button: &str) -> Result<(), String> {
        let (down_flag, up_flag, mouse_data) = match button.trim().to_ascii_lowercase().as_str() {
            "left" | "lmb" => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
            "right" | "rmb" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
            "middle" | "mmb" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
            "x1" | "back" => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, 1),
            "x2" | "forward" => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, 2),
            other => return Err(format!("unsupported mouse button: {other}")),
        };

        let make = |dw_flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: mouse_data,
                    dwFlags: dw_flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        dispatch(&[make(down_flag), make(up_flag)])
    }

    pub fn send_mouse_wheel(delta: i32) -> Result<(), String> {
        if delta == 0 {
            return Ok(());
        }
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        dispatch(&[input])
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn send_key_tap(_vk: u16) -> Result<(), String> {
        Err("Win32 SendInput is only available on Windows".to_owned())
    }

    pub fn send_shortcut(_vks: &[u16]) -> Result<(), String> {
        Err("Win32 SendInput is only available on Windows".to_owned())
    }

    pub fn send_unicode_text(_text: &str) -> Result<(), String> {
        Err("Win32 SendInput is only available on Windows".to_owned())
    }

    pub fn send_mouse_click(_button: &str) -> Result<(), String> {
        Err("Win32 SendInput is only available on Windows".to_owned())
    }

    pub fn send_mouse_wheel(_notches: i32) -> Result<(), String> {
        Err("Win32 SendInput is only available on Windows".to_owned())
    }
}

pub use imp::{send_key_tap, send_mouse_click, send_mouse_wheel, send_shortcut, send_unicode_text};
