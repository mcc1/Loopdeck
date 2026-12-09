//! Software 90x90 tile renderer and dirty-tile tracker producing RGB565 LE buffers for Live S.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use fontdue::{Font, FontSettings};
use image::{imageops::FilterType, RgbaImage};
use loopdeck_proto::{encode_solid_rgb565, rgb_to_rgb565_u16, LIVE_S_HEIGHT, LIVE_S_TILE_SIZE, LIVE_S_WIDTH};
use thiserror::Error;
use tracing::{debug, warn};

const TILE: usize = LIVE_S_TILE_SIZE as usize;
const MAX_TILE_CACHE: usize = 512;

/// Errors produced during color parsing or tile rendering.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RenderError {
    #[error("invalid hex color '{0}' (expected #RRGGBB or RRGGBB)")]
    InvalidHexColor(String),
}

/// 24-bit RGB color used by tile specs and LED configs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Self = Self { r: 0, g: 0, b: 0 };
    pub const WHITE: Self = Self { r: 255, g: 255, b: 255 };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// Parses `#RRGGBB` or `RRGGBB` hex colors.
pub fn parse_hex_color(s: &str) -> Result<Rgb, RenderError> {
    let hex = s.trim().strip_prefix('#').unwrap_or_else(|| s.trim());
    if hex.len() != 6 {
        return Err(RenderError::InvalidHexColor(s.to_owned()));
    }
    let parse_byte = |slice: &str| {
        u8::from_str_radix(slice, 16).map_err(|_| RenderError::InvalidHexColor(s.to_owned()))
    };
    Ok(Rgb {
        r: parse_byte(&hex[0..2])?,
        g: parse_byte(&hex[2..4])?,
        b: parse_byte(&hex[4..6])?,
    })
}

/// Visual specification for one 90x90 Live S touch button tile.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TileSpec {
    pub label: String,
    pub sublabel: Option<String>,
    pub bg: Rgb,
    pub fg: Rgb,
    pub accent: Option<Rgb>,
    pub icon_path: Option<PathBuf>,
    pub icon_bytes: Option<Vec<u8>>,
    pub pressed: bool,
    pub badge: Option<String>,
}

impl Default for TileSpec {
    fn default() -> Self {
        Self {
            label: String::new(),
            sublabel: None,
            bg: Rgb::new(18, 20, 26),
            fg: Rgb::WHITE,
            accent: None,
            icon_path: None,
            icon_bytes: None,
            pressed: false,
            badge: None,
        }
    }
}

/// Software renderer producing 90x90 Little-Endian RGB565 tiles with font, icon, and tile caching.
pub struct TileRenderer {
    font: Option<Font>,
    icon_cache: HashMap<PathBuf, Option<RgbaImage>>,
    tile_cache: HashMap<TileSpec, Vec<u8>>,
}

impl TileRenderer {
    /// Initializes renderer trying `font_path`, then standard Windows system fonts (CJK + UI).
    pub fn new(font_path: Option<&Path>) -> Self {
        let font = load_first_font(font_path);
        Self {
            font,
            icon_cache: HashMap::new(),
            tile_cache: HashMap::new(),
        }
    }

    /// Returns true if a TrueType/OpenType system font was loaded.
    pub fn has_system_font(&self) -> bool {
        self.font.is_some()
    }

    /// Renders `spec` into a `90 * 90 * 2 = 16_200` byte Little-Endian RGB565 frame (cached).
    pub fn render_tile_rgb565_le(&mut self, spec: &TileSpec) -> Vec<u8> {
        if let Some(cached) = self.tile_cache.get(spec) {
            return cached.clone();
        }
        let rendered = self.render_tile_uncached(spec);
        if self.tile_cache.len() >= MAX_TILE_CACHE {
            self.tile_cache.clear();
        }
        self.tile_cache.insert(spec.clone(), rendered.clone());
        rendered
    }

    fn render_tile_uncached(&mut self, spec: &TileSpec) -> Vec<u8> {
        let mut rgba = vec![0u8; TILE * TILE * 4];
        // Opaque black outer gutter
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }

        let card_bg = if spec.pressed {
            lighten(spec.bg, 38)
        } else {
            spec.bg
        };

        // Draw rounded card inside 4..86 margin
        fill_rounded_rect(&mut rgba, 4, 4, 82, 82, 10, card_bg);

        if let Some(accent) = spec.accent {
            fill_rounded_top_bar(&mut rgba, 4, 4, 82, 82, 10, 5, accent);
        }

        if spec.pressed {
            stroke_rounded_rect(&mut rgba, 4, 4, 82, 82, 10, Rgb::WHITE);
        }

        // Badge in top-right corner (e.g., "DIR")
        if let Some(badge) = spec.badge.as_deref().filter(|b| !b.is_empty()) {
            self.draw_text_aligned(
                &mut rgba,
                badge,
                10.0,
                spec.accent.unwrap_or(Rgb::new(160, 180, 210)),
                10,
                76,
                10,
                Align::Right,
            );
        }

        // Optional icon (prefer in-memory bytes from IPC plugins over file path)
        let loaded_icon = if let Some(bytes) = spec.icon_bytes.as_ref() {
            match image::load_from_memory(bytes) {
                Ok(img) => Some(img.to_rgba8()),
                Err(err) => {
                    warn!("Failed to decode in-memory tile icon: {err}");
                    None
                }
            }
        } else if let Some(path) = spec.icon_path.as_ref() {
            self.get_or_load_icon(path).cloned()
        } else {
            None
        };

        let has_icon = if let Some(img) = loaded_icon {
            let target = if spec.label.is_empty() { 64 } else { 40 };
            let resized = image::imageops::resize(&img, target, target, FilterType::Triangle);
            let ix = ((TILE as i32) - (target as i32)) / 2;
            let iy = if spec.label.is_empty() {
                ((TILE as i32) - (target as i32)) / 2
            } else {
                12
            };
            blend_rgba(&mut rgba, &resized, ix, iy);
            true
        } else {
            false
        };

        // Main label & optional sublabel
        if !spec.label.is_empty() {
            let has_sub = spec.sublabel.as_deref().is_some_and(|s| !s.is_empty());
            let (size, area_top, area_bottom) = if has_icon {
                (13.0, 54, if has_sub { 72 } else { 82 })
            } else if has_sub {
                (15.0, 14, 64)
            } else {
                (16.0, 12, 80)
            };

            let lines = self.wrap_text(&spec.label, size, 72.0, 3);
            let line_h = (size * 1.22).round() as i32;
            let total_h = (lines.len() as i32) * line_h;
            let mut y = area_top + ((area_bottom - area_top - total_h).max(0) / 2);
            for line in lines {
                self.draw_text_aligned(&mut rgba, &line, size, spec.fg, 9, 81, y, Align::Center);
                y += line_h;
            }
        }

        if let Some(sub) = spec.sublabel.as_deref().filter(|s| !s.is_empty()) {
            let sub_fg = Rgb::new(
                ((spec.fg.r as u16 * 3 + spec.bg.r as u16) / 4) as u8,
                ((spec.fg.g as u16 * 3 + spec.bg.g as u16) / 4) as u8,
                ((spec.fg.b as u16 * 3 + spec.bg.b as u16) / 4) as u8,
            );
            let sub_lines = self.wrap_text(sub, 11.5, 72.0, 1);
            if let Some(line) = sub_lines.first() {
                self.draw_text_aligned(&mut rgba, line, 11.5, sub_fg, 9, 81, 68, Align::Center);
            }
        }

        rgba_to_rgb565_le(&rgba)
    }

    /// Composites all 15 tiles into a single `480x270` Little-Endian RGB565 full-screen frame.
    pub fn render_screen_rgb565_le(&mut self, tiles: &[TileSpec; 15]) -> Vec<u8> {
        let screen_w = LIVE_S_WIDTH as usize;
        let screen_h = LIVE_S_HEIGHT as usize;
        let mut frame = vec![0u8; screen_w * screen_h * 2];

        for slot in 0u8..15 {
            let tile_bytes = self.render_tile_rgb565_le(&tiles[slot as usize]);
            let x0 = 15 + (slot as usize % 5) * TILE;
            let y0 = (slot as usize / 5) * TILE;
            for row in 0..TILE {
                let src_off = row * TILE * 2;
                let dst_off = ((y0 + row) * screen_w + x0) * 2;
                frame[dst_off..dst_off + TILE * 2]
                    .copy_from_slice(&tile_bytes[src_off..src_off + TILE * 2]);
            }
        }

        frame
    }

    /// Returns a black `480x270` RGB565 LE frame used to clear the entire Live S panel.
    pub fn render_blank_screen_rgb565_le() -> Vec<u8> {
        encode_solid_rgb565(0, 0, 0, LIVE_S_WIDTH, LIVE_S_HEIGHT, false)
    }

    fn get_or_load_icon(&mut self, path: &Path) -> Option<&RgbaImage> {
        if !self.icon_cache.contains_key(path) {
            let loaded = match image::open(path) {
                Ok(img) => Some(img.to_rgba8()),
                Err(err) => {
                    warn!(path = %path.display(), "Failed to load tile icon: {err}");
                    None
                }
            };
            self.icon_cache.insert(path.to_path_buf(), loaded);
        }
        self.icon_cache.get(path).and_then(|opt| opt.as_ref())
    }

    fn text_width(&self, text: &str, px: f32) -> f32 {
        match &self.font {
            Some(font) => {
                let mut w = 0.0f32;
                for ch in text.chars() {
                    let metrics = font.metrics(ch, px);
                    w += metrics.advance_width;
                }
                w
            }
            None => (text.chars().count() as f32) * 6.0,
        }
    }

    fn wrap_text(&self, text: &str, px: f32, max_w: f32, max_lines: usize) -> Vec<String> {
        let mut lines = Vec::new();
        for raw_line in text.lines() {
            let mut cur = String::new();
            for token in split_tokens_preserving_spaces(raw_line) {
                if lines.len() >= max_lines {
                    break;
                }
                let candidate = format!("{cur}{token}");
                if cur.is_empty() || self.text_width(&candidate, px) <= max_w {
                    if self.text_width(&candidate, px) <= max_w {
                        cur = candidate;
                    } else {
                        // Break oversized single token char-by-char (e.g. CJK without spaces)
                        for ch in token.chars() {
                            let mut next = cur.clone();
                            next.push(ch);
                            if !cur.is_empty() && self.text_width(&next, px) > max_w {
                                lines.push(cur);
                                cur = ch.to_string();
                                if lines.len() >= max_lines {
                                    break;
                                }
                            } else {
                                cur = next;
                            }
                        }
                    }
                } else {
                    lines.push(cur.trim_end().to_owned());
                    cur = token.trim_start().to_owned();
                }
            }
            if !cur.trim().is_empty() && lines.len() < max_lines {
                lines.push(cur.trim().to_owned());
            }
        }
        if lines.is_empty() && !text.is_empty() {
            lines.push(text.chars().take(6).collect());
        }
        lines
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_aligned(
        &self,
        rgba: &mut [u8],
        text: &str,
        px: f32,
        fg: Rgb,
        left: i32,
        right: i32,
        top: i32,
        align: Align,
    ) {
        let w = self.text_width(text, px).round() as i32;
        let start_x = match align {
            Align::Center => left + ((right - left - w) / 2),
            Align::Right => right - w,
        };

        if let Some(font) = &self.font {
            let line_metrics = font.horizontal_line_metrics(px);
            let ascent = line_metrics.map(|m| m.ascent).unwrap_or(px * 0.8);
            let baseline = top as f32 + ascent;
            let mut pen_x = start_x as f32;

            for ch in text.chars() {
                let (metrics, bitmap) = font.rasterize(ch, px);
                let gx = (pen_x + metrics.xmin as f32).round() as i32;
                let gy = (baseline - metrics.height as f32 - metrics.ymin as f32).round() as i32;
                for row in 0..metrics.height {
                    for col in 0..metrics.width {
                        let cov = bitmap[row * metrics.width + col];
                        if cov > 0 {
                            blend_pixel(rgba, gx + col as i32, gy + row as i32, fg, cov);
                        }
                    }
                }
                pen_x += metrics.advance_width;
            }
        } else {
            draw_bitmap_fallback(rgba, text, start_x, top, fg);
        }
    }
}

/// Tracks hashes of the 15 Live S touch tiles and reports only slots needing redraw.
#[derive(Debug, Default, Clone)]
pub struct DirtyTracker {
    hashes: [Option<u64>; 15],
}

impl DirtyTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forces all 15 slots to be reported as dirty on the next diff pass.
    pub fn invalidate_all(&mut self) {
        self.hashes = [None; 15];
    }

    /// Compares `tiles` against cached hashes, updating the cache and returning changed indices.
    pub fn diff_and_update(&mut self, tiles: &[TileSpec; 15]) -> Vec<u8> {
        let mut dirty = Vec::new();
        for (idx, tile) in tiles.iter().enumerate() {
            let mut hasher = DefaultHasher::new();
            tile.hash(&mut hasher);
            let h = hasher.finish();
            if self.hashes[idx] != Some(h) {
                self.hashes[idx] = Some(h);
                dirty.push(idx as u8);
            }
        }
        dirty
    }
}

#[derive(Clone, Copy)]
enum Align {
    Center,
    Right,
}

fn load_first_font(explicit: Option<&Path>) -> Option<Font> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    }
    for sys in [
        r"C:\Windows\Fonts\msjhbd.ttc",
        r"C:\Windows\Fonts\msjh.ttc",
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ] {
        candidates.push(PathBuf::from(sys));
    }

    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            let settings = FontSettings {
                collection_index: 0,
                ..Default::default()
            };
            match Font::from_bytes(bytes, settings) {
                Ok(font) => {
                    debug!(path = %path.display(), "Loaded tile renderer font");
                    return Some(font);
                }
                Err(err) => {
                    warn!(path = %path.display(), "Failed to parse font: {err}");
                }
            }
        }
    }
    warn!("No system font loaded; using built-in 5x7 ASCII fallback");
    None
}

fn split_tokens_preserving_spaces(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(ch.to_string());
        } else if !ch.is_ascii() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(ch.to_string());
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn lighten(c: Rgb, delta: u8) -> Rgb {
    Rgb::new(
        c.r.saturating_add(delta),
        c.g.saturating_add(delta),
        c.b.saturating_add(delta),
    )
}

fn inside_rounded_rect(x: i32, y: i32, rx: i32, ry: i32, rw: i32, rh: i32, r: i32) -> bool {
    if x < rx || y < ry || x >= rx + rw || y >= ry + rh {
        return false;
    }
    let inner_x = (x - rx).min(rx + rw - 1 - x);
    let inner_y = (y - ry).min(ry + rh - 1 - y);
    if inner_x < r && inner_y < r {
        let dx = r - inner_x;
        let dy = r - inner_y;
        dx * dx + dy * dy <= r * r
    } else {
        true
    }
}

fn fill_rounded_rect(rgba: &mut [u8], rx: i32, ry: i32, rw: i32, rh: i32, r: i32, c: Rgb) {
    for y in ry..(ry + rh) {
        for x in rx..(rx + rw) {
            if inside_rounded_rect(x, y, rx, ry, rw, rh, r) {
                set_pixel(rgba, x, y, c);
            }
        }
    }
}

fn fill_rounded_top_bar(
    rgba: &mut [u8],
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    r: i32,
    bar_h: i32,
    c: Rgb,
) {
    for y in ry..(ry + bar_h).min(ry + rh) {
        for x in rx..(rx + rw) {
            if inside_rounded_rect(x, y, rx, ry, rw, rh, r) {
                set_pixel(rgba, x, y, c);
            }
        }
    }
}

fn stroke_rounded_rect(rgba: &mut [u8], rx: i32, ry: i32, rw: i32, rh: i32, r: i32, c: Rgb) {
    for y in ry..(ry + rh) {
        for x in rx..(rx + rw) {
            if inside_rounded_rect(x, y, rx, ry, rw, rh, r)
                && !inside_rounded_rect(x, y, rx + 2, ry + 2, rw - 4, rh - 4, (r - 2).max(1))
            {
                set_pixel(rgba, x, y, c);
            }
        }
    }
}

fn set_pixel(rgba: &mut [u8], x: i32, y: i32, c: Rgb) {
    if x < 0 || y < 0 || x >= TILE as i32 || y >= TILE as i32 {
        return;
    }
    let idx = ((y as usize) * TILE + (x as usize)) * 4;
    rgba[idx] = c.r;
    rgba[idx + 1] = c.g;
    rgba[idx + 2] = c.b;
    rgba[idx + 3] = 255;
}

fn blend_pixel(rgba: &mut [u8], x: i32, y: i32, fg: Rgb, alpha: u8) {
    if x < 0 || y < 0 || x >= TILE as i32 || y >= TILE as i32 {
        return;
    }
    let idx = ((y as usize) * TILE + (x as usize)) * 4;
    let a = alpha as u16;
    let inv = 255 - a;
    rgba[idx] = ((rgba[idx] as u16 * inv + fg.r as u16 * a) / 255) as u8;
    rgba[idx + 1] = ((rgba[idx + 1] as u16 * inv + fg.g as u16 * a) / 255) as u8;
    rgba[idx + 2] = ((rgba[idx + 2] as u16 * inv + fg.b as u16 * a) / 255) as u8;
}

fn blend_rgba(dst: &mut [u8], src: &RgbaImage, ox: i32, oy: i32) {
    for (sy, row) in src.rows().enumerate() {
        for (sx, px) in row.enumerate() {
            if px[3] > 0 {
                blend_pixel(
                    dst,
                    ox + sx as i32,
                    oy + sy as i32,
                    Rgb::new(px[0], px[1], px[2]),
                    px[3],
                );
            }
        }
    }
}

fn rgba_to_rgb565_le(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(TILE * TILE * 2);
    for px in rgba.chunks_exact(4) {
        let pair = rgb_to_rgb565_u16(px[0], px[1], px[2]).to_le_bytes();
        out.extend_from_slice(&pair);
    }
    out
}

fn draw_bitmap_fallback(rgba: &mut [u8], text: &str, mut x: i32, y: i32, fg: Rgb) {
    for ch in text.chars() {
        let cols = glyph_5x7(ch);
        for (c, &bits) in cols.iter().enumerate() {
            for r in 0..7 {
                if (bits & (1 << r)) != 0 {
                    set_pixel(rgba, x + c as i32, y + r, fg);
                }
            }
        }
        x += 6;
    }
}

fn glyph_5x7(ch: char) -> [u8; 5] {
    match ch.to_ascii_uppercase() {
        'A' => [0x7E, 0x09, 0x09, 0x09, 0x7E],
        'B' => [0x7F, 0x49, 0x49, 0x49, 0x36],
        'C' => [0x3E, 0x41, 0x41, 0x41, 0x22],
        'D' => [0x7F, 0x41, 0x41, 0x22, 0x1C],
        'E' => [0x7F, 0x49, 0x49, 0x49, 0x41],
        'F' => [0x7F, 0x09, 0x09, 0x09, 0x01],
        'G' => [0x3E, 0x41, 0x49, 0x49, 0x7A],
        'H' => [0x7F, 0x08, 0x08, 0x08, 0x7F],
        'I' => [0x00, 0x41, 0x7F, 0x41, 0x00],
        'J' => [0x20, 0x40, 0x41, 0x3F, 0x01],
        'K' => [0x7F, 0x08, 0x14, 0x22, 0x41],
        'L' => [0x7F, 0x40, 0x40, 0x40, 0x40],
        'M' => [0x7F, 0x02, 0x0C, 0x02, 0x7F],
        'N' => [0x7F, 0x04, 0x08, 0x10, 0x7F],
        'O' => [0x3E, 0x41, 0x41, 0x41, 0x3E],
        'P' => [0x7F, 0x09, 0x09, 0x09, 0x06],
        'Q' => [0x3E, 0x41, 0x51, 0x21, 0x5E],
        'R' => [0x7F, 0x09, 0x19, 0x29, 0x46],
        'S' => [0x46, 0x49, 0x49, 0x49, 0x31],
        'T' => [0x01, 0x01, 0x7F, 0x01, 0x01],
        'U' => [0x3F, 0x40, 0x40, 0x40, 0x3F],
        'V' => [0x1F, 0x20, 0x40, 0x20, 0x1F],
        'W' => [0x7F, 0x20, 0x18, 0x20, 0x7F],
        'X' => [0x63, 0x14, 0x08, 0x14, 0x63],
        'Y' => [0x03, 0x04, 0x78, 0x04, 0x03],
        'Z' => [0x61, 0x51, 0x49, 0x45, 0x43],
        '0' => [0x3E, 0x51, 0x49, 0x45, 0x3E],
        '1' => [0x00, 0x42, 0x7F, 0x40, 0x00],
        '2' => [0x42, 0x61, 0x51, 0x49, 0x46],
        '3' => [0x21, 0x41, 0x45, 0x4B, 0x31],
        '4' => [0x18, 0x14, 0x12, 0x7F, 0x10],
        '5' => [0x27, 0x45, 0x45, 0x45, 0x39],
        '6' => [0x3C, 0x4A, 0x49, 0x49, 0x30],
        '7' => [0x01, 0x71, 0x09, 0x05, 0x03],
        '8' => [0x36, 0x49, 0x49, 0x49, 0x36],
        '9' => [0x06, 0x49, 0x49, 0x29, 0x1E],
        '+' => [0x08, 0x08, 0x3E, 0x08, 0x08],
        '-' => [0x08, 0x08, 0x08, 0x08, 0x08],
        '>' => [0x41, 0x22, 0x14, 0x08, 0x00],
        '<' => [0x08, 0x14, 0x22, 0x41, 0x00],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x7F, 0x41, 0x41, 0x41, 0x7F],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_color_parsing() {
        assert_eq!(parse_hex_color("#1A2b3C").unwrap(), Rgb::new(0x1A, 0x2B, 0x3C));
        assert_eq!(parse_hex_color("FF0080").unwrap(), Rgb::new(255, 0, 128));
        assert!(parse_hex_color("#12345").is_err());
        assert!(parse_hex_color("ZZZZZZ").is_err());
    }

    #[test]
    fn render_tile_dimensions_and_pressed_difference() {
        let mut renderer = TileRenderer::new(None);
        let base = TileSpec {
            label: "Play / 播放".to_owned(),
            sublabel: Some("Media".to_owned()),
            bg: Rgb::new(24, 32, 48),
            fg: Rgb::WHITE,
            accent: Some(Rgb::new(0, 170, 255)),
            icon_path: None,
            icon_bytes: None,
            pressed: false,
            badge: Some("1".to_owned()),
        };
        let bytes = renderer.render_tile_rgb565_le(&base);
        assert_eq!(bytes.len(), 90 * 90 * 2);

        // Must not be uniform black/background when label + accent are drawn
        let first_pair = [bytes[0], bytes[1]];
        assert!(bytes.chunks_exact(2).any(|p| p != first_pair));

        let mut pressed = base.clone();
        pressed.pressed = true;
        let pressed_bytes = renderer.render_tile_rgb565_le(&pressed);
        assert_ne!(bytes, pressed_bytes);
    }

    #[test]
    fn dirty_tracker_caches_and_invalidates() {
        let mut tracker = DirtyTracker::new();
        let mut tiles: [TileSpec; 15] = std::array::from_fn(|i| TileSpec {
            label: format!("Slot {i}"),
            ..Default::default()
        });
        assert_eq!(tracker.diff_and_update(&tiles).len(), 15);
        assert!(tracker.diff_and_update(&tiles).is_empty());

        tiles[3].pressed = true;
        tiles[11].label = "Changed".to_owned();
        assert_eq!(tracker.diff_and_update(&tiles), vec![3, 11]);

        tracker.invalidate_all();
        assert_eq!(tracker.diff_and_update(&tiles).len(), 15);
    }

    #[test]
    fn render_screen_blits_margins_and_tiles_with_cache() {
        let mut renderer = TileRenderer::new(None);
        let tile0 = TileSpec {
            label: "CacheTest".to_owned(),
            bg: Rgb::new(40, 80, 120),
            fg: Rgb::WHITE,
            accent: Some(Rgb::new(255, 128, 0)),
            ..Default::default()
        };
        let first = renderer.render_tile_rgb565_le(&tile0);
        let second = renderer.render_tile_rgb565_le(&tile0);
        assert_eq!(first, second);

        let mut tiles: [TileSpec; 15] = std::array::from_fn(|_| TileSpec::default());
        tiles[0] = tile0;

        let frame = renderer.render_screen_rgb565_le(&tiles);
        assert_eq!(frame.len(), 480 * 270 * 2);

        // Left/right 15px margins remain black.
        assert_eq!(&frame[0..2], &[0, 0]);
        let bottom_right = (269 * 480 + 479) * 2;
        assert_eq!(&frame[bottom_right..bottom_right + 2], &[0, 0]);

        // Center of slot 0 (x = 15 + 45, y = 45) matches center (45, 45) of tile0.
        let frame_px = (45 * 480 + (15 + 45)) * 2;
        let tile_px = (45 * 90 + 45) * 2;
        assert_eq!(&frame[frame_px..frame_px + 2], &first[tile_px..tile_px + 2]);
    }
}
