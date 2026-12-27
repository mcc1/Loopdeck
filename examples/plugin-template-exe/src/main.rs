//! Example plugin: free disk space.
//!
//! Tile `disk`      shows the free space; red when it is below the warning limit.
//!   tap            reads the disk again
//!   long press     switches between free space and percent used
//! Dial `warn_gb`   changes the warning limit
//!
//! Replace the functions below with your own. `loopdeck.rs` does the talking to Loopdeck.

mod loopdeck;

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::time::Duration;

use loopdeck::{Plugin, Tile};
use serde_json::Value;

static PERCENT: AtomicBool = AtomicBool::new(false);
static WARN_GB: AtomicI64 = AtomicI64::new(50);

fn main() {
    let mut plugin = Plugin::new();

    // Data source: runs when the tile appears and then every 60 seconds (None: only when asked).
    plugin.tile("disk", Some(Duration::from_secs(60)), disk);

    // After a tap or long press the tile is read again, so this one has nothing else to do.
    plugin.on_tap("disk", |_params, _loopdeck| {});

    plugin.on_long_press("disk", |_params, loopdeck| {
        PERCENT.fetch_xor(true, Relaxed);
        loopdeck.refresh("disk"); // every disk tile, not only the pressed one
    });

    // `steps` is positive clockwise and negative counter-clockwise. The returned text is shown by
    // buttons that have a matching `value_from`.
    plugin.on_turn("warn_gb", |_params, steps, loopdeck| {
        let limit = (WARN_GB.load(Relaxed) + 10 * steps).max(0);
        WARN_GB.store(limit, Relaxed);
        loopdeck.refresh("disk");
        Some(format!("{limit} GB"))
    });
    plugin.show_value("warn_gb", format!("{} GB", WARN_GB.load(Relaxed)));

    plugin.run() // last line; does not return
}

/// `params` is what the button in the profile says, so one function can serve many tiles.
/// An `Err` keeps the last content, marks the tile with ERR and goes to the log.
fn disk(params: &Value) -> Result<Tile, String> {
    let path = params["path"].as_str().unwrap_or("C:/");
    let (free, total) = disk_space(path)?;
    let free_gb = free as f64 / 1024f64.powi(3);
    let text = if PERCENT.load(Relaxed) {
        format!("{:.0}%", 100.0 * (total - free) as f64 / total as f64)
    } else {
        format!("{free_gb:.0} GB")
    };
    let low = free_gb < WARN_GB.load(Relaxed) as f64;
    Ok(Tile {
        text,
        subtext: path.to_owned(),
        accent_color: if low { "#EF4444" } else { "#22C55E" }.to_owned(),
        ..Tile::default()
    })
}

fn disk_space(path: &str) -> Result<(u64, u64), String> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let (mut free, mut total) = (0, 0);
    // SAFETY: `wide` ends with 0 and both pointers are valid for the call.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(format!("{path}: {}", std::io::Error::last_os_error()));
    }
    Ok((free, total))
}
