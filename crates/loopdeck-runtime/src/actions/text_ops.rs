//! Pure text helpers: clipboard transforms (`builtin.clipboard.transform`) and `%variable%`
//! expansion for `builtin.key.text`. Nothing here touches the desktop.

use serde::Deserialize;

/// Operation applied by `builtin.clipboard.transform`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardOp {
    /// Empties the clipboard.
    Clear,
    /// Replaces the clipboard with its own plain text (drops rich formats).
    PlainText,
    Upper,
    Lower,
    Title,
    Sentence,
    ToggleCase,
    UrlEncode,
    UrlDecode,
}

/// Applies a text transform. `Clear` yields an empty string; `PlainText` is the identity.
pub fn transform_text(op: ClipboardOp, input: &str) -> String {
    match op {
        ClipboardOp::Clear => String::new(),
        ClipboardOp::PlainText => input.to_owned(),
        ClipboardOp::Upper => input.to_uppercase(),
        ClipboardOp::Lower => input.to_lowercase(),
        ClipboardOp::Title => title_case(input),
        ClipboardOp::Sentence => sentence_case(input),
        ClipboardOp::ToggleCase => toggle_case(input),
        ClipboardOp::UrlEncode => url_encode(input),
        ClipboardOp::UrlDecode => url_decode(input),
    }
}

fn title_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut word_start = true;
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            if word_start {
                out.extend(ch.to_uppercase());
            } else {
                out.extend(ch.to_lowercase());
            }
            word_start = false;
        } else {
            out.push(ch);
            // An apostrophe keeps the word going ("don't" -> "Don't").
            word_start = !matches!(ch, '\'' | '\u{2019}');
        }
    }
    out
}

fn sentence_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut capitalize = true;
    for ch in input.chars() {
        if ch.is_alphabetic() {
            if capitalize {
                out.extend(ch.to_uppercase());
                capitalize = false;
            } else {
                out.extend(ch.to_lowercase());
            }
        } else {
            out.push(ch);
            if ch.is_alphanumeric() {
                capitalize = false; // a digit starts the sentence ("1st item")
            }
            if matches!(ch, '.' | '!' | '?' | '\n' | '\u{3002}' | '\u{FF01}' | '\u{FF1F}') {
                capitalize = true;
            }
        }
    }
    out
}

fn toggle_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_uppercase() {
            out.extend(ch.to_lowercase());
        } else if ch.is_lowercase() {
            out.extend(ch.to_uppercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Percent-encodes every UTF-8 byte except the RFC 3986 unreserved set (`A-Za-z0-9-._~`).
fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decodes `%XX` sequences (malformed ones are kept literally); `+` is left unchanged.
/// Invalid UTF-8 after decoding is replaced lossily.
fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Local wall-clock fields used by `%date%`-style variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    /// 0 = Sunday .. 6 = Saturday (Win32 `SYSTEMTIME::wDayOfWeek`).
    pub weekday: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn variable_value(name: &str, t: &LocalTime) -> Option<String> {
    let date = || format!("{:04}-{:02}-{:02}", t.year, t.month, t.day);
    let time = || format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second);
    Some(match name.to_ascii_lowercase().as_str() {
        "date" => date(),
        "time" => time(),
        "datetime" => format!("{} {}", date(), time()),
        "year" => format!("{:04}", t.year),
        "month" => format!("{:02}", t.month),
        "day" => format!("{:02}", t.day),
        "weekday" => WEEKDAYS[(t.weekday % 7) as usize].to_owned(),
        _ => return None,
    })
}

/// Expands `%date%`, `%time%`, `%datetime%`, `%year%`, `%month%`, `%day%`, `%weekday%`.
/// `%%` is a literal percent sign; unknown `%name%` sequences are left untouched.
pub fn expand_text_variables(text: &str, now: &LocalTime) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'%') {
            out.push('%');
            i += 2;
            continue;
        }
        let close = chars[i + 1..].iter().position(|&c| c == '%').map(|p| i + 1 + p);
        if let Some(j) = close {
            let name: String = chars[i + 1..j].iter().collect();
            if let Some(value) = variable_value(&name, now) {
                out.push_str(&value);
                i = j + 1;
                continue;
            }
        }
        // Unknown or unterminated: keep this '%' and rescan what follows it.
        out.push('%');
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(op: ClipboardOp, s: &str) -> String {
        transform_text(op, s)
    }

    #[test]
    fn simple_case_ops() {
        assert_eq!(t(ClipboardOp::Upper, "abc Stra\u{df}e"), "ABC STRASSE");
        assert_eq!(t(ClipboardOp::Lower, "ABC D\u{c9}F"), "abc d\u{e9}f");
        assert_eq!(t(ClipboardOp::ToggleCase, "Hello World 1!"), "hELLO wORLD 1!");
        assert_eq!(t(ClipboardOp::Clear, "x"), "");
        assert_eq!(t(ClipboardOp::PlainText, "keep me"), "keep me");
    }

    #[test]
    fn title_and_sentence_case() {
        assert_eq!(t(ClipboardOp::Title, "hELLO wORLD, don't PANIC"), "Hello World, Don't Panic");
        assert_eq!(t(ClipboardOp::Title, "a-b c_d"), "A-B C_D");
        assert_eq!(
            t(ClipboardOp::Sentence, "hELLO there. how ARE you? fine!\nok"),
            "Hello there. How are you? Fine!\nOk"
        );
        assert_eq!(t(ClipboardOp::Sentence, "  1st item"), "  1st item");
    }

    #[test]
    fn url_encode_and_decode_round_trip() {
        assert_eq!(t(ClipboardOp::UrlEncode, "a b&c=d/\u{4e2d}~-_."), "a%20b%26c%3Dd%2F%E4%B8%AD~-_.");
        assert_eq!(t(ClipboardOp::UrlDecode, "a%20b%26c%3Dd%2F%E4%B8%AD+x"), "a b&c=d/\u{4e2d}+x");
        assert_eq!(t(ClipboardOp::UrlDecode, "100%"), "100%");
        assert_eq!(t(ClipboardOp::UrlDecode, "%zz%4"), "%zz%4");
        assert_eq!(t(ClipboardOp::UrlDecode, "%41"), "A");
        let s = "x y/\u{1F600}?";
        assert_eq!(t(ClipboardOp::UrlDecode, &t(ClipboardOp::UrlEncode, s)), s);
    }

    fn sample() -> LocalTime {
        LocalTime { year: 2026, month: 3, day: 7, weekday: 6, hour: 9, minute: 5, second: 1 }
    }

    #[test]
    fn expands_known_variables() {
        let now = sample();
        assert_eq!(expand_text_variables("%date%", &now), "2026-03-07");
        assert_eq!(expand_text_variables("%time%", &now), "09:05:01");
        assert_eq!(expand_text_variables("%datetime%", &now), "2026-03-07 09:05:01");
        assert_eq!(
            expand_text_variables("%year%/%month%/%day% %weekday%", &now),
            "2026/03/07 Saturday"
        );
        assert_eq!(expand_text_variables("%DATE%!", &now), "2026-03-07!");
    }

    #[test]
    fn percent_escapes_and_unknown_names_are_preserved() {
        let now = sample();
        assert_eq!(expand_text_variables("100%% sure", &now), "100% sure");
        assert_eq!(expand_text_variables("%%date%%", &now), "%date%");
        assert_eq!(expand_text_variables("%foo% bar", &now), "%foo% bar");
        assert_eq!(expand_text_variables("50% and %date%", &now), "50% and 2026-03-07");
        assert_eq!(expand_text_variables("trailing %", &now), "trailing %");
        assert_eq!(expand_text_variables("%year", &now), "%year");
        assert_eq!(expand_text_variables("plain \u{4e2d}\u{6587}", &now), "plain \u{4e2d}\u{6587}");
    }
}
