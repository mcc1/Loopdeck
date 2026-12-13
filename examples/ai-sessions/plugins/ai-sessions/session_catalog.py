"""Read existing client indexes and the latest observable turn boundary."""

from contextlib import closing
from dataclasses import dataclass
from datetime import datetime
import json
import os
from pathlib import Path
import re
import sqlite3

from session_state import session_id


@dataclass(frozen=True)
class Conversation:
    client: str
    identifier: str
    title: str
    project: str
    transcript: Path | None
    hook_id: str | None = None


def codex_conversations(pinned=(), limit=80):
    if not pinned and not limit:
        return []
    home = Path(os.getenv("LOOPDECK_CODEX_ROOT") or os.getenv("CODEX_HOME") or Path.home() / ".codex")
    indexes = [p for p in home.glob("state_*.sqlite") if re.fullmatch(r"state_\d+\.sqlite", p.name)]
    if not indexes:
        return []
    index = max(indexes, key=lambda p: int(p.stem.split("_")[-1]))
    try:
        with closing(sqlite3.connect(index.resolve().as_uri() + "?mode=ro", uri=True, timeout=0.2)) as db:
            columns = {row[1] for row in db.execute("PRAGMA table_info(threads)")}
            name = "COALESCE(NULLIF(name, ''), title)" if "name" in columns else "title"
            order = "recency_at_ms" if "recency_at_ms" in columns else "updated_at"
            base = f"SELECT id, {name}, cwd, rollout_path FROM threads WHERE archived = 0"
            if "thread_source" in columns:
                base += " AND COALESCE(thread_source, '') NOT IN ('subagent', 'guardian_review')"
            rows = db.execute(f"{base} ORDER BY {order} DESC LIMIT ?", (limit,)).fetchall()
            if pinned:
                placeholders = ",".join("?" for _ in pinned)
                rows.extend(db.execute(f"{base} AND id IN ({placeholders})", pinned))
    except (OSError, sqlite3.Error):
        return []
    result = {}
    session_root = (home / "sessions").resolve()
    for raw_id, title, project, rollout in rows:
        try:
            identifier = session_id("codex", raw_id)
            path = Path(rollout).resolve() if rollout else None
            if path and not path.is_relative_to(session_root):
                path = None
        except (OSError, ValueError):
            continue
        result[identifier] = Conversation(
            "codex", identifier, title or "Codex", project or "", path, identifier,
        )
    return list(result.values())


def claude_conversations(pinned=(), limit=80):
    if not os.getenv("APPDATA") or not pinned and not limit:
        return []
    root = Path(os.environ["APPDATA"]) / "Claude"
    try:
        paths = sorted(
            (root / "claude-code-sessions").glob("*/*/local_*.json"),
            key=lambda p: p.stat().st_mtime,
            reverse=True,
        )
    except OSError:
        return []
    wanted = set(pinned)
    result = []
    for path in paths:
        if len(result) >= limit and not wanted:
            break
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
            if not isinstance(data, dict) or data.get("isArchived"):
                continue
            identifier = session_id("claude", data.get("sessionId"))
            if identifier != path.stem:
                continue
            raw_hook_id = data.get("cliSessionId")
            hook_id = session_id("claude", raw_hook_id) if raw_hook_id else None
        except (OSError, ValueError):
            continue
        matches = wanted.intersection((identifier, hook_id))
        if len(result) < limit or matches:
            result.append(Conversation(
                "claude", identifier, data.get("title") or "Claude",
                data.get("cwd") or "", None, hook_id,
            ))
        wanted.difference_update(matches)
    return result


def claude_transcript(hook_id):
    if not hook_id:
        return None
    home = Path(os.getenv("LOOPDECK_CLAUDE_ROOT") or os.getenv("CLAUDE_CONFIG_DIR") or Path.home() / ".claude")
    return next((home / "projects").glob(f"*/{hook_id}.jsonl"), None)


def discover_conversations(bindings=(), limit=80):
    codex = tuple(identifier for client, identifier, *_ in bindings if client == "codex")
    claude = tuple(identifier for client, identifier, *_ in bindings if client == "claude")
    return codex_conversations(codex, limit) + claude_conversations(claude, limit)


def turn_status(client, record):
    if not isinstance(record, dict):
        return None
    if client == "codex":
        payload = record.get("payload")
        if record.get("type") != "event_msg" or not isinstance(payload, dict):
            return None
        match payload.get("type"):
            case "task_started" | "turn_started":
                return "working"
            case "task_complete":
                return "idle" if payload.get("error") else "completed"
            case "turn_aborted":
                return "idle"
        return None

    if record.get("isSidechain") or record.get("isMeta") or record.get("isCompactSummary"):
        return None
    message = record.get("message")
    if not isinstance(message, dict):
        return None
    if record.get("type") == "assistant" and message.get("stop_reason") == "end_turn":
        return "completed"
    if record.get("type") != "user":
        return None
    content = message.get("content")
    if isinstance(content, str) and content.startswith("[Request interrupted by user"):
        return "idle"
    if record.get("promptId") and (
        isinstance(content, str)
        or isinstance(content, list) and any(
            isinstance(part, dict) and part.get("type") == "text" for part in content
        )
    ):
        return "working"
    return None


class LocalTurnReader:
    MAX_REPLAY_BYTES = 8 * 1024 * 1024
    APPEND_OVERLAP_BYTES = 256 * 1024

    def __init__(self):
        self.cache = {}

    def latest(self, client, path):
        if path is None:
            return None
        key = (client, path)
        try:
            stat = path.stat()
            signature = (stat.st_ino, stat.st_mtime_ns, stat.st_size)
            cached = self.cache.get(key)
            if cached and cached[0] == signature:
                return cached[1]
            start = max(0, stat.st_size - self.MAX_REPLAY_BYTES)
            appended = (
                cached and cached[1] and stat.st_ino == cached[0][0]
                and stat.st_size > cached[0][2]
            )
            if appended:
                start = max(start, cached[0][2] - self.APPEND_OVERLAP_BYTES)
            with path.open("rb") as stream:
                stream.seek(start)
                if stream.tell():
                    stream.readline()
                lines = stream.read(self.MAX_REPLAY_BYTES).splitlines()
        except OSError:
            return None
        latest = cached[1] if appended else None
        for line in reversed(lines):
            if client == "codex" and b'"event_msg"' not in line:
                continue
            try:
                record = json.loads(line)
                status = turn_status(client, record)
                if status is None:
                    continue
                timestamp = record.get("timestamp")
                if isinstance(timestamp, str):
                    when = datetime.fromisoformat(timestamp.replace("Z", "+00:00"))
                    if when.tzinfo is not None:
                        latest = (status, int(when.timestamp() * 1_000_000_000))
                        break
                latest = (status, stat.st_mtime_ns)
                break
            except (ValueError, UnicodeError, OverflowError, OSError):
                continue
        self.cache[key] = (signature, latest)
        return latest
