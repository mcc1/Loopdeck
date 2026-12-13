# Manual Test Checklist

Everything here passed unit tests, release build and `validate`, but has never been exercised on the desktop or on the physical Live S. Tick items off as they are tested; append new items when a feature lands without a hardware check.

Setup: stop Logitech's `LogiPluginService`, then run `.\target\release\loopdeck-daemon.exe run --config config\config.toml`.

## Review fixes (2026-12-13)

- [ ] Idle sleep: screen blanks after the configured idle time and stays blank while the device only emits log packets; a touch, dial or button wakes it.
- [ ] Dial bound to `internal.brightness.step` (`on_rotate`) changes brightness in both directions; dial bound to `internal.page.next` flips one page per detent.
- [ ] Dial bound to `plugin.action` reaches the plugin once per detent.
- [ ] Hot reload with a bad key name, an unknown `internal.profile.switch` target, or an `internal.*` step inside a macro is rejected with a readable message and the old config stays active.
- [ ] Kill and restart a plugin process quickly (or let it reconnect): tiles still respond afterwards.
- [ ] `%LOCALAPPDATA%\Loopdeck\logs\plugin-<id>.log` receives plugin stdout/stderr.
- [ ] `builtin.sys.open_url` with a URL containing `&` opens the full URL.
- [ ] `builtin.key.text` containing a newline and a tab types Enter and Tab (Notepad, and a chat app).

## Builtin actions ported from the vendor plugins (2026-12-13)

- [ ] `builtin.key.hold` with a lone `alt` activates the menu bar.
- [ ] `builtin.mouse.wheel` with `horizontal = true`; with `modifiers = ["ctrl"]` (zoom).
- [ ] `builtin.mouse.click` with `count = 2` and `count = 3`; with modifiers.
- [ ] `builtin.mouse.move` direction and dial scaling.
- [ ] `builtin.clipboard.transform`: every op, including `plain_text` on rich content and `clear`.
- [ ] `builtin.key.text` variables (`%date%`, `%time%`, `%weekday%`, `%%`); `via_clipboard = true` pastes and then restores the previous clipboard text.
- [ ] `builtin.sys.lock_workstation`.
- [ ] `builtin.sys.focus_window`: minimized target, background target, target missing (error logged). Foreground-lock refusal is the main risk.
- [ ] `builtin.sys.open_uri`: `ms-settings:`, `ms-screenclip:`, `shell:`, `calculator:`.
- [ ] `builtin.audio.input_volume_step` and `builtin.audio.input_toggle_mute` on the default microphone.
- [ ] `builtin.audio.play_sound` with a real `.wav`.
- [ ] `internal.follow_app.toggle` / `.set`: profile following stops and resumes.
- [ ] New key names: `browser_back`, `browser_forward`, `browser_refresh`, `launch_mail`, `launch_app1`, `launch_app2`, `num_lock`, `scroll_lock`. (`sleep` suspends the PC.)
- [ ] Profile `windows-shortcuts`: all three pages, Prev/Next/Home tiles, round buttons and dials.

## Earlier work not yet confirmed on hardware

- [ ] Tray commands from `[[ipc.tray_actions]]` (ai-sessions example) reach the plugin.

## Core gaps (2026-12-13)

- [ ] Two buttons with the same `plugin.action` but different `params`: a plugin `tile.update` with `params` changes only the matching button; without `params` it changes both.
- [ ] `tile.update` with `image_base64` (PNG window/app icon) shows on the tile.
- [ ] A button with `value_from` shows the plugin's `adjustment.value` text as its sublabel and redraws when the value changes.
- [ ] Plugin button (touch and `round2..4`) sends `press` on touch-down and `release` on touch-up; the clock plugin stopwatch/counter still toggle once per tap and reset on hold; swiping off a held button still releases.
- [ ] Round-button LEDs dim with `internal.brightness.step`, go dark on idle sleep / `internal.sleep`, and return on wake.
- [ ] Hot reload: edit `[[ipc.tray_actions]]` (tray menu updates), add / remove / change a plugin folder (starts / stops / restarts), fix a plugin that had hit the `ERR` badge (recovers without restarting the daemon); changing `[ipc] listen` only logs "restart required".
- [ ] `internal.plugin.restart` on a button restarts a running plugin and clears an `ERR` badge.
- [ ] Registering a plugin that lacks an action used by a profile (or has an unknown capability) logs exactly one warning.
- [ ] `builtin.sys.launch` with `activate_if_running = true`: focuses the running app (also minimized); starts it when not running.
- [ ] Foreground UWP app (Calculator) switches to a profile whose `process_names` has `CalculatorApp.exe`.
- [ ] Device still works after the WebSocket decoder change (normal run: touch, dial, buttons, redraw); ping/close frames are not expected from the Live S.
- [ ] `validate` prints a warning for a dial `on_rotate` bound to `builtin.key.tap`; `on_rotate_cw` / `on_rotate_ccw` pair does not warn.

## Screensavers and transport (2026-12-13)

- [ ] Default config (no `screensaver_mode`): idle timeout blanks the screen, backlight 0 and LEDs off exactly as before; any input wakes it.
- [ ] `screensaver_mode = "starfield"`: after the idle timeout the stars appear dimmed (`screensaver_dim_level`), LEDs are off, stars move outward and wrap.
- [ ] `screensaver_mode = "life"`: the board animates with coloured cells, and reseeds by itself after it settles (static or blinker-like for ~8 generations).
- [ ] `screensaver_mode = "led_rainbow"`: screen and backlight are off, the four round-button LEDs cycle through hues at the configured interval and respect `brightness`.
- [ ] Achievable frame interval on the real device: measure the time of one full `480x270` `0x10 UpdateImage` write (about 259 KiB; NOT measured yet) and the smallest `screensaver_interval_ms` that still looks smooth without the log showing slow writes. Note the result here and adjust the default.
- [ ] Wake latency during a frame write: touch / turn a dial / press a button while a starfield or life frame is being sent; the normal tiles, backlight (`brightness`) and LEDs return promptly and nothing stays garbled.
- [ ] After waking from `starfield` / `life`, all 15 tiles redraw fully (no leftover star or cell pixels), and a plugin `tile.update` that arrived during the screensaver is visible.
- [ ] `internal.sleep` button still blanks (no animation) even when `screensaver_mode` is animated.
- [ ] Hot reload changing `screensaver_mode` / interval / dim level takes effect on the next idle sleep; `validate` warns for an interval below 250 ms.
- [ ] LED rainbow wake: LEDs return to the profile colours at the current brightness.
- [ ] SVG icon (`.svg`, up to 1 MiB) on a real tile: fitted, transparency kept, text inside the SVG not rendered.
- [ ] A normal run (touch, dials, buttons, redraws) is unchanged after the ping/close handling in the transport; a cable unplug still reconnects automatically.
