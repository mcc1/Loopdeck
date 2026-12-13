"use strict";
// Loopdeck bridge for VS Code: connects to the local appbridge plugin (127.0.0.1 only),
// runs allow-listed commands and pushes editor state. Plain CommonJS, no dependencies.
const path = require("path");
const vscode = require("vscode");
const { WsClient } = require("./wsclient");
const { isAllowed } = require("./allowlist");

const SECRET_KEY = "loopdeck.bridgeToken";
const BACKOFF_MIN = 1000;
const BACKOFF_MAX = 30000;
const KEEPALIVE_MS = 20000;
const MAX_TERMINAL_TEXT = 4096;

let client = null;
let authed = false;
let backoff = BACKOFF_MIN;
let retryTimer = null;
let keepTimer = null;
let pushTimer = null;
let lastState = "";
let statusItem = null;
let secrets = null;
let disposed = false;

function config() {
  return vscode.workspace.getConfiguration("loopdeck");
}

function setStatus(text, tooltip) {
  if (!statusItem) return;
  statusItem.text = `$(plug) Loopdeck: ${text}`;
  statusItem.tooltip = tooltip || "Loopdeck bridge";
}

async function getGitBranch() {
  try {
    const ext = vscode.extensions.getExtension("vscode.git");
    if (!ext) return "";
    const git = ext.isActive ? ext.exports : await ext.activate();
    if (!git || !git.enabled) return "";
    const api = git.getAPI(1);
    const file = vscode.window.activeTextEditor && vscode.window.activeTextEditor.document.uri;
    let repo = file ? api.getRepository(file) : null;
    if (!repo) repo = api.repositories[0];
    return repo && repo.state.HEAD && repo.state.HEAD.name ? repo.state.HEAD.name : "";
  } catch (_) {
    return "";
  }
}

function countDiagnostics() {
  let errors = 0;
  let warnings = 0;
  for (const [, diags] of vscode.languages.getDiagnostics()) {
    for (const d of diags) {
      if (d.severity === vscode.DiagnosticSeverity.Error) errors++;
      else if (d.severity === vscode.DiagnosticSeverity.Warning) warnings++;
    }
  }
  return { errors, warnings };
}

async function collectState() {
  const editor = vscode.window.activeTextEditor;
  const { errors, warnings } = countDiagnostics();
  return {
    workspace: vscode.workspace.name || "",
    branch: await getGitBranch(),
    debug: !!vscode.debug.activeDebugSession,
    errors,
    warnings,
    file: editor ? path.basename(editor.document.fileName) : "",
    focused: !!vscode.window.state.focused,
  };
}

async function pushState() {
  if (!client || !client.open || !authed) return;
  const state = await collectState();
  const json = JSON.stringify(state);
  if (json === lastState) return;
  lastState = json;
  client.send(JSON.stringify({ type: "state", state }));
}

function schedulePush(delay = 250) {
  clearTimeout(pushTimer);
  pushTimer = setTimeout(() => pushState().catch(() => {}), delay);
}

async function runTerminal(args) {
  const opts = Array.isArray(args) ? args[0] : null;
  const text = opts && opts.text;
  if (typeof text !== "string" || text.length === 0 || text.length > MAX_TERMINAL_TEXT) {
    throw new Error("terminal.run needs { text } (max 4096 chars)");
  }
  const name = opts && typeof opts.name === "string" && opts.name ? opts.name : null;
  let terminal;
  if (name) {
    terminal = vscode.window.terminals.find((t) => t.name === name) || vscode.window.createTerminal(name);
  } else {
    terminal = vscode.window.activeTerminal || vscode.window.createTerminal();
  }
  terminal.show();
  terminal.sendText(text, true);
}

async function handleCommand(msg) {
  const command = msg.command;
  const args = Array.isArray(msg.args) ? msg.args : [];
  const cfg = config();
  if (!isAllowed(command, cfg.get("allowedCommands"), cfg.get("deniedCommands"))) {
    throw new Error(`command not allowed: ${command}`);
  }
  if (command === "terminal.run") return runTerminal(args);
  await vscode.commands.executeCommand(command, ...args);
}

async function connect() {
  if (disposed || (client && (client.open || client.socket))) return;
  const token = await secrets.get(SECRET_KEY);
  if (!token) {
    setStatus("no token", 'Run "Loopdeck: Set bridge token"');
    return;
  }
  const port = Number(config().get("port")) || 47821;
  const c = new WsClient({ host: "127.0.0.1", port, path: "/bridge" });
  client = c;
  authed = false;
  setStatus("connecting");
  c.on("open", () => {
    c.send(JSON.stringify({ type: "hello", role: "vscode", token }));
    clearInterval(keepTimer);
    keepTimer = setInterval(() => c.send(JSON.stringify({ type: "keepalive" })), KEEPALIVE_MS);
  });
  c.on("message", async (text) => {
    let msg;
    try {
      msg = JSON.parse(text);
    } catch (_) {
      return;
    }
    if (msg.type === "welcome") {
      authed = true;
      backoff = BACKOFF_MIN;
      lastState = "";
      setStatus("connected", `Connected to 127.0.0.1:${port}`);
      await pushState();
    } else if (msg.type === "command") {
      let reply;
      try {
        await handleCommand(msg);
        reply = { type: "result", id: msg.id, ok: true };
      } catch (e) {
        reply = { type: "result", id: msg.id, ok: false, error: String(e && e.message ? e.message : e) };
      }
      c.send(JSON.stringify(reply));
      schedulePush(100);
    }
  });
  c.on("error", () => {});
  c.on("close", () => {
    clearInterval(keepTimer);
    if (client === c) {
      client = null;
      authed = false;
      setStatus("offline", "Bridge not reachable or token rejected; retrying");
      scheduleRetry();
    }
  });
  c.connect();
}

function scheduleRetry() {
  if (disposed) return;
  clearTimeout(retryTimer);
  retryTimer = setTimeout(() => connect().catch(() => {}), backoff + Math.floor(Math.random() * 250));
  backoff = Math.min(backoff * 2, BACKOFF_MAX);
}

function reconnect() {
  clearTimeout(retryTimer);
  backoff = BACKOFF_MIN;
  if (client) {
    const old = client;
    client = null;
    old.removeAllListeners("close");
    old.on("error", () => {});
    old.close();
  }
  connect().catch(() => {});
}

function activate(context) {
  secrets = context.secrets;
  statusItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 0);
  statusItem.show();
  setStatus("starting");

  context.subscriptions.push(
    statusItem,
    vscode.commands.registerCommand("loopdeck.setToken", async () => {
      const value = await vscode.window.showInputBox({
        title: "Loopdeck bridge token",
        prompt: "Paste the contents of %LOCALAPPDATA%\\Loopdeck\\appbridge\\token.txt",
        password: true,
        ignoreFocusOut: true,
      });
      if (value === undefined) return;
      await secrets.store(SECRET_KEY, value.trim());
      reconnect();
    }),
    vscode.commands.registerCommand("loopdeck.reconnect", reconnect),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration("loopdeck.port")) reconnect();
    }),
    vscode.window.onDidChangeActiveTextEditor(() => schedulePush()),
    vscode.window.onDidChangeWindowState(() => schedulePush(50)),
    vscode.languages.onDidChangeDiagnostics(() => schedulePush(400)),
    vscode.debug.onDidStartDebugSession(() => schedulePush()),
    vscode.debug.onDidTerminateDebugSession(() => schedulePush()),
    vscode.debug.onDidChangeActiveDebugSession(() => schedulePush()),
    vscode.workspace.onDidChangeWorkspaceFolders(() => schedulePush()),
    { dispose: () => { disposed = true; clearTimeout(retryTimer); clearTimeout(pushTimer); clearInterval(keepTimer); if (client) client.close(); } }
  );

  // Git branch changes: hook the built-in git extension when it is available.
  const gitExt = vscode.extensions.getExtension("vscode.git");
  if (gitExt) {
    Promise.resolve(gitExt.isActive ? gitExt.exports : gitExt.activate())
      .then((git) => {
        if (!git || !git.enabled) return;
        const api = git.getAPI(1);
        const watch = (repo) => context.subscriptions.push(repo.state.onDidChange(() => schedulePush()));
        api.repositories.forEach(watch);
        context.subscriptions.push(api.onDidOpenRepository(watch));
      })
      .catch(() => {});
  }

  connect().catch(() => {});
}

function deactivate() {
  disposed = true;
  if (client) client.close();
}

module.exports = { activate, deactivate };
