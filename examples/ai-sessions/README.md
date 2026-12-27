# AI conversations by day

A profile that shows the AI conversations of one day, without binding anything by hand. Every tile shows the title and the state of one conversation; a tap opens it. It reads the local records of the programs that are installed:

| Service | Conversations | A tap |
|---|---|---|
| Codex (teal) | Codex Desktop | opens it in Codex |
| Claude (brown) | the Code tab of Claude Desktop | opens it in Claude |
| agy (blue) | Google's `agy` command line tool | brings its terminal to the front, or opens `agy --conversation` in a new one |

## Start

You need Python 3.11 or newer on your PATH and no packages. From the root of the repository:

```powershell
.\target\release\loopdeck-core.exe run --config examples/ai-sessions/config.toml
```

To add it to an existing configuration, copy `plugins\ai-sessions` into its `plugins` folder and `profiles\plugin-ai-sessions.toml` into its `profiles` folder, then add a button with `action = { kind = "internal.profile.switch", profile = "plugin-ai-sessions" }`. Swiping to another day needs a Loopdeck that knows `on_swipe_left`; with an older one the buttons still work.

## Use

| Control | Effect |
|---|---|
| Swipe right, `< 前一天` | the previous day that has conversations |
| Swipe left, `後一天 >` | the next day that has conversations, up to today |
| Date | back to today |
| Hold the date, or round button 2 | choose the services |
| `下一頁` | next page of the day; only there when the day has more than 11 conversations |
| Upper dial | turn: day; press: today |
| Lower dial, round button 3 | next profile |
| Round button 4 | today |

A conversation belongs to the day of its last activity; one that runs or waits for you is always under today. Within a day the last one you wrote to comes first and closed ones come last.

There is no pinning: every conversation is on its day without doing anything, and the programs have pins of their own.

## Services

Hold the date and tap a service to hide or show it. `自動執行` also shows conversations that a script started (`codex exec`, `agy -p`, scheduled Claude sessions); it is off at first, because there can be hundreds a day.

The choice is kept in `%LOCALAPPDATA%\Loopdeck\ai-sessions\settings.json`, which can also be edited while Loopdeck runs:

```json
{ "off": ["agy"], "automated": false }
```

## States

| Tile | Codex | Claude | agy |
|---|---|---|---|
| 執行中 | the last turn is open and the thread is in use | the process reports `busy` | running, and a terminal has it open |
| 等待核准 | only with the hooks below | a permission prompt | shown as 等待回覆; agy does not record which |
| 等待回覆 | only with the hooks below | a question, or the last turn ended by asking you for something | an approval or a question |
| 完成待看 | marked unread in Codex | the last turn ended while you were elsewhere | not recorded |
| 閒置 | none of the others | none of the others | none of the others |
| 已結案 | archived | archived | archived |

- 已結案 (closed) means archived in the program itself. Nothing else says that a conversation is finished, and the plugin does not guess it.
- `執行中 3/6` is the task list that Claude keeps during a turn: steps done and steps in all. Without a list there is no number. Codex and agy do not write such a list to their records, so they never show one.

### Optional: let Codex report that it waits

Codex does not record approvals and questions. Its hooks can report them:

```powershell
python -B examples/ai-sessions/plugins/ai-sessions/hooks.py config
```

Add the printed groups to the same events in `%USERPROFILE%\.codex\hooks.json` and confirm them when Codex asks. The script stores which conversation waits, never prompts or tool input, and does nothing when Loopdeck is not running. The commands contain the full path: remove them before you move the plugin. Hooks of the earlier version of this plugin (`session_plugin.py`, also in `%USERPROFILE%\.claude\settings.json`) can be removed.

## Limits

- The records are not a public interface. After an update of a program its conversations can be missing or show 閒置; the others keep working, and the reason is in `%LOCALAPPDATA%\Loopdeck\logs\plugin-ai-sessions.log`.
- Claude sessions that run on another computer over SSH are listed, but not whether they run. Claude Code sessions started in a terminal are not listed.
- agy: the conversations of the former Antigravity desktop program are not listed, because nothing can open them any more. In Windows Terminal the window comes to the front, not the tab.
- Everything is read on this computer. The plugin makes no network connection except to Loopdeck itself.

## Test

```powershell
cd examples/ai-sessions/plugins/ai-sessions
python -B -m unittest test_ai_sessions
python -B main.py --check --profile ..\..\profiles\plugin-ai-sessions.toml
```

The tests use invented records. `--check` asks every tile once with your own records and prints the answers, so do not post its output.
