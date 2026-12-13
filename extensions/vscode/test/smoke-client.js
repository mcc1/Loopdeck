"use strict";
// Manual / cross-language smoke client: node smoke-client.js <port> <token>
// Connects as role "vscode", answers the first command with ok:true, then exits.
const { WsClient } = require("../wsclient");
const [port, token] = process.argv.slice(2);
const c = new WsClient({ port: Number(port), path: "/bridge" });
c.on("open", () => c.send(JSON.stringify({ type: "hello", role: "vscode", token })));
c.on("message", (t) => {
  const m = JSON.parse(t);
  if (m.type === "welcome") {
    c.send(JSON.stringify({ type: "state", state: { workspace: "smoke", branch: "main", errors: 1, warnings: 0, debug: false, file: "a.js", focused: true } }));
  } else if (m.type === "command") {
    c.send(JSON.stringify({ type: "result", id: m.id, ok: true }));
    setTimeout(() => { c.close(); process.exit(0); }, 100);
  }
});
c.on("error", (e) => { console.error(String(e)); process.exit(1); });
c.on("close", () => process.exit(0));
c.connect();
setTimeout(() => process.exit(3), 8000);
