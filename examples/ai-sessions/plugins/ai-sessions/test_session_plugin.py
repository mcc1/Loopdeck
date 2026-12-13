from contextlib import closing
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch
from uuid import uuid4

import session_plugin as plugin
import session_state as state
from session_catalog import Conversation, LocalTurnReader, discover_conversations


class SessionPluginTest(unittest.TestCase):
    def setUp(self):
        directory = self.enterContext(tempfile.TemporaryDirectory())
        self.root = Path(directory)
        self.enterContext(patch.dict(os.environ, {
            "LOOPDECK_SESSION_STATE": str(self.root / "state.sqlite3"),
            "LOOPDECK_WS_URL": "ws://127.0.0.1:1/v1",
            "LOOPDECK_TOKEN": "fixture",
            "APPDATA": directory,
            "LOOPDECK_CODEX_ROOT": str(self.root / "codex"),
            "LOOPDECK_CLAUDE_ROOT": str(self.root / "claude-home"),
        }))
        self.ids = {client: str(uuid4()) for client in state.CLIENTS}
        for slot, client in zip(state.SLOTS, state.CLIENTS):
            state.bind(slot, client, self.ids[client], client.title())

    def run_hook(self, client, event, **fields):
        entry = plugin.hook_config(client)["hooks"][event][0]["hooks"][0]
        if client == "codex":
            shell = shutil.which("pwsh") or shutil.which("powershell")
            if not shell:
                self.skipTest("PowerShell is needed to validate the Windows Codex command")
            argv = [shell, "-NoProfile", "-NonInteractive", "-Command", entry["commandWindows"]]
        else:
            argv = [entry["command"], *entry["args"]]
        payload = {"session_id": self.ids[client], "hook_event_name": event, **fields}
        output = subprocess.run(argv, input=json.dumps(payload), capture_output=True,
                                text=True, check=True, timeout=12)
        self.assertEqual(output.stdout, "")
        self.assertEqual(output.stderr, "")

    def render_once(self):
        class Socket:
            def __init__(self):
                self.sent = []
                self.replies = iter([
                    json.dumps({"id": 1, "result": {}}),
                    json.dumps({"method": "lifecycle.shutdown"}),
                ])

            def send(self, data):
                self.sent.append(json.loads(data))

            def recv(self):
                return next(self.replies)

            def settimeout(self, value):
                pass

            def close(self):
                pass

        socket = Socket()
        with patch("websocket.create_connection", return_value=socket):
            plugin.serve()
        return {
            msg["params"]["target_action_id"]: msg["params"]["subtext"]
            for msg in socket.sent if msg["method"] == "tile.update"
        }

    def test_hooks_succeed_with_plugin_stopped_and_next_launch_renders_latest_state(self):
        self.assertEqual(self.render_once(), dict.fromkeys(state.SLOTS, "尚無狀態"))

        self.run_hook("codex", "UserPromptSubmit", prompt="DO NOT STORE")
        self.run_hook("codex", "PermissionRequest", tool_name="Bash")
        self.run_hook("claude", "UserPromptSubmit")
        self.run_hook("claude", "PreToolUse", tool_name="AskUserQuestion")
        self.assertEqual(self.render_once(), {
            "session.1": "等待核准", "session.2": "等待回覆",
        })

        self.run_hook("codex", "PostToolUse", tool_name="Unrelated")
        self.run_hook("claude", "PostToolUse", tool_name="AskUserQuestion")
        self.run_hook("claude", "Stop")
        self.assertEqual(self.render_once(), {
            "session.1": "等待核准", "session.2": "完成待看",
        })
        self.assertNotIn(b"DO NOT STORE", state.state_path().read_bytes())

    def test_delayed_updates_do_not_replace_newer_state(self):
        payload = {"session_id": self.ids["codex"]}
        state.record_hook("codex", {**payload, "hook_event_name": "Stop"}, 20)
        state.record_hook("codex", {**payload, "hook_event_name": "UserPromptSubmit"}, 10)
        state.record_hook("codex", {**payload, "hook_event_name": "SessionEnd"}, 30)
        state.record_hook("codex", {**payload, "hook_event_name": "PermissionRequest"}, 25)
        with closing(state.connect_state()) as db:
            self.assertEqual(state.snapshots(db)["session.1"][-1], "completed")

    def test_unwritable_state_path_does_not_fail_either_hook(self):
        with patch.dict(os.environ, {"LOOPDECK_SESSION_STATE": str(self.root)}):
            for client in state.CLIENTS:
                self.run_hook(client, "UserPromptSubmit")

    def test_launchers_use_each_clients_original_conversation_id(self):
        self.assertEqual(state.conversation_uri("codex", self.ids["codex"]),
                         f"codex://threads/{self.ids['codex']}")
        folder = self.root / "Claude" / "claude-code-sessions" / "org" / "account"
        folder.mkdir(parents=True)
        desktop_id = "local_" + str(uuid4())
        (folder / f"{desktop_id}.json").write_text(json.dumps({
            "sessionId": desktop_id, "cliSessionId": self.ids["claude"],
        }), encoding="utf-8")
        self.assertEqual(state.conversation_uri("claude", self.ids["claude"]),
                         f"claude://claude.ai/epitaxy/{desktop_id}")
        with patch("session_plugin.os.startfile") as launch:
            plugin.open_conversation(Mock(), "session.1", (
                "codex", self.ids["codex"], "Codex", "unknown",
            ))
            launch.assert_called_once_with(f"codex://threads/{self.ids['codex']}")
            launch.reset_mock()
            plugin.open_conversation(Mock(), "session.2", (
                "claude", desktop_id, "Claude", "unknown",
            ))
            launch.assert_called_once_with(f"claude://claude.ai/epitaxy/{desktop_id}")
        with self.assertRaises(ValueError):
            state.conversation_uri("codex", "../../wrong")

    def test_discovers_both_clients_and_reports_turn_status_without_hooks(self):
        codex = self.root / "codex"
        (codex / "sessions").mkdir(parents=True)
        codex_log = codex / "sessions" / "rollout-test.jsonl"
        codex_log.write_text(json.dumps({
            "type": "event_msg", "payload": {"type": "task_started"},
        }) + "\n", encoding="utf-8")
        with closing(sqlite3.connect(codex / "state_5.sqlite")) as db, db:
            db.execute("""
                CREATE TABLE threads (
                    id TEXT, title TEXT, name TEXT, cwd TEXT, rollout_path TEXT,
                    archived INTEGER, recency_at_ms INTEGER, thread_source TEXT
                )
            """)
            db.execute("INSERT INTO threads VALUES (?, ?, ?, ?, ?, 0, 1, 'user')",
                       (self.ids["codex"], "Codex title", "Renamed Codex", str(self.root),
                        str(codex_log)))
            db.execute("INSERT INTO threads VALUES (?, '', 'Hidden', '', '', 0, 2, 'subagent')",
                       (str(uuid4()),))

        folder = self.root / "Claude" / "claude-code-sessions" / "org" / "account"
        folder.mkdir(parents=True)
        desktop_id = "local_" + str(uuid4())
        (folder / f"{desktop_id}.json").write_text(json.dumps({
            "sessionId": desktop_id, "cliSessionId": self.ids["claude"], "title": "Claude title",
        }), encoding="utf-8")
        project = self.root / "claude-home" / "projects" / "example"
        project.mkdir(parents=True)
        (project / f"{self.ids['claude']}.jsonl").write_text(json.dumps({
            "type": "assistant", "message": {"stop_reason": "end_turn"},
        }) + "\n", encoding="utf-8")
        self.assertEqual([(row.client, row.title) for row in discover_conversations()],
                         [("codex", "Renamed Codex"), ("claude", "Claude title")])
        state.bind("session.2", "claude", desktop_id, "Claude title")
        self.assertEqual(self.render_once(), {"session.1": "執行中", "session.2": "完成待看"})
        self.assertEqual(state.conversation_uri("claude", desktop_id),
                         f"claude://claude.ai/epitaxy/{desktop_id}")

    def test_picker_binds_selected_session(self):
        import tkinter as tk
        from tkinter import ttk
        from session_picker import show_picker

        try:
            window = tk.Tk()
        except tk.TclError as error:
            self.skipTest(str(error))
        window.withdraw()
        entries = [
            Conversation("codex", self.ids["codex"], "Codex fixture", "", None),
            Conversation("claude", "local_" + str(uuid4()), "Claude fixture", "", None),
        ]

        def descendants(widget):
            for child in widget.winfo_children():
                yield child
                yield from descendants(child)

        observed = []

        def select():
            try:
                widgets = list(descendants(window))
                tree = next(widget for widget in widgets if isinstance(widget, ttk.Treeview))
                button = next(widget for widget in widgets if isinstance(widget, ttk.Button)
                              and widget["text"] == "綁定")
                observed.extend(tree.item(row, "values")[1] for row in tree.get_children())
                tree.selection_set("1")
                tree.event_generate("<<TreeviewSelect>>", when="now")
                button.invoke()
            finally:
                try:
                    window.destroy()
                except tk.TclError:
                    pass

        window.after_idle(select)
        with patch("session_picker.tk.Tk", return_value=window), patch(
            "session_picker.discover_conversations", return_value=entries
        ):
            show_picker("session.1")
        self.assertEqual(observed, ["Codex fixture", "Claude fixture"])
        with closing(state.connect_state()) as db:
            self.assertEqual(state.snapshots(db)["session.1"][:3],
                             ("claude", entries[1].identifier, "Claude fixture"))

    def test_long_turn_keeps_its_start_until_a_later_boundary(self):
        log = self.root / "rollout-long.jsonl"
        started = {"type": "event_msg", "payload": {"type": "task_started"}}
        item = {"type": "response_item", "payload": {"text": "x" * (600 * 1024)}}
        log.write_text(json.dumps(started) + "\n" + json.dumps(item) + "\n", encoding="utf-8")
        reader = LocalTurnReader()
        self.assertEqual(reader.latest("codex", log)[0], "working")
        with log.open("a", encoding="utf-8") as stream:
            stream.write(json.dumps(item) + "\n")
        self.assertEqual(reader.latest("codex", log)[0], "working")
        with log.open("a", encoding="utf-8") as stream:
            stream.write(json.dumps({"type": "event_msg", "payload": {"type": "task_complete"}}) + "\n")
        self.assertEqual(reader.latest("codex", log)[0], "completed")


if __name__ == "__main__":
    unittest.main()
