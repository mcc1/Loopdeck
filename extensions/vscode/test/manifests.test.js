"use strict";
const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");

const readJson = (p) => JSON.parse(fs.readFileSync(path.join(__dirname, p), "utf8"));

test("VS Code package.json is valid and consistent", () => {
  const pkg = readJson("../package.json");
  assert.strictEqual(pkg.main, "./extension.js");
  assert.match(pkg.engines.vscode, /^\^?\d+\.\d+\.\d+$/);
  assert.ok(!pkg.dependencies && !pkg.devDependencies, "no npm dependencies");
  assert.ok(fs.existsSync(path.join(__dirname, "..", pkg.main)));
  const ids = pkg.contributes.commands.map((c) => c.command);
  assert.ok(ids.includes("loopdeck.setToken"));
  assert.strictEqual(pkg.contributes.commands.find((c) => c.command === "loopdeck.setToken").title, "Loopdeck: Set bridge token");
});

test("Chrome manifest.json is valid MV3 with minimal permissions", () => {
  const m = readJson("../../chrome/manifest.json");
  assert.strictEqual(m.manifest_version, 3);
  assert.ok(Number(m.minimum_chrome_version) >= 116);
  assert.deepStrictEqual([...m.permissions].sort(), ["alarms", "sessions", "storage", "tabs"]);
  assert.ok(!m.host_permissions && !m.content_scripts, "no host access");
  for (const f of [m.background.service_worker, m.options_ui.page, "commands.js", "options.js"]) {
    assert.ok(fs.existsSync(path.join(__dirname, "../../chrome", f)), f);
  }
});
