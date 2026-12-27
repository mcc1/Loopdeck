"""Finds the conversations of Codex, Claude and agy in their own local records. Read only."""

from bisect import bisect_right
from contextlib import closing
from dataclasses import dataclass
from datetime import datetime
import json
import os
from pathlib import Path
import re
import sqlite3
import time
from urllib.parse import unquote, urlsplit

import hooks
import windows
from progress import ClaudeProgress

# States, most urgent first.
APPROVAL, REPLY, RUNNING, DONE, IDLE, CLOSED = "approval", "reply", "running", "done", "idle", "closed"
ACTIVE = (APPROVAL, REPLY, RUNNING)
MAX_TITLE = 200


@dataclass(frozen=True)
class Conversation:
    service: str
    id: str
    title: str
    state: str
    last: float  # last activity, seconds since 1970; decides the day
    asked: float  # last message of the user; decides the order, so tiles do not move while a turn runs
    automated: bool = False  # started by a script, not in an app window
    progress: tuple[int, int] | None = None
    folder: str = ""


def _query(path, sql, args=()):
    with closing(sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True, timeout=0.2)) as db:
        return db.execute(sql, args).fetchall()


class _Files:
    """Parsed files, read again only when their size or time changed."""

    def __init__(self, parse):
        self.parse = parse
        self.cache = {}

    def get(self, path, stat):
        signature = (stat.st_mtime_ns, stat.st_size)
        cached = self.cache.get(path)
        if cached and cached[0] == signature:
            return cached[1]
        try:
            value = self.parse(Path(path))
        except (OSError, ValueError, TypeError, AttributeError):
            # Probably being written right now: keep the last good version, look again next time.
            return cached[1] if cached else None
        self.cache[path] = (signature, value)
        return value

    def folder(self, folder, suffix, prefix=""):
        """path -> parsed value of the matching files in `folder`."""
        found = {}
        try:
            with os.scandir(folder) as entries:
                for entry in entries:
                    if entry.name.startswith(prefix) and entry.name.endswith(suffix):
                        try:
                            found[entry.path] = self.get(entry.path, entry.stat())
                        except OSError:
                            continue
        except OSError:
            pass
        return {path: value for path, value in found.items() if value is not None}


def _one_line(text, fallback):
    return " ".join(str(text or "").split())[:MAX_TITLE] or fallback


class Codex:
    """Codex Desktop, the Codex CLI and `codex exec`; all use %USERPROFILE%/.codex."""

    name, title = "codex", "Codex"

    def __init__(self):
        self.home = Path(os.getenv("LOOPDECK_CODEX_ROOT") or os.getenv("CODEX_HOME") or Path.home() / ".codex")

    def _database(self, name):
        found = [p for p in self.home.glob(f"{name}_*.sqlite") if re.fullmatch(rf"{name}_\d+\.sqlite", p.name)]
        return max(found, key=lambda p: int(p.stem.rsplit("_", 1)[1]), default=None)

    def installed(self):
        return self._database("state") is not None

    def _running(self):
        """thread -> start of the turn that runs now.

        A turn stays `inProgress` in the records when Codex was killed. The app holds a lock file
        per open thread, and Windows frees it with the process, so an unheld lock means no turn.
        """
        history = self._database("thread_history")
        if history is None:
            return {}
        locks = self.home / "thread-writer-locks"
        held = [p.stem for p in locks.glob("*.lock") if windows.is_locked(p)]
        running = {}
        for thread in held:
            rows = _query(history, """
                SELECT status, started_at FROM thread_turns WHERE thread_id = ?
                ORDER BY rollout_ordinal DESC LIMIT 1
            """, (thread,))
            if rows and rows[0][0] == "inProgress":
                running[thread] = rows[0][1] or 0
        return running

    def _unread(self):
        """Threads the app marks as finished but not looked at yet."""
        path = self.home / ".codex-global-state.sqlite"
        if not path.is_file():
            return set()
        try:
            rows = _query(path, "SELECT value FROM settings WHERE key = 'electron-thread-read-state-v1'")
            return {
                thread
                for (value,) in rows
                for hosts in json.loads(value)["unreadByIdentity"].values()
                for host, threads in hosts.items() if host.startswith("local:")
                for thread in threads
            }
        except (sqlite3.Error, ValueError, KeyError, TypeError, AttributeError):
            return set()

    def read(self):
        index = self._database("state")
        if index is None:
            return []
        columns = {row[1] for row in _query(index, "PRAGMA table_info(threads)")}
        name = "COALESCE(NULLIF(name, ''), title)" if "name" in columns else "title"
        last = "COALESCE(updated_at_ms, updated_at * 1000)" if "updated_at_ms" in columns else "updated_at * 1000"
        asked = "recency_at_ms" if "recency_at_ms" in columns else last
        sql = f"SELECT id, substr({name}, 1, 400), cwd, archived, source, {last}, {asked} FROM threads"
        if "thread_source" in columns:
            sql += " WHERE COALESCE(thread_source, '') NOT IN ('subagent', 'guardian_review')"
        rows = _query(index, sql)
        running, unread, waits = self._running(), self._unread(), hooks.waiting()
        result = []
        for thread, title, folder, archived, source, last_ms, asked_ms in rows:
            if str(source).startswith("{") or not re.fullmatch(r"[A-Za-z0-9_-]+", thread):
                continue  # A JSON source is a subagent.
            state = IDLE
            if archived:
                state = CLOSED
            elif thread in running:
                kind, at = waits.get(thread, ("", 0))
                state = kind if kind and at >= running[thread] else RUNNING
            elif thread in unread:
                state = DONE
            result.append(Conversation(
                "codex", thread, _one_line(title, "Codex"), state, last_ms / 1000, asked_ms / 1000,
                automated=source == "exec", folder=folder or "",
            ))
        return result

    def open(self, conversation):
        os.startfile(f"codex://threads/{conversation.id}")


@dataclass(frozen=True)
class _ClaudeRecord:
    id: str
    cli_id: str
    title: str
    folder: str
    archived: bool
    automated: bool
    last: float
    asked: float
    turn_open: bool
    needs_reply: bool
    ended: int  # last start or end of a turn
    focused: int  # last time the user went to the conversation in the app; 0 for never


def _claude_record(path):
    data = json.loads(path.read_text(encoding="utf-8"))
    identifier = data["sessionId"]
    if identifier != path.stem or not re.fullmatch(r"local_[0-9a-fA-F-]{36}", identifier):
        raise ValueError("unexpected session id")
    last = data.get("lastActivityAt") or data.get("createdAt") or 0
    summary = data.get("postTurnSummary") or {}
    current = summary.get("summarizes_uuid") == data.get("lastAssistantUuid")
    return _ClaudeRecord(
        id=identifier,
        cli_id=data.get("cliSessionId") or "",
        title=_one_line(data.get("title"), "Claude"),
        folder=data.get("cwd") or "",
        archived=bool(data.get("isArchived")),
        automated=bool(data.get("scheduledTaskId")),
        last=last / 1000,
        asked=(data.get("latestUserFrameAt") or last) / 1000,
        turn_open=bool(data.get("turnOpenAt")),
        needs_reply=bool(data.get("standingAsk")) or current and bool(
            summary.get("needs_action") or summary.get("asks_user") or summary.get("status_category") == "blocked"
        ),
        ended=data.get("lastTurnEdgeAt") or 0,
        focused=data.get("lastFocusedAt") or 0,
    )


class Claude:
    """The Code tab of Claude Desktop."""

    name, title = "claude", "Claude"

    def __init__(self):
        self.root = Path(os.getenv("APPDATA") or Path.home() / "AppData" / "Roaming") / "Claude" / "claude-code-sessions"
        self.home = Path(os.getenv("LOOPDECK_CLAUDE_ROOT") or os.getenv("CLAUDE_CONFIG_DIR") or Path.home() / ".claude")
        self.records = _Files(_claude_record)
        self.processes = _Files(lambda path: json.loads(path.read_text(encoding="utf-8")))
        self.progress = ClaudeProgress(self.home / "projects")

    def installed(self):
        return self.root.is_dir()

    def _live(self):
        """CLI session id -> (status, waitingFor) of the Claude Code processes that run now."""
        live = {}
        for data in self.processes.folder(self.home / "sessions", ".json").values():
            # A crashed process leaves its file behind, and Windows reuses process numbers.
            if windows.process_started(data.get("pid")) == str(data.get("procStart")):
                live[data.get("sessionId")] = (data.get("status"), data.get("waitingFor"))
        return live

    def read(self):
        live = self._live()
        result, running = [], set()
        folders = [self.records.folder(folder, ".json", "local_") for folder in self.root.glob("*/*")]
        records = [record for folder in folders for record in folder.values()]
        focused = sorted(record.focused for record in records)
        for record in records:
            status, waits = live.get(record.cli_id, (None, None))
            if record.archived:
                state = CLOSED
            elif status == "waiting":
                state = APPROVAL if waits == "permission prompt" else REPLY
            elif status == "busy" or status is None and record.turn_open:
                state = RUNNING
            elif record.needs_reply:
                state = REPLY
            else:
                # The records do not say "unread". A turn that ended after the last visit was
                # still seen when the user had not gone to another conversation in between.
                later = bisect_right(focused, record.focused)
                left = later < len(focused) and focused[later] < record.ended
                state = DONE if record.ended > record.focused and (left or not record.focused) else IDLE
            progress = None
            # Between turns the list on disk is history, not progress.
            if record.cli_id and (state == RUNNING or status == "waiting" and not record.archived):
                running.add(record.cli_id)
                progress = self.progress.read(record.cli_id)
            result.append(Conversation(
                "claude", record.id, record.title, state, record.last, record.asked,
                automated=record.automated, progress=progress, folder=record.folder,
            ))
        self.progress.keep(running)
        return result

    def open(self, conversation):
        os.startfile(f"claude://claude.ai/epitaxy/{conversation.id}")


def _agy_time(text):
    """'2026-01-02 03:04:05.1234567+00:00' -> seconds; Go's zero time -> 0."""
    match = re.fullmatch(r"(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)(\.\d+)?(.*)", str(text or ""))
    if not match or match[1].startswith("0001"):
        return 0.0
    return datetime.fromisoformat(match[1] + (match[3] or "+00:00")).timestamp()


def _agy_folder(uris):
    try:
        first = json.loads(uris)[0]
        path = unquote(urlsplit(first).path)
    except (ValueError, IndexError, TypeError, AttributeError):
        return ""
    return path[1:] if re.match(r"/[A-Za-z]:", path) else path


def _agy_history(path):
    ids = set()
    with path.open(encoding="utf-8") as lines:
        for line in lines:
            try:
                ids.add(json.loads(line).get("conversationId"))
            except ValueError:
                continue
    return ids


class Agy:
    """Google's agy command line tool."""

    name, title = "agy", "agy"

    def __init__(self):
        self.home = Path(os.getenv("LOOPDECK_AGY_ROOT") or Path.home() / ".gemini" / "antigravity-cli")
        self.notes = _Files(lambda path: re.search(r"\barchived:\s*true\b", path.read_text(encoding="utf-8")) is not None)
        self.history = _Files(_agy_history)

    def installed(self):
        return (self.home / "conversation_summaries.db").is_file()

    def lock(self, identifier):
        return self.home / "presence" / f"{identifier}.lock"

    def read(self):
        if not self.installed():
            return []
        database = self.home / "conversation_summaries.db"
        columns = {row[1] for row in _query(database, "PRAGMA table_info(conversation_summaries)")}
        waiting = "has_waiting_steps" if "has_waiting_steps" in columns else "0"
        rows = _query(database, f"""
            SELECT conversation_id, title, substr(preview, 1, 400), workspace_uris, status,
                last_modified_time, last_user_input_time, {waiting}
            FROM conversation_summaries
            WHERE parent_conversation_id = '' AND nesting_depth = 0 AND app_data_dir IN ('', 'antigravity-cli')
        """)
        archived = {Path(path).stem for path, on in self.notes.folder(self.home / "annotations", ".pbtxt").items() if on}
        typed = next(iter(self.history.folder(self.home, "history.jsonl").values()), set())
        result = []
        for identifier, title, preview, uris, status, last, asked, waits in rows:
            if not re.fullmatch(r"[0-9a-fA-F-]{36}", identifier):
                continue
            state = IDLE
            if identifier in archived:
                state = CLOSED
            elif status not in ("", "CASCADE_RUN_STATUS_IDLE") and windows.is_locked(self.lock(identifier)):
                state = REPLY if waits else RUNNING  # An approval or a question; agy does not say which.
            last, asked = _agy_time(last), _agy_time(asked)
            if not last and not asked:
                if state not in ACTIVE:
                    continue  # An empty conversation that was never used.
                last = asked = time.time()  # The first seconds of a new one.
            result.append(Conversation(
                "agy", identifier, _one_line(title or preview, "agy"), state, max(last, asked), asked or last,
                automated=identifier not in typed, folder=_agy_folder(uris),
            ))
        return result

    def open(self, conversation):
        windows.open_agy(conversation.id, conversation.folder, self.lock(conversation.id))


def all_services():
    return [Codex(), Claude(), Agy()]


class Catalog:
    """The conversations of the services that are switched on."""

    def __init__(self, services=None):
        self.services = services or all_services()
        self.last_good = {}
        self.errors = {}

    def read(self, off=(), automated=False):
        result = []
        for service in self.services:
            if service.name in off:
                self.last_good.pop(service.name, None)
                continue
            try:
                found = service.read()
                self.errors.pop(service.name, None)
            except (OSError, sqlite3.Error, ValueError, TypeError) as error:
                # Busy or changed by an update: keep showing what was there and say so once.
                if self.errors.get(service.name) != str(error):
                    self.errors[service.name] = str(error)
                    print(f"cannot read {service.title}: {error}")
                found = self.last_good.get(service.name, [])
            self.last_good[service.name] = found
            result.extend(c for c in found if automated or not c.automated)
        return result

    def open(self, conversation):
        next(s for s in self.services if s.name == conversation.service).open(conversation)
