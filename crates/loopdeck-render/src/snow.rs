//! Christmas screensaver: falling snow that piles up, a snowman and a tree whose star flashes.
//!
//! Deterministic for a seed: the same seed and the same calls give the same picture. The unit of time
//! inside is a tenth of a second.

use loopdeck_proto::{rgb_to_rgb565_u16, LIVE_S_HEIGHT, LIVE_S_WIDTH};
use resvg::{tiny_skia, usvg};

use crate::SplitMix64;

const W: usize = LIVE_S_WIDTH as usize;
const H: usize = LIVE_S_HEIGHT as usize;

/// Flakes far away (behind the tree), between, and close to the viewer.
const FLAKES: [usize; 3] = [80, 50, 22];
/// Mean depth at which the snow settles as fast as it falls, so that the figures stay visible.
pub const SNOW_FULL: f32 = 27.0;
const SNOW_START: f32 = 9.0;
/// Snow does not stay on slopes steeper than this (pixels per column).
const STEEPEST: f32 = 0.3;
/// Middle of the star in `snow/figures.svg`.
pub const STAR: (f32, f32) = (412.0, 69.0);
/// Brightness of a flash for each tenth of a second: two short peaks and a fade.
const FLASH: [f32; 10] = [0.4, 0.85, 1.0, 0.7, 0.45, 0.9, 0.65, 0.4, 0.2, 0.08];

type Pixel = [f32; 3];

struct Flake {
    x: f32,
    y: f32,
    layer: usize,
    radius: f32,
    /// Pixels in a tenth of a second.
    speed: f32,
    /// Phase of the sideways swing.
    swing: f32,
}

pub struct SnowScene {
    rng: SplitMix64,
    time: f64,
    sky: Vec<Pixel>,
    /// Premultiplied colour and opacity.
    figures: Vec<[f32; 4]>,
    /// Depth of the snow in each column.
    ground: Vec<f32>,
    flakes: Vec<Flake>,
    /// Time at which the last or next flash begins.
    flash_at: f64,
}

fn picture(svg: &str) -> Vec<[f32; 4]> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &usvg::Resolvers::default()).expect("built-in picture");
    let mut map = tiny_skia::Pixmap::new(W as u32, H as u32).expect("panel size");
    resvg::render(&tree, tiny_skia::Transform::identity(), &mut map.as_mut());
    let float = |v: u8| f32::from(v);
    map.pixels().iter().map(|p| [float(p.red()), float(p.green()), float(p.blue()), float(p.alpha()) / 255.0]).collect()
}

fn mix(pixel: &mut Pixel, colour: Pixel, amount: f32) {
    for (p, c) in pixel.iter_mut().zip(colour) {
        *p += (c - *p) * amount;
    }
}

impl SnowScene {
    pub fn new(seed: u64) -> Self {
        let mut scene = Self {
            rng: SplitMix64::new(seed),
            time: 0.0,
            sky: picture(include_str!("snow/sky.svg")).iter().map(|p| [p[0], p[1], p[2]]).collect(),
            figures: picture(include_str!("snow/figures.svg")),
            ground: Vec::new(),
            flakes: Vec::new(),
            flash_at: 0.0,
        };
        let turn = scene.random() * std::f32::consts::TAU;
        scene.ground = (0..W)
            .map(|x| SNOW_START + 2.5 * (x as f32 / 70.0 + turn).sin() + 1.2 * (x as f32 / 23.0 + turn).sin())
            .collect();
        for (layer, &count) in FLAKES.iter().enumerate() {
            for _ in 0..count {
                let mut flake = scene.flake(layer);
                flake.y = scene.random() * (H as f32 - SNOW_START);
                scene.flakes.push(flake);
            }
        }
        scene.flash_at = scene.pause();
        scene
    }

    /// `0.0..1.0`
    fn random(&mut self) -> f32 {
        (self.rng.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Time until the next flash: 1.5 to 10 seconds.
    fn pause(&mut self) -> f64 {
        15.0 + 85.0 * f64::from(self.random())
    }

    /// A new flake just above the panel.
    fn flake(&mut self, layer: usize) -> Flake {
        let (radius, speed) = [(0.8, 1.7), (1.4, 2.8), (2.3, 4.2)][layer];
        let vary = 0.8 + 0.4 * self.random();
        Flake {
            x: self.random() * W as f32,
            y: -4.0 - self.random() * 12.0,
            layer,
            radius: radius * vary,
            speed: speed * vary,
            swing: self.random() * std::f32::consts::TAU,
        }
    }

    /// Moves on by `seconds`; the snow falls `speed` times as fast as normal.
    pub fn advance(&mut self, seconds: f32, speed: f32) {
        let time = seconds * 10.0;
        self.time += f64::from(time);
        let fall = time * speed;
        for i in 0..self.flakes.len() {
            let flake = &mut self.flakes[i];
            flake.y += flake.speed * fall;
            flake.swing += 0.12 * fall;
            flake.x = (flake.x + flake.swing.sin() * 0.25 * flake.speed * fall).rem_euclid(W as f32);
            // Rounding gives the width itself for an x just below 0.
            if flake.x >= W as f32 {
                flake.x = 0.0;
            }
            let (x, y, radius, layer) = (flake.x, flake.y, flake.radius, flake.layer);
            if y >= H as f32 - self.ground[x as usize] {
                self.settle(x as usize, radius);
                self.flakes[i] = self.flake(layer);
            }
        }
        // Hills catch more flakes than hollows; the wind levels them, or they would grow for ever.
        let mean = self.depth();
        self.ground.iter_mut().for_each(|g| *g += (mean - *g) * 0.001 * fall);
        if self.time >= self.flash_at + FLASH.len() as f64 {
            self.flash_at = self.time + self.pause();
        }
    }

    /// Adds a landed flake to the ground.
    fn settle(&mut self, x: usize, radius: f32) {
        // Spread wide and thin, so that the surface stays soft.
        let reach = (radius * 4.0) as i32 + 4;
        let height = radius * radius * 0.9 / reach as f32;
        for dx in -reach..=reach {
            let at = (x as i32 + dx).clamp(0, W as i32 - 1) as usize;
            self.ground[at] += height * (1.0 - dx.abs() as f32 / (reach + 1) as f32);
        }
        // What lies too steep slides to the lower side.
        let (from, to) = (x.saturating_sub(24), (x + 24).min(W - 1));
        for _ in 0..6 {
            for i in from..to {
                let slope = self.ground[i + 1] - self.ground[i];
                if slope.abs() > STEEPEST {
                    let slide = (slope.abs() - STEEPEST) * 0.5 * slope.signum();
                    self.ground[i] += slide;
                    self.ground[i + 1] -= slide;
                }
            }
        }
        let excess = self.depth() - SNOW_FULL;
        if excess > 0.0 {
            self.ground.iter_mut().for_each(|g| *g -= excess);
        }
    }

    /// Mean depth of the snow in pixels.
    pub fn depth(&self) -> f32 {
        self.ground.iter().sum::<f32>() / W as f32
    }

    /// Brightness of the star's flash now; 0 between flashes.
    pub fn flash(&self) -> f32 {
        let since = self.time - self.flash_at;
        if since < 0.0 {
            return 0.0;
        }
        FLASH.get(since as usize).copied().unwrap_or(0.0)
    }

    pub fn render_rgb565_le(&self) -> Vec<u8> {
        let mut frame = self.sky.clone();
        self.draw_flakes(&mut frame, 0);
        for (pixel, figure) in frame.iter_mut().zip(&self.figures) {
            if figure[3] > 0.0 {
                for (p, f) in pixel.iter_mut().zip(figure) {
                    *p = *p * (1.0 - figure[3]) + f;
                }
            }
        }
        self.draw_flash(&mut frame);
        self.draw_flakes(&mut frame, 1);
        self.draw_ground(&mut frame);
        self.draw_flakes(&mut frame, 2);

        // Ordered dithering hides the steps of RGB565 in the sky.
        const BAYER: [[f32; 4]; 4] =
            [[0.0, 8.0, 2.0, 10.0], [12.0, 4.0, 14.0, 6.0], [3.0, 11.0, 1.0, 9.0], [15.0, 7.0, 13.0, 5.0]];
        let mut out = Vec::with_capacity(W * H * 2);
        for (i, pixel) in frame.iter().enumerate() {
            let dither = BAYER[(i / W) % 4][i % W % 4] / 16.0;
            let [r, g, b] = [pixel[0] + dither * 8.0, pixel[1] + dither * 4.0, pixel[2] + dither * 8.0];
            // `as` clamps to 0..=255.
            out.extend_from_slice(&rgb_to_rgb565_u16(r as u8, g as u8, b as u8).to_le_bytes());
        }
        out
    }

    fn draw_flakes(&self, frame: &mut [Pixel], layer: usize) {
        let (colour, strength) =
            [([190.0, 206.0, 238.0], 0.7), ([228.0, 237.0, 252.0], 0.9), ([255.0, 255.0, 255.0], 0.95)][layer];
        for flake in self.flakes.iter().filter(|f| f.layer == layer) {
            let reach = flake.radius.ceil() as i32 + 1;
            for y in flake.y as i32 - reach..=flake.y as i32 + reach {
                for x in flake.x as i32 - reach..=flake.x as i32 + reach {
                    if (0..W as i32).contains(&x) && (0..H as i32).contains(&y) {
                        let away = (x as f32 + 0.5 - flake.x).hypot(y as f32 + 0.5 - flake.y);
                        let cover = (flake.radius + 0.5 - away).clamp(0.0, 1.0);
                        mix(&mut frame[y as usize * W + x as usize], colour, cover * strength);
                    }
                }
            }
        }
    }

    fn draw_ground(&self, frame: &mut [Pixel]) {
        for x in 0..W {
            let top = H as f32 - self.ground[x];
            for y in (top.floor().max(0.0) as usize)..H {
                let depth = y as f32 + 1.0 - top;
                let shade = (depth / 40.0).min(1.0);
                let colour = [250.0 - 62.0 * shade, 252.0 - 46.0 * shade, 255.0 - 22.0 * shade];
                mix(&mut frame[y * W + x], colour, depth.min(1.0));
            }
        }
    }

    /// A glow around the star and a cross of rays.
    fn draw_flash(&self, frame: &mut [Pixel]) {
        let light = self.flash();
        if light <= 0.0 {
            return;
        }
        let reach = 20.0 + 38.0 * light;
        for y in (STAR.1 - reach).max(0.0) as usize..((STAR.1 + reach) as usize).min(H) {
            for x in (STAR.0 - reach) as usize..((STAR.0 + reach) as usize).min(W) {
                let (dx, dy) = ((x as f32 + 0.5 - STAR.0).abs(), (y as f32 + 0.5 - STAR.1).abs());
                let glow = (1.0 - dx.hypot(dy) / reach).max(0.0).powi(2) * 0.85;
                let ray = |along: f32, across: f32, length: f32| {
                    let rest = (1.0 - along / length).max(0.0);
                    (1.4 * rest + 0.6 - across).clamp(0.0, 1.0) * rest.sqrt()
                };
                let diagonal = ((dx + dy) * 0.707, (dx - dy).abs() * 0.707);
                let rays = ray(dx, dy, reach).max(ray(dy, dx, reach)).max(ray(diagonal.0, diagonal.1, reach * 0.55));
                mix(&mut frame[y * W + x], [255.0, 246.0, 200.0], (glow + rays).min(1.0) * light);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(seed: u64, steps: usize) -> SnowScene {
        let mut scene = SnowScene::new(seed);
        (0..steps).for_each(|_| scene.advance(0.1, 1.0));
        scene
    }

    #[test]
    fn the_same_seed_gives_the_same_picture() {
        let frame = after(7, 30).render_rgb565_le();
        assert_eq!(frame.len(), 480 * 270 * 2);
        assert_eq!(frame, after(7, 30).render_rgb565_le());
        assert_ne!(frame, after(7, 31).render_rgb565_le());
        assert_ne!(frame, after(8, 30).render_rgb565_le());
    }

    #[test]
    fn snow_piles_up_but_never_buries_the_figures() {
        let mut scene = SnowScene::new(3);
        let start = scene.depth();
        (0..600).for_each(|_| scene.advance(0.1, 1.0));
        let minute = scene.depth();
        assert!(minute > start + 1.0, "visible after a minute: {start} -> {minute}");
        (0..30_000).for_each(|_| scene.advance(0.1, 1.0));
        assert!((scene.depth() - SNOW_FULL).abs() < 0.5, "{}", scene.depth());
        let highest = scene.ground.iter().copied().fold(0.0, f32::max);
        let lowest = scene.ground.iter().copied().fold(f32::MAX, f32::min);
        assert!(highest < SNOW_FULL * 1.8 && lowest > 0.0, "{lowest}..{highest}");
    }

    #[test]
    fn a_flake_just_past_the_left_edge_lands_on_the_panel() {
        let mut scene = SnowScene::new(3);
        // Moves about a millionth of a pixel to the left of 0, which wraps to exactly the width.
        let flake = &mut scene.flakes[0];
        (flake.x, flake.y, flake.swing) = (0.0, H as f32, -0.12 - 1e-6);
        scene.advance(0.1, 1.0);
        assert!(scene.flakes[0].y < 0.0, "landed and started again above the panel");
    }

    #[test]
    fn the_star_flashes_at_uneven_times() {
        let mut scene = SnowScene::new(5);
        let mut starts = Vec::new();
        for step in 1..6000u64 {
            let before = scene.flash();
            scene.advance(0.1, 1.0);
            if before == 0.0 && scene.flash() > 0.0 {
                starts.push(step);
            }
        }
        let gaps: Vec<u64> = starts.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(gaps.len() > 50, "{}", gaps.len());
        assert!(gaps.iter().all(|&g| (15..=120).contains(&g)), "{gaps:?}");
        let different: std::collections::BTreeSet<_> = gaps.iter().collect();
        assert!(different.len() > 20);
    }

    #[test]
    fn speed_changes_the_snow_but_not_the_flashes() {
        let run = |speed: f32| {
            let mut scene = SnowScene::new(9);
            let start = scene.flakes[0].y;
            scene.advance(0.05, speed);
            (scene.flakes[0].y - start, scene.flash_at)
        };
        let ((slow, a), (fast, b)) = (run(0.5), run(1.5));
        assert!((fast / slow - 3.0).abs() < 0.01, "{slow} {fast}");
        assert_eq!(a, b);
    }

    #[test]
    fn a_flash_lights_the_star() {
        let mut scene = SnowScene::new(5);
        let light = |s: &SnowScene| {
            let frame = s.render_rgb565_le();
            let at = |x: usize, y: usize| u16::from_le_bytes([frame[(y * W + x) * 2], frame[(y * W + x) * 2 + 1]]);
            (55..85).map(|y| u32::from(at(440, y) >> 5 & 0x3f)).sum::<u32>()
        };
        while scene.flash() < 1.0 {
            scene.advance(0.1, 1.0);
        }
        let bright = light(&scene);
        while scene.flash() > 0.0 {
            scene.advance(0.1, 1.0);
        }
        assert!(bright > light(&scene) + 50, "{bright} {}", light(&scene));
    }
}
