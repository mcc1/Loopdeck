"""Finished and total steps of the task list in a running Claude turn, from its own log."""

import json
from pathlib import Path

FIRST_READ = 8 * 1024 * 1024  # Long logs: how far back to look for the list of the running turn.
DONE = "completed"


class _Log:
    def __init__(self):
        self.position = None
        self.rest = b""
        self.lists = {}  # tool -> {step: status}
        self.latest = None

    def feed(self, data):
        lines = (self.rest + data).split(b"\n")
        self.rest = lines.pop()
        for line in lines:
            if b'"tool_use"' not in line and b'"promptId"' not in line:
                continue
            try:
                record = json.loads(line)
                if not record.get("isSidechain"):
                    self._record(record)
            except (ValueError, KeyError, TypeError, AttributeError, IndexError):
                continue

    def _record(self, record):
        content = (record.get("message") or {}).get("content")
        if record.get("type") == "user":
            tool_result = isinstance(content, list) and any(part.get("type") == "tool_result" for part in content)
            if record.get("promptId") and not record.get("isMeta") and not tool_result:
                self.lists, self.latest = {}, None  # A new turn: the old list is history.
            return
        for part in content if isinstance(content, list) else ():
            if part.get("type") == "tool_use":
                self._tool(part["name"].rsplit("__", 1)[-1], part["input"])

    def _tool(self, tool, data):
        steps = self.lists.get(tool)
        if tool == "TodoWrite":
            steps = {n: item["status"] for n, item in enumerate(data["todos"])}
        elif tool == "update_plan" and "items" in data:
            steps = {n: item["status"] for n, item in enumerate(data["items"], 1)}
        elif tool == "update_plan" and steps:
            if data.get("advance"):
                current = next((n for n, status in steps.items() if status == "in_progress"), 0)
                following = next((n for n, status in steps.items() if status == "pending" and n > current), None)
                if current:
                    steps[current] = DONE
                if following:
                    steps[following] = "in_progress"
            for n in data.get("done") or ():
                if n in steps:
                    steps[n] = DONE
            if data.get("start") in steps:
                steps[data["start"]] = "in_progress"
        elif tool == "set_tasks":
            if data.get("reset") or steps is None:
                steps = {}
            steps.update({item["title"]: item["status"] for item in data["tasks"]})
        else:
            return
        self.lists[tool], self.latest = steps, tool

    def counts(self):
        steps = self.lists.get(self.latest)
        return (sum(status == DONE for status in steps.values()), len(steps)) if steps else None


class ClaudeProgress:
    def __init__(self, projects):
        self.projects = Path(projects)
        self.logs = {}  # session -> (path, _Log)

    def read(self, session):
        """(finished, total), or None when the running turn keeps no list."""
        if session not in self.logs:
            path = next(self.projects.glob(f"*/{session}.jsonl"), None)
            if path is None:
                return None
            self.logs[session] = (path, _Log())
        path, log = self.logs[session]
        try:
            with path.open("rb") as stream:
                size = stream.seek(0, 2)
                if log.position is None or size < log.position:
                    log.__init__()
                    log.position = max(0, size - FIRST_READ)
                stream.seek(log.position)
                data = stream.read()
        except OSError:
            return log.counts()
        log.position += len(data)
        log.feed(data)
        return log.counts()

    def keep(self, sessions):
        """Forgets the logs of conversations that no longer run."""
        self.logs = {session: log for session, log in self.logs.items() if session in sessions}
