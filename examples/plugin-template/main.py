"""Example plugin: free disk space.

Tile `disk`      shows the free space; red when it is below the warning limit.
  tap            reads the disk again
  long press     switches between free space and percent used
Dial `warn_gb`   changes the warning limit

Replace the functions below with your own. `loopdeck.py` does the talking to the daemon.
"""

import shutil

from loopdeck import Plugin

plugin = Plugin()
state = {"percent": False, "warn_gb": 50}


# Data source: runs when the tile appears and then every 60 seconds.
# `params` is what the button in the profile says, so one function can serve many tiles.
@plugin.tile("disk", every=60)
def disk(params):
    path = params.get("path", "C:/")
    usage = shutil.disk_usage(path)
    free_gb = usage.free / 1024**3
    if state["percent"]:
        text = f"{usage.used / usage.total:.0%}"
    else:
        text = f"{free_gb:.0f} GB"
    return {
        "text": text,
        "subtext": path,
        "accent_color": "#EF4444" if free_gb < state["warn_gb"] else "#22C55E",
    }


# After a tap or long press the tile is read again, so this one has nothing else to do.
@plugin.on_tap("disk")
def read_again(params):
    pass


@plugin.on_long_press("disk")
def switch_view(params):
    state["percent"] = not state["percent"]
    plugin.refresh("disk")  # every disk tile, not only the pressed one


# `steps` is positive clockwise and negative counter-clockwise. The returned text is shown by
# buttons that have a matching `value_from`.
@plugin.on_turn("warn_gb")
def change_limit(params, steps):
    state["warn_gb"] = max(0, state["warn_gb"] + 10 * steps)
    plugin.refresh("disk")
    return f"{state['warn_gb']} GB"


plugin.show_value("warn_gb", f"{state['warn_gb']} GB")
plugin.run()
