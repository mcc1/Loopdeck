const portEl = document.getElementById("port");
const tokenEl = document.getElementById("token");
const statusEl = document.getElementById("status");

async function refreshStatus() {
  try {
    const r = await chrome.runtime.sendMessage({ type: "status" });
    statusEl.textContent = `Status: ${r && r.status ? r.status : "unknown"}`;
  } catch (_) {
    statusEl.textContent = "Status: service worker not responding";
  }
}

chrome.storage.local.get({ port: 47821, token: "" }).then((c) => {
  portEl.value = c.port;
  tokenEl.value = c.token;
  refreshStatus();
});

document.getElementById("save").addEventListener("click", async () => {
  const port = Number(portEl.value);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    statusEl.textContent = "Port must be 1-65535.";
    return;
  }
  await chrome.storage.local.set({ port, token: tokenEl.value.trim() });
  statusEl.textContent = "Saved. Connecting...";
  setTimeout(refreshStatus, 1500);
});
setInterval(refreshStatus, 5000);
