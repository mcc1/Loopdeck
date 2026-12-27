# Manual Test Checklist

Everything here passed unit tests, release build and `validate`, but has never been exercised on the desktop or on the physical Live S. Tick items off as they are tested; append new items when a feature lands without a hardware check.

Setup: stop Logitech's `LogiPluginService`, then run `.\target\release\loopdeck-core.exe run --config config\config.toml`.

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

- [ ] Tray commands from `[[ipc.tray_actions]]` reach the plugin (no example uses them any more).

## AI conversations by day (`examples/ai-sessions`)

- [ ] The titles and states are readable on the device, and the colours of the services can be told apart.
- [ ] Swiping right shows the previous day and swiping left the next one, without opening the touched conversation.
- [ ] Tapping a Codex, a Claude and an agy conversation opens that conversation; for agy, an open terminal comes to the front.

## Core gaps (2026-12-13)

- [ ] Two buttons with the same `plugin.action` but different `params`: a plugin `tile.update` with `params` changes only the matching button; without `params` it changes both.
- [ ] `tile.update` with `image_base64` (PNG window/app icon) shows on the tile.
- [ ] A button with `value_from` shows the plugin's `adjustment.value` text as its sublabel and redraws when the value changes.
- [ ] Plugin button (touch and `round2..4`) works on a tap; a swipe that starts on it does nothing to it; the clock plugin stopwatch/counter still toggle once per tap and reset on hold; swiping off a held button still releases.
- [ ] Round-button LEDs dim with `internal.brightness.step`, go dark on idle sleep / `internal.sleep`, and return on wake.
- [ ] Hot reload: edit `[[ipc.tray_actions]]` (tray menu updates), add / remove / change a plugin folder (starts / stops / restarts), fix a plugin that had hit the `ERR` badge (recovers without restarting the daemon); changing `[ipc] listen` only logs "restart required".
- [ ] `internal.plugin.restart` on a button restarts a running plugin and clears an `ERR` badge.
- [ ] Registering a plugin that lacks an action used by a profile (or has an unknown capability) logs exactly one warning.
- [ ] `builtin.sys.launch` with `activate_if_running = true`: focuses the running app (also minimized); starts it when not running.
- [ ] A profile opened by hand stays when a window without a profile comes to the front; Chrome or VS Code still switch.
- [ ] A dial with `internal.profile.step` goes through all profiles in one turn, and 1.5 s later does what the profile on screen binds to it.
- [ ] Foreground UWP app (Calculator) switches to a profile whose `process_names` has `CalculatorApp.exe`.
- [ ] Device still works after the WebSocket decoder change (normal run: touch, dial, buttons, redraw); ping/close frames are not expected from the Live S.
- [ ] `validate` prints a warning for a dial `on_rotate` bound to `builtin.key.tap`; `on_rotate_cw` / `on_rotate_ccw` pair does not warn.

## Screensavers and transport (2026-12-13)

- [ ] Default config (no `screensaver_mode`): idle timeout blanks the screen, backlight 0 and LEDs off exactly as before; any input wakes it.
- [ ] `screensaver_mode = "starfield"`: after the idle timeout the stars appear dimmed (`screensaver_dim_level`), LEDs are off, stars move outward and wrap.
- [ ] `screensaver_mode = "life"`: the board animates with coloured cells, and reseeds by itself after it settles (static or blinker-like for ~8 generations).
- [ ] `screensaver_mode = "snow"`: snow falls smoothly and piles up, the star on the tree flashes at random times, and any input wakes the panel at once.
- [ ] `screensaver_mode = "led_rainbow"`: screen and backlight are off, the four round-button LEDs cycle through hues at the configured interval and respect `brightness`.
- [x] (2026-12-28: 21 ms per frame on a Live S, `snow` runs steadily at about 16 frames per second.) Achievable frame interval on the real device: measure the time of one full `480x270` `0x10 UpdateImage` write (about 259 KiB; NOT measured yet) and the smallest `screensaver_interval_ms` that still looks smooth without the log showing slow writes. Note the result here and adjust the default.
- [ ] Wake latency during a frame write: touch / turn a dial / press a button while a starfield or life frame is being sent; the normal tiles, backlight (`brightness`) and LEDs return promptly and nothing stays garbled.
- [ ] After waking from `starfield` / `life`, all 15 tiles redraw fully (no leftover star or cell pixels), and a plugin `tile.update` that arrived during the screensaver is visible.
- [ ] `internal.sleep` button still blanks (no animation) even when `screensaver_mode` is animated.
- [ ] Hot reload changing `screensaver_mode` / interval / dim level takes effect at once, also while an animation runs; `validate` warns for an interval below 250 ms.
- [ ] LED rainbow wake: LEDs return to the profile colours at the current brightness.
- [ ] SVG icon (`.svg`, up to 1 MiB) on a real tile: fitted, transparency kept, text inside the SVG not rendered.
- [ ] A normal run (touch, dials, buttons, redraws) is unchanged after the ping/close handling in the transport; a cable unplug still reconnects automatically.

## App bridges (2026-12-13)

- [ ] Build `loopdeck-plugin-appbridge`, put it beside `loopdeck-core.exe`, start the daemon: `%LOCALAPPDATA%\Loopdeck\appbridge\token.txt` exists (64 hex, readable only by you) and the plugin log shows `listening on ws://127.0.0.1:47821/bridge`.
- [ ] Install the Chrome extension (Load unpacked, `extensions\chrome`), paste port + token in its options: status `connected`; the `plugin-chrome` profile `connected` tile reads `online`.
- [ ] Install the VS Code extension (folder or `.vsix`), run "Loopdeck: Set bridge token": status bar shows `Loopdeck: connected`; `plugin-vscode` `connected` tile reads `online`.
- [ ] Chrome commands, one tile each: `tab.new`, `tab.close`, `tab.next`, `tab.prev`, `tab.reopen_closed`, `tab.duplicate`, `tab.pin_toggle`, `tab.mute_toggle`, `tab.reload`, `tab.hard_reload`, `window.new`, `window.new_incognito` (opens without "Allow in Incognito"; that setting is only needed for commands and status inside incognito windows), `nav.back`, `nav.forward`.
- [ ] Chrome `open.url` (http/https only), `open.downloads`, `open.history`, `open.bookmarks`, `open.extensions`, `open.settings`; `zoom.in` / `zoom.out` / `zoom.reset` (also with the dial bindings and dial press).
- [ ] VS Code commands: palette, quick open, save, format document, comment, toggle terminal, debug start / stop, git pull / push / sync / commit, a command outside the allow-list (tile shows `denied` + `ERR`), and a denied one (`workbench.extensions.installExtension`).
- [ ] VS Code `terminal.run`: named terminal is created once and reused; unnamed text goes to the active terminal.
- [ ] Status tiles: Chrome `title`, `host`, `tabs`, `audio` (play a video, then mute) follow tab switching, navigation and closing; VS Code `branch` (checkout another branch), `errors` (introduce / fix a syntax error), `debug` (start / stop a session), `file`, `workspace`.
- [ ] Two VS Code windows: commands go to the one you focused last; the status tiles follow it.
- [ ] Offline behavior: with the target app closed, a press does nothing destructive, the tile shows `offline` / `OFF`, and the mark clears when the app connects.
- [ ] Reconnect: restart the daemon (plugin restarts) and watch both extensions reconnect without user action; close and reopen Chrome and VS Code and watch the tiles return from offline; kill and restart `loopdeck-plugin-chrome-vscode.exe` via `internal.plugin.restart`.
- [ ] Token mismatch: paste a wrong token in each extension: both stay `offline` / "rejected or unreachable", tiles show OFF, no command runs; fix the token and they connect without restarting anything.
- [ ] Chrome service-worker sleep/wake: leave Chrome idle for 5+ minutes (check `chrome://serviceworker-internals`), then press a Chrome tile: the command runs and the status tiles are still current; stop the worker there and confirm the 30 s alarm reconnects it.
- [ ] A web page cannot connect: from a normal https page's DevTools console run `new WebSocket("ws://127.0.0.1:47821/bridge")`; it must fail to open.
- [ ] Port in use: start something else on 47821, restart the daemon: the plugin exits with a bind error in its log and the profile tiles show `ERR` after the retries.

## Clipboard history (2026-12-27)

- [ ] `plugin-clipboard`: copy three texts in different apps; they appear newest first, the current one with a green accent.
- [ ] Tap an older tile while a text field has the focus: that text is pasted and the tiles keep their places.
- [ ] Long press a tile: it disappears and nothing is pasted. `清空歷史` empties the list.
- [ ] Take a screenshot (PrtScn, Win+Shift+S) and copy an image in a browser: thumbnails appear undistorted; tapping one pastes it at full size.
- [ ] Copy a password from the password manager in use: no tile appears.

## Plugins: datetime, tasks, mixer (2026-12-13)

Setup: build the three plugin crates in release, keep the binaries beside `loopdeck-core.exe` (or copy them into `config/plugins/<id>/`), start the daemon, switch to `plugin-datetime` / `plugin-tasks` / `plugin-mixer` (see `docs/05-plugins.md`, "Reaching the example profiles") and lock the profile with round2.

- [ ] Daemon log lists plugins `clock`, `tasks`, `mixer` as registered, and no "did not register" warning appears for the three example profiles.
- [ ] `plugin-datetime`: `date` tiles show today's date in the three formats (`YYYY-MM-DD`, `MM/DD`, weekday); the `zh-TW` tiles show the Traditional Chinese weekday; the ISO week tile matches the system week (cross-check a calendar), the day-of-year tile matches today.
- [ ] Date tiles do not flicker or redraw every second (only the clock tile ticks); leave running across midnight and check the date tiles roll over within ~10 s.
- [ ] Moon tile: phase name, percent and disc look plausible against a moon calendar (waxing lit on the right); the 80 px disc is not clipped on the 90x90 tile together with the label; `zh-TW` variant shows the Chinese phase name.
- [ ] `plugin-tasks`: tiles list the visible application windows with title and icon; icons render without a white box (alpha) for a Win32 app, an Electron app and a UWP app; windows on other virtual desktops and tray helpers are not listed.
- [ ] Press a window tile: that window comes to the front (also when minimized, also while another full-screen app is up); foreground tile gets the green accent, minimized windows show `MIN`.
- [ ] Long press a window tile closes that window (a Notepad with unsaved text shows its save prompt, nothing is lost silently), without activating it first.
- [ ] Open/close/retitle a window (browser tab change): the matching tile updates within ~1-2 s and unrelated tiles do not redraw.
- [ ] More windows than tiles: `page_next` / `page_prev` page through them with wrap-around, the pager tiles show `page/pages`; closing windows so that fewer pages remain clamps the page; `refresh` redraws everything.
- [ ] Activating windows does not move any tile; a newly opened window appears at the end; closing one moves the following tiles up.
- [ ] `plugin-mixer`: session tiles list the apps that currently have an audio session (play something in a browser and a player), names and percentages match the Windows Volume Mixer; an app that starts or stops playing appears/disappears within ~1-2 s.
- [ ] Dial 1 (`selected_volume`): tap an app tile (mode `select`) -> `SEL` badge, the "Selected" tile shows its percent, turning dial 1 changes only that app's volume in the Windows Volume Mixer in 2% steps and clamps at 0 and 100.
- [ ] Hold a session tile: mute toggles for that app (tile shows `MUTE` and a red accent), no accidental selection change; tap again/hold again unmutes. Repeat with `mode = "mute"` (tap mutes, hold selects).
- [ ] Dial 2 (`master_volume`) changes the master volume; pressing dial 2 toggles master mute; `master_mute` tile shows level / `MUTE` and follows changes made in Windows within ~1 s.
- [ ] `mic_mute` toggles the default microphone mute and the tile reflects it; with no capture device the tile shows `N/A` and nothing crashes; a `mic_volume` dial binding changes the microphone level.
- [ ] More sessions than tiles: pager tiles page through the sessions; the selection survives paging and a session list reorder; when the selected app exits, `selected_volume` shows `--` and the dial does nothing.
- [ ] Changing the default output device in Windows: master and session tiles follow the new device within a few seconds (sessions re-enumerated on the new endpoint).
- [ ] Hot reload / `internal.plugin.restart` for `tasks` and `mixer`: tiles come back (the daemon re-requests `tile.render`) without restarting the daemon; killing the plugin process makes the daemon restart it.
- [ ] CPU and memory of the three plugin processes stay near idle over 10 minutes (task manager); the tasks plugin does not steal focus or flash windows while only polling.
