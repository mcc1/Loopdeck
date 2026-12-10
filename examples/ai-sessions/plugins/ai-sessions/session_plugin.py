"""Loopdeck adapter for locally pinned Codex and Claude Desktop sessions."""

import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import sys
import time
from urllib.parse import urlsplit

from session_state import (
    CLIENTS, SLOTS, bind, connect_state, conversation_uri, record_hook, snapshots,
)


STATUS_PALETTE = {
    "unknown": ("尚無狀態", "#455A70", "?"),
    "idle": ("閒置", "#455A70", ""),
    "working": ("執行中", "#2388E6", ""),
    "completed": ("完成待看", "#30AC73", "OK"),
    "waiting_input": ("等待回覆", "#EFA833", "!"),
    "waiting_approval": ("等待核准", "#EFA833", "!"),
}


def run_hook(client):
    recorded_at = time.time_ns()
    try:
        if sys.stdin is not None:
            event = json.load(sys.stdin.buffer)
            if isinstance(event, dict):
                record_hook(client, event, recorded_at)
    except (OSError, ValueError, sqlite3.Error):
        # Observation is best effort. An unavailable store must never steer the agent.
        pass


def hook_config(client):
    python = Path(sys.executable).with_name("pythonw.exe")
    if not python.is_file():
        python = Path(sys.executable)
    argv = [str(python), "-B", str(Path(__file__).resolve()), "hook", client]
    events = {
        "SessionStart": None,
        "SessionEnd": None,
        "UserPromptSubmit": None,
        "Stop": None,
        "PermissionRequest": None,
        "PreToolUse": r"^(AskUserQuestion|request_user_input|functions\.request_user_input)$",
        "PostToolUse": None,
    }
    if client == "claude":
        events["Notification"] = "permission_prompt"
        events["PostToolUseFailure"] = None
        handler = {"type": "command", "command": argv[0], "args": argv[1:], "timeout": 5}
    else:
        events["Interrupt"] = None
        command = "& " + " ".join("'" + arg.replace("'", "''") + "'" for arg in argv)
        handler = {"type": "command", "command": command, "commandWindows": command, "timeout": 5}
    return {"hooks": {
        event: [{**({"matcher": matcher} if matcher else {}), "hooks": [handler]}]
        for event, matcher in events.items()
    }}


def send(ws, method, params, **fields):
    ws.send(json.dumps({"jsonrpc": "2.0", "method": method, "params": params, **fields}))


def update_tile(ws, slot, entry):
    _, _, label, status = entry or ("", "", f"Session {slot[-1]}", "unknown")
    text, accent, badge = STATUS_PALETTE[status]
    send(ws, "tile.update", {
        "target_action_id": slot,
        "text": label,
        "subtext": text if entry else "未綁定",
        "bg_color": "#172538",
        "fg_color": "#FFFFFF",
        "accent_color": accent,
        "badge": badge,
    })


def open_conversation(ws, slot, entry):
    client, identifier, label, _ = entry
    try:
        os.startfile(conversation_uri(client, identifier))
    except (LookupError, OSError, ValueError):
        send(ws, "tile.update", {
            "target_action_id": slot,
            "text": label,
            "subtext": "無法開啟對話",
            "accent_color": "#EFA833",
            "badge": "!",
        })
    else:
        update_tile(ws, slot, entry)


def serve():
    from websocket import WebSocketTimeoutException, create_connection

    url = os.environ["LOOPDECK_WS_URL"]
    parsed = urlsplit(url)
    if parsed.scheme != "ws" or parsed.hostname not in ("127.0.0.1", "::1"):
        raise ValueError("The daemon must use a local Loopdeck IPC address")
    token = os.environ["LOOPDECK_TOKEN"]
    ws = create_connection(url, timeout=4, http_no_proxy=["127.0.0.1", "::1"])
    try:
        send(ws, "plugin.register", {
            "token": token, "protocol_version": "1.0", "actions": SLOTS, "adjustments": [],
        }, id=1)
        reply = json.loads(ws.recv())
        if reply.get("id") != 1 or "error" in reply or "result" not in reply:
            raise RuntimeError("Loopdeck rejected plugin registration")

        ws.settimeout(0.25)
        with closing(connect_state()) as db:
            previous = {}
            while True:
                current = snapshots(db)
                for slot in SLOTS:
                    if slot not in previous or previous[slot] != current.get(slot):
                        update_tile(ws, slot, current.get(slot))
                    previous[slot] = current.get(slot)
                try:
                    raw = ws.recv()
                except WebSocketTimeoutException:
                    continue
                if not raw:
                    return
                message = json.loads(raw)
                method = message.get("method")
                params = message.get("params") or {}
                if method == "lifecycle.shutdown":
                    return
                slot = params.get("action_id")
                if slot not in SLOTS:
                    continue
                current = snapshots(db)
                if method == "tile.render":
                    update_tile(ws, slot, current.get(slot))
                elif method == "action.trigger" and params.get("event") == "press" and slot in current:
                    open_conversation(ws, slot, current[slot])
    finally:
        ws.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("hook", "hook-config"):
        commands.add_parser(name).add_argument("client", choices=CLIENTS)
    binding = commands.add_parser("bind")
    binding.add_argument("slot", choices=SLOTS)
    binding.add_argument("client", choices=CLIENTS)
    binding.add_argument("session_id")
    binding.add_argument("label")
    commands.add_parser("sessions", help="List sessions observed by the hooks")
    commands.add_parser("serve")
    args = parser.parse_args()

    if args.command == "hook":
        run_hook(args.client)
    elif args.command == "hook-config":
        print(json.dumps(hook_config(args.client), indent=2))
    elif args.command == "bind":
        bind(args.slot, args.client, args.session_id, args.label)
    elif args.command == "sessions":
        with closing(connect_state()) as db:
            for client, identifier, status in db.execute("""
                SELECT client, session_id, status FROM session_status ORDER BY recorded_at DESC
            """):
                print(f"{client}\t{identifier}\t{status}")
    else:
        serve()


if __name__ == "__main__":
    main()
