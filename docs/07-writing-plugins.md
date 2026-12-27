# Writing a plugin (for people and agents)

Goal: show your own data on a tile and decide what a tap, a long press and a dial do. A plugin is a separate program in its own folder. Nothing in Loopdeck has to be compiled, and the daemon keeps running while you add or change a plugin.

This page uses the Python template, which needs Python 3.11 or newer and no packages. To give others a plugin that needs nothing installed, use the [.exe template](#a-plugin-as-an-exe). Any other language works too, see [Other languages](#other-languages).

A second example made by following this page is [examples/sys-info](../examples/sys-info): memory use with an alarm dial, and Git status.

## Where the files go

`<config>` is the folder of the `config.toml` the daemon was started with (`--config`, default `config\` in the repository; the acceptance setup uses `target\acceptance\`).

| File | Purpose |
|---|---|
| `<config>\plugins\<id>\plugin.toml` | id, version and start command |
| `<config>\plugins\<id>\main.py` | your code |
| `<config>\plugins\<id>\loopdeck.py` | helper that talks to the daemon; copy it, do not edit it |
| `<config>\profiles\<name>.toml` | which tile, button or dial uses the plugin |

## Steps

1. Work in a copy outside `<config>`, so that the daemon does not start half-finished code:

   ```powershell
   Copy-Item -Recurse examples\plugin-template target\my-plugin
   ```

2. In `plugin.toml` set `id` (letters, digits and `-`, not used by another plugin) and `name`. In `profile.toml` replace every `my-plugin` with the new id.
3. In `main.py` replace the example functions, see [Data and controls](#data-and-controls).
4. In `profile.toml` bind the tiles and dials, see [Profile](#profile).
5. Test without the device, and repeat until it prints `check passed`:

   ```powershell
   python target\my-plugin\main.py --check
   ```

   It runs every tile function the profile uses and prints what the tile would show. It also reports names that do not match between the profile and the code. It performs a tap, long press or turn only when you name it, because those can have real effects. They run in this order: taps, long presses, turns. Negative steps turn left:

   ```powershell
   python target\my-plugin\main.py --check --tap disk --long-press disk --turn warn_gb=-3
   ```

   `--profile <file>` checks another profile than the `profile.toml` next to `main.py`. Built-in actions in the profile are checked by `validate` in the next step.

6. Install it the first time (later changes: see below). Copy the profile first and the plugin folder second. `<config>\plugins\<id>` must not exist yet, otherwise PowerShell puts a second folder inside it:

   ```powershell
   Copy-Item target\my-plugin\profile.toml <config>\profiles\my-plugin.toml
   Copy-Item -Recurse target\my-plugin <config>\plugins\my-plugin
   ```

   A running daemon notices both. Check the syntax and built-in actions of all profiles with `.\target\release\loopdeck-core.exe validate --config <config>\config.toml`.

7. Give the user a way to reach the profile: add a button to a profile they already use, `action = { kind = "internal.profile.switch", profile = "my-plugin" }`. Or skip the new profile and put the `[[pages.buttons]]` blocks into an existing one. Such a block belongs to the last `[[pages]]` above it, so insert it inside the right page and use a `slot` that page does not use yet. When all 15 are taken, use another page or add a `[[pages]]` block.

   Changing a profile the user already has needs their agreement. When you cannot ask, leave it alone and give them the block to add.

## Changing an installed plugin

Edit the files in `<config>\plugins\<id>\`, then change `version` in its `plugin.toml`. The daemon restarts only that plugin, also when it had been disabled after crashing. Saving `main.py` alone changes nothing. Profile changes apply as soon as the file is saved.

To remove a plugin, set `enabled = false` in its `plugin.toml` or move the folder away. First remove any `internal.plugin.restart` action that names it from the profiles: with an unknown plugin id there, the daemon rejects the whole configuration and keeps the old one.

## Data and controls

```python
from loopdeck import Plugin

plugin = Plugin()

@plugin.tile("price", every=30)      # seconds; leave out `every` to read only when asked
def price(params):
    return {"text": "42", "subtext": params["name"], "accent_color": "#22C55E"}

@plugin.on_tap("price")              # the tile is read again afterwards
def open_page(params): ...

@plugin.on_long_press("price")       # runs while still held; the release is then no tap
def reset(params): ...

@plugin.on_turn("level")             # steps > 0 clockwise, < 0 counter-clockwise
def level(params, steps):
    return "40%"                     # shown by buttons with `value_from`

plugin.run()                         # last line
```

- **Tile fields:** `text`, `subtext`, `badge` (corner, about 3 characters), `fg_color`, `bg_color`, `accent_color` (`"#RRGGBB"`) and `image`. `accent_color` is the bar along the top edge, `bg_color` the whole tile, `fg_color` the text; for an alarm that stands out, change `bg_color` too. A tile is 90x90 pixels: about 8 characters per line fit. `text` wraps to 3 lines (fewer with `subtext` or `image`), `subtext` has one line, and what does not fit is cut off. `image` is PNG or JPEG bytes or an SVG string, at most 256 KiB; it is drawn 40x40 above the text, or 64x64 without text, so make it square. Fields you leave out fall back to the profile, so return all fields every time.
- **`params`** come from the button. Use them to serve several tiles with one function (another city, drive or stock). The same `action` with different `params` is a different tile. When one button of an action has `params`, give all of them `params`.
- **Slow sources:** tile functions run in the background, so buttons keep working. Always set a timeout on network calls. Tap, long press and turn functions run one after another, so keep them short.
- **Errors:** when a tile function raises, the tile keeps its last content and shows `ERR` in the corner; the traceback is in the log. The next refresh clears it.
- **Other tiles:** `plugin.refresh("price")` reads all tiles of an action again, for example after a dial changed something. `plugin.show_value("level", "40%")` sets a dial value at the start.
- **Several tiles from one request:** keep the last answer in a variable with its time and reuse it, guarded by a `threading.Lock`, because tile functions can run at the same time.
- **Keeping values:** variables start over when the plugin or the daemon restarts. To keep a setting, write it to a small JSON file, for example in `%LOCALAPPDATA%\Loopdeck\<id>.json`, and read it at the start.
- **Packages:** prefer the standard library (`urllib.request`, `json`, `subprocess`, `sqlite3`). For packages, make a virtual environment in the plugin folder and set `command = [".venv/Scripts/python.exe", "-B", "main.py"]`.
- **Child programs:** pass `creationflags=subprocess.CREATE_NO_WINDOW`, otherwise a console window flashes up. For a `git` command that runs regularly add `--no-optional-locks`, so it does not disturb other Git programs.
- **Secrets:** read API keys from an environment variable or a file outside the repository. Do not put them in `main.py` or a profile, and do not print them; printed text goes to the log.

## Profile

A separate profile file starts like this. Copy it from the template, which is a complete example:

```toml
name = "my-plugin"          # used by internal.profile.switch
display_name = "My plugin"
process_names = []          # programs that select this profile, such as ["Code.exe"]

[[pages]]                   # swipe to change page when there are several
id = "main"
title = "My plugin"
```

Below a page come its buttons; dials apply to the whole profile:

```toml
[[pages.buttons]]
slot = 0            # 0..14, left to right, top to bottom
label = "Price"     # shown until the plugin answers
action = { kind = "plugin.action", plugin = "my-plugin", action = "price", params = { name = "ABC" } }

[[encoders]]
index = 0           # 0 upper dial, 1 lower dial
on_rotate = { kind = "plugin.adjustment", plugin = "my-plugin", adjustment = "level" }
on_press = { kind = "plugin.action", plugin = "my-plugin", action = "price", params = { name = "ABC" } }
```

| Control | Tap | Long press | Turn |
|---|---|---|---|
| Touch tile, `[[pages.buttons]]` | `action` | `on_long_press`, or `long_press_action` in the profile | |
| Round button, `[round_buttons.round1]` to `round4` | `action` | same | |
| Swipe, `[[pages]]` | `on_swipe_left`, `on_swipe_right` | not available | |
| Dial, `[[encoders]]` | `on_press` | not available | `on_rotate`, or `on_rotate_cw` and `on_rotate_ccw` |

- A page with `on_swipe_left` or `on_swipe_right` gives that swipe to the action, which arrives in the plugin as a tap; a direction without one still changes the page. Folders (`[[folders]]`) take the same keys. The tile where a swipe begins is not tapped.
- Do not combine `on_long_press` with a `long_press_action` on the same button: the plugin then never sees the long press.
- Profiles do not inherit from each other. A dial, tile or round button without a binding does nothing in this profile; only `round1` has a default (tap: folder back, long press: profile lock).
- A profile that was opened by hand stays until a program with a profile of its own (`process_names`) comes to the front. `internal.profile.toggle_lock` keeps it even then; put it on a round button as in `config/profiles/plugin-clipboard.toml`.
- A button can show a dial value without an action: `value_from = { plugin = "my-plugin", adjustment = "level" }`.

## Built-in actions

These need no plugin. They fit `action`, `long_press_action`, `on_press` and `on_rotate...`. With `long_press_action` a built-in action runs on the long press while the plugin handles the tap:

```toml
long_press_action = { kind = "builtin.sys.launch", program = "taskmgr.exe" }
```

| Purpose | Action |
|---|---|
| Shortcut, single key | `{ kind = "builtin.key.shortcut", keys = ["Ctrl", "Shift", "S"] }`, `{ kind = "builtin.key.tap", key = "F13" }` |
| Type text | `{ kind = "builtin.key.text", text = "Hello %date%" }` |
| Start a program | `{ kind = "builtin.sys.launch", program = "notepad.exe", args = ["C:/a.txt"], activate_if_running = true }` |
| Open a web page, file or folder | `{ kind = "builtin.sys.open_url", url = "https://example.com" }`, `{ kind = "builtin.sys.open_path", path = "C:/Users" }` |
| Focus a window | `{ kind = "builtin.sys.focus_window", process = "Code.exe" }` |
| Volume (dial), mute | `{ kind = "builtin.audio.volume_step", step = 0.02 }`, `{ kind = "builtin.audio.toggle_mute" }` |
| Mouse wheel (dial) | `{ kind = "builtin.mouse.wheel", delta = 120 }` |
| Several steps | `{ kind = "builtin.macro", steps = [{ kind = "builtin.key.tap", key = "F5" }, { delay_ms = 200 }, { kind = "builtin.key.tap", key = "Enter" }] }` |
| Page, folder | `{ kind = "internal.page.next" }`, `{ kind = "internal.page.prev" }`, `{ kind = "internal.folder.open", folder = "tools" }`, `{ kind = "internal.folder.back" }` |
| Profile | `{ kind = "internal.profile.switch", profile = "default" }`, `{ kind = "internal.profile.toggle_lock" }` |

The complete list with all fields is `enum ActionSpec` in `crates/loopdeck-runtime/src/config.rs`; behaviour is described in [02-plugin-and-runtime-design.md](02-plugin-and-runtime-design.md), section 5.

## When it does not work

| What you see | Look at |
|---|---|
| Tile keeps the profile label | the plugin is not running, or `plugin`, `action` do not match; run `--check` |
| `ERR` in the corner | `%LOCALAPPDATA%\Loopdeck\logs\plugin-<id>.log` has the traceback |
| Plugin does not start | daemon output: `spawned plugin '<id>'`, then `registered`. After 5 failed starts it is disabled until its `version` changes |
| `python` not found or the wrong one | put the full path of `python.exe` in `command` |
| New profile is ignored | daemon output: `config reload ignored`; run `validate` |

Plugins have the same rights as the user who runs the daemon. Install only code you trust.

## A plugin as an .exe

[examples/plugin-template-exe](../examples/plugin-template-exe) is the same example written in Rust. It builds one `.exe` of about 1 MB that runs on any 64-bit Windows 10 or 11 without Python or other runtimes. Only the author needs [Rust](https://rustup.rs) with the Visual C++ build tools; Loopdeck itself is not compiled.

1. Copy the folder and enter it:

   ```powershell
   Copy-Item -Recurse examples\plugin-template-exe target\my-plugin-exe
   Set-Location target\my-plugin-exe
   ```

2. Choose an id. Replace `my-plugin` with it in `Cargo.toml` (`name`), `plugin.toml` (`id` and `command`) and `profile.toml` (every occurrence).
3. In `src\main.rs` replace the example functions. The tile fields, `params`, tap, long press and dial work as in [Data and controls](#data-and-controls); `src\loopdeck.rs` is the helper and needs no edits. Packages go into `Cargo.toml` as usual.
4. Test without the device, with the same options as the Python template:

   ```powershell
   cargo run --release -- --check --tap disk --long-press disk --turn warn_gb=-3
   ```

5. Install it. The same command updates it later, also while Loopdeck is running, and never replaces a profile that is already there:

   ```powershell
   .\install.ps1
   ```

   It uses `%USERPROFILE%\Loopdeck\config`; for another folder add `-Config <config>`. If Windows blocks the script, run `powershell -ExecutionPolicy Bypass -File install.ps1`.

6. Make the profile reachable, see step 7 of [Steps](#steps).

To give the plugin to somebody else, put `target\release\<id>.exe` and `plugin.toml` into a folder named `<id>`, add `profile.toml`, and zip them. The other person copies the folder to `<config>\plugins\` and the profile to `<config>\profiles\<id>.toml`. Windows may warn about a downloaded `.exe` that is not signed.

An `.exe` in any other language works the same way: `command = ["name.exe"]` starts the program next to `plugin.toml`.

## Other languages

Any program that speaks JSON-RPC 2.0 over a WebSocket works. The daemon starts `command` in the plugin folder with `LOOPDECK_WS_URL` and `LOOPDECK_TOKEN` in the environment. Connect, send `plugin.register`, then handle `tile.render`, `action.trigger`, `adjustment.turn` and `lifecycle.shutdown`. The messages are described in [02-plugin-and-runtime-design.md](02-plugin-and-runtime-design.md), section 4.2; `examples/plugin-template/loopdeck.py` is a complete client to translate.
