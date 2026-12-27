"""python -B -m unittest discover -s examples/ai-sessions/plugins/ai-sessions -v   (invented data only)"""

from contextlib import closing
from datetime import date, datetime, timedelta
import json
import msvcrt
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
from unittest.mock import patch
from uuid import uuid4

import hooks
import main
from progress import ClaudeProgress
import services
from services import APPROVAL, CLOSED, DONE, IDLE, REPLY, RUNNING, Agy, Catalog, Claude, Codex, Conversation
import windows

HERE = Path(__file__).resolve().parent
PROFILE = HERE.parents[1] / "profiles" / "plugin-ai-sessions.toml"
NOW = time.time()
AGY_COLUMNS = """conversation_id TEXT, title TEXT DEFAULT '', preview TEXT DEFAULT '', workspace_uris TEXT DEFAULT '',
    status TEXT DEFAULT 'CASCADE_RUN_STATUS_IDLE', last_modified_time TEXT, last_user_input_time TEXT,
    has_waiting_steps NUMERIC DEFAULT 0, parent_conversation_id TEXT DEFAULT '', nesting_depth INTEGER DEFAULT 0,
    app_data_dir TEXT DEFAULT 'antigravity-cli'"""


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(data if isinstance(data, str) else json.dumps(data), encoding="utf-8")


def insert(path, table, columns, *rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    with closing(sqlite3.connect(path)) as db, db:
        db.execute(f"CREATE TABLE IF NOT EXISTS {table} ({columns})")
        for row in rows:
            db.execute(f"INSERT INTO {table} ({','.join(row)}) VALUES ({','.join('?' * len(row))})", list(row.values()))


class Records(unittest.TestCase):
    """A temporary home folder with invented records of the three services."""

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.dict(os.environ, {
            "APPDATA": str(self.root / "roaming"),
            "LOOPDECK_CODEX_ROOT": str(self.root / "codex"),
            "LOOPDECK_CLAUDE_ROOT": str(self.root / "claude"),
            "LOOPDECK_AGY_ROOT": str(self.root / "agy"),
            "LOOPDECK_SESSION_STATE": str(self.root / "state.sqlite3"),
            "LOOPDECK_SESSION_SETTINGS": str(self.root / "settings.json"),
        }))

    def hold(self, path):
        """Locks a file like the apps do for an open conversation."""
        path.parent.mkdir(parents=True, exist_ok=True)
        stream = path.open("wb")
        msvcrt.locking(stream.fileno(), msvcrt.LK_NBLCK, 1)
        self.addCleanup(stream.close)
        return stream

    def codex(self, state="completed", held=False, **fields):
        thread = str(uuid4())
        home = self.root / "codex"
        insert(home / "state_5.sqlite", "threads", """id TEXT, title TEXT, name TEXT, cwd TEXT, archived INTEGER,
            source TEXT, thread_source TEXT, updated_at INTEGER, updated_at_ms INTEGER, recency_at_ms INTEGER""", {
            "id": thread, "title": "First prompt", "cwd": "C:/work", "archived": 0, "source": "vscode",
            "thread_source": "user", "updated_at": int(NOW), "updated_at_ms": int(NOW * 1000),
            "recency_at_ms": int(NOW * 1000), **fields,
        })
        insert(home / "thread_history_1.sqlite", "thread_turns",
               "thread_id TEXT, status TEXT, started_at INTEGER, rollout_ordinal INTEGER",
               {"thread_id": thread, "status": "completed", "started_at": int(NOW) - 90, "rollout_ordinal": 1},
               {"thread_id": thread, "status": state, "started_at": int(NOW) - 60, "rollout_ordinal": 2})
        if held:
            self.hold(home / "thread-writer-locks" / f"{thread}.lock")
        return thread

    def claude(self, live=None, **fields):
        identifier, cli = f"local_{uuid4()}", str(uuid4())
        write(self.root / "roaming/Claude/claude-code-sessions/a/b" / f"{identifier}.json", {
            "sessionId": identifier, "cliSessionId": cli, "title": "Invented", "cwd": "C:/work", "isArchived": False,
            "createdAt": 1, "lastActivityAt": int(NOW * 1000), "latestUserFrameAt": int(NOW * 1000),
            "lastTurnEdgeAt": 10, "lastFocusedAt": 20, "lastAssistantUuid": "m1", **fields,
        })
        if live:
            write(self.root / "claude/sessions" / f"{len(list((self.root / 'claude').rglob('*.json')))}.json", {
                "pid": os.getpid(), "procStart": windows.process_started(os.getpid()), "sessionId": cli, **live,
            })
        return identifier, cli

    def agy(self, held=False, typed=True, **fields):
        identifier = str(uuid4())
        moment = datetime.fromtimestamp(NOW).astimezone().isoformat(" ")
        insert(self.root / "agy/conversation_summaries.db", "conversation_summaries", AGY_COLUMNS, {
            "conversation_id": identifier, "preview": "Ask agy", "workspace_uris": '["file:///C:/my%20work"]',
            "last_modified_time": moment, "last_user_input_time": moment, **fields,
        })
        if held:
            self.hold(self.root / "agy/presence" / f"{identifier}.lock")
        if typed:
            with (self.root / "agy/history.jsonl").open("a", encoding="utf-8") as stream:
                stream.write(json.dumps({"display": "Ask agy", "conversationId": identifier}) + "\n")
        return identifier


class CodexTest(Records):
    def states(self):
        return {c.id: c.state for c in Codex().read()}

    def test_states_come_from_the_app_records(self):
        idle, archived = self.codex(), self.codex(archived=1)
        running, killed = self.codex("inProgress", held=True), self.codex("inProgress")
        unread = self.codex()
        insert(self.root / "codex/.codex-global-state.sqlite", "settings", "key TEXT, value TEXT", {
            "key": "electron-thread-read-state-v1",
            "value": json.dumps({"unreadByIdentity": {"me": {"local:x": [unread], "ssh:y": [idle]}}}),
        })
        self.assertEqual(self.states(), {
            idle: IDLE, archived: CLOSED, running: RUNNING, killed: IDLE, unread: DONE,
        })

    def test_subagents_are_left_out_and_scripts_are_marked(self):
        self.codex(thread_source="subagent")
        self.codex(source='{"subagent":{"other":"guardian"}}', thread_source=None)
        script, renamed = self.codex(source="exec"), self.codex(name="Renamed")
        found = {c.id: c for c in Codex().read()}
        self.assertEqual({script: True, renamed: False}, {k: c.automated for k, c in found.items()})
        self.assertEqual([found[script].title, found[renamed].title], ["First prompt", "Renamed"])

    def test_generated_hook_command_reports_waiting_until_the_tool_ran(self):
        thread = self.codex("inProgress", held=True)
        shell = shutil.which("pwsh") or shutil.which("powershell")

        def run(event, **fields):
            command = hooks.config()["hooks"][event][0]["hooks"][0]["commandWindows"]
            payload = {"session_id": thread, "hook_event_name": event, "prompt": "DO NOT STORE", **fields}
            done = subprocess.run([shell, "-NoProfile", "-NonInteractive", "-Command", command],
                                  input=json.dumps(payload), capture_output=True, text=True, timeout=20)
            self.assertEqual((done.returncode, done.stdout, done.stderr), (0, "", ""))
            return self.states()[thread]

        self.assertEqual(run("UserPromptSubmit"), RUNNING)
        self.assertEqual(run("PermissionRequest", tool_name="shell", tool_use_id="call-1"), APPROVAL)
        self.assertEqual(run("PostToolUse", tool_name="other", tool_use_id="call-0"), APPROVAL)
        self.assertEqual(run("PostToolUse", tool_name="shell", tool_use_id="call-1"), RUNNING)
        self.assertEqual(run("PreToolUse", tool_name="request_user_input"), REPLY)
        self.assertNotIn(b"DO NOT STORE", hooks.state_path().read_bytes())

    def test_a_hook_event_from_an_earlier_turn_or_out_of_order_is_ignored(self):
        thread = self.codex("inProgress", held=True)
        event = {"session_id": thread, "hook_event_name": "PermissionRequest", "tool_name": "shell"}
        hooks.record(event, int((NOW - 3600) * 1e9))
        self.assertEqual(self.states()[thread], RUNNING)
        hooks.record({**event, "hook_event_name": "Stop"}, int((NOW + 2) * 1e9))
        hooks.record(event, int((NOW + 1) * 1e9))
        self.assertEqual(self.states()[thread], RUNNING)


class ClaudeTest(Records):
    def states(self):
        return {c.id: c.state for c in Claude().read()}

    def test_states_come_from_the_process_and_the_session_records(self):
        expected = {
            self.claude()[0]: IDLE,
            self.claude(isArchived=True, live={"status": "busy"})[0]: CLOSED,
            self.claude(live={"status": "busy"})[0]: RUNNING,
            self.claude(live={"status": "waiting", "waitingFor": "permission prompt"})[0]: APPROVAL,
            self.claude(live={"status": "waiting", "waitingFor": "input needed"})[0]: REPLY,
            self.claude(turnOpenAt=5)[0]: RUNNING,
            self.claude(live={"status": "idle"}, turnOpenAt=5)[0]: IDLE,
            self.claude(live={"status": "busy", "procStart": "1"})[0]: IDLE,  # another process now
            self.claude(lastFocusedAt=None)[0]: DONE,  # ran without anybody looking
            self.claude(standingAsk={"at": 1, "id": "q"})[0]: REPLY,
            self.claude(postTurnSummary={"summarizes_uuid": "m1", "asks_user": True})[0]: REPLY,
            self.claude(postTurnSummary={"summarizes_uuid": "m0", "asks_user": True})[0]: IDLE,  # outdated
        }
        self.assertEqual(self.states(), expected)

    def test_finished_is_unread_only_when_the_user_went_elsewhere_meanwhile(self):
        watched = self.claude(lastFocusedAt=100, lastTurnEdgeAt=150)[0]
        left = self.claude(lastFocusedAt=200, lastTurnEdgeAt=300)[0]
        elsewhere = self.claude(lastFocusedAt=250, lastTurnEdgeAt=240)[0]
        self.assertEqual(self.states(), {watched: IDLE, left: DONE, elsewhere: IDLE})

    def test_a_half_written_record_keeps_the_last_good_one(self):
        identifier, _ = self.claude()
        service = Claude()
        service.read()
        path = next((self.root / "roaming").rglob("local_*.json"))
        write(path, '{"sessionId": "')
        self.assertEqual([c.id for c in service.read()], [identifier])
        path.unlink()
        self.assertEqual(service.read(), [])

    def test_progress_is_shown_only_while_a_turn_runs(self):
        for status, expected in (("busy", (1, 3)), ("idle", None)):
            identifier, cli = self.claude(live={"status": status})
            write(self.root / "claude/projects/p" / f"{cli}.jsonl", log(
                prompt(), tool("TodoWrite", todos=[{"status": s} for s in ("completed", "in_progress", "pending")])))
            self.assertEqual({c.id: c.progress for c in Claude().read()}[identifier], expected)


def prompt(text="go"):
    return {"type": "user", "promptId": "p", "message": {"content": text}}


def tool(name, **data):
    return {"type": "assistant", "message": {"content": [{"type": "tool_use", "name": name, "input": data}]}}


def log(*records):
    return "".join(json.dumps(record) + "\n" for record in records)


class ProgressTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.path = self.root / "project" / "s.jsonl"
        self.progress = ClaudeProgress(self.root)

    def after(self, *records):
        self.path.parent.mkdir(exist_ok=True)
        with self.path.open("a", encoding="utf-8") as stream:
            stream.write(log(*records))
        return self.progress.read("s")

    def test_follows_each_kind_of_list(self):
        self.assertIsNone(self.progress.read("s"))
        self.assertIsNone(self.after(prompt()))
        plan = "mcp__ccd_turn__update_plan"
        items = [{"content": "a", "status": "in_progress"}, {"content": "b", "status": "pending"},
                 {"content": "c", "status": "pending"}]
        self.assertEqual(self.after(tool(plan, items=items)), (0, 3))
        self.assertEqual(self.after(tool(plan, advance=True)), (1, 3))
        self.assertEqual(self.after(tool(plan, done=[2], start=3)), (2, 3))
        self.assertIsNone(self.after(prompt("something else")))
        tasks = "mcp__task-progress__set_tasks"
        first = [{"title": "a", "status": "in_progress"}, {"title": "b", "status": "pending"}]
        self.assertEqual(self.after(tool(tasks, reset=True, tasks=first)), (0, 2))
        self.assertEqual(self.after(tool(tasks, tasks=[{"title": "a", "status": "completed"}])), (1, 2))

    def test_tool_results_and_broken_lines_do_not_end_the_turn(self):
        self.after(prompt(), tool("TodoWrite", todos=[{"status": "completed"}, {"status": "pending"}]))
        with self.path.open("a", encoding="utf-8") as stream:
            stream.write('{"type":"user","promptId":\n')
        result = {"type": "user", "promptId": "p", "message": {"content": [{"type": "tool_result"}]}}
        self.assertEqual(self.after(result, {**prompt(), "isMeta": True}), (1, 2))

    def test_a_list_that_was_changed_but_never_seen_is_not_guessed(self):
        self.assertIsNone(self.after(tool("mcp__ccd_turn__update_plan", advance=True)))


class AgyTest(Records):
    def test_states_and_kinds(self):
        busy = "CASCADE_RUN_STATUS_RUNNING"
        never = "0001-01-01 00:00:00+00:00"
        expected = {
            self.agy(): (IDLE, False),
            self.agy(typed=False): (IDLE, True),
            self.agy(status=busy, held=True): (RUNNING, False),
            self.agy(status=busy, held=True, has_waiting_steps=1): (REPLY, False),
            self.agy(status=busy): (IDLE, False),  # killed: nobody holds the conversation
            self.agy(status=busy, held=True, last_modified_time=never, last_user_input_time=never): (RUNNING, False),
        }
        archived = self.agy()
        write(self.root / "agy/annotations" / f"{archived}.pbtxt", "archived:true  archival_status_timestamp:{}")
        self.agy(parent_conversation_id="x", nesting_depth=1)
        self.agy(last_modified_time=never, last_user_input_time=never)
        self.agy(app_data_dir="antigravity")
        found = Agy().read()
        self.assertEqual({c.id: (c.state, c.automated) for c in found}, {**expected, archived: (CLOSED, False)})
        self.assertEqual({c.folder for c in found}, {"C:/my work"})
        self.assertLess(abs(found[0].last - NOW), 1.5)

    def test_open_resumes_in_the_folder_without_the_loopdeck_token(self):
        folder = str(self.root)
        item = Conversation("agy", str(uuid4()), "t", IDLE, 1, 1, folder=folder)
        with patch("windows.subprocess.Popen") as start, patch("windows.shutil.which", return_value="agy.exe"), \
                patch.dict(os.environ, {"LOOPDECK_TOKEN": "secret"}):
            Agy().open(item)
            opened, focus = start.call_args_list
            self.assertEqual(opened.args[0], ["agy.exe", "--conversation", item.id])
            self.assertEqual(opened.kwargs["cwd"], folder)
            self.assertNotIn("LOOPDECK_TOKEN", opened.kwargs["env"])
            start.reset_mock()
            self.hold(Agy().lock(item.id))
            Agy().open(item)
            self.assertEqual(len(start.call_args_list), 1, "an open conversation is only brought forward")

    def test_restart_manager_names_the_holder_of_a_lock(self):
        path = self.root / "x.lock"
        self.hold(path)
        self.assertTrue(windows.is_locked(path))
        self.assertIn(os.getpid(), windows.users_of(path))


class CatalogTest(Records):
    def test_services_can_be_off_missing_or_broken(self):
        self.assertEqual(Catalog().read(), [])
        self.assertFalse(any(service.installed() for service in services.all_services()))
        self.codex(), self.codex(source="exec"), self.claude(), self.agy()
        self.assertTrue(all(service.installed() for service in services.all_services()))
        catalog = Catalog()
        names = lambda **kwargs: sorted(c.service for c in catalog.read(**kwargs))
        self.assertEqual(names(), ["agy", "claude", "codex"])
        self.assertEqual(names(automated=True), ["agy", "claude", "codex", "codex"])
        self.assertEqual(names(off={"codex"}), ["agy", "claude"])
        self.assertEqual(names(), ["agy", "claude", "codex"])
        with patch.object(catalog.services[0], "read", side_effect=sqlite3.OperationalError("locked")), \
                patch("builtins.print"):
            self.assertEqual(names(), ["agy", "claude", "codex"], "a busy database keeps the last list")

    def test_links_open_the_original_conversation(self):
        with patch("services.os.startfile") as start:
            for service, identifier in (("codex", "abc"), ("claude", "local_x")):
                Catalog().open(Conversation(service, identifier, "t", IDLE, 1, 1))
        self.assertEqual([call.args[0] for call in start.call_args_list],
                         ["codex://threads/abc", "claude://claude.ai/epitaxy/local_x"])


TODAY = date(2030, 5, 15)


def talk(name, days_ago=0, state=IDLE, asked=0, service="codex"):
    noon = datetime(2030, 5, 15, 12).timestamp() - days_ago * 86400
    return Conversation(service, name, name, state, noon, noon + asked)


class FakeCatalog:
    def __init__(self, *items):
        self.items, self.opened = list(items), []
        self.services = services.all_services()

    def read(self, off=(), automated=False):
        return [c for c in self.items if c.service not in off]

    def open(self, item):
        self.opened.append(item.id)


class BoardTest(Records):
    def board(self, *items, tiles=3):
        board = main.Board(FakeCatalog(*items), main.Settings(), today=lambda: TODAY)
        board.tiles = tiles
        board.read()
        return board

    def names(self, board):
        return [item.id for n in range(1, board.tiles + 1) if (item := board.at(n))]

    def test_days_without_conversations_are_skipped_and_today_always_counts(self):
        board = self.board(talk("a", 3), talk("b", 9))
        self.assertEqual(self.names(board), [])
        board.move(-1)
        self.assertEqual((board.current(), self.names(board)), (TODAY - timedelta(days=3), ["a"]))
        board.move(-5)
        self.assertEqual(self.names(board), ["b"])
        self.assertIsNone(board.neighbour(-1))
        board.move(2)
        self.assertIsNone(board.day)
        self.assertIsNone(board.neighbour(1))

    def test_active_conversations_belong_to_today_and_closed_ones_come_last(self):
        board = self.board(talk("closed", 0, CLOSED, asked=9), talk("old", asked=1), talk("new", asked=5),
                           talk("busy", 4, RUNNING), tiles=9)
        self.assertEqual(self.names(board), ["new", "old", "busy", "closed"])

    def test_pages_wrap_and_survive_a_shorter_list(self):
        board = self.board(*(talk(str(n), asked=-n) for n in range(7)))
        self.assertEqual(board.pages(), 3)
        board.next_page()
        self.assertEqual(self.names(board), ["3", "4", "5"])
        board.next_page()
        self.assertEqual(self.names(board), ["6"])
        board.catalog.items = board.catalog.items[:4]
        self.assertTrue(board.read())
        self.assertEqual(self.names(board), ["3"])
        board.next_page()
        self.assertEqual(self.names(board), ["0", "1", "2"])
        self.assertFalse(board.read(), "nothing changed, nothing to draw")

    def test_midnight_moves_the_view_along(self):
        board = self.board(talk("a"))
        board.today = lambda: TODAY + timedelta(days=1)
        self.assertTrue(board.read())
        self.assertEqual((board.current(), self.names(board)), (TODAY + timedelta(days=1), []))

    def test_tiles_show_the_state_and_a_tap_opens_what_was_visible(self):
        busy = Conversation("claude", "busy", "Busy", RUNNING, *[talk("x").last] * 2, progress=(2, 5))
        board = self.board(busy, talk("wait", asked=-1, state=APPROVAL))
        with patch.object(main, "board", board):
            self.assertEqual(main.conversation({"tile": 1})["subtext"], "執行中 2/5")
            self.assertEqual([main.conversation({"tile": 2})[k] for k in ("subtext", "badge")], ["等待核准", "!"])
            self.assertEqual(main.conversation({"tile": 3}), main.BLANK)
            self.assertEqual(main.today_tile({})["subtext"], "今天 2 個")
            self.assertEqual(main.page_tile({}), main.BLANK)
            board.catalog.items.insert(0, talk("newer", asked=60))
            board.read()  # The list moved, but the tile has not been drawn again yet.
            main.open_conversation({"tile": 1})
            main.open_conversation({"tile": 3})
        self.assertEqual(board.catalog.opened, ["busy"])

    def test_switches_are_saved_and_can_be_edited_by_hand(self):
        board = self.board(talk("a"), talk("b", service="claude"))
        with patch.object(main, "board", board):
            main.toggle_service({"name": "codex"})
            self.assertTrue(board.read())
            self.assertEqual(self.names(board), ["b"])
            self.assertEqual(json.loads(main.settings_path().read_text()), {"off": ["codex"], "automated": False})
            main.toggle_automated({})
            self.assertTrue(main.Settings().automated)
            write(main.settings_path(), '{"off": ["claude"]}')
            board.read()
            self.assertEqual(self.names(board), ["a"])
            write(main.settings_path(), '{"off": ')
            board.read()
            self.assertEqual(self.names(board), ["a"], "a half-written file changes nothing")


class PackageTest(Records):
    def test_helper_is_the_unchanged_template(self):
        template = HERE.parents[2] / "plugin-template" / "loopdeck.py"
        if not template.is_file():
            self.skipTest("installed copy, no template next to it")
        self.assertEqual((HERE / "loopdeck.py").read_text("utf-8"), template.read_text("utf-8"))

    def test_profile_and_plugin_match(self):
        done = subprocess.run([sys.executable, "-B", str(HERE / "main.py"), "--check", "--profile", str(PROFILE),
                               "--turn", "day=-1", "--tap", "today", "--tap", "page"],
                              capture_output=True, text=True, encoding="utf-8", timeout=30)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        pages = tomllib.loads(PROFILE.read_text("utf-8"))["pages"]
        tiles = [b["action"]["params"]["tile"] for b in pages[0]["buttons"] if b["action"].get("action") == "conversation"]
        self.assertEqual(tiles, list(range(1, 12)))


if __name__ == "__main__":
    unittest.main()
