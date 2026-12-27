//! Pure icon conversion: Windows BGRA bitmaps -> straight RGBA -> small PNG.

use std::io::Cursor;

/// Largest edge sent to the daemon; the tile icon is drawn at most 64 px.
pub const MAX_EDGE: u32 = 64;
/// The daemon refuses decoded images above this size.
pub const MAX_PNG_BYTES: usize = 256 * 1024;

/// Converts the colour bitmap of an icon (BGRA, as returned by `GetDIBits`) to RGBA.
/// Icons without an alpha channel carry their transparency in the 1-bit `mask` (also read as
/// 32-bit BGRA): a black mask pixel is opaque, white is transparent.
pub fn bgra_to_rgba(bgra: &[u8], mask_bgra: Option<&[u8]>) -> Vec<u8> {
    let has_alpha = bgra.chunks_exact(4).any(|p| p[3] != 0);
    let mut out = Vec::with_capacity(bgra.len());
    for (i, p) in bgra.chunks_exact(4).enumerate() {
        let alpha = if has_alpha {
            p[3]
        } else {
            match mask_bgra.and_then(|m| m.get(i * 4)) {
                Some(&m) if m != 0 => 0,
                _ => 255,
            }
        };
        out.extend_from_slice(&[p[2], p[1], p[0], alpha]);
    }
    out
}

/// Converts premultiplied BGRA (what the shell returns for app icons) to straight BGRA in place.
pub fn unpremultiply(bgra: &mut [u8]) {
    for p in bgra.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = (u32::from(*c) * 255 / a).min(255) as u8;
            }
        }
    }
}

/// Encodes RGBA pixels as PNG, shrinking so the longest edge is at most [`MAX_EDGE`].
/// Returns `None` for empty/mismatched input or when the PNG would exceed [`MAX_PNG_BYTES`].
pub fn encode_icon_png(width: u32, height: u32, rgba: Vec<u8>) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || rgba.len() != (width * height * 4) as usize {
        return None;
    }
    let mut img = image::RgbaImage::from_raw(width, height, rgba)?;
    if width.max(height) > MAX_EDGE {
        let scale = f64::from(MAX_EDGE) / f64::from(width.max(height));
        let nw = ((f64::from(width) * scale).round() as u32).max(1);
        let nh = ((f64::from(height) * scale).round() as u32).max(1);
        img = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
    }
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png).ok()?;
    (buf.len() <= MAX_PNG_BYTES).then_some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_swaps_channels_and_keeps_real_alpha() {
        let out = bgra_to_rgba(&[10, 20, 30, 200, 1, 2, 3, 0], None);
        assert_eq!(out, vec![30, 20, 10, 200, 3, 2, 1, 0]);
    }

    #[test]
    fn icons_without_alpha_use_the_mask() {
        let color = [10, 20, 30, 0, 40, 50, 60, 0];
        let mask = [0, 0, 0, 0, 255, 255, 255, 0];
        let out = bgra_to_rgba(&color, Some(&mask));
        assert_eq!(out, vec![30, 20, 10, 255, 60, 50, 40, 0]);
        // No mask at all: opaque.
        assert_eq!(bgra_to_rgba(&color, None)[3], 255);
    }

    #[test]
    fn unpremultiply_restores_edge_colours() {
        let mut px = [64, 32, 128, 128, 9, 9, 9, 255, 0, 0, 0, 0, 200, 0, 0, 100];
        unpremultiply(&mut px);
        assert_eq!(px, [127, 63, 255, 128, 9, 9, 9, 255, 0, 0, 0, 0, 255, 0, 0, 100]);
    }

    #[test]
    fn png_is_downscaled_and_capped() {
        let big = vec![200u8; 256 * 256 * 4];
        let png = encode_icon_png(256, 256, big).expect("png");
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!((img.width(), img.height()), (64, 64));
        assert!(png.len() <= MAX_PNG_BYTES);
        let small = encode_icon_png(32, 16, vec![255; 32 * 16 * 4]).unwrap();
        let img = image::load_from_memory(&small).unwrap();
        assert_eq!((img.width(), img.height()), (32, 16));
    }

    #[test]
    fn png_rejects_bad_input() {
        assert!(encode_icon_png(0, 4, vec![]).is_none());
        assert!(encode_icon_png(2, 2, vec![0; 3]).is_none());
    }
}
