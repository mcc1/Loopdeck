"""Optional: lets Codex report that it waits for an approval or an answer.

Codex writes nothing about this to its local records, so its hooks have to. Claude and agy record
it themselves and need no hooks.

    python hooks.py config      prints the groups to add to %USERPROFILE%/.codex/hooks.json
    python hooks.py             is what those groups run; reads one event from standard input
"""

from contextlib import closing
import json
import os
from pathlib import Path
import re
import sqlite3
import sys
import time

QUESTION_TOOLS = ("request_user_input", "functions.request_user_input")
EVENTS = {
    "UserPromptSubmit": None,
    "Stop": None,
    "Interrupt": None,
    "PermissionRequest": None,
    "PreToolUse": r"^(request_user_input|functions\.request_user_input)$",
    "PostToolUse": None,
}


def state_path():
    override = os.getenv("LOOPDECK_SESSION_STATE")
    if override:
        return Path(override)
    local = Path(os.getenv("LOCALAPPDATA") or Path.home() / "AppData" / "Local")
    return local / "Loopdeck" / "ai-sessions" / "state.sqlite3"


def _short(value):
    return value if isinstance(value, str) and len(value) <= 128 else ""


def record(event, now):
    """Remembers what a conversation waits for. Prompts and tool input are never stored."""
    name, thread = event.get("hook_event_name"), _short(event.get("session_id"))
    tool = _short(event.get("tool_name"))
    if name not in EVENTS or not re.fullmatch(r"[A-Za-z0-9_-]{8,}", thread):
        return
    call = _short(event.get("tool_use_id")) or tool
    waits = {"PermissionRequest": "approval", "PreToolUse": "reply"}.get(name, "")
    if name == "PreToolUse" and tool not in QUESTION_TOOLS:
        return
    path = state_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    with closing(sqlite3.connect(path, timeout=0.75)) as db, db:
        db.execute("""
            CREATE TABLE IF NOT EXISTS codex_waiting (
                thread TEXT PRIMARY KEY, waits TEXT NOT NULL, call TEXT NOT NULL, at INTEGER NOT NULL
            )
        """)
        if name == "PostToolUse":
            # Tools run side by side: only the one that was asked about ends the waiting.
            db.execute(
                "UPDATE codex_waiting SET waits = '', at = ? WHERE thread = ? AND at < ? AND call IN (?, ?)",
                (now, thread, now, call, tool),
            )
        else:
            db.execute("""
                INSERT INTO codex_waiting VALUES (?, ?, ?, ?)
                ON CONFLICT (thread) DO UPDATE SET
                    waits = excluded.waits, call = excluded.call, at = excluded.at
                WHERE codex_waiting.at < excluded.at
            """, (thread, waits, call if waits else "", now))


def waiting():
    """thread -> (waits, seconds since 1970), for threads that wait for the user."""
    path = state_path()
    if not path.is_file():
        return {}
    try:
        with closing(sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True, timeout=0.2)) as db:
            rows = db.execute("SELECT thread, waits, at FROM codex_waiting WHERE waits <> ''").fetchall()
    except sqlite3.Error:
        return {}
    return {thread: (waits, at / 1e9) for thread, waits, at in rows}


def config():
    python = Path(sys.executable).with_name("pythonw.exe")
    argv = [str(python if python.is_file() else Path(sys.executable)), "-B", str(Path(__file__).resolve())]
    command = "& " + " ".join("'" + arg.replace("'", "''") + "'" for arg in argv)
    handler = {"type": "command", "command": command, "commandWindows": command, "timeout": 5}
    return {"hooks": {
        event: [{**({"matcher": matcher} if matcher else {}), "hooks": [handler]}]
        for event, matcher in EVENTS.items()
    }}


if __name__ == "__main__":
    if sys.argv[1:] == ["config"]:
        print(json.dumps(config(), indent=2))
    else:
        now = time.time_ns()
        try:
            event = json.load(sys.stdin.buffer)
            if isinstance(event, dict):
                record(event, now)
        except (OSError, ValueError, AttributeError, sqlite3.Error):
            pass  # A hook must never stop the turn it watches.
