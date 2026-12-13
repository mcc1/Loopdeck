//! Pure screensaver frame generators for the Live S panel.
//!
//! Every generator is a deterministic function of an explicit seed and a step counter, so frames
//! can be unit-tested without a device. Frames are full `480x270` Little-Endian RGB565 buffers,
//! ready for the single-packet `0x10 UpdateImage` path.

use loopdeck_proto::{rgb_to_rgb565_u16, LIVE_S_HEIGHT, LIVE_S_WIDTH};

use crate::Rgb;

const W: usize = LIVE_S_WIDTH as usize;
const H: usize = LIVE_S_HEIGHT as usize;

/// Cell edge in pixels; `480 / 6 = 80` columns and `270 / 6 = 45` rows divide the panel exactly.
pub const LIFE_CELL: usize = 6;
pub const LIFE_COLS: usize = W / LIFE_CELL;
pub const LIFE_ROWS: usize = H / LIFE_CELL;
/// Consecutive static or period<=2 generations tolerated before the board is reseeded.
pub const LIFE_STALE_LIMIT: u32 = 8;

/// Number of stars in the starfield.
pub const STAR_COUNT: usize = 160;
/// Steps a star needs to travel from the centre until it wraps back to the centre.
pub const STAR_PERIOD: u64 = 48;
const STAR_MAX_RADIUS: f32 = 300.0;

/// Degrees the rainbow hue advances per step.
pub const RAINBOW_STEP_DEG: u32 = 15;
/// Hue offset between neighbouring round buttons.
pub const RAINBOW_LED_OFFSET_DEG: u32 = 90;

/// Tiny deterministic PRNG (SplitMix64).
#[derive(Debug, Clone)]
pub struct SplitMix64(u64);

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Hash of `(seed, n)`: an independent random value per index.
fn mix(seed: u64, n: u64) -> u64 {
    SplitMix64::new(seed ^ n.wrapping_mul(0xD6E8_FEB8_6659_FD93)).next_u64()
}

struct Canvas(Vec<u16>);

impl Canvas {
    fn new() -> Self {
        Self(vec![0u16; W * H])
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgb) {
        let px = rgb_to_rgb565_u16(c.r, c.g, c.b);
        for yy in y.max(0)..(y + h).min(H as i32) {
            for xx in x.max(0)..(x + w).min(W as i32) {
                self.0[yy as usize * W + xx as usize] = px;
            }
        }
    }

    fn into_le_bytes(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(W * H * 2);
        for p in self.0 {
            out.extend_from_slice(&p.to_le_bytes());
        }
        out
    }
}

/// Position of star `index` at `step` as `(x, y, t)`, `t in [0, 1)` being its travel progress.
/// Stars start at the centre (`t == 0`), accelerate outward and wrap back to the centre.
pub fn star_position(seed: u64, index: usize, step: u64) -> (f32, f32, f32) {
    let h = mix(seed, index as u64);
    let angle = (h & 0xFFFF) as f32 / 65536.0 * std::f32::consts::TAU;
    let phase = (h >> 16) % STAR_PERIOD;
    let t = ((step + phase) % STAR_PERIOD) as f32 / STAR_PERIOD as f32;
    let r = t * t * STAR_MAX_RADIUS;
    (
        W as f32 / 2.0 + r * angle.cos(),
        H as f32 / 2.0 + r * angle.sin(),
        t,
    )
}

/// Renders the starfield at `step` (black background, stars moving outward from the centre).
pub fn starfield_frame_rgb565_le(seed: u64, step: u64) -> Vec<u8> {
    let mut canvas = Canvas::new();
    for i in 0..STAR_COUNT {
        let (x, y, t) = star_position(seed, i, step);
        let size = if t < 0.4 {
            1
        } else if t < 0.75 {
            2
        } else {
            3
        };
        let v = (60.0 + 195.0 * t) as u8;
        canvas.fill_rect(
            x as i32,
            y as i32,
            size,
            size,
            Rgb::new(v, v, v.saturating_add(30)),
        );
    }
    canvas.into_le_bytes()
}

/// Conway's Game of Life on a torus, with age tracking and automatic reseeding.
#[derive(Debug, Clone)]
pub struct LifeBoard {
    cols: usize,
    rows: usize,
    cells: Vec<bool>,
    age: Vec<u16>,
    /// The generation before `cells`, for period-2 detection.
    prev: Option<Vec<bool>>,
    stale_steps: u32,
    seed: u64,
    reseeds: u64,
}

impl LifeBoard {
    /// Random board of the standard `80x45` grid.
    pub fn new(seed: u64) -> Self {
        let mut b = Self::empty(LIFE_COLS, LIFE_ROWS, seed);
        b.randomize();
        b
    }

    /// Board of an arbitrary size with exactly the given live `(x, y)` cells.
    pub fn from_alive(cols: usize, rows: usize, seed: u64, alive: &[(usize, usize)]) -> Self {
        let mut b = Self::empty(cols, rows, seed);
        for &(x, y) in alive {
            b.cells[y * cols + x] = true;
            b.age[y * cols + x] = 1;
        }
        b
    }

    fn empty(cols: usize, rows: usize, seed: u64) -> Self {
        Self {
            cols,
            rows,
            cells: vec![false; cols * rows],
            age: vec![0; cols * rows],
            prev: None,
            stale_steps: 0,
            seed,
            reseeds: 0,
        }
    }

    fn randomize(&mut self) {
        let mut rng = SplitMix64::new(mix(self.seed, self.reseeds));
        for i in 0..self.cells.len() {
            let alive = (rng.next_u64() & 0xFF) < 77; // about 30% density
            self.cells[i] = alive;
            self.age[i] = alive as u16;
        }
        self.prev = None;
        self.stale_steps = 0;
    }

    pub fn is_alive(&self, x: usize, y: usize) -> bool {
        self.cells[y * self.cols + x]
    }

    pub fn alive_count(&self) -> usize {
        self.cells.iter().filter(|c| **c).count()
    }

    /// How many times the board has been reseeded.
    pub fn reseeds(&self) -> u64 {
        self.reseeds
    }

    /// Consecutive generations that were static or repeated the one before.
    pub fn stale_steps(&self) -> u32 {
        self.stale_steps
    }

    /// Advances one generation. Returns `true` when the board was reseeded because it stayed
    /// static or oscillated with period <= 2 for [`LIFE_STALE_LIMIT`] generations.
    pub fn advance(&mut self) -> bool {
        let (cols, rows) = (self.cols, self.rows);
        let mut next = vec![false; cols * rows];
        for y in 0..rows {
            for x in 0..cols {
                let mut n = 0;
                for dy in [rows - 1, 0, 1] {
                    for dx in [cols - 1, 0, 1] {
                        if (dx, dy) != (0, 0) && self.cells[((y + dy) % rows) * cols + (x + dx) % cols] {
                            n += 1;
                        }
                    }
                }
                let alive = self.cells[y * cols + x];
                next[y * cols + x] = matches!((alive, n), (true, 2) | (true, 3) | (false, 3));
            }
        }
        let repeats = next == self.cells || self.prev.as_deref() == Some(next.as_slice());
        for i in 0..next.len() {
            self.age[i] = if next[i] { self.age[i].saturating_add(1) } else { 0 };
        }
        self.prev = Some(std::mem::replace(&mut self.cells, next));
        self.stale_steps = if repeats { self.stale_steps + 1 } else { 0 };
        if self.stale_steps >= LIFE_STALE_LIMIT {
            self.reseeds += 1;
            self.randomize();
            return true;
        }
        false
    }

    /// Renders the board; live cells are coloured by age and position.
    pub fn render_rgb565_le(&self) -> Vec<u8> {
        let mut canvas = Canvas::new();
        let inner = (LIFE_CELL - 1) as i32;
        for y in 0..self.rows {
            for x in 0..self.cols {
                if self.cells[y * self.cols + x] {
                    let hue = (self.age[y * self.cols + x] as u32 * 20 + (x + y) as u32 * 4) % 360;
                    canvas.fill_rect(
                        (x * LIFE_CELL) as i32,
                        (y * LIFE_CELL) as i32,
                        inner,
                        inner,
                        hue_to_rgb(hue as u16),
                    );
                }
            }
        }
        canvas.into_le_bytes()
    }
}

/// Fully saturated colour for a hue in degrees (wraps modulo 360), integer math only.
pub fn hue_to_rgb(hue_deg: u16) -> Rgb {
    let h = hue_deg % 360;
    let f = ((h % 60) as u32 * 255 / 60) as u8;
    let (r, g, b) = match h / 60 {
        0 => (255, f, 0),
        1 => (255 - f, 255, 0),
        2 => (0, 255, f),
        3 => (0, 255 - f, 255),
        4 => (f, 0, 255),
        _ => (255, 0, 255 - f),
    };
    Rgb::new(r, g, b)
}

/// Hue (degrees, `0..360`) of round-button LED `led` (`0..4`) at `step`.
pub fn rainbow_hue_deg(step: u64, led: usize) -> u16 {
    (((step % 360) as u32 * RAINBOW_STEP_DEG + led as u32 * RAINBOW_LED_OFFSET_DEG) % 360) as u16
}

/// Colours of the four round-button LEDs at `step` (unscaled; callers apply the brightness level).
pub fn rainbow_led_colors(step: u64) -> [Rgb; 4] {
    std::array::from_fn(|i| hue_to_rgb(rainbow_hue_deg(step, i)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(frame: &[u8], x: usize, y: usize) -> u16 {
        let i = (y * W + x) * 2;
        u16::from_le_bytes([frame[i], frame[i + 1]])
    }

    #[test]
    fn grid_divides_panel_exactly() {
        assert_eq!(LIFE_COLS * LIFE_CELL, 480);
        assert_eq!(LIFE_ROWS * LIFE_CELL, 270);
    }

    #[test]
    fn starfield_is_deterministic_and_full_size() {
        let a = starfield_frame_rgb565_le(7, 3);
        assert_eq!(a.len(), 480 * 270 * 2);
        assert_eq!(a, starfield_frame_rgb565_le(7, 3));
        assert_ne!(a, starfield_frame_rgb565_le(7, 4));
        assert_ne!(a, starfield_frame_rgb565_le(8, 3));
        assert_eq!(px(&a, 0, 0), 0); // background stays black
    }

    #[test]
    fn stars_move_outward_and_wrap_to_the_centre() {
        let dist = |step| {
            let (x, y, _) = star_position(42, 5, step);
            ((x - 240.0).powi(2) + (y - 135.0).powi(2)).sqrt()
        };
        let mut wraps = 0;
        for s in 0..STAR_PERIOD {
            let (_, _, t0) = star_position(42, 5, s);
            let (_, _, t1) = star_position(42, 5, s + 1);
            if t1 < t0 {
                wraps += 1;
                assert!(dist(s + 1) < 1.0, "a wrapped star restarts at the centre");
            } else {
                assert!(dist(s + 1) > dist(s), "stars move outward");
            }
        }
        assert_eq!(wraps, 1);
    }

    #[test]
    fn starfield_draws_a_star_at_the_centre_on_wrap() {
        // Find a step where star 0 is exactly at t == 0 and check its centre pixel is lit.
        let step = (0..STAR_PERIOD)
            .find(|s| star_position(1, 0, *s).2 == 0.0)
            .unwrap();
        let f = starfield_frame_rgb565_le(1, step);
        assert_eq!(px(&f, 240, 135), rgb_to_rgb565_u16(60, 60, 90));
    }

    #[test]
    fn life_blinker_oscillates() {
        let mut b = LifeBoard::from_alive(8, 8, 1, &[(2, 3), (3, 3), (4, 3)]);
        assert!(!b.advance());
        for (x, y) in [(3, 2), (3, 3), (3, 4)] {
            assert!(b.is_alive(x, y));
        }
        assert_eq!(b.alive_count(), 3);
        b.advance();
        for (x, y) in [(2, 3), (3, 3), (4, 3)] {
            assert!(b.is_alive(x, y));
        }
        assert_eq!(b.alive_count(), 3);
    }

    #[test]
    fn life_block_is_still() {
        let mut b = LifeBoard::from_alive(8, 8, 1, &[(1, 1), (2, 1), (1, 2), (2, 2)]);
        b.advance();
        for (x, y) in [(1, 1), (2, 1), (1, 2), (2, 2)] {
            assert!(b.is_alive(x, y));
        }
        assert_eq!(b.alive_count(), 4);
        assert_eq!(b.stale_steps(), 1);
    }

    #[test]
    fn life_reseeds_after_stale_limit() {
        let mut b = LifeBoard::from_alive(8, 8, 9, &[(1, 1), (2, 1), (1, 2), (2, 2)]);
        for _ in 0..LIFE_STALE_LIMIT - 1 {
            assert!(!b.advance());
        }
        assert_eq!(b.reseeds(), 0);
        assert!(b.advance());
        assert_eq!(b.reseeds(), 1);
        assert_eq!(b.stale_steps(), 0);
        assert!(b.alive_count() > 4, "reseeded board is repopulated");
    }

    #[test]
    fn life_reseeds_period_two_oscillator() {
        let mut b = LifeBoard::from_alive(8, 8, 3, &[(2, 3), (3, 3), (4, 3)]);
        let mut reseeded_at = None;
        for i in 1..=LIFE_STALE_LIMIT + 2 {
            if b.advance() {
                reseeded_at = Some(i);
                break;
            }
        }
        assert_eq!(reseeded_at, Some(LIFE_STALE_LIMIT + 1));
    }

    #[test]
    fn life_frame_is_deterministic_and_colours_live_cells() {
        let b = LifeBoard::from_alive(LIFE_COLS, LIFE_ROWS, 5, &[(0, 0)]);
        let f = b.render_rgb565_le();
        assert_eq!(f.len(), 480 * 270 * 2);
        assert_ne!(px(&f, 2, 2), 0); // inside the live cell
        assert_eq!(px(&f, 5, 5), 0); // gap pixel
        assert_eq!(px(&f, 100, 100), 0); // dead cell
        assert_eq!(LifeBoard::new(11).render_rgb565_le(), LifeBoard::new(11).render_rgb565_le());
        assert_ne!(LifeBoard::new(11).render_rgb565_le(), LifeBoard::new(12).render_rgb565_le());
    }

    #[test]
    fn hue_wraps_and_hits_primaries() {
        assert_eq!(hue_to_rgb(0), Rgb::new(255, 0, 0));
        assert_eq!(hue_to_rgb(120), Rgb::new(0, 255, 0));
        assert_eq!(hue_to_rgb(240), Rgb::new(0, 0, 255));
        assert_eq!(hue_to_rgb(360), hue_to_rgb(0));
        assert_eq!(hue_to_rgb(725), hue_to_rgb(5));
    }

    #[test]
    fn rainbow_cycles_and_offsets_leds() {
        let cycle = 360 / RAINBOW_STEP_DEG as u64;
        assert_eq!(rainbow_hue_deg(0, 0), 0);
        assert_eq!(rainbow_hue_deg(1, 0), 15);
        assert_eq!(rainbow_hue_deg(cycle, 2), rainbow_hue_deg(0, 2));
        assert_eq!(rainbow_hue_deg(0, 1), 90);
        let c = rainbow_led_colors(0);
        assert_eq!(c[0], Rgb::new(255, 0, 0));
        assert_eq!(c[2], hue_to_rgb(180));
    }
}
