//! Hours of random use with the example configuration must not panic: whatever happens on the
//! panel, in plugins or in the foreground, a panic would leave the user with a dead device.

use std::path::Path;
use std::time::{Duration, Instant};

use loopdeck_proto::parse_event;
use loopdeck_render::{parse_hex_color, SplitMix64, TileRenderer};
use loopdeck_runtime::{ConfigStore, PluginTileOverride, RuntimeEffect, RuntimeState, ScreensaverMode};

const TEXTS: [&str; 8] =
    ["", " ", "中文標題很長很長很長很長很長", "a b\nc\r\n\n", "WWWWWWWWWWWWWWWWWWWWWWWW", "👩‍👩‍👧 é", "\u{0}\u{feff}", "#12"];
const COLOURS: [&str; 6] = ["#ff0000", "紅色", "#12é45", "", "#", "ééé"];

struct Random(SplitMix64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        (self.0.next_u64() % n as u64) as usize
    }
    fn of<T: Clone>(&mut self, list: &[T]) -> T {
        list[self.below(list.len())].clone()
    }
}

fn play(seed: u64, mode: ScreensaverMode, steps: usize) {
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/config.toml");
    let mut store = ConfigStore::load(&config).unwrap();
    store.app.device.screensaver_mode = mode;
    store.app.device.screensaver_timeout_sec = 20;
    let mut random = Random(SplitMix64::new(seed));
    let mut now = Instant::now();
    let mut state = RuntimeState::new(store.clone(), now);
    state.set_screensaver_seed(Some(seed));
    let mut renderer = TileRenderer::new(None);
    let (mut plugins, mut frames) = (Vec::new(), 0);
    for _ in 0..steps {
        now += Duration::from_millis([5, 40, 200, 900][random.below(4)]);
        // Now and then nobody touches it for a while.
        let quiet = if random.below(300) == 0 { 400 } else { 0 };
        for _ in 0..quiet {
            now += Duration::from_millis(250);
            for effect in state.tick(now) {
                frames += usize::from(matches!(effect, RuntimeEffect::ScreensaverFrame(_)));
            }
            state.screensaver_frame_done(now);
        }
        let mut effects = match random.below(12) {
            0..=8 => {
                // Any packet the device could send, valid or not.
                let mut packet = vec![0, random.of(&[0x00, 0x01, 0x4d, 0x6d, 0x52, 0x72]), 0];
                let length = random.of(&[2, 2, 6, 6, 0, 1, 9]);
                packet.extend((0..length).map(|_| random.of(&[0u8, 1, 2, 7, 8, 9, 10, 60, 130, 200, 255])));
                match parse_event(&packet) {
                    Ok(event) => state.handle_event(&event, now),
                    Err(_) => Vec::new(),
                }
            }
            9 => state.handle_foreground_app(random.of(&[None, Some("Code.exe"), Some("chrome.exe"), Some("記事本.exe")]), now),
            10 if !plugins.is_empty() => {
                let (plugin, action, params): (String, String, serde_json::Value) = random.of(&plugins);
                let tile = PluginTileOverride {
                    label: Some(random.of(&TEXTS).to_owned()),
                    sublabel: Some(random.of(&TEXTS).to_owned()),
                    badge: Some(random.of(&TEXTS).to_owned()),
                    bg: parse_hex_color(random.of(&COLOURS)).ok(),
                    icon_bytes: random.of(&[None, Some(b"<svg/>".to_vec()), Some(vec![0x89, b'P', b'N', b'G'])]),
                    ..Default::default()
                };
                let mut effects = state.handle_plugin_tile_update_for(&plugin, &action, Some(&params), tile);
                effects.extend(state.handle_adjustment_value(&plugin, &action, None, random.of(&TEXTS)));
                if random.below(20) == 0 {
                    effects.extend(state.handle_plugin_fault(&plugin));
                }
                effects
            }
            _ if random.below(20) == 0 => state.reload_config(store.clone(), now),
            _ => state.poll_long_press(now),
        };
        effects.extend(state.tick(now));
        for effect in effects {
            match effect {
                RuntimeEffect::RenderTiles(tiles) => {
                    for (slot, tile) in tiles {
                        assert!(slot < 15);
                        assert_eq!(renderer.render_tile_rgb565_le(&tile).len(), 90 * 90 * 2);
                    }
                }
                RuntimeEffect::RequestPluginTileRender { plugin, action, params } if plugins.len() < 500 => {
                    plugins.push((plugin, action, params));
                }
                RuntimeEffect::ScreensaverFrame(_) => frames += 1,
                _ => {}
            }
        }
        state.screensaver_frame_done(now);
    }
    assert!(!plugins.is_empty(), "plugin tiles were on screen");
    assert_eq!(frames > 0, !matches!(mode, ScreensaverMode::Blank | ScreensaverMode::LedRainbow), "{mode:?}");
}

#[test]
fn random_use_does_not_panic() {
    use ScreensaverMode::*;
    let steps = std::env::var("RANDOM_USE_STEPS").ok().and_then(|n| n.parse().ok()).unwrap_or(2_000);
    let seed = std::env::var("RANDOM_USE_SEED").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    std::thread::scope(|scope| {
        for (n, mode) in [Blank, Starfield, Life, Snow, LedRainbow].into_iter().enumerate() {
            scope.spawn(move || play(seed * 10 + n as u64, mode, steps));
        }
    });
}
