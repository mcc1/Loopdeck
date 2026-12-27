//! Pure image work: clipboard formats -> stored PNG and tile thumbnail -> `CF_DIB` for pasting.

use std::io::Cursor;

use image::codecs::bmp::BmpDecoder;
use image::codecs::png::PngEncoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, Limits, RgbImage, RgbaImage};

/// Larger pictures are not recorded.
const MAX_PIXELS: u64 = 64_000_000;
/// The tile draws an icon without a label as 64x64; the lower rows stay free for the size text.
const THUMB_EDGE: u32 = 64;
const THUMB_PICTURE_HEIGHT: u32 = 52;

/// A copied picture. Kept as PNG because a raw full-screen shot takes tens of megabytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Picture {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// 64x64 PNG for the tile.
    pub thumb: Vec<u8>,
}

fn encode(img: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    img.write_with_encoder(PngEncoder::new(&mut out)).ok()?;
    Some(out)
}

fn decode(mut decoder: impl ImageDecoder) -> Option<DynamicImage> {
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    decoder.set_limits(Limits::default()).ok()?;
    DynamicImage::from_decoder(decoder).ok()
}

fn decode_png(png: &[u8]) -> Option<DynamicImage> {
    decode(image::codecs::png::PngDecoder::new(Cursor::new(png)).ok()?)
}

/// The picture scaled to fit, centred on a transparent square so the tile does not distort it.
fn thumbnail(img: &DynamicImage) -> Option<Vec<u8>> {
    let (w, h) = (f64::from(img.width()), f64::from(img.height()));
    let scale = (f64::from(THUMB_EDGE) / w).min(f64::from(THUMB_PICTURE_HEIGHT) / h).min(1.0);
    let fit = |v: f64| ((v * scale).round() as u32).max(1);
    let small = img.thumbnail_exact(fit(w), fit(h)).to_rgba8();
    let mut canvas = RgbaImage::new(THUMB_EDGE, THUMB_EDGE);
    let x = (THUMB_EDGE - small.width()) / 2;
    let y = (THUMB_PICTURE_HEIGHT - small.height()) / 2;
    image::imageops::replace(&mut canvas, &small, x.into(), y.into());
    encode(&canvas.into())
}

fn picture(img: &DynamicImage, png: Vec<u8>) -> Option<Picture> {
    Some(Picture { thumb: thumbnail(img)?, width: img.width(), height: img.height(), png })
}

/// From the "PNG" clipboard format (browsers, Snipping Tool); the bytes are kept as they are.
pub fn from_png(png: Vec<u8>) -> Option<Picture> {
    let img = decode_png(&png)?;
    picture(&img, png)
}

/// From `CF_DIB` (Print Screen, most programs).
pub fn from_dib(dib: &[u8]) -> Option<Picture> {
    let mut img = decode(BmpDecoder::new_without_file_header(Cursor::new(dib)).ok()?)?;
    // Many programs leave the alpha byte at 0 for an opaque picture.
    let blank_alpha = img.as_rgba8().is_some_and(|i| i.pixels().all(|p| p[3] == 0));
    if blank_alpha {
        img = img.to_rgb8().into();
    }
    let png = encode(&img)?;
    picture(&img, png)
}

/// `CF_DIB` bytes (24-bit, bottom-up) of a stored PNG; transparent parts become white.
pub fn to_dib(png: &[u8]) -> Option<Vec<u8>> {
    let img = decode_png(png)?;
    let rgb: RgbImage = if img.color().has_alpha() {
        let rgba = img.into_rgba8();
        let over_white = |c: u8, a: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
        RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            let [r, g, b, a] = rgba.get_pixel(x, y).0;
            image::Rgb([over_white(r, a), over_white(g, a), over_white(b, a)])
        })
    } else {
        img.into_rgb8()
    };
    let mut bmp = Cursor::new(Vec::new());
    rgb.write_to(&mut bmp, ImageFormat::Bmp).ok()?;
    let mut bmp = bmp.into_inner();
    // A DIB is a BMP file without its 14-byte file header.
    (bmp.len() > 14).then(|| bmp.split_off(14))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RgbImage {
        // Odd width: rows need padding in the DIB.
        RgbImage::from_fn(7, 3, |x, y| image::Rgb([x as u8 * 30, y as u8 * 90, 200]))
    }

    fn dib32(img: &RgbImage, alpha: u8) -> Vec<u8> {
        let mut d = Vec::new();
        for v in [40u32, img.width(), img.height(), 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        for y in (0..img.height()).rev() {
            for x in 0..img.width() {
                let p = img.get_pixel(x, y);
                d.extend_from_slice(&[p[2], p[1], p[0], alpha]);
            }
        }
        d
    }

    #[test]
    fn dib_round_trip_keeps_every_pixel() {
        for alpha in [0, 255] {
            let pic = from_dib(&dib32(&sample(), alpha)).unwrap();
            assert_eq!((pic.width, pic.height), (7, 3));
            assert_eq!(decode_png(&pic.png).unwrap().to_rgb8(), sample());
            assert!(!decode_png(&pic.png).unwrap().color().has_alpha());
            let again = from_dib(&to_dib(&pic.png).unwrap()).unwrap();
            assert_eq!(decode_png(&again.png).unwrap().to_rgb8(), sample());
        }
    }

    #[test]
    fn png_keeps_its_bytes_and_transparency_pastes_on_white() {
        let mut img = RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        img.put_pixel(1, 0, image::Rgba([0, 0, 0, 0]));
        let png = encode(&img.clone().into()).unwrap();
        let pic = from_png(png.clone()).unwrap();
        assert_eq!(pic.png, png);
        let flat = decode_png(&from_dib(&to_dib(&png).unwrap()).unwrap().png).unwrap().to_rgb8();
        assert_eq!(flat.get_pixel(1, 0).0, [255, 255, 255]);
        assert_eq!(flat.get_pixel(0, 0).0, [10, 20, 30]);
    }

    #[test]
    fn thumbnail_keeps_the_aspect_ratio() {
        let wide = DynamicImage::from(RgbImage::from_pixel(512, 144, image::Rgb([255, 0, 0])));
        let t = decode_png(&thumbnail(&wide).unwrap()).unwrap().to_rgba8();
        assert_eq!(t.dimensions(), (64, 64));
        let rows = (0..64).filter(|&y| t.get_pixel(32, y)[3] > 0).count();
        assert_eq!(rows, 18);
        assert!((52..64).all(|y| t.get_pixel(32, y)[3] == 0), "room for the size text");
        let tiny = DynamicImage::from(RgbImage::new(1, 5000));
        assert!(thumbnail(&tiny).is_some());
    }

    #[test]
    fn broken_data_is_refused() {
        assert_eq!(from_png(b"not a png".to_vec()), None);
        assert_eq!(from_dib(&[0; 8]), None);
        assert_eq!(from_dib(&dib32(&sample(), 0)[..60]), None);
        let mut huge = dib32(&sample(), 0);
        huge[4..12].copy_from_slice(&[0, 0, 1, 0, 0, 0, 1, 0]);
        assert_eq!(from_dib(&huge), None);
    }
}
