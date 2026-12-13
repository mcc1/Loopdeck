"use strict";
// Pure glob allow/deny matcher for command ids (no vscode dependency, tested with `node --test`).

function globToRegExp(glob) {
  const escaped = String(glob).replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".");
  return new RegExp(`^${escaped}$`);
}

function matchesAny(command, patterns) {
  return (patterns || []).some((p) => typeof p === "string" && p.length > 0 && globToRegExp(p).test(command));
}

// Deny wins over allow; an empty allow list allows nothing.
function isAllowed(command, allow, deny) {
  if (typeof command !== "string" || command.length === 0) return false;
  if (matchesAny(command, deny)) return false;
  return matchesAny(command, allow);
}

module.exports = { globToRegExp, matchesAny, isAllowed };
