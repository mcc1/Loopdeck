//! Pure calendar maths and date formatting (no clock access, no I/O).

/// Display language for weekday and moon phase names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    ZhTw,
}

impl Lang {
    /// Parses a `lang` param; anything unknown (or absent) falls back to English.
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase().replace('_', "-")) {
            Some(v) if v == "zh-tw" || v == "zh" || v == "zh-hant" => Lang::ZhTw,
            _ => Lang::En,
        }
    }
}

pub fn is_leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

pub fn days_in_year(y: i32) -> u32 {
    if is_leap(y) {
        366
    } else {
        365
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(if m <= 2 { y - 1 } else { y });
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Weekday with 0 = Sunday .. 6 = Saturday.
pub fn weekday(y: i32, m: u32, d: u32) -> u32 {
    (days_from_civil(y, m, d) + 4).rem_euclid(7) as u32
}

/// ISO weekday: 1 = Monday .. 7 = Sunday.
pub fn iso_weekday(y: i32, m: u32, d: u32) -> u32 {
    match weekday(y, m, d) {
        0 => 7,
        n => n,
    }
}

/// 1-based ordinal day within the year.
pub fn day_of_year(y: i32, m: u32, d: u32) -> u32 {
    (days_from_civil(y, m, d) - days_from_civil(y, 1, 1)) as u32 + 1
}

/// Number of ISO 8601 weeks (52 or 53) in ISO year `y`.
pub fn weeks_in_iso_year(y: i32) -> u32 {
    // A year has 53 weeks when 1 Jan is a Thursday, or a Wednesday in a leap year.
    match weekday(y, 1, 1) {
        4 => 53,
        3 if is_leap(y) => 53,
        _ => 52,
    }
}

/// ISO 8601 `(iso_year, week)` of a date.
pub fn iso_week(y: i32, m: u32, d: u32) -> (i32, u32) {
    let week = (day_of_year(y, m, d) as i32 - iso_weekday(y, m, d) as i32 + 10) / 7;
    if week < 1 {
        (y - 1, weeks_in_iso_year(y - 1))
    } else if week as u32 > weeks_in_iso_year(y) {
        (y + 1, 1)
    } else {
        (y, week as u32)
    }
}

/// Seconds since the Unix epoch for a UTC civil time.
#[cfg(test)]
pub fn unix_from_civil(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> f64 {
    days_from_civil(y, m, d) as f64 * 86_400.0 + f64::from(hh * 3600 + mm * 60 + ss)
}

pub fn weekday_name(wd: u32, lang: Lang, short: bool) -> &'static str {
    const EN_LONG: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const EN_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const ZH_LONG: [&str; 7] = [
        "星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六",
    ];
    const ZH_SHORT: [&str; 7] = ["週日", "週一", "週二", "週三", "週四", "週五", "週六"];
    let i = (wd % 7) as usize;
    match (lang, short) {
        (Lang::En, false) => EN_LONG[i],
        (Lang::En, true) => EN_SHORT[i],
        (Lang::ZhTw, false) => ZH_LONG[i],
        (Lang::ZhTw, true) => ZH_SHORT[i],
    }
}

/// Default `format` of the `date` action.
pub const DEFAULT_DATE_FORMAT: &str = "YYYY-MM-DD";

/// True when `fmt` renders a weekday (`ddd` / `dddd`) outside `[...]` escapes.
pub fn format_has_weekday(fmt: &str) -> bool {
    let fmt = expand_alias(fmt);
    let mut in_escape = false;
    for c in fmt.chars() {
        match c {
            '[' => in_escape = true,
            ']' => in_escape = false,
            'd' if !in_escape => return true,
            _ => {}
        }
    }
    false
}

fn expand_alias(fmt: &str) -> &str {
    match fmt.trim().to_ascii_lowercase().as_str() {
        "weekday" => "dddd",
        "weekday_short" => "ddd",
        _ => fmt,
    }
}

/// Formats a date with a small token language:
/// `YYYY` `YY` `MM` `M` `DD` `D` `dddd` (weekday) `ddd` (short weekday); `[text]` is literal.
/// The aliases `weekday` and `weekday_short` stand for `dddd` and `ddd`.
pub fn format_date(fmt: &str, y: i32, m: u32, d: u32, lang: Lang) -> String {
    let fmt = expand_alias(fmt);
    let chars: Vec<char> = fmt.chars().collect();
    let wd = weekday(y, m, d);
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '[' {
            i += 1;
            while i < chars.len() && chars[i] != ']' {
                out.push(chars[i]);
                i += 1;
            }
            i += 1;
            continue;
        }
        let run = chars[i..].iter().take_while(|&&x| x == c).count();
        match (c, run) {
            ('Y', n) if n >= 4 => {
                out.push_str(&format!("{y:04}"));
                i += 4;
            }
            ('Y', n) if n >= 2 => {
                out.push_str(&format!("{:02}", y.rem_euclid(100)));
                i += 2;
            }
            ('M', n) if n >= 2 => {
                out.push_str(&format!("{m:02}"));
                i += 2;
            }
            ('M', _) => {
                out.push_str(&m.to_string());
                i += 1;
            }
            ('D', n) if n >= 2 => {
                out.push_str(&format!("{d:02}"));
                i += 2;
            }
            ('D', _) => {
                out.push_str(&d.to_string());
                i += 1;
            }
            ('d', n) if n >= 4 => {
                out.push_str(weekday_name(wd, lang, false));
                i += 4;
            }
            ('d', n) if n == 3 => {
                out.push_str(weekday_name(wd, lang, true));
                i += 3;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, NaiveDate};

    #[test]
    fn iso_week_edge_cases() {
        assert_eq!(iso_week(2026, 1, 1), (2026, 1));
        assert_eq!(iso_week(2027, 1, 3), (2026, 53));
        assert_eq!(iso_week(2020, 12, 31), (2020, 53));
        assert_eq!(iso_week(2021, 1, 1), (2020, 53));
        assert_eq!(iso_week(2018, 12, 31), (2019, 1));
        assert_eq!(iso_week(2024, 12, 30), (2025, 1));
        assert_eq!(iso_week(2026, 12, 13), (2026, 50));
    }

    #[test]
    fn iso_week_matches_chrono_for_a_range_of_years() {
        let mut date = NaiveDate::from_ymd_opt(1995, 1, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2040, 12, 31).unwrap();
        while date <= end {
            let iso = date.iso_week();
            assert_eq!(
                iso_week(date.year(), date.month(), date.day()),
                (iso.year(), iso.week()),
                "{date}"
            );
            date = date.succ_opt().unwrap();
        }
    }

    #[test]
    fn day_of_year_handles_leap_years() {
        assert_eq!(day_of_year(2024, 1, 1), 1);
        assert_eq!(day_of_year(2024, 2, 29), 60);
        assert_eq!(day_of_year(2024, 12, 31), 366);
        assert_eq!(day_of_year(2023, 12, 31), 365);
        assert_eq!(day_of_year(2000, 12, 31), 366);
        assert_eq!(day_of_year(1900, 12, 31), 365);
        assert_eq!(day_of_year(2100, 3, 1), 60);
        assert_eq!(day_of_year(2026, 12, 13), 347);
        assert_eq!(days_in_year(2024), 366);
        assert_eq!(days_in_year(2100), 365);
    }

    #[test]
    fn weekday_known_dates() {
        assert_eq!(weekday(1970, 1, 1), 4);
        assert_eq!(weekday(2026, 12, 13), 0);
        assert_eq!(iso_weekday(2026, 12, 13), 7);
        assert_eq!(iso_weekday(2026, 12, 14), 1);
    }

    #[test]
    fn format_tokens_and_aliases() {
        assert_eq!(format_date("YYYY-MM-DD", 2026, 3, 7, Lang::En), "2026-03-07");
        assert_eq!(format_date("MM/DD", 2026, 3, 7, Lang::En), "03/07");
        assert_eq!(format_date("M/D", 2026, 3, 7, Lang::En), "3/7");
        assert_eq!(format_date("YY.MM.DD", 2026, 3, 7, Lang::En), "26.03.07");
        assert_eq!(format_date("dddd", 2026, 12, 13, Lang::En), "Sunday");
        assert_eq!(format_date("weekday", 2026, 12, 14, Lang::En), "Monday");
        assert_eq!(format_date("ddd", 2026, 12, 14, Lang::ZhTw), "週一");
        assert_eq!(format_date("dddd", 2026, 12, 13, Lang::ZhTw), "星期日");
        assert_eq!(format_date("[Day] D", 2026, 12, 13, Lang::En), "Day 13");
    }

    #[test]
    fn weekday_detection_ignores_escapes() {
        assert!(format_has_weekday("MM/DD ddd"));
        assert!(format_has_weekday("weekday"));
        assert!(!format_has_weekday("YYYY-MM-DD"));
        assert!(!format_has_weekday("[Today] D"));
    }

    #[test]
    fn lang_parsing() {
        assert_eq!(Lang::parse(None), Lang::En);
        assert_eq!(Lang::parse(Some("en")), Lang::En);
        assert_eq!(Lang::parse(Some("zh-TW")), Lang::ZhTw);
        assert_eq!(Lang::parse(Some("zh_tw")), Lang::ZhTw);
        assert_eq!(Lang::parse(Some("fr")), Lang::En);
    }
}
