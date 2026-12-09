//! Live S display geometry and RGB565 / RGB888 solid-color pixel encoders.

/// Full screen width of Live S (`TouchDirect 'M'`).
pub const LIVE_S_WIDTH: u16 = 480;
/// Full screen height of Live S (`TouchDirect 'M'`).
pub const LIVE_S_HEIGHT: u16 = 270;
/// Width/height of each Live S square touch tile.
pub const LIVE_S_TILE_SIZE: u16 = 90;
/// Horizontal margin on left (and right) before the 5-column tile grid begins.
pub const LIVE_S_X_OFFSET: u16 = 15;
/// Number of touch tile columns on Live S.
pub const LIVE_S_COLS: u16 = 5;
/// Number of touch tile rows on Live S.
pub const LIVE_S_ROWS: u16 = 3;

/// Returns `(x, y, width, height)` in pixels for Live S touch `slot` (`0..15`).
pub fn live_s_slot_rect(slot: u8) -> Option<(u16, u16, u16, u16)> {
    let s = slot as u16;
    if s >= LIVE_S_COLS * LIVE_S_ROWS {
        return None;
    }
    let col = s % LIVE_S_COLS;
    let row = s / LIVE_S_COLS;
    Some((
        LIVE_S_X_OFFSET + col * LIVE_S_TILE_SIZE,
        row * LIVE_S_TILE_SIZE,
        LIVE_S_TILE_SIZE,
        LIVE_S_TILE_SIZE,
    ))
}

/// Converts 8-bit RGB to packed 16-bit RGB565 (`RRRRRGGGGGGBBBBB`).
#[inline]
pub fn rgb_to_rgb565_u16(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | (((b as u16) & 0xF8) >> 3)
}

/// Encodes a solid `(r, g, b)` buffer of size `w * h` in RGB565 (little-endian unless `big_endian`).
pub fn encode_solid_rgb565(r: u8, g: u8, b: u8, w: u16, h: u16, big_endian: bool) -> Vec<u8> {
    let px = rgb_to_rgb565_u16(r, g, b);
    let pair = if big_endian {
        px.to_be_bytes()
    } else {
        px.to_le_bytes()
    };
    let count = (w as usize) * (h as usize);
    let mut out = Vec::with_capacity(count * 2);
    for _ in 0..count {
        out.extend_from_slice(&pair);
    }
    out
}

/// Encodes a solid `(r, g, b)` buffer of size `w * h` in 24-bit RGB888.
pub fn encode_solid_rgb888(r: u8, g: u8, b: u8, w: u16, h: u16) -> Vec<u8> {
    let count = (w as usize) * (h as usize);
    let mut out = Vec::with_capacity(count * 3);
    for _ in 0..count {
        out.push(r);
        out.push(g);
        out.push(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_rects_cover_grid() {
        assert_eq!(live_s_slot_rect(0), Some((15, 0, 90, 90)));
        assert_eq!(live_s_slot_rect(4), Some((375, 0, 90, 90)));
        assert_eq!(live_s_slot_rect(5), Some((15, 90, 90, 90)));
        assert_eq!(live_s_slot_rect(14), Some((375, 180, 90, 90)));
        assert_eq!(live_s_slot_rect(15), None);
    }

    #[test]
    fn rgb565_primary_colors_le_and_be() {
        assert_eq!(rgb_to_rgb565_u16(255, 0, 0), 0xF800);
        assert_eq!(rgb_to_rgb565_u16(0, 255, 0), 0x07E0);
        assert_eq!(rgb_to_rgb565_u16(0, 0, 255), 0x001F);

        assert_eq!(encode_solid_rgb565(255, 0, 0, 1, 1, false), vec![0x00, 0xF8]);
        assert_eq!(encode_solid_rgb565(255, 0, 0, 1, 1, true), vec![0xF8, 0x00]);
        assert_eq!(encode_solid_rgb888(10, 20, 30, 2, 1), vec![10, 20, 30, 10, 20, 30]);
    }
}
