# AI Sessions prototype

The example profile has two fixed tiles. Each can be pinned to a Codex Desktop chat or a local session in Claude Desktop's Code tab. A tile shows the last observed state. Pressing it opens the original chat. Handle decisions and approvals inside that chat.

## Set up on Windows

From the Loopdeck repository root, use Python 3.11 or newer on your PATH. Install the plugin dependency and generate the two hook configuration fragments:

```powershell
$plugin = 'examples/ai-sessions/plugins/ai-sessions/session_plugin.py'
python -m pip install -r examples/ai-sessions/plugins/ai-sessions/requirements.txt
python -B $plugin hook-config codex
python -B $plugin hook-config claude
```

Append the generated groups under their corresponding event arrays in `%USERPROFILE%\.codex\hooks.json` and `%USERPROFILE%\.claude\settings.json`. Keep the generated script at its absolute path. Load the changes in a new local session and use the client's own hook trust controls if prompted. Remove the added groups before moving or removing the script.

Once each client has delivered a hook event, list the observed session IDs and pin two tiles:

```powershell
python -B $plugin sessions
python -B $plugin bind session.1 codex '<codex-session-id>' 'Codex Loopdeck'
python -B $plugin bind session.2 claude '<claude-cli-session-id>' 'Claude Loopdeck'
.\target\release\loopdeck-daemon.exe run --config examples/ai-sessions/config.toml
```

Only one daemon can own the Live S serial port. From another test instance, you can use `--no-tray --port COM54321` to exercise registration without taking the device. In Claude Desktop, the plugin resolves the Code hook's CLI session ID against the local Desktop index before invoking the deep link. This prototype depends on the installed Claude Desktop version's local index and URL handler.

## Status and restart behavior

- Hook processes use Python's standard library and write metadata to `%LOCALAPPDATA%\Loopdeck\ai-sessions\state.sqlite3`. The database keeps one latest row per client and session, plus tile bindings, without storing prompt or tool input.
- Each hook returns quietly when the daemon is down. A store error also exits quietly so the hook cannot block an AI turn. The plugin reads the saved rows immediately after registration and polls for changes.
- Waiting indicators use explicit tool hooks and Claude's permission notification. The exact coverage depends on which events the client emits. A prose question in a normal assistant reply remains a completed turn. A completion stays visible until the next observed prompt or state change.
- The tests replay hook payloads through both generated Windows commands and exercise the plugin's initial tile messages after shutdown. They can use a temporary database via `LOOPDECK_SESSION_STATE`.

```powershell
python -B -m unittest discover -s examples/ai-sessions/plugins/ai-sessions -v
```
