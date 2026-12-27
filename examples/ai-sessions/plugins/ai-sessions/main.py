"""The AI conversations of one day on the tiles: state, and a tap opens the conversation.

    main.py       tiles, days, pages, switches
    services.py   finds the conversations of Codex, Claude and agy
    progress.py   x/y of a running Claude turn
    hooks.py      optional, "waits for you" of Codex
    windows.py    Windows calls
    loopdeck.py   helper that talks to Loopdeck
"""

from datetime import date, datetime, timedelta
import json
import os
from pathlib import Path
import threading
import time

from loopdeck import Plugin
from services import ACTIVE, APPROVAL, CLOSED, DONE, IDLE, REPLY, RUNNING, Catalog

POLL_SECONDS = 2
WEEKDAYS = "一二三四五六日"
# state -> text, bar
STATES = {
    APPROVAL: ("等待核准", "#F59E0B"),
    REPLY: ("等待回覆", "#F59E0B"),
    RUNNING: ("執行中", "#3B9BFF"),
    DONE: ("完成待看", "#30C97B"),
    IDLE: ("閒置", "#64748B"),
    CLOSED: ("已結案", "#30343C"),
}
WAITING_BACKGROUND = "#6B4300"
# service -> background, background of a closed conversation
COLOURS = {"codex": ("#0F3D3A", "#0A1C1B"), "claude": ("#4A2A1C", "#21140E"), "agy": ("#27306B", "#131731")}
BLANK = {"text": "", "subtext": "", "bg_color": "#000000", "accent_color": "#000000"}
BUTTON = {"bg_color": "#1E293B", "fg_color": "#FFFFFF", "accent_color": "#1E293B"}
FADED = {"bg_color": "#0B0F17", "fg_color": "#475569", "accent_color": "#0B0F17"}


def settings_path():
    override = os.getenv("LOOPDECK_SESSION_SETTINGS")
    local = Path(os.getenv("LOCALAPPDATA") or Path.home() / "AppData" / "Local")
    return Path(override) if override else local / "Loopdeck" / "ai-sessions" / "settings.json"


class Settings:
    """Which services are off. The file can also be edited by hand; it is read on every round."""

    def __init__(self):
        self.off, self.automated = set(), False
        self.load()

    def load(self):
        try:
            data = json.loads(settings_path().read_text(encoding="utf-8-sig"))
            self.off, self.automated = {str(name) for name in data.get("off", [])}, bool(data.get("automated"))
        except FileNotFoundError:
            self.off, self.automated = set(), False
        except (OSError, ValueError, TypeError, AttributeError):
            pass  # Half-written: keep what is in use.

    def save(self):
        path = settings_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        draft = path.with_suffix(".tmp")
        draft.write_text(json.dumps({"off": sorted(self.off), "automated": self.automated}, indent=2), "utf-8")
        draft.replace(path)


class Board:
    """What is shown: the day, the page and the conversations on it."""

    def __init__(self, catalog, settings, today=date.today):
        self.catalog, self.settings, self.today = catalog, settings, today
        self.lock = threading.RLock()  # guards what is shown; never held while reading records
        self.reading = threading.Lock()
        self.days = None  # date -> conversations, or None before the first read
        self.read_on = None  # the day of that read; at midnight the tiles change without new records
        self.day = None  # None follows today, also past midnight
        self.page = 0
        self.tiles = 1  # conversation tiles the profile has; grows as Loopdeck asks for them
        self.shown = {}  # tile -> conversation

    def read(self):
        """Reads the records; True when something on the tiles may have changed."""
        with self.reading:
            return self._read()

    def _read(self):
        with self.lock:
            self.settings.load()
            off, automated, today = set(self.settings.off), self.settings.automated, self.today()
        days = {}
        for conversation in self.catalog.read(off, automated):
            active = conversation.state in ACTIVE
            day = today if active else datetime.fromtimestamp(conversation.last).date()
            days.setdefault(day, []).append(conversation)
        for conversations in days.values():
            conversations.sort(key=lambda c: (c.state == CLOSED, -c.asked, c.id))
        with self.lock:
            if (off, automated) != (self.settings.off, self.settings.automated):
                return False  # Switched while reading; the switch has asked for another round.
            changed = (today, days) != (self.read_on, self.days)
            self.read_on, self.days = today, days
            return changed

    def ready(self):
        if self.days is None:
            self.read()

    def current(self):
        return self.day or self.today()

    def conversations(self):
        return (self.days or {}).get(self.current(), [])

    def pages(self):
        return max(1, -(-len(self.conversations()) // self.tiles))

    def neighbour(self, step):
        """The next day in that direction that has conversations; today always counts."""
        days = {*(self.days or {}), self.today()}
        found = [day for day in days if (day > self.current() if step > 0 else day < self.current())]
        return (min(found) if step > 0 else max(found)) if found else None

    def move(self, step):
        with self.lock:
            for _ in range(abs(step)):
                day = self.neighbour(step)
                if day is None:
                    break
                self.day, self.page = (None if day == self.today() else day), 0

    def go_today(self):
        with self.lock:
            self.day, self.page = None, 0

    def next_page(self):
        with self.lock:
            self.page = (min(self.page, self.pages() - 1) + 1) % self.pages()

    def at(self, tile):
        """The conversation on tile 1, 2, ...; remembers it, so a tap opens what was visible."""
        with self.lock:
            page = min(self.page, self.pages() - 1)
            found = self.conversations()[page * self.tiles + tile - 1:][:1]
            self.shown[tile] = found[0] if found else None
            return self.shown[tile]


plugin = Plugin()
board = Board(Catalog(), Settings())
wake = threading.Event()  # set: read the records now instead of at the next round


def day_name(day):
    today = board.today()
    return {today: "今天", today - timedelta(days=1): "昨天"}.get(day, f"{day.month}/{day.day}")


def tile_number(params):
    number = int(params.get("tile", 1))
    if number < 1:
        raise ValueError("tile counts from 1")
    return number


@plugin.tile("conversation")
def conversation(params):
    board.ready()
    number = tile_number(params)
    with board.lock:
        if number > board.tiles:
            board.tiles = number
            plugin.refresh()
        item = board.at(number)
        if item is None:
            empty = number == 1 and not board.conversations()
            return {**BLANK, "text": "沒有對話", "fg_color": "#64748B"} if empty else BLANK
    text, bar = STATES[item.state]
    if item.progress:
        text += f" {item.progress[0]}/{item.progress[1]}"
    normal, closed = COLOURS.get(item.service, ("#1E293B", "#0F172A"))
    waits = item.state in (APPROVAL, REPLY)
    return {
        "text": item.title,
        "subtext": text,
        "bg_color": WAITING_BACKGROUND if waits else closed if item.state == CLOSED else normal,
        "fg_color": "#7C8696" if item.state == CLOSED else "#FFFFFF",
        "accent_color": bar,
        "badge": "!" if waits else "",
    }


@plugin.on_tap("conversation")
def open_conversation(params):
    item = board.shown.get(tile_number(params))
    if item:
        board.catalog.open(item)


@plugin.tile("day")
def day_button(params):
    board.ready()
    step = int(params.get("step", -1))
    with board.lock:
        day = board.neighbour(step)
        name = "後一天 >" if step > 0 else "< 前一天"
        return {"text": name, "subtext": day_name(day) if day else "", **(BUTTON if day else FADED)}


@plugin.on_tap("day")
def change_day(params):
    board.move(int(params.get("step", -1)))
    plugin.refresh()


@plugin.on_turn("day")
def turn_day(_params, steps):
    board.move(steps)
    plugin.refresh()
    return day_name(board.current())


@plugin.tile("today")
def today_tile(_params):
    board.ready()
    with board.lock:
        day, found = board.current(), board.conversations()
        return {
            "text": f"{day.month}/{day.day}({WEEKDAYS[day.weekday()]})",
            "subtext": f"{day_name(day) + ' ' if board.day is None else ''}{len(found)} 個",
            "bg_color": "#14532D" if board.day is None else "#334155",
            "fg_color": "#FFFFFF",
            "accent_color": "#F59E0B" if any(c.state in (APPROVAL, REPLY) for c in found) else "#94A3B8",
        }


@plugin.on_tap("today")
def show_today(_params):
    board.go_today()
    plugin.refresh()


@plugin.tile("page")
def page_tile(_params):
    board.ready()
    with board.lock:
        pages = board.pages()
        if pages == 1:
            return BLANK
        return {"text": "下一頁", "subtext": f"{min(board.page, pages - 1) + 1}/{pages}", **BUTTON}


@plugin.on_tap("page")
def next_page(_params):
    board.next_page()
    plugin.refresh()


def switch(name, on, note, colour):
    if not on:
        return {"text": name, "subtext": note, **FADED}
    return {"text": name, "subtext": note, "bg_color": colour, "fg_color": "#FFFFFF", "accent_color": "#30C97B"}


@plugin.tile("service", every=10)
def service_tile(params):
    name = params["name"]
    service = next(s for s in board.catalog.services if s.name == name)
    if not service.installed():
        return {"text": service.title, "subtext": "未安裝", **FADED}
    on = name not in board.settings.off
    return switch(service.title, on, "顯示" if on else "不顯示", COLOURS[name][0])


@plugin.on_tap("service")
def toggle_service(params):
    with board.lock:
        board.settings.off ^= {params["name"]}
        board.settings.save()
    wake.set()


@plugin.tile("automated", every=10)
def automated_tile(_params):
    on = board.settings.automated
    return switch("自動執行", on, "顯示" if on else "不顯示", "#1E293B")


@plugin.on_tap("automated")
def toggle_automated(_params):
    with board.lock:
        board.settings.automated = not board.settings.automated
        board.settings.save()
    wake.set()


def watch():
    while True:
        try:
            if board.read():
                plugin.refresh()
        except Exception as error:  # The tiles must keep working whatever a service update changes.
            print(f"cannot refresh: {error!r}")
        wake.wait(POLL_SECONDS)
        wake.clear()


if __name__ == "__main__":
    threading.Thread(target=watch, daemon=True).start()
    plugin.run()
