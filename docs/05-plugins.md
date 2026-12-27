# Bundled plugins: datetime, tasks, mixer, clipboard

Four out-of-process plugins (JSON-RPC 2.0 over loopback WebSocket, see `02-plugin-and-runtime-design.md` section 4) ship in this workspace next to the `clock` sample. All of them are offline: no network, no accounts.

## Installing

| Plugin id | Crate | Manifest | Binary |
|---|---|---|---|
| `clock` (adds the date tiles) | `crates/loopdeck-plugin-clock` | `config/plugins/clock/plugin.toml` | `loopdeck-plugin-clock-date.exe` |
| `tasks` | `crates/loopdeck-plugin-tasks` | `config/plugins/tasks/plugin.toml` | `loopdeck-plugin-task-switcher.exe` |
| `mixer` | `crates/loopdeck-plugin-mixer` | `config/plugins/mixer/plugin.toml` | `loopdeck-plugin-volume-mixer.exe` |
| `clipboard` | `crates/loopdeck-plugin-clipboard` | `config/plugins/clipboard/plugin.toml` | `loopdeck-plugin-clipboard-history.exe` |

1. `cargo build --release -p loopdeck-plugin-clock -p loopdeck-plugin-tasks -p loopdeck-plugin-mixer -p loopdeck-plugin-clipboard` (stop a running `loopdeck-core.exe` first if it holds the binaries: Windows locks running `.exe` files).
2. The daemon scans `plugins_dir` (`config/plugins/*/plugin.toml`). It resolves `command[0]` first inside the plugin folder, then next to `loopdeck-core.exe` (bare file names only). So either leave the binaries in `target\release\` beside the daemon, or copy them into the plugin folder.
3. Start (or hot-reload) the daemon; the plugins start automatically. Logs: `%LOCALAPPDATA%\Loopdeck\logs\plugin-<id>.log`.

Debug helpers (read-only, no daemon needed): `loopdeck-plugin-task-switcher.exe --list` prints the windows it would show; `loopdeck-plugin-volume-mixer.exe --list` prints audio sessions, master and mic state.

Plugin buttons must not carry a `long_press_action` (the plugin then gets no long press; without it the daemon sends `press` and `release` for a tap, and `press`, `long_press`, `release` for a hold). The tile `params` in a profile must be exactly what the plugin echoes back; the plugins do this automatically from the daemon's `tile.render` / `action.trigger`.

## Reaching the example profiles

`config/profiles/plugin-datetime.toml`, `plugin-tasks.toml`, `plugin-mixer.toml` and `plugin-clipboard.toml` have empty `process_names`, so they are never auto-selected and `default_profile` is unchanged. Inside them: round2 locks the profile (stays even when a program with a profile of its own comes to the front, which the task switcher can cause), round3 cycles datetime -> tasks -> mixer -> datetime, round4 returns to `default`, the `主頁` tile does the same.

The `default` profile opens them from its second page (round button 3), and the Windows shortcuts from the tools folder. To enter from another profile, add a button there:

```toml
[[pages.buttons]]
slot = 14
label = "Plugins"
action = { kind = "internal.profile.switch", profile = "plugin-tasks" }
```

Or set `default_profile = "plugin-mixer"` in `config.toml`.

## Date tiles (clock plugin)

Each tile refreshes itself only when its rendered value changes (checked every 10 s, midnight and moon updates arrive within that delay).

| Action | Params | Shows |
|---|---|---|
| `date` | `format` (default `"YYYY-MM-DD"`), `lang` | formatted date; sublabel = weekday unless the format already has one |
| `week` | `lang` (unused) | ISO 8601 week `W50`, sublabel = ISO year (the ISO year can differ from the calendar year) |
| `day_of_year` | none | ordinal day, sublabel `/365` or `/366` |
| `moon` | `lang` | phase name, illumination percent, drawn moon disc (80 px PNG) |

`format` tokens: `YYYY` `YY` `MM` `M` `DD` `D` `dddd` (weekday name) `ddd` (short weekday), `[text]` is literal; aliases `"weekday"` = `dddd`, `"weekday_short"` = `ddd`. `lang`: `"en"` (default) or `"zh-TW"`; it selects weekday and moon phase names.

Moon accuracy: mean synodic month (29.530589 d) from a mean new moon epoch, no ephemeris. The phase age is good to about +-0.6 day (the real Moon is up to ~14 h ahead of or behind the mean); the illuminated percentage is within about 1-2 points near new/full moon and up to about 6 points near the quarters. Waxing moons are lit on the right (northern hemisphere view).

```toml
[[pages.buttons]]
slot = 4
label = "Weekday"
action = { kind = "plugin.action", plugin = "clock", action = "date", params = { format = "dddd", lang = "zh-TW" } }

[[pages.buttons]]
slot = 7
label = "Moon"
action = { kind = "plugin.action", plugin = "clock", action = "moon", params = { lang = "en" } }
```

## Task switcher (`tasks`)

Lists the Alt+Tab windows (visible, titled, not cloaked, not tool or no-activate windows, owned windows only with `WS_EX_APPWINDOW`, shell windows excluded). Polled every second; only tiles whose title, window, foreground or minimized state, or icon changed are sent. Each tile shows the trimmed title, the window icon (PNG, at most 64 px; Store apps such as Calculator have no window icon, so theirs is read from the installed app), a green accent for the foreground window and a `MIN` badge for minimized ones. Tiles without a window are blanked.

Windows keep their tile: activating one does not move it. The first list is in z-order, new windows are added at the end, and closing a window moves the ones after it up. The order starts over when the plugin restarts.

| Action | Params | Behaviour |
|---|---|---|
| `window` | `index` (0-based button index on the page) | tap: activate on release (restore if minimized); long press: close (`WM_CLOSE`) without activating |
| `page_next` / `page_prev` | optional `per_page` | page through the windows (wraps around); sublabel shows `page/pages` |
| `refresh` | none | re-enumerate and resend every tile |

Windows per page = highest `index` seen + 1 (learned from the daemon's `tile.render`), or `per_page` when given on a pager button.

```toml
[[pages.buttons]]
slot = 0
label = "Window 1"
action = { kind = "plugin.action", plugin = "tasks", action = "window", params = { index = 0 } }

[[pages.buttons]]
slot = 14
label = "Next"
action = { kind = "plugin.action", plugin = "tasks", action = "page_next" }
```

## Clipboard history (`clipboard`)

Lists the texts and pictures copied since the plugin started, newest first. Tapping a tile pastes that entry into the focused window.

- A text tile shows the start of the text, and `N 行` when it has several lines. A picture tile shows a thumbnail and the size in pixels. A green accent marks the entry that is on the clipboard now.
- Pasting puts the entry on the clipboard and sends Ctrl+V. It stays on the clipboard afterwards, as with Win+V, and the list keeps its order.
- Copying something that is already listed moves it to the front.
- Up to 50 entries are kept. Texts are limited to 512 Ki UTF-16 units each, and formatting is dropped. Pictures (Print Screen, Snipping Tool, "copy image" in a browser) keep their full size and are stored as PNG, at most 64 megapixels each and 96 MiB together; the oldest pictures drop out first.
- When a program copies text and a picture of it together (spreadsheets do), the text is kept. Copied files and blank text are not recorded.
- Pictures are pasted as PNG and as a plain bitmap. Transparent parts are white in programs that only read the bitmap, and a text-only field ignores a picture.
- Ctrl+V does not reach a window that runs as administrator unless the daemon does too. The entry is then on the clipboard and can be pasted by hand.

Privacy: the history is held in the plugin's memory only. It is never written to disk or logged, and it is gone when the plugin stops. Content that its source marks with `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory = 0` or `Clipboard Viewer Ignore` is skipped; password managers normally set one of these. A password copied from a program that sets none of them is recorded like any other text: long-press its tile to remove it. To turn the plugin off, set `enabled = false` in its `plugin.toml`.

| Action | Params | Behaviour |
|---|---|---|
| `item` | `index` (0-based button index on the page) | tap: paste on release; long press: remove the entry from the history without pasting |
| `page_next` / `page_prev` | none | page through the history (wraps around); sublabel shows `page/pages` |
| `clear` | none | empty the history; the clipboard itself is not changed |

Entries per page = highest `index` seen + 1.

```toml
[[pages.buttons]]
slot = 0
label = "Clip 1"
action = { kind = "plugin.action", plugin = "clipboard", action = "item", params = { index = 0 } }
```

## Volume mixer (`mixer`)

Per-application audio sessions on the default render endpoint (WASAPI), the master output and the default microphone. Sessions are sorted by process name, then pid, so tiles do not jump; expired sessions are hidden, `System` is the system-sounds session. Polled every second and refreshed immediately after an action or dial turn; only changed tiles and dial values are sent. App icons are not shown (text only).

| Action | Params | Behaviour |
|---|---|---|
| `session` | `index`, `mode` = `"select"` (default) or `"mute"` | `mode = "select"`: tap selects, long press toggles mute. `mode = "mute"`: tap toggles mute, long press selects. The action runs on release (a long press does not also run the tap action). Tile: process name, `45%` or `MUTE`, `SEL` badge when selected |
| `page_next` / `page_prev` | optional `per_page` | page through sessions (wraps around) |
| `master_mute` / `mic_mute` | none | toggle mute of the default output / microphone; the tile shows the level |

| Adjustment | Params | Behaviour |
|---|---|---|
| `session_volume` | `index`, `step` | dial changes the volume of the session on that tile |
| `selected_volume` | `step` | dial changes the selected session (the practical layout with two dials) |
| `master_volume` | `step` | default output volume |
| `mic_volume` | `step` | default microphone volume |

`step` is percent per detent (default 2, limited to 1..=25). Volume is clamped to 0..=100. Each adjustment reports `adjustment.value` (`45%`, `MUTE`, `--` when nothing is selected, `N/A` without a device), so a tile can show it with `value_from`:

```toml
[[encoders]]
index = 0
on_rotate = { kind = "plugin.adjustment", plugin = "mixer", adjustment = "selected_volume", params = { step = 2 } }

[[pages.buttons]]
slot = 0
label = "App 1"
action = { kind = "plugin.action", plugin = "mixer", action = "session", params = { index = 0, mode = "select" } }

[[pages.buttons]]
slot = 13
label = "Selected"
value_from = { plugin = "mixer", adjustment = "selected_volume" }
```

## Protocol notes

- A plugin only learns which tiles exist from `tile.render` / `action.trigger`; it sends nothing for buttons it has not been asked about.
- `tile.update` replaces the whole override of the matching buttons, so every update restates all fields it wants to keep.
- Images stay far below the 256 KiB cap (moon about 2 KiB, window icons about 1-3 KiB).
