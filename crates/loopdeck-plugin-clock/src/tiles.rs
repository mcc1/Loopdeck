//! Pure builders for the date-family tiles (`date`, `week`, `day_of_year`, `moon`).

use serde_json::{json, Value};

use crate::datetime::{
    day_of_year, days_in_year, format_date, format_has_weekday, iso_week, weekday, weekday_name,
    Lang, DEFAULT_DATE_FORMAT,
};
use crate::moon;

/// Actions whose tiles refresh only when their value changes.
pub const DATE_ACTIONS: [&str; 4] = ["date", "week", "day_of_year", "moon"];

pub fn is_date_action(action: &str) -> bool {
    DATE_ACTIONS.contains(&action)
}

/// Local calendar date plus the UTC instant used for the moon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Now {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub unix_utc: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TileContent {
    pub text: String,
    pub subtext: String,
    pub accent: &'static str,
    pub badge: &'static str,
    pub png: Option<Vec<u8>>,
}

fn param_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

/// Builds the tile for `action` with the button `params` (`format`, `lang`), or `None` for an
/// action this module does not own.
pub fn build_date_tile(action: &str, params: &Value, now: &Now) -> Option<TileContent> {
    let lang = Lang::parse(param_str(params, "lang"));
    let (y, m, d) = (now.year, now.month, now.day);
    match action {
        "date" => {
            let fmt = param_str(params, "format")
                .filter(|f| !f.trim().is_empty())
                .unwrap_or(DEFAULT_DATE_FORMAT);
            let text = format_date(fmt, y, m, d, lang);
            let subtext = if format_has_weekday(fmt) {
                String::new()
            } else {
                weekday_name(weekday(y, m, d), lang, false).to_owned()
            };
            Some(TileContent {
                text,
                subtext,
                accent: "#F59E0B",
                badge: "",
                png: None,
            })
        }
        "week" => {
            let (iso_year, week) = iso_week(y, m, d);
            Some(TileContent {
                text: format!("W{week:02}"),
                subtext: iso_year.to_string(),
                accent: "#14B8A6",
                badge: "ISO",
                png: None,
            })
        }
        "day_of_year" => Some(TileContent {
            text: day_of_year(y, m, d).to_string(),
            subtext: format!("/{}", days_in_year(y)),
            accent: "#EC4899",
            badge: "DOY",
            png: None,
        }),
        "moon" => {
            let age = moon::moon_age_days(moon::julian_day_from_unix(now.unix_utc));
            let frac = moon::lunation_fraction(age);
            let name = moon::phase_name(moon::phase_index(frac), lang);
            let png = moon::render_moon_png(80, frac);
            Some(TileContent {
                text: name.to_owned(),
                subtext: format!("{}%", moon::illumination_percent(frac)),
                accent: "#94A3B8",
                badge: "",
                png,
            })
        }
        _ => None,
    }
}

/// `tile.update` notification for a date-family tile. `params` is echoed (when not null) so the
/// daemon updates only the button that carries exactly these params.
pub fn tile_update_message(action: &str, params: &Value, tile: &TileContent) -> String {
    use base64::Engine as _;
    let mut msg = json!({
        "target_action_id": action,
        "text": tile.text,
        "subtext": tile.subtext,
        "fg_color": "#FFFFFF",
        "bg_color": "#0F172A",
        "accent_color": tile.accent,
        "badge": tile.badge,
    });
    if !params.is_null() {
        msg["params"] = params.clone();
    }
    if let Some(png) = &tile.png {
        msg["image_base64"] = Value::String(base64::engine::general_purpose::STANDARD.encode(png));
        msg["image_format"] = Value::String("png".to_owned());
    }
    json!({"jsonrpc": "2.0", "method": "tile.update", "params": msg}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(y: i32, m: u32, d: u32) -> Now {
        Now {
            year: y,
            month: m,
            day: d,
            unix_utc: crate::datetime::unix_from_civil(y, m, d, 12, 0, 0),
        }
    }

    #[test]
    fn date_defaults_and_formats() {
        let n = now(2026, 12, 13);
        let t = build_date_tile("date", &Value::Null, &n).unwrap();
        assert_eq!(t.text, "2026-12-13");
        assert_eq!(t.subtext, "Sunday");
        let t = build_date_tile("date", &json!({"format": "MM/DD", "lang": "zh-TW"}), &n).unwrap();
        assert_eq!(t.text, "12/13");
        assert_eq!(t.subtext, "星期日");
        let t = build_date_tile("date", &json!({"format": "dddd"}), &n).unwrap();
        assert_eq!(t.text, "Sunday");
        assert_eq!(t.subtext, "");
    }

    #[test]
    fn week_and_day_of_year_tiles() {
        let t = build_date_tile("week", &Value::Null, &now(2026, 12, 13)).unwrap();
        assert_eq!(t.text, "W50");
        let t = build_date_tile("week", &Value::Null, &now(2027, 1, 3)).unwrap();
        assert_eq!((t.text.as_str(), t.subtext.as_str()), ("W53", "2026"));
        let t = build_date_tile("day_of_year", &Value::Null, &now(2024, 12, 31)).unwrap();
        assert_eq!((t.text.as_str(), t.subtext.as_str()), ("366", "/366"));
    }

    #[test]
    fn moon_tile_has_png_and_localised_name() {
        let n = Now {
            unix_utc: crate::datetime::unix_from_civil(2024, 3, 25, 7, 0, 0),
            ..now(2024, 3, 25)
        };
        let t = build_date_tile("moon", &Value::Null, &n).unwrap();
        assert_eq!(t.text, "Full Moon");
        assert!(t.subtext.ends_with('%'));
        assert!(t.png.as_ref().is_some_and(|p| p.len() < 256 * 1024));
        let zh = build_date_tile("moon", &json!({"lang": "zh-TW"}), &n).unwrap();
        assert_eq!(zh.text, "滿月");
    }

    #[test]
    fn unknown_action_is_none_and_update_echoes_params() {
        assert!(build_date_tile("clock", &Value::Null, &now(2026, 1, 1)).is_none());
        let tile = build_date_tile("date", &Value::Null, &now(2026, 1, 1)).unwrap();
        let msg: Value =
            serde_json::from_str(&tile_update_message("date", &json!({"format": "M/D"}), &tile)).unwrap();
        assert_eq!(msg["params"]["params"], json!({"format": "M/D"}));
        let msg: Value =
            serde_json::from_str(&tile_update_message("date", &Value::Null, &tile)).unwrap();
        assert!(msg["params"].get("params").is_none());
    }
}
