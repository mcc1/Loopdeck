//! Virtual-key code lookup table for human-readable key names in TOML configs.

/// Maps a key name (case-insensitive) to a Win32 Virtual-Key (`VK_*`) code.
///
/// Supports modifiers (`Ctrl`/`Control`, `Alt`, `Shift`, `Win`/`Meta`), letters `A..Z`,
/// digits `0..9`, function keys `F1..F24`, navigation/editing keys, media/volume keys,
/// and common US keyboard punctuation.
pub fn virtual_key_from_name(name: &str) -> Option<u16> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Single ASCII character shortcuts
    if trimmed.len() == 1 {
        let ch = trimmed.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase() as u16);
        }
        if ch.is_ascii_digit() {
            return Some(ch as u16);
        }
        return match ch {
            '-' => Some(0xBD), // VK_OEM_MINUS
            '=' => Some(0xBB), // VK_OEM_PLUS
            '[' => Some(0xDB), // VK_OEM_4
            ']' => Some(0xDD), // VK_OEM_6
            '\\' => Some(0xDC), // VK_OEM_5
            ';' => Some(0xBA), // VK_OEM_1
            '\'' => Some(0xDE), // VK_OEM_7
            ',' => Some(0xBC), // VK_OEM_COMMA
            '.' => Some(0xBE), // VK_OEM_PERIOD
            '/' => Some(0xBF), // VK_OEM_2
            '`' => Some(0xC0), // VK_OEM_3
            ' ' => Some(0x20), // VK_SPACE
            _ => None,
        };
    }

    let upper = trimmed.to_ascii_uppercase();

    // F1..F24
    if let Some(rest) = upper.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u16>() {
            if (1..=24).contains(&n) {
                return Some(0x6F + n); // F1 = 0x70
            }
        }
    }

    match upper.as_str() {
        // Modifiers
        "CTRL" | "CONTROL" | "LCTRL" => Some(0x11), // VK_CONTROL
        "RCTRL" | "RCONTROL" => Some(0xA3),         // VK_RCONTROL
        "SHIFT" | "LSHIFT" => Some(0x10),           // VK_SHIFT
        "RSHIFT" => Some(0xA1),                     // VK_RSHIFT
        "ALT" | "LALT" | "MENU" => Some(0x12),      // VK_MENU
        "RALT" | "RMENU" => Some(0xA5),             // VK_RMENU
        "WIN" | "LWIN" | "META" | "SUPER" | "CMD" => Some(0x5B), // VK_LWIN
        "RWIN" => Some(0x5C),                       // VK_RWIN

        // Editing & Navigation
        "BACKSPACE" | "BS" => Some(0x08),
        "TAB" => Some(0x09),
        "ENTER" | "RETURN" => Some(0x0D),
        "PAUSE" => Some(0x13),
        "CAPSLOCK" => Some(0x14),
        "ESC" | "ESCAPE" => Some(0x1B),
        "SPACE" | "SPACEBAR" => Some(0x20),
        "PAGEUP" | "PGUP" => Some(0x21),
        "PAGEDOWN" | "PGDN" => Some(0x22),
        "END" => Some(0x23),
        "HOME" => Some(0x24),
        "LEFT" => Some(0x25),
        "UP" => Some(0x26),
        "RIGHT" => Some(0x27),
        "DOWN" => Some(0x28),
        "PRINTSCREEN" | "PRTSC" | "SNAPSHOT" => Some(0x2C),
        "INSERT" | "INS" => Some(0x2D),
        "DELETE" | "DEL" => Some(0x2E),
        "APPS" | "CONTEXTMENU" => Some(0x5D),

        // Numpad
        "NUM0" | "NUMPAD0" => Some(0x60),
        "NUM1" | "NUMPAD1" => Some(0x61),
        "NUM2" | "NUMPAD2" => Some(0x62),
        "NUM3" | "NUMPAD3" => Some(0x63),
        "NUM4" | "NUMPAD4" => Some(0x64),
        "NUM5" | "NUMPAD5" => Some(0x65),
        "NUM6" | "NUMPAD6" => Some(0x66),
        "NUM7" | "NUMPAD7" => Some(0x67),
        "NUM8" | "NUMPAD8" => Some(0x68),
        "NUM9" | "NUMPAD9" => Some(0x69),
        "NUMMULTIPLY" | "NUM*" => Some(0x6A),
        "NUMADD" | "NUMPLUS" | "NUM+" => Some(0x6B),
        "NUMSUBTRACT" | "NUMMINUS" | "NUM-" => Some(0x6D),
        "NUMDECIMAL" | "NUM." => Some(0x6E),
        "NUMDIVIDE" | "NUM/" => Some(0x6F),

        // Media & Volume
        "VOLUMEMUTE" | "MUTE" => Some(0xAD),
        "VOLUMEDOWN" | "VOLDOWN" => Some(0xAE),
        "VOLUMEUP" | "VOLUP" => Some(0xAF),
        "MEDIANEXT" | "NEXTTRACK" => Some(0xB0),
        "MEDIAPREV" | "MEDIAPREVIOUS" | "PREVTRACK" => Some(0xB1),
        "MEDIASTOP" | "STOP" => Some(0xB2),
        "MEDIAPLAYPAUSE" | "PLAYPAUSE" => Some(0xB3),

        // Named punctuation aliases
        "MINUS" => Some(0xBD),
        "EQUAL" | "EQUALS" | "PLUS" => Some(0xBB),
        "LBRACKET" | "LEFTBRACKET" => Some(0xDB),
        "RBRACKET" | "RIGHTBRACKET" => Some(0xDD),
        "BACKSLASH" => Some(0xDC),
        "SEMICOLON" => Some(0xBA),
        "QUOTE" | "APOSTROPHE" => Some(0xDE),
        "COMMA" => Some(0xBC),
        "PERIOD" | "DOT" => Some(0xBE),
        "SLASH" => Some(0xBF),
        "GRAVE" | "BACKTICK" | "TILDE" => Some(0xC0),

        _ => None,
    }
}

/// Returns true if `vk` is a modifier key (`Ctrl`, `Shift`, `Alt`, `Win`).
pub fn is_modifier_vk(vk: u16) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// Returns true if `vk` requires the Win32 `KEYEVENTF_EXTENDEDKEY` flag.
pub fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 // PageUp..Down
            | 0x2C..=0x2E // PrintScreen, Insert, Delete
            | 0x5B..=0x5D // LWin, RWin, Apps
            | 0xA3 | 0xA5 // RCtrl, RAlt
            | 0xAD..=0xB3 // Volume / Media keys
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_modifiers_letters_digits_and_functions() {
        assert_eq!(virtual_key_from_name("Ctrl"), Some(0x11));
        assert_eq!(virtual_key_from_name("shift"), Some(0x10));
        assert_eq!(virtual_key_from_name("Alt"), Some(0x12));
        assert_eq!(virtual_key_from_name("Win"), Some(0x5B));
        assert_eq!(virtual_key_from_name("k"), Some(b'K' as u16));
        assert_eq!(virtual_key_from_name("0"), Some(b'0' as u16));
        assert_eq!(virtual_key_from_name("F1"), Some(0x70));
        assert_eq!(virtual_key_from_name("F12"), Some(0x7B));
        assert_eq!(virtual_key_from_name("F24"), Some(0x87));
        assert_eq!(virtual_key_from_name("F25"), None);
    }

    #[test]
    fn maps_punctuation_and_media_keys() {
        assert_eq!(virtual_key_from_name("`"), Some(0xC0));
        assert_eq!(virtual_key_from_name("/"), Some(0xBF));
        assert_eq!(virtual_key_from_name("Equal"), Some(0xBB));
        assert_eq!(virtual_key_from_name("MediaPlayPause"), Some(0xB3));
        assert_eq!(virtual_key_from_name("VolumeUp"), Some(0xAF));
        assert!(is_extended_vk(0x2E));
        assert!(is_modifier_vk(0x11));
    }

    #[test]
    fn rejects_unknown_keys() {
        assert_eq!(virtual_key_from_name(""), None);
        assert_eq!(virtual_key_from_name("NotAKey"), None);
    }
}
