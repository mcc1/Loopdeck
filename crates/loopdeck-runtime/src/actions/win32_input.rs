//! Win32 `SendInput` wrappers for keyboard shortcuts, Unicode text, mouse clicks, and wheel events.

const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;

/// One step of typing a string: a UTF-16 unit sent as `KEYEVENTF_UNICODE`, or a real key tap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum TextStep {
    Unit(u16),
    Key(u16),
}

/// Converts text into typing steps. `\n` becomes an Enter tap, `\t` a Tab tap, `\r` is dropped
/// (many apps ignore newline/tab sent as Unicode events).
pub(crate) fn text_input_plan(text: &str) -> Vec<TextStep> {
    let mut plan = Vec::with_capacity(text.len());
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        match ch {
            '\r' => {}
            '\n' => plan.push(TextStep::Key(VK_RETURN)),
            '\t' => plan.push(TextStep::Key(VK_TAB)),
            other => plan.extend(other.encode_utf16(&mut buf).iter().map(|&u| TextStep::Unit(u))),
        }
    }
    plan
}

/// Mouse buttons accepted by `builtin.mouse.click`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButtonKind {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

/// Parses a `builtin.mouse.click` button name (case-insensitive); `None` if unsupported.
pub fn parse_mouse_button(name: &str) -> Option<MouseButtonKind> {
    match name.trim().to_ascii_lowercase().as_str() {
        "left" | "lmb" => Some(MouseButtonKind::Left),
        "right" | "rmb" => Some(MouseButtonKind::Right),
        "middle" | "mmb" => Some(MouseButtonKind::Middle),
        "x1" | "back" => Some(MouseButtonKind::X1),
        "x2" | "forward" => Some(MouseButtonKind::X2),
        _ => None,
    }
}

/// One low-level input event. Plans are built by pure functions (testable without touching the
/// desktop) and dispatched together by a single `SendInput` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum InputOp {
    KeyDown(u16),
    KeyUp(u16),
    MouseButton { button: MouseButtonKind, down: bool },
    Wheel { delta: i32, horizontal: bool },
    MoveRel { dx: i32, dy: i32 },
}

fn wrap_with_modifiers(mods: &[u16], body: Vec<InputOp>) -> Vec<InputOp> {
    let mut ops = Vec::with_capacity(body.len() + mods.len() * 2);
    ops.extend(mods.iter().map(|&vk| InputOp::KeyDown(vk)));
    ops.extend(body);
    ops.extend(mods.iter().rev().map(|&vk| InputOp::KeyUp(vk)));
    ops
}

/// `count` down/up pairs of `button`, with `mods` held around the whole sequence.
pub(crate) fn mouse_click_plan(button: MouseButtonKind, count: u8, mods: &[u16]) -> Vec<InputOp> {
    let mut body = Vec::with_capacity(count as usize * 2);
    for _ in 0..count {
        body.push(InputOp::MouseButton { button, down: true });
        body.push(InputOp::MouseButton { button, down: false });
    }
    wrap_with_modifiers(mods, body)
}

/// One wheel event with `mods` held around it. A zero delta produces no events.
pub(crate) fn mouse_wheel_plan(delta: i32, horizontal: bool, mods: &[u16]) -> Vec<InputOp> {
    if delta == 0 {
        return Vec::new();
    }
    wrap_with_modifiers(mods, vec![InputOp::Wheel { delta, horizontal }])
}

/// One relative pointer move. A zero move produces no events.
pub(crate) fn mouse_move_plan(dx: i32, dy: i32) -> Vec<InputOp> {
    if dx == 0 && dy == 0 {
        return Vec::new();
    }
    vec![InputOp::MoveRel { dx, dy }]
}

#[cfg(windows)]
mod imp {
    use std::mem::size_of;

    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_HWHEEL,
        MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
        MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
        MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
    };

    use super::super::keys::is_extended_vk;
    use super::{text_input_plan, InputOp, MouseButtonKind, TextStep};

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

    fn mouse_input(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn key_event(vk: u16, up: bool) -> INPUT {
        let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
        if is_extended_vk(vk) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        key_input(vk, flags, 0)
    }

    fn op_to_input(op: InputOp) -> INPUT {
        match op {
            InputOp::KeyDown(vk) => key_event(vk, false),
            InputOp::KeyUp(vk) => key_event(vk, true),
            InputOp::MouseButton { button, down } => {
                let (flag, data) = match (button, down) {
                    (MouseButtonKind::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (MouseButtonKind::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (MouseButtonKind::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (MouseButtonKind::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (MouseButtonKind::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (MouseButtonKind::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (MouseButtonKind::X1, true) => (MOUSEEVENTF_XDOWN, 1),
                    (MouseButtonKind::X1, false) => (MOUSEEVENTF_XUP, 1),
                    (MouseButtonKind::X2, true) => (MOUSEEVENTF_XDOWN, 2),
                    (MouseButtonKind::X2, false) => (MOUSEEVENTF_XUP, 2),
                };
                mouse_input(flag, 0, 0, data)
            }
            InputOp::Wheel { delta, horizontal } => mouse_input(
                if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL },
                0,
                0,
                delta as u32,
            ),
            InputOp::MoveRel { dx, dy } => mouse_input(MOUSEEVENTF_MOVE, dx, dy, 0),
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

    pub fn send_ops(ops: &[InputOp]) -> Result<(), String> {
        let inputs: Vec<INPUT> = ops.iter().copied().map(op_to_input).collect();
        dispatch(&inputs)
    }

    pub fn send_key_tap(vk: u16) -> Result<(), String> {
        dispatch(&[key_event(vk, false), key_event(vk, true)])
    }

    pub fn send_shortcut(vks: &[u16]) -> Result<(), String> {
        let mut inputs = Vec::with_capacity(vks.len() * 2);
        inputs.extend(vks.iter().map(|&vk| key_event(vk, false)));
        inputs.extend(vks.iter().rev().map(|&vk| key_event(vk, true)));
        dispatch(&inputs)
    }

    pub fn send_unicode_text(text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        let plan = text_input_plan(text);
        let mut inputs = Vec::with_capacity(plan.len() * 2);
        for step in plan {
            match step {
                TextStep::Unit(unit) => {
                    inputs.push(key_input(0, KEYEVENTF_UNICODE, unit));
                    inputs.push(key_input(0, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, unit));
                }
                TextStep::Key(vk) => {
                    inputs.push(key_input(vk, KEYBD_EVENT_FLAGS(0), 0));
                    inputs.push(key_input(vk, KEYEVENTF_KEYUP, 0));
                }
            }
        }
        dispatch(&inputs)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::InputOp;

    const UNSUPPORTED: &str = "Win32 SendInput is only available on Windows";

    pub fn send_ops(_ops: &[InputOp]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }

    pub fn send_key_tap(_vk: u16) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }

    pub fn send_shortcut(_vks: &[u16]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }

    pub fn send_unicode_text(_text: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
}

pub use imp::{send_key_tap, send_shortcut, send_unicode_text};

/// Presses `vk` and leaves it down (pair with [`send_key_up`]).
pub fn send_key_down(vk: u16) -> Result<(), String> {
    imp::send_ops(&[InputOp::KeyDown(vk)])
}

/// Releases `vk`.
pub fn send_key_up(vk: u16) -> Result<(), String> {
    imp::send_ops(&[InputOp::KeyUp(vk)])
}

/// Clicks `button` `count` times with the modifier keys `mods` held.
pub fn send_mouse_click(button: &str, count: u8, mods: &[u16]) -> Result<(), String> {
    let kind = parse_mouse_button(button)
        .ok_or_else(|| format!("unsupported mouse button: {}", button.trim()))?;
    imp::send_ops(&mouse_click_plan(kind, count, mods))
}

/// Sends one wheel event (vertical, or horizontal when `horizontal`) with `mods` held.
pub fn send_mouse_wheel(delta: i32, horizontal: bool, mods: &[u16]) -> Result<(), String> {
    imp::send_ops(&mouse_wheel_plan(delta, horizontal, mods))
}

/// Moves the pointer by `(dx, dy)` pixels relative to its current position.
pub fn send_mouse_move(dx: i32, dy: i32) -> Result<(), String> {
    imp::send_ops(&mouse_move_plan(dx, dy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_plan_maps_newline_and_tab_to_key_taps() {
        assert_eq!(
            text_input_plan("a\r\n\tb"),
            vec![
                TextStep::Unit('a' as u16),
                TextStep::Key(VK_RETURN),
                TextStep::Key(VK_TAB),
                TextStep::Unit('b' as u16),
            ]
        );
    }

    #[test]
    fn text_plan_splits_astral_chars_into_surrogates() {
        let plan = text_input_plan("\u{1F600}");
        assert_eq!(plan, vec![TextStep::Unit(0xD83D), TextStep::Unit(0xDE00)]);
        assert!(text_input_plan("\r").is_empty());
    }

    #[test]
    fn click_plan_repeats_and_wraps_modifiers_in_reverse_release_order() {
        use InputOp::*;
        let l = |down| MouseButton { button: MouseButtonKind::Left, down };
        assert_eq!(
            mouse_click_plan(MouseButtonKind::Left, 2, &[0x11, 0x10]),
            vec![
                KeyDown(0x11),
                KeyDown(0x10),
                l(true),
                l(false),
                l(true),
                l(false),
                KeyUp(0x10),
                KeyUp(0x11),
            ]
        );
        assert_eq!(mouse_click_plan(MouseButtonKind::Left, 1, &[]).len(), 2);
    }

    #[test]
    fn wheel_and_move_plans() {
        use InputOp::*;
        assert!(mouse_wheel_plan(0, false, &[0x11]).is_empty());
        assert_eq!(
            mouse_wheel_plan(-120, true, &[0x11]),
            vec![KeyDown(0x11), Wheel { delta: -120, horizontal: true }, KeyUp(0x11)]
        );
        assert_eq!(
            mouse_wheel_plan(120, false, &[]),
            vec![Wheel { delta: 120, horizontal: false }]
        );
        assert!(mouse_move_plan(0, 0).is_empty());
        assert_eq!(mouse_move_plan(-5, 7), vec![MoveRel { dx: -5, dy: 7 }]);
    }

    #[test]
    fn parses_mouse_button_names() {
        assert_eq!(parse_mouse_button(" Left "), Some(MouseButtonKind::Left));
        assert_eq!(parse_mouse_button("forward"), Some(MouseButtonKind::X2));
        assert_eq!(parse_mouse_button("wheel"), None);
    }
}
