"""System info: memory use and git status.

Tile `memory`      memory in use (params: none); red above the alarm limit
  tap / dial press switches between percent and used/total GB
Tile `git`         branch and changed files (params: repo)
  long press       opens the folder in Explorer
Dial `mem_limit`   changes the alarm limit in steps of 5 percent
"""

import ctypes
import os
import subprocess

from loopdeck import Plugin

plugin = Plugin()
state = {"gigabytes": False, "limit": 80}


class MemoryStatus(ctypes.Structure):
    _fields_ = [("length", ctypes.c_ulong), ("load", ctypes.c_ulong)] + [
        (name, ctypes.c_ulonglong)
        for name in ("total", "free", "total_page", "free_page", "total_virtual", "free_virtual", "extended")
    ]


@plugin.tile("memory", every=5)
def memory(params):
    status = MemoryStatus(length=ctypes.sizeof(MemoryStatus))
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        raise ctypes.WinError()
    used = status.total - status.free
    percent = used / status.total * 100
    if state["gigabytes"]:
        text = f"{used / 1024**3:.0f}/{status.total / 1024**3:.0f} GB"
    else:
        text = f"{percent:.0f}%"
    alarm = percent > state["limit"]
    return {
        "text": text,
        "subtext": "Memory",
        "bg_color": "#7F1D1D" if alarm else "#111827",
        "accent_color": "#EF4444" if alarm else "#22C55E",
    }


@plugin.on_tap("memory")
def switch_view(params):
    state["gigabytes"] = not state["gigabytes"]


@plugin.on_turn("mem_limit")
def change_limit(params, steps):
    state["limit"] = max(0, min(100, state["limit"] + 5 * steps))
    plugin.refresh("memory")
    return f"{state['limit']}%"


def run_git(repo, *args):
    done = subprocess.run(
        ["git", "--no-optional-locks", "-C", repo, *args],
        capture_output=True, encoding="utf-8", errors="replace", timeout=8, check=True,
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    return done.stdout.strip()


@plugin.tile("git", every=10)
def git(params):
    repo = params["repo"]
    branch = run_git(repo, "branch", "--show-current") or run_git(repo, "rev-parse", "--short", "HEAD")
    changed = len(run_git(repo, "status", "--porcelain").splitlines())
    return {"text": branch, "subtext": f"{changed} changed", "accent_color": "#F59E0B" if changed else "#22C55E"}


@plugin.on_long_press("git")
def open_folder(params):
    subprocess.Popen(["explorer.exe", os.path.normpath(params["repo"])])


plugin.show_value("mem_limit", f"{state['limit']}%")
plugin.run()
