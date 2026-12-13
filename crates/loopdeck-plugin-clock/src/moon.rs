//! Moon phase from the mean synodic month (no network, no ephemeris).
//!
//! Accuracy: this uses the *mean* lunation, so the computed phase can differ from the true one
//! by up to about 0.6 day (14 hours) because the real Moon speeds up and slows down along its
//! orbit. Phase age is therefore good to roughly +-0.6 day, and the illuminated percentage is
//! good to about +-1-2 points near new/full moon and up to about +-6 points near the quarters.

use std::f64::consts::PI;
use std::io::Cursor;

use crate::datetime::Lang;

/// Mean length of the synodic month in days.
pub const SYNODIC_MONTH: f64 = 29.530_588_853;
/// Julian day of a mean new moon (Meeus, 2000-01-06 ~14:20 UTC).
const REF_NEW_MOON_JD: f64 = 2_451_550.097_66;

pub fn julian_day_from_unix(unix_secs: f64) -> f64 {
    unix_secs / 86_400.0 + 2_440_587.5
}

/// Age of the Moon in days since the last (mean) new moon, `0.0 <= age < SYNODIC_MONTH`.
pub fn moon_age_days(jd: f64) -> f64 {
    (jd - REF_NEW_MOON_JD).rem_euclid(SYNODIC_MONTH)
}

/// Position in the lunation: 0.0 = new, 0.5 = full, back to 1.0 = new.
pub fn lunation_fraction(age_days: f64) -> f64 {
    (age_days / SYNODIC_MONTH).rem_euclid(1.0)
}

/// Illuminated fraction of the disc, 0.0..=1.0.
pub fn illumination(fraction: f64) -> f64 {
    (1.0 - (2.0 * PI * fraction).cos()) / 2.0
}

/// Whole illuminated percent, 0..=100.
pub fn illumination_percent(fraction: f64) -> u32 {
    (illumination(fraction) * 100.0).round().clamp(0.0, 100.0) as u32
}

/// Index of the eight named phases: 0 new, 1 waxing crescent, 2 first quarter, 3 waxing gibbous,
/// 4 full, 5 waning gibbous, 6 last quarter, 7 waning crescent.
pub fn phase_index(fraction: f64) -> usize {
    ((fraction * 8.0 + 0.5).floor() as usize) % 8
}

pub fn phase_name(index: usize, lang: Lang) -> &'static str {
    const EN: [&str; 8] = [
        "New Moon",
        "Waxing Crescent",
        "First Quarter",
        "Waxing Gibbous",
        "Full Moon",
        "Waning Gibbous",
        "Last Quarter",
        "Waning Crescent",
    ];
    const ZH: [&str; 8] = [
        "新月",
        "蛾眉月",
        "上弦月",
        "盈凸月",
        "滿月",
        "虧凸月",
        "下弦月",
        "殘月",
    ];
    match lang {
        Lang::En => EN[index % 8],
        Lang::ZhTw => ZH[index % 8],
    }
}

/// True when the point `(x, y)` on the unit disc (x to the right, y downward) is lit.
/// Waxing moons are lit on the right (northern hemisphere view), waning moons on the left.
pub fn is_lit(fraction: f64, x: f64, y: f64) -> bool {
    let w = (1.0 - y * y).max(0.0).sqrt();
    let t = (2.0 * PI * fraction).cos() * w;
    if fraction < 0.5 {
        x > t
    } else {
        x < -t
    }
}

const LIT: [f64; 3] = [236.0, 240.0, 248.0];
const DARK: [f64; 3] = [34.0, 44.0, 64.0];

/// Straight-alpha RGBA pixels of a moon disc (`size` x `size`) with 3x3 supersampling.
pub fn render_moon_rgba(size: u32, fraction: f64) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let r = f64::from(size) / 2.0 - 1.0;
    let c = f64::from(size) / 2.0;
    for py in 0..size {
        for px in 0..size {
            let (mut inside, mut lit) = (0u32, 0u32);
            for sy in 0..3 {
                for sx in 0..3 {
                    let x = (f64::from(px) + (f64::from(sx) + 0.5) / 3.0 - c) / r;
                    let y = (f64::from(py) + (f64::from(sy) + 0.5) / 3.0 - c) / r;
                    if x * x + y * y <= 1.0 {
                        inside += 1;
                        if is_lit(fraction, x, y) {
                            lit += 1;
                        }
                    }
                }
            }
            if inside == 0 {
                continue;
            }
            let k = f64::from(lit) / f64::from(inside);
            let i = ((py * size + px) * 4) as usize;
            for ch in 0..3 {
                out[i + ch] = (DARK[ch] + (LIT[ch] - DARK[ch]) * k).round() as u8;
            }
            out[i + 3] = (f64::from(inside) / 9.0 * 255.0).round() as u8;
        }
    }
    out
}

/// PNG bytes of the moon disc, or `None` if encoding fails.
pub fn render_moon_png(size: u32, fraction: f64) -> Option<Vec<u8>> {
    let img = image::RgbaImage::from_raw(size, size, render_moon_rgba(size, fraction))?;
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
        .ok()?;
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datetime::unix_from_civil;

    /// Circular distance of two ages (days) within one lunation.
    fn age_distance(a: f64, b: f64) -> f64 {
        let d = (a - b).rem_euclid(SYNODIC_MONTH);
        d.min(SYNODIC_MONTH - d)
    }

    fn age_at(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> f64 {
        moon_age_days(julian_day_from_unix(unix_from_civil(y, m, d, hh, mm, 0)))
    }

    #[test]
    fn known_new_moons_are_within_stated_accuracy() {
        // True new moons (UTC): 2000-01-06 18:14, 2017-08-21 18:30, 2019-07-02 19:16, 2024-04-08 18:21.
        for (y, m, d, hh, mm) in [
            (2000, 1, 6, 18, 14),
            (2017, 8, 21, 18, 30),
            (2019, 7, 2, 19, 16),
            (2024, 4, 8, 18, 21),
        ] {
            let age = age_at(y, m, d, hh, mm);
            assert!(age_distance(age, 0.0) < 0.75, "{y}-{m}-{d}: age {age}");
            let f = lunation_fraction(age);
            assert!(illumination(f) < 0.02, "{y}-{m}-{d}: illum {}", illumination(f));
            assert_eq!(phase_index(f), 0);
        }
    }

    #[test]
    fn known_full_moons_are_within_stated_accuracy() {
        // True full moons (UTC): 2018-01-31 13:27, 2019-07-16 21:38, 2024-03-25 07:00.
        for (y, m, d, hh, mm) in [(2018, 1, 31, 13, 27), (2019, 7, 16, 21, 38), (2024, 3, 25, 7, 0)] {
            let age = age_at(y, m, d, hh, mm);
            assert!(
                age_distance(age, SYNODIC_MONTH / 2.0) < 0.75,
                "{y}-{m}-{d}: age {age}"
            );
            let f = lunation_fraction(age);
            assert!(illumination(f) > 0.98, "{y}-{m}-{d}: illum {}", illumination(f));
            assert_eq!(phase_index(f), 4);
        }
    }

    #[test]
    fn first_quarter_2024_04_15() {
        // True first quarter 2024-04-15 19:13 UTC.
        let f = lunation_fraction(age_at(2024, 4, 15, 19, 13));
        let p = illumination(f);
        assert!((p - 0.5).abs() < 0.08, "illum {p}");
        assert_eq!(phase_index(f), 2);
    }

    #[test]
    fn phase_names_and_boundaries() {
        assert_eq!(phase_index(0.0), 0);
        assert_eq!(phase_index(0.99), 0);
        assert_eq!(phase_index(0.125), 1);
        assert_eq!(phase_index(0.25), 2);
        assert_eq!(phase_index(0.5), 4);
        assert_eq!(phase_index(0.75), 6);
        assert_eq!(phase_name(4, Lang::En), "Full Moon");
        assert_eq!(phase_name(4, Lang::ZhTw), "滿月");
        assert_eq!(illumination_percent(0.0), 0);
        assert_eq!(illumination_percent(0.5), 100);
        assert_eq!(illumination_percent(0.25), 50);
    }

    #[test]
    fn lit_side_follows_waxing_and_waning() {
        assert!(!is_lit(0.0, 0.0, 0.0));
        assert!(is_lit(0.5, 0.0, 0.0));
        // First quarter: right half lit, left half dark.
        assert!(is_lit(0.25, 0.5, 0.0));
        assert!(!is_lit(0.25, -0.5, 0.0));
        // Last quarter: mirrored.
        assert!(is_lit(0.75, -0.5, 0.0));
        assert!(!is_lit(0.75, 0.5, 0.0));
    }

    #[test]
    fn rendered_png_is_small_and_valid() {
        let png = render_moon_png(80, 0.3).expect("png");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(png.len() < 32 * 1024, "{} bytes", png.len());
        let decoded = image::load_from_memory(&png).expect("decode").to_rgba8();
        assert_eq!(decoded.dimensions(), (80, 80));
        // Corner is transparent, centre is opaque.
        assert_eq!(decoded.get_pixel(0, 0)[3], 0);
        assert_eq!(decoded.get_pixel(40, 40)[3], 255);
    }

    #[test]
    fn full_moon_pixels_are_bright_and_new_moon_dark() {
        let full = render_moon_rgba(40, 0.5);
        let new = render_moon_rgba(40, 0.0);
        let centre = ((20 * 40 + 20) * 4) as usize;
        assert!(full[centre] > 220);
        assert!(new[centre] < 60);
    }
}
