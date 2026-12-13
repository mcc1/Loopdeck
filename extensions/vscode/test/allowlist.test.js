"use strict";
const test = require("node:test");
const assert = require("node:assert");
const { isAllowed, globToRegExp } = require("../allowlist");

const pkg = require("../package.json");
const props = pkg.contributes.configuration.properties;
const allow = props["loopdeck.allowedCommands"].default;
const deny = props["loopdeck.deniedCommands"].default;

test("default allow-list accepts workbench, editor, git, terminal.run, debug and test commands", () => {
  for (const c of [
    "workbench.action.files.save",
    "editor.action.formatDocument",
    "git.pull",
    "terminal.run",
    "testing.runAll",
    "workbench.action.debug.start",
  ]) {
    assert.ok(isAllowed(c, allow, deny), c);
  }
});

test("default allow-list refuses unrelated commands", () => {
  for (const c of ["vscode.open", "extension.foo", "workbenchX", "", "terminal.runX", "evil.workbench.action"]) {
    assert.ok(!isAllowed(c, allow, deny), c);
  }
});

test("deny wins over allow", () => {
  assert.ok(!isAllowed("workbench.extensions.installExtension", allow, deny));
  assert.ok(!isAllowed("workbench.action.terminal.sendSequence", allow, deny));
});

test("empty or missing lists allow nothing; regex metacharacters are literal", () => {
  assert.ok(!isAllowed("git.pull", [], []));
  assert.ok(!isAllowed("git.pull", undefined, undefined));
  assert.ok(!isAllowed("gitXpull", ["git.pull"], []));
  assert.ok(globToRegExp("a+b.*").test("a+b.c"));
  assert.ok(!globToRegExp("a+b").test("aab"));
});
