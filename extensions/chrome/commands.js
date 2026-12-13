// Command table for the Loopdeck bridge. Every command is implemented with chrome.* APIs only.

const ZOOM_STEPS = [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3, 4, 5];

async function activeTab() {
  const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  if (!tab) throw new Error("no active tab");
  return tab;
}

async function cycleTab(step) {
  const tab = await activeTab();
  const tabs = (await chrome.tabs.query({ windowId: tab.windowId })).sort((a, b) => a.index - b.index);
  const pos = tabs.findIndex((t) => t.id === tab.id);
  const next = tabs[(pos + step + tabs.length) % tabs.length];
  await chrome.tabs.update(next.id, { active: true });
}

async function zoomBy(direction) {
  const tab = await activeTab();
  const current = await chrome.tabs.getZoom(tab.id);
  let target = current;
  if (direction > 0) {
    target = ZOOM_STEPS.find((z) => z > current + 0.001) ?? ZOOM_STEPS[ZOOM_STEPS.length - 1];
  } else {
    target = [...ZOOM_STEPS].reverse().find((z) => z < current - 0.001) ?? ZOOM_STEPS[0];
  }
  await chrome.tabs.setZoom(tab.id, target);
}

function openInternal(url) {
  return async () => {
    await chrome.tabs.create({ url });
  };
}

export const COMMANDS = {
  "tab.new": async () => { await chrome.tabs.create({}); },
  "tab.close": async () => { await chrome.tabs.remove((await activeTab()).id); },
  "tab.next": () => cycleTab(1),
  "tab.prev": () => cycleTab(-1),
  "tab.reopen_closed": async () => { await chrome.sessions.restore(); },
  "tab.duplicate": async () => { await chrome.tabs.duplicate((await activeTab()).id); },
  "tab.pin_toggle": async () => {
    const tab = await activeTab();
    await chrome.tabs.update(tab.id, { pinned: !tab.pinned });
  },
  "tab.mute_toggle": async () => {
    const tab = await activeTab();
    await chrome.tabs.update(tab.id, { muted: !(tab.mutedInfo && tab.mutedInfo.muted) });
  },
  "tab.reload": async () => { await chrome.tabs.reload((await activeTab()).id); },
  "tab.hard_reload": async () => { await chrome.tabs.reload((await activeTab()).id, { bypassCache: true }); },
  "window.new": async () => { await chrome.windows.create({}); },
  // Fails (reported back as an error) unless the user enabled "Allow in Incognito" for this extension.
  "window.new_incognito": async () => { await chrome.windows.create({ incognito: true }); },
  "nav.back": async () => { await chrome.tabs.goBack((await activeTab()).id); },
  "nav.forward": async () => { await chrome.tabs.goForward((await activeTab()).id); },
  "open.url": async (args) => {
    const url = args && args.url;
    if (typeof url !== "string" || !/^https?:\/\//i.test(url)) {
      throw new Error("open.url needs an http(s) url");
    }
    await chrome.tabs.create({ url });
  },
  "open.downloads": openInternal("chrome://downloads"),
  "open.history": openInternal("chrome://history"),
  "open.bookmarks": openInternal("chrome://bookmarks"),
  "open.extensions": openInternal("chrome://extensions"),
  "open.settings": openInternal("chrome://settings"),
  "zoom.in": () => zoomBy(1),
  "zoom.out": () => zoomBy(-1),
  "zoom.reset": async () => { await chrome.tabs.setZoom((await activeTab()).id, 0); },
};

export async function runCommand(command, args) {
  const fn = Object.prototype.hasOwnProperty.call(COMMANDS, command) ? COMMANDS[command] : null;
  if (!fn) throw new Error(`unknown command: ${command}`);
  await fn(args || {});
}

export async function collectState() {
  const [active] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  const tabs = await chrome.tabs.query({ lastFocusedWindow: true });
  let host = "";
  if (active && active.url) {
    try {
      host = new URL(active.url).host || new URL(active.url).protocol.replace(":", "");
    } catch (_) {
      host = "";
    }
  }
  return {
    title: active ? String(active.title || "").slice(0, 200) : "",
    host,
    audible: !!(active && active.audible),
    muted: !!(active && active.mutedInfo && active.mutedInfo.muted),
    tabs: tabs.length,
  };
}
