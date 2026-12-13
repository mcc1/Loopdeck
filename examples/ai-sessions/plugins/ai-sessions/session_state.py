"""Durable session metadata. Hook writers never contact the daemon."""

from contextlib import closing
import json
import os
from pathlib import Path
import re
import sqlite3
from uuid import UUID


CLIENTS = ("codex", "claude")
SLOTS = ("session.1", "session.2")


def state_path():
    override = os.getenv("LOOPDECK_SESSION_STATE")
    if override:
        return Path(override)
    local_app_data = Path(os.getenv("LOCALAPPDATA") or Path.home() / "AppData" / "Local")
    return local_app_data / "Loopdeck" / "ai-sessions" / "state.sqlite3"


def session_id(client, value):
    if not isinstance(value, str) or client not in CLIENTS:
        raise ValueError("Invalid session ID or client")
    if client == "codex" and re.fullmatch(r"thr_[A-Za-z0-9_-]{1,96}", value):
        return value
    if client == "claude" and value.startswith("local_"):
        return "local_" + str(UUID(value.removeprefix("local_")))
    return str(UUID(value))


def connect_state():
    path = state_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(path, timeout=0.75)
    try:
        db.executescript("""
            CREATE TABLE IF NOT EXISTS session_status (
                client TEXT NOT NULL,
                session_id TEXT NOT NULL,
                status TEXT NOT NULL,
                pending_tool TEXT NOT NULL,
                recorded_at INTEGER NOT NULL,
                PRIMARY KEY (client, session_id)
            );
            CREATE TABLE IF NOT EXISTS binding (
                slot TEXT PRIMARY KEY,
                client TEXT NOT NULL,
                session_id TEXT NOT NULL,
                label TEXT NOT NULL
            );
        """)
    except BaseException:
        db.close()
        raise
    return db


def hook_update(client, event):
    name = event.get("hook_event_name")
    tool = event.get("tool_name")
    tool = tool if isinstance(tool, str) and len(tool) <= 128 else ""
    tool_id = event.get("tool_use_id")
    tool_key = tool_id if isinstance(tool_id, str) and len(tool_id) <= 128 else tool
    if name in ("SessionStart", "SessionEnd", "Interrupt"):
        return "idle", "", name
    if name == "UserPromptSubmit":
        return "working", "", name
    if name == "Stop":
        return "completed", "", name
    if name == "PermissionRequest":
        return "waiting_approval", tool_key, name
    if client == "claude" and name == "Notification" and event.get("notification_type") == "permission_prompt":
        return "waiting_approval", "", name
    if name == "PreToolUse" and tool in ("AskUserQuestion", "request_user_input", "functions.request_user_input"):
        return "waiting_input", tool_key, name
    if name in ("PostToolUse", "PostToolUseFailure") and tool:
        return "working", tool_key, name
    return None


def record_hook(client, event, recorded_at):
    update = hook_update(client, event)
    if update is None:
        return
    identifier = session_id(client, event.get("session_id"))
    status, tool, name = update
    with closing(connect_state()) as db, db:
        if name in ("PostToolUse", "PostToolUseFailure"):
            db.execute("""
                UPDATE session_status
                SET status = 'working', pending_tool = '', recorded_at = ?
                WHERE client = ? AND session_id = ? AND pending_tool IN (?, ?)
                  AND status IN ('waiting_approval', 'waiting_input') AND recorded_at < ?
            """, (recorded_at, client, identifier, tool, event.get("tool_name"), recorded_at))
        else:
            db.execute("""
                INSERT INTO session_status VALUES (?, ?, ?, ?, ?)
                ON CONFLICT (client, session_id) DO UPDATE SET
                    status = CASE
                        WHEN ? = 'SessionStart' THEN session_status.status
                        WHEN ? = 'SessionEnd' AND session_status.status = 'completed'
                            THEN session_status.status
                        ELSE excluded.status
                    END,
                    pending_tool = CASE WHEN ? = 'SessionStart'
                        THEN session_status.pending_tool ELSE excluded.pending_tool END,
                    recorded_at = excluded.recorded_at
                WHERE session_status.recorded_at < excluded.recorded_at
            """, (client, identifier, status, tool, recorded_at, name, name, name))


def bind(slot, client, identifier, label):
    identifier = session_id(client, identifier)
    with closing(connect_state()) as db, db:
        db.execute("""
            INSERT INTO binding VALUES (?, ?, ?, ?)
            ON CONFLICT (slot) DO UPDATE SET client = excluded.client,
                session_id = excluded.session_id, label = excluded.label
        """, (slot, client, identifier, label))


def snapshots(db):
    return {
        slot: (client, identifier, label, status)
        for slot, client, identifier, label, status in db.execute("""
            SELECT b.slot, b.client, b.session_id, b.label,
                COALESCE(s.status, 'unknown')
            FROM binding b LEFT JOIN session_status s
                ON b.client = s.client AND b.session_id = s.session_id
        """)
    }


def hook_status(db, client, identifier):
    return db.execute("""
        SELECT status, recorded_at FROM session_status WHERE client = ? AND session_id = ?
    """, (client, identifier)).fetchone()


def conversation_uri(client, identifier):
    identifier = session_id(client, identifier)
    if client == "codex":
        return f"codex://threads/{identifier}"
    if identifier.startswith("local_"):
        return f"claude://claude.ai/epitaxy/{identifier}"
    root = Path(os.environ["APPDATA"]) / "Claude" / "claude-code-sessions"
    for path in root.glob("*/*/local_*.json"):
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
            if not isinstance(data, dict) or data.get("isArchived"):
                continue
            if data.get("cliSessionId") != identifier:
                continue
            desktop_id = "local_" + str(UUID(path.stem.removeprefix("local_")))
            if data.get("sessionId") == desktop_id:
                return f"claude://claude.ai/epitaxy/{desktop_id}"
        except (OSError, ValueError):
            continue
    raise LookupError("No local Claude Desktop Code conversation matches this CLI session ID")
