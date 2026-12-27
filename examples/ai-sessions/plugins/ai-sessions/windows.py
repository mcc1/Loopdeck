"""The few Windows calls the plugin needs: locks, processes, and bringing agy's terminal forward."""

import ctypes
from ctypes import wintypes
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.OpenProcess.argtypes = wintypes.DWORD, wintypes.BOOL, wintypes.DWORD
kernel32.GetProcessTimes.argtypes = wintypes.HANDLE, *(ctypes.POINTER(wintypes.FILETIME),) * 4
kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
kernel32.GetConsoleWindow.restype = wintypes.HWND
user32.GetForegroundWindow.restype = wintypes.HWND
user32.GetAncestor.restype = wintypes.HWND
user32.GetAncestor.argtypes = wintypes.HWND, wintypes.UINT
user32.GetWindowThreadProcessId.argtypes = wintypes.HWND, ctypes.c_void_p
for _function in (user32.IsIconic, user32.IsWindowVisible, user32.BringWindowToTop, user32.SetForegroundWindow):
    _function.argtypes = (wintypes.HWND,)
user32.ShowWindow.argtypes = wintypes.HWND, ctypes.c_int

GA_ROOTOWNER = 3
SW_RESTORE = 9


def is_locked(path):
    """True while a program holds a lock on the file. Only reads, so it cannot get in the way."""
    try:
        with open(path, "rb") as stream:
            stream.read(1)
        return False
    except PermissionError:
        return True
    except OSError:
        return False


def process_started(pid):
    """Start time of a running process in the form Claude Code records it, or None."""
    if not isinstance(pid, int) or pid <= 0:
        return None
    handle = kernel32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not handle:
        return None
    try:
        times = [wintypes.FILETIME() for _ in range(4)]
        if not kernel32.GetProcessTimes(handle, *map(ctypes.byref, times)):
            return None
        created, exited = times[:2]
        if exited.dwLowDateTime or exited.dwHighDateTime:
            return None
        return str(created.dwHighDateTime << 32 | created.dwLowDateTime)
    finally:
        kernel32.CloseHandle(handle)


class _Unique(ctypes.Structure):
    _fields_ = [("pid", wintypes.DWORD), ("started", wintypes.FILETIME)]


class _ProcessInfo(ctypes.Structure):
    _fields_ = [
        ("process", _Unique), ("app", wintypes.WCHAR * 256), ("service", wintypes.WCHAR * 64),
        ("type", ctypes.c_int), ("status", wintypes.ULONG), ("session", wintypes.DWORD),
        ("restartable", wintypes.BOOL),
    ]


def users_of(path):
    """Process ids that have the file open (Windows Restart Manager)."""
    manager = ctypes.WinDLL("rstrtmgr")
    session, key = wintypes.DWORD(), ctypes.create_unicode_buffer(33)
    if manager.RmStartSession(ctypes.byref(session), 0, key):
        return []
    try:
        names = (wintypes.LPCWSTR * 1)(str(path))
        if manager.RmRegisterResources(session, 1, names, 0, None, 0, None):
            return []
        needed, count, reason = wintypes.UINT(), wintypes.UINT(16), wintypes.DWORD()
        found = (_ProcessInfo * 16)()
        if manager.RmGetList(session, ctypes.byref(needed), ctypes.byref(count), found, ctypes.byref(reason)):
            return []
        return [info.process.pid for info in found[:count.value]]
    finally:
        manager.RmEndSession(session)


def _terminal_of(pid):
    """The window that shows the console of `pid`. Changes this process's own console."""
    kernel32.FreeConsole()
    if not kernel32.AttachConsole(pid):
        return None
    try:
        console = kernel32.GetConsoleWindow()
        # In Windows Terminal the console window is hidden and owned by the terminal's window.
        return user32.GetAncestor(console, GA_ROOTOWNER) if console else None
    finally:
        kernel32.FreeConsole()


def _bring_to_front(window):
    if user32.IsIconic(window):
        user32.ShowWindow(window, SW_RESTORE)
    # Windows only lets the foreground thread hand over focus: borrow its input queue.
    front = user32.GetWindowThreadProcessId(user32.GetForegroundWindow(), None)
    me = kernel32.GetCurrentThreadId()
    attached = front and front != me and user32.AttachThreadInput(me, front, True)
    user32.BringWindowToTop(window)
    done = user32.SetForegroundWindow(window)
    if attached:
        user32.AttachThreadInput(me, front, False)
    return bool(done)


def focus_lock_holder(lock, seconds):
    """Brings the terminal of the program that holds `lock` to the front."""
    until = time.monotonic() + seconds
    while True:
        for pid in users_of(lock) if is_locked(lock) else ():
            window = _terminal_of(pid)
            if window and user32.IsWindowVisible(window):
                return _bring_to_front(window)
        if time.monotonic() >= until:
            return False
        time.sleep(0.2)


def open_agy(identifier, folder, lock):
    """Shows the terminal where the conversation is open, or opens it in a new one."""
    if not is_locked(lock):
        installed = Path(os.getenv("LOCALAPPDATA", "")) / "agy" / "bin" / "agy.exe"
        program = shutil.which("agy") or (str(installed) if installed.is_file() else None)
        if program is None:
            raise FileNotFoundError("agy is not installed")
        subprocess.Popen(
            [program, "--conversation", identifier],
            cwd=folder if folder and Path(folder).is_dir() else Path.home(),
            env={k: v for k, v in os.environ.items() if not k.startswith("LOOPDECK_")},
            creationflags=subprocess.CREATE_NEW_CONSOLE,
        )
    # In a process of its own, because finding the window changes the console of the caller.
    subprocess.Popen(
        [sys.executable, "-B", str(Path(__file__).resolve()), str(lock)],
        creationflags=subprocess.CREATE_NO_WINDOW,
    )


if __name__ == "__main__":
    sys.exit(0 if focus_lock_holder(Path(sys.argv[1]), 6) else 1)
