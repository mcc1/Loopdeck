"""Loopdeck plugin helper. Python 3.11+, standard library only. Copy it, no need to edit it.

    from loopdeck import Plugin
    plugin = Plugin()

    @plugin.tile("clock", every=1)          # return a dict of tile fields, or just the text
    def clock(params): ...
    @plugin.on_tap("clock")                 # short press of a tile, round button or dial
    def tapped(params): ...
    @plugin.on_long_press("clock")
    def held(params): ...
    @plugin.on_turn("level")                # steps > 0 is clockwise; return the text to display
    def turned(params, steps): ...

    plugin.refresh("clock")                 # read tiles of this action again soon
    plugin.show_value("level", "40%")       # text for buttons with `value_from`
    plugin.run()                            # last line; does not return

Tile fields: text, subtext, fg_color, bg_color, accent_color ("#RRGGBB"), badge, and
image (PNG or JPEG bytes, or an SVG string). Every result replaces the whole tile.

Tile functions run in worker threads, so a slow request does not block the buttons. Tap, long
press and turn functions run one at a time, in order.
"""

import base64
import json
import os
import queue
import re
import socket
import struct
import sys
import threading
import time
import traceback
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import urlsplit

MAX_IMAGE_BYTES = 256 * 1024
_TEXT_FIELDS = {"text", "subtext", "badge"}
_COLOR_FIELDS = {"fg_color", "bg_color", "accent_color"}


def _key(action, params):
    return action, json.dumps(params, sort_keys=True)


def _tile_message(result):
    """Turns what a tile function returned into `tile.update` fields; raises on mistakes."""
    if not isinstance(result, dict):
        result = {"text": result}
    unknown = set(result) - _TEXT_FIELDS - _COLOR_FIELDS - {"image"}
    if unknown:
        raise ValueError(f"unknown tile fields: {', '.join(sorted(unknown))}")
    out = {}
    for name, value in result.items():
        if value is None:
            continue
        if name in _TEXT_FIELDS:
            out[name] = str(value)
        elif name in _COLOR_FIELDS:
            if not re.fullmatch(r"#[0-9A-Fa-f]{6}", str(value)):
                raise ValueError(f"{name} must look like #RRGGBB, not {value!r}")
            out[name] = value
        else:
            svg = isinstance(value, str)
            data = value.encode() if svg else bytes(value)
            if len(data) > MAX_IMAGE_BYTES:
                raise ValueError(f"image is {len(data)} bytes, the limit is {MAX_IMAGE_BYTES}")
            out["image_base64"] = base64.b64encode(data).decode()
            out["image_format"] = "svg" if svg else "png"
    return out


class _WebSocket:
    """The small part of RFC 6455 a plugin needs, for ws:// on the loopback interface."""

    def __init__(self, url):
        parts = urlsplit(url)
        self._sock = socket.create_connection((parts.hostname, parts.port), timeout=10)
        self._sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self._lock = threading.Lock()
        nonce = base64.b64encode(os.urandom(16)).decode()
        self._sock.sendall(
            f"GET {parts.path or '/'} HTTP/1.1\r\nHost: {parts.netloc}\r\n"
            "Upgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {nonce}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode()
        )
        self._file = self._sock.makefile("rb")
        status = self._file.readline()
        if b" 101 " not in status:
            raise ConnectionError(f"WebSocket refused: {status!r}")
        while self._file.readline() not in (b"\r\n", b""):
            pass
        self._sock.settimeout(None)

    def _send_frame(self, opcode, data):
        head = bytes([0x80 | opcode])
        if len(data) < 126:
            head += bytes([0x80 | len(data)])
        elif len(data) < 65536:
            head += struct.pack(">BH", 0x80 | 126, len(data))
        else:
            head += struct.pack(">BQ", 0x80 | 127, len(data))
        mask = os.urandom(4)
        repeated = (mask * (len(data) // 4 + 1))[: len(data)]
        body = int.from_bytes(data, "big") ^ int.from_bytes(repeated, "big")
        with self._lock:
            self._sock.sendall(head + mask + body.to_bytes(len(data), "big"))

    def send(self, message):
        self._send_frame(1, json.dumps(message).encode())

    def _read(self, count):
        data = self._file.read(count)
        if len(data) != count:
            raise ConnectionError("connection closed")
        return data

    def receive(self):
        """The next message, or None when the daemon closed the connection."""
        parts = []
        while True:
            try:
                first, second = self._read(2)
                size = second & 0x7F
                if size == 126:
                    size = struct.unpack(">H", self._read(2))[0]
                elif size == 127:
                    size = struct.unpack(">Q", self._read(8))[0]
                data = self._read(size)
            except OSError:
                return None
            opcode = first & 0x0F
            if opcode == 8:
                return None
            if opcode == 9:
                self._send_frame(10, data)
            elif opcode in (0, 1, 2):
                parts.append(data)
                if first & 0x80:
                    return json.loads(b"".join(parts))


class _Tile:
    def __init__(self, params):
        self.params = params
        self.sent = None  # last tile.update fields
        self.busy = False
        self.again = False
        self.due = 0.0


class Plugin:
    def __init__(self):
        self._sources = {}  # action -> (function, seconds or None)
        self._taps = {}
        self._holds = {}
        self._turns = {}
        self._tiles = {}  # _key -> _Tile, for buttons the daemon asked about
        self._values = {}  # _key -> (adjustment, params, text)
        self._handled = set()  # keys whose next release is not a tap
        self._events = queue.Queue()
        self._lock = threading.RLock()
        self._wake = threading.Event()
        self._ws = None

    # --- used by plugins ---

    def tile(self, action, every=None):
        """Data source of a tile; `every` is the refresh interval in seconds (None: never)."""
        if every is not None and every <= 0:
            raise ValueError("every must be above 0")
        return self._register(self._sources, action, lambda f: (f, every))

    def on_tap(self, action):
        return self._register(self._taps, action)

    def on_long_press(self, action):
        return self._register(self._holds, action)

    def on_turn(self, adjustment):
        return self._register(self._turns, adjustment)

    def refresh(self, action=None):
        """Reads the tiles of `action` (or all tiles) again."""
        with self._lock:
            for (name, _), tile in self._tiles.items():
                if action in (None, name):
                    tile.due = 0.0
                    tile.again = tile.busy
        self._wake.set()

    def show_value(self, adjustment, text, params=None):
        with self._lock:
            self._values[_key(adjustment, params)] = (adjustment, params, str(text))
            if self._ws:
                self._send_value(adjustment, params, str(text))

    def run(self):
        for stream in (sys.stdout, sys.stderr):
            stream.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
        if "--check" in sys.argv[1:]:
            sys.exit(self._check(sys.argv[1:]))
        url, token = os.environ.get("LOOPDECK_WS_URL"), os.environ.get("LOOPDECK_TOKEN")
        if not url or not token:
            sys.exit("Loopdeck starts this program. To test it by hand: python main.py --check")
        self._serve(url, token)

    # --- internals ---

    @staticmethod
    def _register(table, name, wrap=lambda f: f):
        def decorate(function):
            if name in table:
                raise ValueError(f"{name!r} is defined twice")
            table[name] = wrap(function)
            return function

        return decorate

    def _notify(self, method, params):
        self._ws.send({"jsonrpc": "2.0", "method": method, "params": params})

    def _send_value(self, adjustment, params, text):
        message = {"adjustment_id": adjustment, "display_value": text}
        if params is not None:
            message["params"] = params
        self._notify("adjustment.value", message)

    def _send_tile(self, action, tile):
        message = dict(tile.sent, target_action_id=action)
        if tile.params is not None:
            message["params"] = tile.params
        self._notify("tile.update", message)

    def _serve(self, url, token):
        ws = _WebSocket(url)
        ws.send({
            "jsonrpc": "2.0", "id": 1, "method": "plugin.register",
            "params": {
                "token": token, "protocol_version": "1.0",
                "actions": sorted({*self._sources, *self._taps, *self._holds}),
                "adjustments": sorted(self._turns),
            },
        })
        reply = ws.receive()
        if not reply or "result" not in reply:
            sys.exit(f"registration refused: {reply}")
        with self._lock:
            self._ws = ws
            for value in self._values.values():
                self._send_value(*value)
        threading.Thread(target=self._handle_events, daemon=True).start()
        threading.Thread(target=self._refresh_tiles, daemon=True).start()
        while (message := ws.receive()) is not None:
            method, params = message.get("method"), message.get("params") or {}
            if method == "lifecycle.shutdown":
                break
            if method == "tile.render":
                self._show(params["action_id"], params.get("params"))
            elif method in ("action.trigger", "adjustment.turn"):
                self._events.put((method, params))
        # Do not wait for tile functions that are still running; the daemon is gone.
        sys.stdout.flush()
        os._exit(0)

    def _show(self, action, params):
        if action not in self._sources:
            return
        with self._lock:
            tile = self._tiles.setdefault(_key(action, params), _Tile(params))
            if tile.sent is not None:
                self._send_tile(action, tile)
        self._wake.set()

    def _refresh_tiles(self):
        pool = ThreadPoolExecutor(max_workers=8)
        while True:
            now, next_due = time.monotonic(), None
            with self._lock:
                for (action, _), tile in self._tiles.items():
                    if tile.busy:
                        continue
                    if tile.due <= now:
                        tile.busy = True
                        pool.submit(self._read_tile, action, tile)
                    elif next_due is None or tile.due < next_due:
                        next_due = tile.due
            wait = None if next_due is None or next_due == float("inf") else max(0, next_due - now)
            self._wake.wait(wait)
            self._wake.clear()

    def _read_tile(self, action, tile):
        function, every = self._sources[action]
        try:
            fields = _tile_message(function(tile.params or {}))
        except Exception:
            print(f"tile {action!r} {tile.params}:\n{traceback.format_exc()}", file=sys.stderr)
            # Keep the last good reading on the tile, marked as failed.
            fields = dict(tile.sent or {}, badge="ERR")
        with self._lock:
            if fields != tile.sent:
                tile.sent = fields
                try:
                    self._send_tile(action, tile)
                except OSError:
                    return
            tile.due = 0.0 if tile.again else time.monotonic() + (every or float("inf"))
            tile.busy = tile.again = False
        self._wake.set()

    def _handle_events(self):
        while True:
            method, message = self._events.get()
            try:
                if method == "adjustment.turn":
                    self._turn(message["adjustment_id"], message.get("params"), message["delta"])
                else:
                    self._press(message["action_id"], message.get("params"), message["event"])
            except Exception:
                print(f"{method} {message}:\n{traceback.format_exc()}", file=sys.stderr)

    def _turn(self, adjustment, params, delta):
        if function := self._turns.get(adjustment):
            text = function(params or {}, delta)
            if text is not None:
                self.show_value(adjustment, text, params)

    def _press(self, action, params, event):
        key = _key(action, params)
        if event == "press":
            self._handled.discard(key)
            return
        if event == "cancel":
            self._handled.add(key)
            return
        if event == "long_press":
            self._handled.add(key)
            function = self._holds.get(action)
        elif event == "release" and key not in self._handled:
            function = self._taps.get(action)
        else:
            self._handled.discard(key)
            return
        if function:
            function(params or {})
            with self._lock:
                if tile := self._tiles.get(key):
                    tile.due, tile.again = 0.0, tile.busy
            self._wake.set()

    # --- python main.py --check ---

    def _check(self, args):
        """Runs the tiles of a profile without a daemon or a device; see docs/07."""
        import argparse
        import tomllib

        here = Path(sys.argv[0]).resolve().parent
        parser = argparse.ArgumentParser(description="Test the plugin without Loopdeck.")
        parser.add_argument("--check", action="store_true", required=True)
        parser.add_argument("--profile", type=Path, default=here / "profile.toml")
        parser.add_argument("--tap", action="append", default=[], metavar="ACTION")
        parser.add_argument("--long-press", action="append", default=[], metavar="ACTION")
        parser.add_argument("--turn", action="append", default=[], metavar="ADJUSTMENT=STEPS")
        options = parser.parse_args(args)

        plugin_id = tomllib.loads((here / "plugin.toml").read_text("utf-8"))["id"]
        profile = tomllib.loads(options.profile.read_text("utf-8"))
        actions, turns, problems = {}, {}, []
        names = {"action": {*self._sources, *self._taps, *self._holds}, "adjustment": self._turns}

        def visit(node):
            if isinstance(node, list):
                for item in node:
                    visit(item)
            if not isinstance(node, dict):
                return
            if node.get("plugin") == plugin_id:
                for kind, found in (("action", actions), ("adjustment", turns)):
                    if kind in node:
                        found[_key(node[kind], node.get("params"))] = (node[kind], node.get("params"))
                        if node[kind] not in names[kind]:
                            problems.append(f"the profile uses {kind} {node[kind]!r}, main.py has no such {kind}")
            own = node.get("action")
            if "long_press_action" in node and isinstance(own, dict) and own.get("action") in self._holds:
                problems.append(f"slot {node.get('slot')}: long_press_action hides on_long_press({own['action']!r})")
            for item in node.values():
                visit(item)

        visit(profile)
        if not actions and not turns:
            problems.append(f"{options.profile} has no button or dial for plugin {plugin_id!r}")

        def show(when):
            for action, params in actions.values():
                if action not in self._sources:
                    continue
                started = time.monotonic()
                try:
                    fields = _tile_message(self._sources[action][0](params or {}))
                except Exception:
                    problems.append(f"tile {action!r} {params} failed {when}")
                    traceback.print_exc()
                    continue
                if "image_base64" in fields:
                    fields["image_base64"] = f"<{len(fields['image_base64'])} characters>"
                took = time.monotonic() - started
                print(f"{when}: tile {action} {params or ''} ({took:.2f}s) {json.dumps(fields, ensure_ascii=False)}")
            for name, params in turns.values():
                value = self._values.get(_key(name, params)) or self._values.get(_key(name, None))
                print(f"{when}: value {name} {params or ''} {value[2] if value else '(none yet)'}")

        def act(kind, name, table, found, *extra):
            targets = [p for n, p in found.values() if n == name]
            if name not in table or not targets:
                problems.append(f"{kind} {name!r}: not in main.py or not in the profile")
                return
            try:
                result = table[name](targets[0] or {}, *extra)
                if extra and result is not None:
                    self.show_value(name, result, targets[0])
                print(f"{kind} {name} {targets[0] or ''} -> {result!r}")
            except Exception:
                problems.append(f"{kind} {name!r} failed")
                traceback.print_exc()
            show(f"after {kind}")

        show("start")
        for name in options.tap:
            act("tap", name, self._taps, actions)
        for name in options.long_press:
            act("long press", name, self._holds, actions)
        for item in options.turn:
            name, _, steps = item.partition("=")
            act("turn", name, self._turns, turns, int(steps or 1))
        for problem in problems:
            print(f"PROBLEM: {problem}")
        print("check failed" if problems else "check passed")
        return 1 if problems else 0
