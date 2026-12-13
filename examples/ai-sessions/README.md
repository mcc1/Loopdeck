# AI Sessions prototype

The example profile has two fixed tiles. Each can be pinned to a Codex Desktop chat or a local session in Claude Desktop's Code tab. Press a tile to open the original chat.

## Start without hooks

From the Loopdeck repository root, use Python 3.11 or newer on your PATH, with Tkinter available. Install the plugin dependency and launch the example profile:

```powershell
python -m pip install -r examples/ai-sessions/plugins/ai-sessions/requirements.txt
.\target\release\loopdeck-daemon.exe run --config examples/ai-sessions/config.toml
```

Right-click Loopdeck in the Windows notification area and choose **綁定 AI 對話到第 1 格…** or **綁定 AI 對話到第 2 格…**. Search the recent local conversations, select a row, and choose **綁定**. Bindings are saved immediately and restored on restart.

Only one daemon can own the Live S serial port. An isolated GUI test instance can use `--port COM54321` while another daemon owns the device. The Claude launcher uses the local Desktop session ID and depends on the installed app's URL handler.

## Optional hooks for explicit attention events

Basic mode reads the existing client indexes and the latest supported turn boundary in the pinned chat's local log. It can show a running turn, a completed turn, or an interrupted turn. It shows **尚無狀態** when the log is missing or the format is unrecognized. Approval and input prompts require additional event evidence.

To enable supported attention signals, generate the hook fragments:

```powershell
$plugin = 'examples/ai-sessions/plugins/ai-sessions/session_plugin.py'
python -B $plugin hook-config codex
python -B $plugin hook-config claude
```

Append the generated groups under their corresponding event arrays in `%USERPROFILE%\.codex\hooks.json` and `%USERPROFILE%\.claude\settings.json`. Keep the script at its generated absolute path, reload in a new local session, and use the client's hook trust controls if prompted. Remove the added groups before moving or removing the script.

## Status and restart behavior

- Hook processes use Python's standard library and write metadata to `%LOCALAPPDATA%\Loopdeck\ai-sessions\state.sqlite3`. The database keeps one latest row per client and session, plus tile bindings, without storing prompt or tool input.
- Each hook returns quietly when the daemon is down. A store error also exits quietly so the hook cannot block an AI turn. The plugin reads the saved rows immediately after registration and uses the newest observed hook or log transition.
- Waiting indicators use explicit tool hooks and Claude's permission notification. The exact coverage depends on which events the client emits. A prose question in a normal assistant reply remains a completed turn. A completion stays visible until the next observed prompt or state change.
- The tests replay hook payloads through both generated Windows commands and exercise the plugin's initial tile messages after shutdown. They can use a temporary database via `LOOPDECK_SESSION_STATE`.

```powershell
python -B -m unittest discover -s examples/ai-sessions/plugins/ai-sessions -v
```
