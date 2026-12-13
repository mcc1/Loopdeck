// Loopdeck bridge service worker: keeps one WebSocket to the local bridge plugin.
//
// MV3 keep-alive (developer.chrome.com/docs/extensions/how-to/web-platform/websockets):
// Chrome 116+ resets the service worker idle timer on WebSocket traffic, so we send a message
// every 20 s (< 30 s idle limit) while connected. A chrome.alarms watchdog revives the
// connection if the worker was stopped anyway.
import { runCommand, collectState } from "./commands.js";

const DEFAULTS = { port: 47821, token: "" };
const KEEPALIVE_MS = 20000;
const BACKOFF_MIN = 1000;
const BACKOFF_MAX = 30000;

let ws = null;
let authed = false;
let backoff = BACKOFF_MIN;
let retryTimer = null;
let keepTimer = null;
let stateTimer = null;
let lastState = "";
let status = "idle";

function setStatus(s) {
  status = s;
}

async function connect() {
  if (ws && (ws.readyState === WebSocket.CONNECTING || ws.readyState === WebSocket.OPEN)) return;
  const { port, token } = await chrome.storage.local.get(DEFAULTS);
  if (!token) {
    setStatus("no token set (open the extension options)");
    return;
  }
  let sock;
  try {
    sock = new WebSocket(`ws://127.0.0.1:${Number(port) || DEFAULTS.port}/bridge`);
  } catch (e) {
    setStatus(`socket error: ${e.message}`);
    scheduleRetry();
    return;
  }
  ws = sock;
  authed = false;
  setStatus("connecting");
  sock.onopen = () => {
    sock.send(JSON.stringify({ type: "hello", role: "chrome", token }));
    clearInterval(keepTimer);
    keepTimer = setInterval(() => {
      if (sock.readyState === WebSocket.OPEN) sock.send(JSON.stringify({ type: "keepalive" }));
    }, KEEPALIVE_MS);
  };
  sock.onmessage = async (ev) => {
    let msg;
    try {
      msg = JSON.parse(ev.data);
    } catch (_) {
      return;
    }
    if (msg.type === "welcome") {
      authed = true;
      backoff = BACKOFF_MIN;
      setStatus("connected");
      lastState = "";
      await pushState();
    } else if (msg.type === "command") {
      let reply;
      try {
        await runCommand(msg.command, msg.args);
        reply = { type: "result", id: msg.id, ok: true };
      } catch (e) {
        reply = { type: "result", id: msg.id, ok: false, error: String(e && e.message ? e.message : e) };
      }
      if (sock.readyState === WebSocket.OPEN) sock.send(JSON.stringify(reply));
      schedulePush();
    }
  };
  sock.onclose = () => {
    clearInterval(keepTimer);
    if (ws === sock) {
      ws = null;
      authed = false;
      setStatus(status === "connected" ? "disconnected" : "rejected or unreachable (check port and token)");
      scheduleRetry();
    }
  };
  sock.onerror = () => {};
}

function scheduleRetry() {
  clearTimeout(retryTimer);
  const jitter = Math.floor(Math.random() * 250);
  retryTimer = setTimeout(connect, backoff + jitter);
  backoff = Math.min(backoff * 2, BACKOFF_MAX);
}

async function pushState() {
  if (!ws || ws.readyState !== WebSocket.OPEN || !authed) return;
  const state = await collectState();
  const json = JSON.stringify(state);
  if (json === lastState) return;
  lastState = json;
  ws.send(JSON.stringify({ type: "state", state }));
}

function schedulePush() {
  clearTimeout(stateTimer);
  stateTimer = setTimeout(() => pushState().catch(() => {}), 150);
}

chrome.tabs.onActivated.addListener(schedulePush);
chrome.tabs.onCreated.addListener(schedulePush);
chrome.tabs.onRemoved.addListener(schedulePush);
chrome.tabs.onUpdated.addListener((_id, info) => {
  if (info.title !== undefined || info.url !== undefined || info.audible !== undefined || info.mutedInfo !== undefined || info.status === "complete") {
    schedulePush();
  }
});
chrome.windows.onFocusChanged.addListener(schedulePush);

// Watchdog: wakes the worker (and reconnects) if it was stopped while disconnected.
chrome.alarms.create("loopdeck-watchdog", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener((a) => {
  if (a.name === "loopdeck-watchdog") connect().catch(() => {});
});

chrome.storage.onChanged.addListener((changes, area) => {
  if (area !== "local" || !(changes.port || changes.token)) return;
  backoff = BACKOFF_MIN;
  if (ws) {
    try { ws.close(); } catch (_) {}
    ws = null;
  }
  connect().catch(() => {});
});

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg && msg.type === "status") {
    sendResponse({ status });
  }
});
chrome.runtime.onStartup.addListener(() => connect().catch(() => {}));
chrome.runtime.onInstalled.addListener(() => connect().catch(() => {}));

connect().catch(() => {});
