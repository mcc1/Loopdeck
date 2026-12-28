# Loopdeck

An offline, account-free Rust replacement daemon and out-of-process JSON-RPC 2.0 plugin host for the **Loupedeck Live S** (`USB VID 0x2EC2 / PID 0x0006`).

Built from static analysis and live hardware verification to replace the abandoned vendor software with local TOML configuration, native Win32 actions, and language-agnostic plugins—without cloud logins, license gates, or telemetry.

## Privacy & Offline Guarantee

- **Zero account gates**: No Logi ID / MSAL login, no marketplace checks, no cloud profile sync.
- **Zero telemetry**: Core crates (`loopdeck-proto`, `loopdeck-device`, `loopdeck-render`, `loopdeck-runtime`, `loopdeck-daemon`) contain no outbound HTTP/HTTPS clients, Sentry/Scarif reporting, or background binary downloaders.
- **Loopback-only plugin IPC**: `loopdeck-ipc` only permits loopback addresses (`127.0.0.1` / `::1`) and authenticates child processes with per-run random bearer tokens.

## Features

- **Full Live S hardware support**:
  - Auto-discovery of `VID 0x2EC2 / PID 0x0006` over USB CDC-ACM (`9600 8N2`) + WebSocket upgrade and automatic 100ms serial break recovery/disconnect handling.
  - 3x5 touch grid (`15` x `90x90` tiles on a `480x270` Little-Endian RGB565 panel) with horizontal swipes that change the page or run an action, press/long-press gestures, and nested folders.
  - Full-frame `480x270` single-packet (`0x10 UpdateImage`) redraws on page/folder/app changes with an in-memory tile cache (`90x90` single-tile updates for single-slot changes).
  - Left dial pair (`LeftEncoder1`, `LeftEncoder2` rotation + press) and 4 physical round buttons (`RoundButton1` left + `RoundButton2..4` right top-to-bottom) with RGB LED control and backlight brightness (`0..=10`) + an idle screensaver (`blank` by default; optional `starfield`, `life`, `snow`, `led_rainbow`, see [Screensavers](#screensavers)).
- **Native Win32 execution & hot reload**:
  - Keyboard shortcuts, key taps, timed key holds (`builtin.key.hold`), Unicode text with `%date%`-style variables or clipboard paste (`builtin.key.text`), browser/launch/sleep/lock keys, mouse clicks (1-3x, with modifiers), vertical/horizontal wheel (with modifiers), and relative mouse moves (`SendInput`).
  - Clipboard text transforms (`builtin.clipboard.transform`: clear, plain_text, upper, lower, title, sentence, toggle_case, url_encode, url_decode).
  - System actions: `builtin.sys.launch`, `open_url`, `open_path`, `open_uri` (`ms-settings:`, `ms-screenclip:`, `shell:`, `calculator:` only), `lock_workstation`, and `focus_window` (by process name and optional title substring).
  - Master volume/mute, default-microphone volume/mute (`builtin.audio.input_volume_step` / `input_toggle_mute`), `.wav` playback (`builtin.audio.play_sound`), and per-process audio session volume/mute via Windows WASAPI (`IAudioEndpointVolume`, `IAudioSessionManager2`).
  - Profiles opened by hand stay open, and a dial or button can go through them (`internal.profile.step`).
  - Automatic profile switching based on the Windows foreground process (`GetForegroundWindow`), a runtime on/off switch for it (`internal.follow_app.toggle` / `internal.follow_app.set`), toggleable app lock, multi-step macros, and debounced TOML hot-reload (`notify`).
  - Ready-made `config/profiles/windows-shortcuts.toml` profile (Windows, system/media, and edit/browser shortcut pages).
  - TrueType system font rendering (`ab_glyph`, CJK-capable e.g. `msjhbd.ttc`) + PNG icon support (`image`). Tile icons may be SVG files (`.svg`, up to 1 MiB): they are rasterized offline to fit the tile with their transparency kept, and text and external images inside an SVG are not rendered.
- **Out-of-process JSON-RPC 2.0 plugin host (`loopdeck-ipc`)**:
  - Discovers `config/plugins/*/plugin.toml` manifests, spawns child processes in any language, auto-restarts crashed plugins with exponential backoff (`1s -> 2s -> 4s -> 8s -> 16s`), and flags faulted plugins with an `ERR` badge.
  - Includes a working reference plugin (`loopdeck-plugin-clock`) providing live clock, stopwatch, and counter tiles.

## Workspace Crates

| Crate | Purpose |
|---|---|
| `loopdeck-proto` | Stateless WebSocket framing, `[len, msg_type, tid]` packets, hardware commands/events, `3x5` grid & RGB565 LE helpers |
| `loopdeck-device` | USB serial port discovery, WebSocket handshake/break recovery, transaction correlation, `LiveSConnection` |
| `loopdeck-probe` | Standalone CLI diagnostic probe (`list`, `check`, `display`, `events`) |
| `loopdeck-render` | Cached `90x90` tile renderer, CJK/icon compositing, `480x270` full-screen composer, `DirtyTracker` |
| `loopdeck-runtime` | TOML config/profile loader & validator, `RuntimeState` machine, Win32 input/audio/window/launch executors |
| `loopdeck-ipc` | Loopback WebSocket JSON-RPC 2.0 server and supervised plugin runner |
| `loopdeck-daemon` | Builds `loopdeck-core.exe`, the main CLI & daemon loop, and `Loopdeck.exe`, which starts it without a window (`init`, `validate`, `run`) with hot-reload and reconnect |
| `loopdeck-settings` | The settings window (Slint): edits the profiles and `config.toml` and keeps their comments |
| `loopdeck-plugin-clock` | Example out-of-process plugin providing live `clock`, `stopwatch`, and `counter` actions |

## Install (Windows)

1. Download `loopdeck-<version>-windows-x64-setup.exe` from [Releases](https://github.com/mcc1/Loopdeck/releases) and run it. It needs no administrator rights. It is not code-signed, so Windows may warn: compare the SHA-256 in `SHA256SUMS.txt` if you like, then choose **More info**, **Run anyway**.
2. Exit the Logitech / Loupedeck software and disable `LogiPluginService` in Task Manager, Startup apps. It takes the device's serial port; Loopdeck reminds you when that happens.

Setup installs to `%USERPROFILE%\Loopdeck`, adds a Start menu entry and can start Loopdeck at sign-in. Run a newer setup to update: it closes and restarts Loopdeck and keeps your configuration in `Loopdeck\config`. Remove it in Windows Settings, Apps; the configuration stays.

## Settings window

Choose **Button and dial settings** in the tray menu, or **Loopdeck Settings** in the Start menu. Click a button or dial in the picture of the device and choose what a tap, long press, turn or press does. Drag a tile onto another to exchange them. **Basic settings** has the brightness, idle time and animation, and similar. Loopdeck uses the changes as soon as you save.

The window edits the same text files you can edit yourself, and changes only what you changed: comments and everything else stay. The first save keeps the former file as `<name>.toml.bak`. New profiles, and the programs a profile belongs to, are still set in the files. The window is in English and Traditional Chinese.

## Quick Start (Windows)

> **Important**: Stop Logitech's background service (`LogiPluginService`) before running `loopdeck-daemon` or `loopdeck-probe`, because only one process can open the device COM port at a time.

1. Build the daemon and example plugin in release mode:

   ```pwsh
   cargo build --release -p loopdeck-daemon -p loopdeck-plugin-clock
   ```

2. Initialize starter configuration (already generated under `config/`, or create in a custom folder):

   ```pwsh
   .\target\release\loopdeck-core.exe init --dir config
   .\target\release\loopdeck-core.exe validate --config config\config.toml
   ```

3. Run the daemon:

   ```pwsh
   .\target\release\loopdeck-core.exe run
   ```

   `validate` warns (but still passes) when a dial's `on_rotate` is bound to an action that ignores direction (key taps, clicks, `sys.*`, ...): use `on_rotate_cw` / `on_rotate_ccw` there. It also rejects unknown key and mouse button names, unknown page/folder/profile references (including round buttons and dials), and `internal.*` or `plugin.*` steps inside `builtin.macro`, and `internal.plugin.restart` for a plugin id that has no manifest.

   Hot reload also rebuilds `[[ipc.tray_actions]]` and the plugin list (new plugins start, removed ones stop, changed ones restart, faulted ones get another chance); changing `[ipc] enabled` / `listen` needs a daemon restart (a warning says so). Round-button LEDs follow the backlight level and go dark while the screen sleeps. `builtin.sys.launch` accepts `activate_if_running = true` to focus an already running app instead of starting another, and `internal.plugin.restart` (`{ kind = "internal.plugin.restart", plugin = "my-plugin" }`) restarts a plugin and clears its `ERR` badge. Profiles for UWP apps match their real process (e.g. `CalculatorApp.exe`), not `ApplicationFrameHost.exe`.

   Edit `config\config.toml` or `config\profiles\*.toml` while running—changes validate and hot-reload automatically. On Page 2 (`System & Browser`), slots 5–7 run live tiles from `loopdeck-plugin-clock` and slots 8–13 open the pages of the bundled plugins.

### Everyday use from a checkout

The same layout as the setup program, from your own build:

```pwsh
cargo build --release --workspace
.\scripts\install.ps1
```

This copies the programs to `%USERPROFILE%\Loopdeck\bin` and, the first time, the example configuration to `%USERPROFILE%\Loopdeck\config`. It also adds a shortcut to the Startup folder that runs Loopdeck without a window. Edit the copy in `Loopdeck\config`; the repository's `config\` is only the example.

- **Update:** exit Loopdeck from the tray, build, run the script again. Your configuration is kept.
- **Start or stop by hand:** open the `Loopdeck` shortcut (`shell:startup`), or choose **Exit Loopdeck** in the tray.
- **Turn autostart off:** `.\scripts\install.ps1 -NoAutostart`, or Task Manager, Startup apps.
- **Remove:** `.\scripts\install.ps1 -Uninstall` (keeps the configuration).
- **Log:** `%LOCALAPPDATA%\Loopdeck\logs\daemon.log`; the previous run is `daemon.old.log`.
- **After a crash** Loopdeck starts again within a few seconds and shows a Windows notification. If it crashes four times in ten minutes it stops and says so.

Logitech's `LogiPluginService` also starts at sign-in and takes the serial port. Disable it in Task Manager, Startup apps. If it is using the Live S, Loopdeck shows a Windows notification and connects by itself once it is closed.

### Windows notification area

On Windows, `run` shows the tray menu by default. Use `--no-tray` for a console-only session:

```pwsh
.\target\release\loopdeck-core.exe run --no-tray
```

Right-click **Loopdeck** in the notification area (check the hidden-icons arrow if needed). The menu shows whether Live S is connected, paused, or waiting for the device. Use **Open config folder** to open the directory for the current configuration or **Reload config** to apply changes using the same validation as hot reload. Reload results appear in the daemon log.

The tray follows the first supported language in your Windows display-language preferences when the menu opens. It supports Traditional Chinese, Japanese, German, and English, with English as the fallback. Live S tile labels come from the active profile's TOML file.

**Pause connection** turns off the panel and LEDs, releases the serial port and stops forwarding device input. **Reconnect** restores the connection and redraws the active layout. **Exit Loopdeck** shuts down the daemon and its plugin processes. The command still uses the launching console for logging and Ctrl+C.

### Screensavers

After `[device] screensaver_timeout_sec` seconds without input (`0` disables it) the panel sleeps. Choose what it does in `config.toml`:

```toml
[device]
screensaver_timeout_sec = 300
screensaver_mode = "blank"      # blank (default) | starfield | life | snow | led_rainbow
screensaver_interval_ms = 1000  # animation frame interval, minimum 250; for snow only the speed
screensaver_dim_level = 2       # backlight 0..=10 while starfield / life / snow run
```

- `blank`: backlight off, black screen, LEDs off (the behaviour before this setting existed).
- `starfield`: stars fly outward from the centre and wrap. `life`: Conway's Game of Life (80x45 grid of 6 px cells) that reseeds itself when the board is static or oscillates with period <= 2 for 8 generations. Both draw full `480x270` frames through the single-packet `0x10 UpdateImage` path with the backlight at `screensaver_dim_level` and the LEDs off.
- `snow`: a Christmas night with a snowman and a tree. Snow falls and piles up over about five minutes, and the star on the tree flashes at random times.
- `led_rainbow`: screen and backlight off, the four round-button LEDs cycle through hues (scaled by `brightness`).

The link is slow for a ~259 KiB frame and its real frame rate is unmeasured, so the interval is a minimum: the next frame is scheduled only after the previous write finished (frames are dropped, never queued). Any touch, dial or button wakes the device and restores the normal screen, backlight and LEDs; the `internal.sleep` action always blanks regardless of the mode. Existing configs without these keys keep the blank behaviour.

### Pending Live S hardware checks

Follow the [acceptance run](examples/acceptance/README.md). It uses a disposable copy of `config\` with dedicated test pages; the full list of open items is in [docs/04-manual-test-checklist.md](docs/04-manual-test-checklist.md).

## Writing a Plugin (Choice A IPC)

Start with [docs/07-writing-plugins.md](docs/07-writing-plugins.md): copy the Python template [examples/plugin-template](examples/plugin-template), edit one file, test it without the device and drop the folder into `plugins\`. No compiling. For a plugin that others can run without Python, use the `.exe` template [examples/plugin-template-exe](examples/plugin-template-exe). The rest of this section is the protocol summary.

The [AI Sessions example](examples/ai-sessions/README.md) lists the Codex, Claude and agy conversations of a day with their state, without any setup; a swipe goes to another day and a tap opens the conversation.

Place a `plugin.toml` manifest inside `config\plugins\<your-plugin>\`:

```toml
id = "my-plugin"
name = "My Plugin"
version = "0.1.0"
command = ["python", "main.py"] # or ["./my-plugin.exe"]
capabilities = ["actions", "adjustments", "tile_render"]
```

When spawned, the plugin receives:

- `LOOPDECK_WS_URL`: `ws://127.0.0.1:<port>/v1`
- `LOOPDECK_PLUGIN_ID`: manifest `id`
- `LOOPDECK_TOKEN`: hex bearer token, generated once per daemon run (restarts of the plugin process reuse it)

Register with `plugin.register`, push updates via `tile.update` (`text`, `subtext`, `fg_color`, `bg_color`, `accent_color`, `badge`, `image_base64` + `image_format`, plus optional `params` to update only the button with those `params`; without it every button of the action updates), report dial values via `adjustment.value` (`adjustment_id`, `display_value`, optional `params`; a button with `value_from = { plugin, adjustment, params }` shows it as its sublabel), and respond to `action.trigger` (`event` is `press`, then `release`, with `long_press` in between when held; a touch tile sends `press` only when the touch is a tap or a hold, never for a swipe; ignore events you do not know), `adjustment.turn`, `tile.render`, and `lifecycle.shutdown`. After registering, the daemon logs a one-time warning for profile buttons that use an action or adjustment the plugin did not register and for unknown manifest `capabilities` (`actions`, `adjustments`, `tile_render`). `tile.update` `image_base64` payloads above 256 KiB decoded are rejected (JSON-RPC `-32602` when the message has an `id`, otherwise a warning in the log). Requests (messages with an `id`) for unknown methods get a JSON-RPC `-32601` error; notifications are ignored. Plugin stdout/stderr are appended to `%LOCALAPPDATA%\Loopdeck\logs\plugin-<id>.log` (truncated at spawn when larger than 1 MiB). See [crates/loopdeck-plugin-clock/src/main.rs](crates/loopdeck-plugin-clock/src/main.rs) for a complete minimal implementation.

An optional `[[ipc.tray_actions]]` entry in `config.toml` adds a Windows tray command. Set `label` to the displayed text, `plugin` to the plugin ID, and `action` to the action it registers. The daemon sends the same `action.trigger` notification used by a tile press.

## Documentation

- [docs/00-architecture-overview.md](docs/00-architecture-overview.md) — Official service layers vs. Rust architecture
- [docs/01-live-s-hardware-protocol.md](docs/01-live-s-hardware-protocol.md) — Live S serial/WebSocket packet spec and COM-port verification
- [docs/02-plugin-and-runtime-design.md](docs/02-plugin-and-runtime-design.md) — Runtime model, TOML schema, and Choice A IPC contract
- [docs/03-account-gates-and-exclusions.md](docs/03-account-gates-and-exclusions.md) — Vendor cloud/telemetry analysis and offline exclusion boundaries
- [docs/07-writing-plugins.md](docs/07-writing-plugins.md) — Step-by-step plugin guide for people and coding agents

## License

Dual-licensed under MIT OR Apache-2.0.
