//! Local loopback WebSocket JSON-RPC 2.0 server and plugin child-process supervisor.

use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use serde_json::Value;
use tracing::{debug, info, warn};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::{accept_hdr, Message, WebSocket};
use uuid::Uuid;

use crate::manifest::{discover_plugins, plan_reconcile, DiscoveredPlugin};
use crate::protocol::{
    build_action_trigger, build_adjustment_turn, build_lifecycle_shutdown, build_register_ok,
    build_rpc_error, build_tile_render, AdjustmentValuePayload, IncomingRpc, RegisterParams,
    TileUpdatePayload,
};
use crate::IpcError;

/// Tile visual update decoded from a plugin's `tile.update` notification.
#[derive(Debug, Clone)]
pub struct PluginTileUpdate {
    pub plugin_id: String,
    pub action_id: String,
    /// `Some`: only the buttons whose params equal this object; `None`: every button.
    pub params: Option<Value>,
    pub text: Option<String>,
    pub subtext: Option<String>,
    pub fg_color: Option<String>,
    pub bg_color: Option<String>,
    pub accent_color: Option<String>,
    pub badge: Option<String>,
    pub icon_bytes: Option<Vec<u8>>,
}

/// High-level events emitted by [`PluginManager`] for the daemon main loop.
#[derive(Debug, Clone)]
pub enum PluginEvent {
    Connected {
        plugin_id: String,
        actions: Vec<String>,
        adjustments: Vec<String>,
    },
    Disconnected {
        plugin_id: String,
    },
    Faulted {
        plugin_id: String,
        reason: String,
    },
    TileUpdate(PluginTileUpdate),
    AdjustmentValue {
        plugin_id: String,
        adjustment_id: String,
        /// `Some`: only `value_from` buttons with equal params; `None`: all of them.
        params: Option<Value>,
        display_value: String,
        normalized: Option<f32>,
    },
}

/// Requests from the daemon thread to the supervisor thread that owns the child processes.
enum SupervisorCmd {
    /// Hot reload: start added plugins, stop removed ones, restart changed ones.
    Reconcile(Vec<DiscoveredPlugin>),
    /// Stop (if running) and start again, clearing the faulted state.
    Restart(String),
}

/// Outgoing channel of one live plugin socket, tagged so a stale thread cannot evict a newer one.
#[derive(Clone)]
struct ConnEntry {
    conn_id: u64,
    tx: mpsc::Sender<String>,
}

type ConnMap = Arc<Mutex<HashMap<String, ConnEntry>>>;
static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);
type TokenMap = Arc<Mutex<HashMap<String, String>>>;

struct SupervisedChild {
    plugin: DiscoveredPlugin,
    token: String,
    child: Option<Child>,
    launched_at: Option<Instant>,
    consecutive_failures: u32,
    next_restart_at: Option<Instant>,
    faulted: bool,
}

/// Choice A local WebSocket JSON-RPC 2.0 plugin server + supervised child runner.
pub struct PluginManager {
    ws_url: String,
    stop: Arc<AtomicBool>,
    event_rx: mpsc::Receiver<PluginEvent>,
    expected_tokens: TokenMap,
    connections: ConnMap,
    cmd_tx: mpsc::Sender<SupervisorCmd>,
    accept_handle: Option<JoinHandle<()>>,
    supervisor_handle: Option<JoinHandle<()>>,
}

impl PluginManager {
    /// Binds loopback WebSocket server on `listen_addr` and spawns plugins found under `plugins_dir`.
    pub fn start(listen_addr: &str, plugins_dir: &Path) -> Result<Self, IpcError> {
        let resolved: SocketAddr = listen_addr
            .to_socket_addrs()
            .map_err(|e| IpcError::Validation(format!("invalid listen address '{listen_addr}': {e}")))?
            .find(|addr| addr.ip().is_loopback())
            .ok_or_else(|| {
                IpcError::NonLoopbackAddr(format!(
                    "IPC server only permits loopback addresses (got '{listen_addr}')"
                ))
            })?;

        let listener = TcpListener::bind(resolved)?;
        let bound_addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let ws_url = format!("ws://{bound_addr}/v1");

        let stop = Arc::new(AtomicBool::new(false));
        let (event_tx, event_rx) = mpsc::channel::<PluginEvent>();
        let expected_tokens: TokenMap = Arc::new(Mutex::new(HashMap::new()));
        let connections: ConnMap = Arc::new(Mutex::new(HashMap::new()));

        let discovered = discover_plugins(plugins_dir);
        let mut supervised = Vec::with_capacity(discovered.len());
        {
            let mut token_guard = expected_tokens.lock().expect("token lock");
            for plugin in discovered {
                let token = Uuid::new_v4().simple().to_string();
                token_guard.insert(token.clone(), plugin.manifest.id.clone());
                supervised.push(SupervisedChild {
                    plugin,
                    token,
                    child: None,
                    launched_at: None,
                    consecutive_failures: 0,
                    next_restart_at: Some(Instant::now()),
                    faulted: false,
                });
            }
        }

        let accept_stop = Arc::clone(&stop);
        let accept_tokens = Arc::clone(&expected_tokens);
        let accept_conns = Arc::clone(&connections);
        let accept_events = event_tx.clone();
        let accept_handle = thread::Builder::new()
            .name("loopdeck-ipc-accept".to_owned())
            .spawn(move || {
                run_accept_loop(listener, accept_stop, accept_tokens, accept_conns, accept_events);
            })?;

        let sup_stop = Arc::clone(&stop);
        let sup_ws_url = ws_url.clone();
        let sup_events = event_tx;
        let sup_tokens = Arc::clone(&expected_tokens);
        let sup_conns = Arc::clone(&connections);
        let (cmd_tx, cmd_rx) = mpsc::channel::<SupervisorCmd>();
        let supervisor_handle = thread::Builder::new()
            .name("loopdeck-ipc-supervisor".to_owned())
            .spawn(move || {
                run_supervisor_loop(
                    supervised,
                    &sup_ws_url,
                    sup_stop,
                    sup_events,
                    cmd_rx,
                    sup_tokens,
                    sup_conns,
                );
            })?;

        Ok(Self {
            ws_url,
            stop,
            event_rx,
            expected_tokens,
            connections,
            cmd_tx,
            accept_handle: Some(accept_handle),
            supervisor_handle: Some(supervisor_handle),
        })
    }

    /// Returns the actual bound `ws://127.0.0.1:<port>/v1` URL.
    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    /// Hot reload: makes the running plugin set match `desired` (start added plugins, stop
    /// removed ones, restart ones whose directory or command changed) and gives every faulted
    /// plugin another chance. Runs asynchronously on the supervisor thread.
    pub fn apply_plugins(&self, desired: Vec<DiscoveredPlugin>) {
        let _ = self.cmd_tx.send(SupervisorCmd::Reconcile(desired));
    }

    /// Stops and restarts `plugin_id`'s child process and clears its faulted state.
    pub fn restart_plugin(&self, plugin_id: &str) {
        let _ = self.cmd_tx.send(SupervisorCmd::Restart(plugin_id.to_owned()));
    }

    /// Registers a token -> plugin_id pair directly (intended for integration tests).
    pub fn register_test_token(&self, plugin_id: &str, token: &str) {
        let mut tokens = self.expected_tokens.lock().expect("token lock");
        tokens.insert(token.to_owned(), plugin_id.to_owned());
    }

    /// Non-blocking poll for pending plugin lifecycle or tile update events.
    pub fn try_recv_event(&self) -> Option<PluginEvent> {
        self.event_rx.try_recv().ok()
    }

    /// Sends `action.trigger` JSON-RPC notification to `plugin` if connected.
    pub fn invoke_action(&self, plugin: &str, action: &str, params: &Value, event: &str) {
        let msg = build_action_trigger(action, params, event);
        self.send_to_plugin(plugin, msg);
    }

    /// Sends `adjustment.turn` JSON-RPC notification to `plugin` if connected.
    pub fn invoke_adjustment(&self, plugin: &str, adjustment: &str, params: &Value, delta: i32) {
        let msg = build_adjustment_turn(adjustment, params, delta);
        self.send_to_plugin(plugin, msg);
    }

    /// Sends `tile.render` JSON-RPC notification requesting fresh tile visuals.
    pub fn request_tile_render(&self, plugin: &str, action: &str, params: &Value) {
        let msg = build_tile_render(action, params);
        self.send_to_plugin(plugin, msg);
    }

    fn send_to_plugin(&self, plugin: &str, payload: String) {
        let sender = {
            let guard = self.connections.lock().expect("conn lock");
            guard.get(plugin).map(|entry| entry.tx.clone())
        };
        if let Some(tx) = sender {
            let _ = tx.send(payload);
        }
    }

    /// Broadcasts `lifecycle.shutdown`, waits briefly for clean child exit, and stops all threads.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if self.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        let notice = build_lifecycle_shutdown();
        let senders: Vec<mpsc::Sender<String>> = {
            let guard = self.connections.lock().expect("conn lock");
            guard.values().map(|entry| entry.tx.clone()).collect()
        };
        for tx in senders {
            let _ = tx.send(notice.clone());
        }
        if let Some(handle) = self.supervisor_handle.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.accept_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PluginManager {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

fn run_accept_loop(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    expected_tokens: TokenMap,
    connections: ConnMap,
    event_tx: mpsc::Sender<PluginEvent>,
) {
    let mut client_handles: Vec<JoinHandle<()>> = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                client_handles.retain(|h| !h.is_finished());
                let c_stop = Arc::clone(&stop);
                let c_tokens = Arc::clone(&expected_tokens);
                let c_conns = Arc::clone(&connections);
                let c_events = event_tx.clone();
                if let Ok(handle) = thread::Builder::new()
                    .name("loopdeck-ipc-conn".to_owned())
                    .spawn(move || {
                        handle_client_connection(stream, c_stop, c_tokens, c_conns, c_events);
                    })
                {
                    client_handles.push(handle);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                warn!("IPC accept error: {err}");
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
    for handle in client_handles {
        let _ = handle.join();
    }
}

fn handle_client_connection(
    stream: TcpStream,
    stop: Arc<AtomicBool>,
    expected_tokens: TokenMap,
    connections: ConnMap,
    event_tx: mpsc::Sender<PluginEvent>,
) {
    // Accepted sockets on Windows inherit listener non-blocking state; restore blocking + handshake timeout.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut ws = match accept_hdr(
        stream,
        |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
            if req.uri().path() != "/v1" {
                let err = tungstenite::http::Response::builder()
                    .status(tungstenite::http::StatusCode::NOT_FOUND)
                    .body(Some("expected /v1".to_owned()))
                    .expect("http error response");
                return Err(err);
            }
            Ok(resp)
        },
    ) {
        Ok(ws) => ws,
        Err(err) => {
            debug!("WebSocket handshake rejected: {err}");
            return;
        }
    };
    // Small messages must not wait for Nagle + delayed ACK, and the read timeout is also how
    // long an outgoing message can sit in the queue, so keep it short.
    let _ = ws.get_ref().set_nodelay(true);
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(5)));
    let _ = ws.get_ref().set_write_timeout(Some(Duration::from_millis(1_000)));

    let Some((plugin_id, conn_id, out_rx)) =
        authenticate_plugin(&mut ws, &stop, &expected_tokens, &connections, &event_tx)
    else {
        return;
    };

    while !stop.load(Ordering::Relaxed) {
        // Drain outgoing commands from daemon -> plugin.
        let mut send_failed = false;
        while let Ok(text) = out_rx.try_recv() {
            if ws.send(Message::Text(text.into())).is_err() {
                send_failed = true;
                break;
            }
        }
        if send_failed {
            break;
        }

        match ws.read() {
            Ok(Message::Text(txt)) => {
                if let Some(reply) = handle_plugin_message(&plugin_id, txt.as_ref(), &event_tx) {
                    if ws.send(Message::Text(reply.into())).is_err() {
                        break;
                    }
                }
            }
            Ok(Message::Ping(data)) => {
                let _ = ws.send(Message::Pong(data));
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref err)) if is_timeout_or_would_block(err) => {}
            Err(_) => break,
        }
    }

    // Flush any final lifecycle.shutdown message before exiting.
    while let Ok(text) = out_rx.try_recv() {
        let _ = ws.send(Message::Text(text.into()));
    }
    let _ = ws.close(None);

    {
        // A reconnected plugin may already own this slot; only remove our own entry.
        let mut guard = connections.lock().expect("conn lock");
        if guard.get(&plugin_id).is_some_and(|entry| entry.conn_id == conn_id) {
            guard.remove(&plugin_id);
        }
    }
    let _ = event_tx.send(PluginEvent::Disconnected { plugin_id });
}

fn authenticate_plugin(
    ws: &mut WebSocket<TcpStream>,
    stop: &AtomicBool,
    expected_tokens: &TokenMap,
    connections: &ConnMap,
    event_tx: &mpsc::Sender<PluginEvent>,
) -> Option<(String, u64, mpsc::Receiver<String>)> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Text(txt)) => {
                let Ok(rpc) = serde_json::from_str::<IncomingRpc>(txt.as_ref()) else {
                    let _ = ws.send(Message::Text(
                        build_rpc_error(None, -32700, "invalid JSON").into(),
                    ));
                    let _ = ws.close(None);
                    return None;
                };
                if rpc.method != "plugin.register" {
                    let _ = ws.send(Message::Text(
                        build_rpc_error(rpc.id, -32001, "expected plugin.register first").into(),
                    ));
                    let _ = ws.close(None);
                    return None;
                }
                let Ok(reg) = serde_json::from_value::<RegisterParams>(rpc.params) else {
                    let _ = ws.send(Message::Text(
                        build_rpc_error(rpc.id, -32602, "invalid plugin.register params").into(),
                    ));
                    let _ = ws.close(None);
                    return None;
                };
                let plugin_id = {
                    let guard = expected_tokens.lock().expect("token lock");
                    guard.get(&reg.token).cloned()
                };
                let Some(plugin_id) = plugin_id else {
                    let _ = ws.send(Message::Text(
                        build_rpc_error(rpc.id, -32003, "unauthorized plugin token").into(),
                    ));
                    let _ = ws.close(None);
                    return None;
                };

                let (out_tx, out_rx) = mpsc::channel::<String>();
                let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
                {
                    let mut guard = connections.lock().expect("conn lock");
                    guard.insert(
                        plugin_id.clone(),
                        ConnEntry {
                            conn_id,
                            tx: out_tx,
                        },
                    );
                }
                if ws
                    .send(Message::Text(build_register_ok(rpc.id, &plugin_id).into()))
                    .is_err()
                {
                    let mut guard = connections.lock().expect("conn lock");
                    if guard.get(&plugin_id).is_some_and(|entry| entry.conn_id == conn_id) {
                        guard.remove(&plugin_id);
                    }
                    return None;
                }
                info!(
                    "plugin '{}' registered ({} actions, {} adjustments)",
                    plugin_id,
                    reg.actions.len(),
                    reg.adjustments.len()
                );
                let _ = event_tx.send(PluginEvent::Connected {
                    plugin_id: plugin_id.clone(),
                    actions: reg.actions,
                    adjustments: reg.adjustments,
                });
                return Some((plugin_id, conn_id, out_rx));
            }
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref err)) if is_timeout_or_would_block(err) => {}
            Err(_) => return None,
        }
    }
    let _ = ws.close(None);
    None
}

/// Largest decoded `tile.update` `image_base64` payload accepted (256 KiB).
pub const MAX_TILE_IMAGE_BYTES: usize = 256 * 1024;

#[derive(Debug)]
enum TileImageError {
    TooLarge(String),
    Invalid(String),
}

/// Decodes a `tile.update` icon, refusing payloads above [`MAX_TILE_IMAGE_BYTES`]. The base64
/// length alone proves "too large" for most oversized inputs, so those are never decoded.
fn decode_tile_image(b64: &str) -> Result<Vec<u8>, TileImageError> {
    let b64 = b64.trim();
    // Every 4 base64 characters carry at most 3 bytes and at least 3 minus 2 padding bytes overall.
    let min_decoded = (b64.len() / 4) * 3;
    if min_decoded.saturating_sub(2) > MAX_TILE_IMAGE_BYTES {
        return Err(TileImageError::TooLarge(format!(
            "image_base64 is too large (more than {MAX_TILE_IMAGE_BYTES} decoded bytes)"
        )));
    }
    let bytes = BASE64_STANDARD
        .decode(b64)
        .map_err(|err| TileImageError::Invalid(format!("invalid base64 icon: {err}")))?;
    if bytes.len() > MAX_TILE_IMAGE_BYTES {
        return Err(TileImageError::TooLarge(format!(
            "image_base64 decodes to {} bytes (limit {MAX_TILE_IMAGE_BYTES})",
            bytes.len()
        )));
    }
    Ok(bytes)
}

/// Handles one plugin message; returns a JSON-RPC reply to send back, if one is owed.
fn handle_plugin_message(
    plugin_id: &str,
    raw: &str,
    event_tx: &mpsc::Sender<PluginEvent>,
) -> Option<String> {
    let Ok(rpc) = serde_json::from_str::<IncomingRpc>(raw) else {
        warn!("plugin '{plugin_id}' sent invalid JSON-RPC payload");
        return None;
    };

    match rpc.method.as_str() {
        "tile.update" => match serde_json::from_value::<TileUpdatePayload>(rpc.params) {
            Ok(payload) => {
                let icon_bytes = match payload.image_base64.as_deref().map(decode_tile_image) {
                    None => None,
                    Some(Ok(bytes)) => Some(bytes),
                    Some(Err(TileImageError::TooLarge(msg))) => {
                        // Oversized: reject the whole update, answering requests with -32602.
                        return if rpc.id.is_some() {
                            Some(build_rpc_error(rpc.id, -32602, &msg))
                        } else {
                            warn!("plugin '{plugin_id}' tile.update rejected: {msg}");
                            None
                        };
                    }
                    Some(Err(TileImageError::Invalid(msg))) => {
                        warn!("plugin '{plugin_id}' sent {msg}");
                        None
                    }
                };
                let _ = event_tx.send(PluginEvent::TileUpdate(PluginTileUpdate {
                    plugin_id: plugin_id.to_owned(),
                    action_id: payload.target_action_id,
                    params: payload.params,
                    text: payload.text,
                    subtext: payload.subtext,
                    fg_color: payload.fg_color,
                    bg_color: payload.bg_color,
                    accent_color: payload.accent_color,
                    badge: payload.badge,
                    icon_bytes,
                }));
            }
            Err(err) => warn!("plugin '{plugin_id}' sent invalid tile.update: {err}"),
        },
        "adjustment.value" => match serde_json::from_value::<AdjustmentValuePayload>(rpc.params) {
            Ok(payload) => {
                let _ = event_tx.send(PluginEvent::AdjustmentValue {
                    plugin_id: plugin_id.to_owned(),
                    adjustment_id: payload.adjustment_id,
                    params: payload.params,
                    display_value: payload.display_value,
                    normalized: payload.normalized,
                });
            }
            Err(err) => warn!("plugin '{plugin_id}' sent invalid adjustment.value: {err}"),
        },
        other => {
            // Requests (with an id) must be answered; notifications stay silent.
            if rpc.id.is_some() {
                return Some(build_rpc_error(rpc.id, -32601, "method not found"));
            }
            debug!("ignoring unknown RPC notification '{other}' from plugin '{plugin_id}'");
        }
    }
    None
}

/// Gives a plugin another chance: clears the faulted state and schedules an immediate start.
fn reset_for_start(item: &mut SupervisedChild) {
    item.faulted = false;
    item.consecutive_failures = 0;
    item.next_restart_at = Some(Instant::now());
}

/// Asks the plugin to exit via `lifecycle.shutdown`, waits up to 1.5s, then kills it.
fn stop_child(item: &mut SupervisedChild, connections: &ConnMap) {
    item.launched_at = None;
    let Some(mut child) = item.child.take() else {
        return;
    };
    let sender = {
        let guard = connections.lock().expect("conn lock");
        guard
            .get(&item.plugin.manifest.id)
            .map(|entry| entry.tx.clone())
    };
    if let Some(tx) = sender {
        let _ = tx.send(build_lifecycle_shutdown());
    }
    let deadline = Instant::now() + Duration::from_millis(1_500);
    while Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Applies a hot-reload plugin list to the supervised children (see [`plan_reconcile`]).
fn reconcile_children(
    children: &mut Vec<SupervisedChild>,
    desired: Vec<DiscoveredPlugin>,
    tokens: &TokenMap,
    connections: &ConnMap,
) {
    let current: Vec<DiscoveredPlugin> = children.iter().map(|c| c.plugin.clone()).collect();
    let plan = plan_reconcile(&current, &desired);
    let wanted = |id: &str| desired.iter().find(|p| p.manifest.id == id).cloned();

    for id in &plan.remove {
        if let Some(pos) = children.iter().position(|c| &c.plugin.manifest.id == id) {
            let mut item = children.remove(pos);
            stop_child(&mut item, connections);
            tokens.lock().expect("token lock").retain(|_, pid| pid != id);
            info!("plugin '{id}' removed from the plugin list; stopped");
        }
    }
    for id in &plan.restart {
        let (Some(item), Some(new_plugin)) = (
            children.iter_mut().find(|c| &c.plugin.manifest.id == id),
            wanted(id),
        ) else {
            continue;
        };
        stop_child(item, connections);
        item.plugin = new_plugin;
        reset_for_start(item);
        info!("plugin '{id}' manifest changed; restarting");
    }
    for id in &plan.keep {
        let (Some(item), Some(new_plugin)) = (
            children.iter_mut().find(|c| &c.plugin.manifest.id == id),
            wanted(id),
        ) else {
            continue;
        };
        item.plugin = new_plugin;
        if item.faulted {
            reset_for_start(item);
            info!("plugin '{id}' was faulted; trying again after reload");
        }
    }
    for id in &plan.add {
        let Some(plugin) = wanted(id) else {
            continue;
        };
        let token = Uuid::new_v4().simple().to_string();
        tokens
            .lock()
            .expect("token lock")
            .insert(token.clone(), id.clone());
        children.push(SupervisedChild {
            plugin,
            token,
            child: None,
            launched_at: None,
            consecutive_failures: 0,
            next_restart_at: Some(Instant::now()),
            faulted: false,
        });
        info!("plugin '{id}' added; starting");
    }
}

fn run_supervisor_loop(
    mut children: Vec<SupervisedChild>,
    ws_url: &str,
    stop: Arc<AtomicBool>,
    event_tx: mpsc::Sender<PluginEvent>,
    cmd_rx: mpsc::Receiver<SupervisorCmd>,
    tokens: TokenMap,
    connections: ConnMap,
) {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    while !stop.load(Ordering::Relaxed) {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                SupervisorCmd::Reconcile(desired) => {
                    reconcile_children(&mut children, desired, &tokens, &connections);
                }
                SupervisorCmd::Restart(id) => {
                    match children.iter_mut().find(|c| c.plugin.manifest.id == id) {
                        Some(item) => {
                            info!("restarting plugin '{id}'");
                            stop_child(item, &connections);
                            reset_for_start(item);
                        }
                        None => warn!("cannot restart unknown plugin '{id}'"),
                    }
                }
            }
        }
        let now = Instant::now();
        for item in &mut children {
            if item.faulted {
                continue;
            }
            if let Some(child) = item.child.as_mut() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let alive_long_enough = item
                            .launched_at
                            .is_some_and(|t| t.elapsed() > Duration::from_secs(10));
                        if alive_long_enough {
                            item.consecutive_failures = 0;
                        }
                        item.consecutive_failures += 1;
                        item.child = None;
                        item.launched_at = None;
                        if item.consecutive_failures >= 5 {
                            item.faulted = true;
                            let reason = format!(
                                "exited with {status} {} consecutive times; disabled",
                                item.consecutive_failures
                            );
                            warn!("plugin '{}' faulted: {reason}", item.plugin.manifest.id);
                            let _ = event_tx.send(PluginEvent::Faulted {
                                plugin_id: item.plugin.manifest.id.clone(),
                                reason,
                            });
                        } else {
                            let shift = (item.consecutive_failures - 1).min(4);
                            let backoff_secs = 1u64 << shift;
                            warn!(
                                "plugin '{}' exited ({status}); restarting in {backoff_secs}s",
                                item.plugin.manifest.id
                            );
                            item.next_restart_at =
                                Some(now + Duration::from_secs(backoff_secs));
                        }
                    }
                    Ok(None) => {
                        if item.consecutive_failures > 0
                            && item
                                .launched_at
                                .is_some_and(|t| t.elapsed() > Duration::from_secs(10))
                        {
                            item.consecutive_failures = 0;
                        }
                    }
                    Err(err) => {
                        warn!("failed to poll child '{}': {err}", item.plugin.manifest.id);
                    }
                }
            } else if item.next_restart_at.is_some_and(|due| now >= due) {
                item.next_restart_at = None;
                match spawn_plugin_process(&item.plugin, ws_url, &item.token, exe_dir.as_deref()) {
                    Ok(child) => {
                        item.child = Some(child);
                        item.launched_at = Some(now);
                    }
                    Err(err) => {
                        item.consecutive_failures += 1;
                        if item.consecutive_failures >= 5 {
                            item.faulted = true;
                            let _ = event_tx.send(PluginEvent::Faulted {
                                plugin_id: item.plugin.manifest.id.clone(),
                                reason: err.clone(),
                            });
                        } else {
                            let shift = (item.consecutive_failures - 1).min(4);
                            let backoff_secs = 1u64 << shift;
                            item.next_restart_at =
                                Some(now + Duration::from_secs(backoff_secs));
                        }
                        warn!("failed to spawn plugin '{}': {err}", item.plugin.manifest.id);
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(250));
    }

    // Graceful wait (up to 1500ms) for plugins to exit on `lifecycle.shutdown`, then kill stragglers.
    let grace_deadline = Instant::now() + Duration::from_millis(1_500);
    while Instant::now() < grace_deadline {
        let mut any_running = false;
        for item in &mut children {
            if let Some(child) = item.child.as_mut() {
                if matches!(child.try_wait(), Ok(None)) {
                    any_running = true;
                } else {
                    item.child = None;
                }
            }
        }
        if !any_running {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    for item in &mut children {
        if let Some(mut child) = item.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_plugin_process(
    plugin: &DiscoveredPlugin,
    ws_url: &str,
    token: &str,
    exe_dir: Option<&Path>,
) -> Result<Child, String> {
    let cmd0 = &plugin.manifest.command[0];
    let resolved_prog = resolve_plugin_executable(cmd0, &plugin.dir, exe_dir);

    let mut cmd = Command::new(&resolved_prog);
    cmd.args(&plugin.manifest.command[1..])
        .current_dir(&plugin.dir)
        .env("LOOPDECK_WS_URL", ws_url)
        .env("LOOPDECK_PLUGIN_ID", &plugin.manifest.id)
        .env("LOOPDECK_TOKEN", token)
        .stdin(Stdio::null());

    let log_path = plugin_log_dir().map(|dir| plugin_log_path(&dir, &plugin.manifest.id));
    let log_files = log_path
        .as_deref()
        .and_then(|path| match open_plugin_log(path) {
            Ok(file) => file.try_clone().ok().map(|dup| (file, dup)),
            Err(err) => {
                warn!("cannot open plugin log {}: {err}", path.display());
                None
            }
        });
    let logged_to = match log_files {
        Some((out, err)) => {
            cmd.stdout(Stdio::from(out)).stderr(Stdio::from(err));
            log_path
        }
        None => {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
            None
        }
    };

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn '{}': {e}", resolved_prog.display()))?;
    match logged_to {
        Some(path) => info!(
            "spawned plugin '{}' from {} (output -> {})",
            plugin.manifest.id,
            plugin.dir.display(),
            path.display()
        ),
        None => info!(
            "spawned plugin '{}' from {} (output discarded)",
            plugin.manifest.id,
            plugin.dir.display()
        ),
    }
    Ok(child)
}

const PLUGIN_LOG_MAX_BYTES: u64 = 1024 * 1024;

/// `%LOCALAPPDATA%\Loopdeck\logs`, or `None` when `LOCALAPPDATA` is unset.
fn plugin_log_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("Loopdeck").join("logs"))
}

/// `<dir>/plugin-<sanitized id>.log`; anything outside `[A-Za-z0-9_-]` becomes `_`.
fn plugin_log_path(dir: &Path, plugin_id: &str) -> PathBuf {
    let safe: String = plugin_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    dir.join(format!("plugin-{safe}.log"))
}

/// Opens `path` for appending (creating parent dirs); truncates it first when over 1 MiB.
fn open_plugin_log(path: &Path) -> io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let oversized = std::fs::metadata(path).is_ok_and(|m| m.len() > PLUGIN_LOG_MAX_BYTES);
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true);
    if oversized {
        opts.write(true).truncate(true);
    } else {
        opts.append(true);
    }
    let file = opts.open(path)?;
    if oversized {
        // Reopen in append mode so the child's writes always go to the end.
        drop(file);
        return std::fs::OpenOptions::new().append(true).open(path);
    }
    Ok(file)
}

/// Bundled plugins were renamed in 0.2.0. A kept `plugin.toml` can still have the old name.
const RENAMED_PROGRAMS: [(&str, &str); 5] = [
    ("loopdeck-plugin-clock.exe", "loopdeck-plugin-clock-date.exe"),
    ("loopdeck-plugin-tasks.exe", "loopdeck-plugin-task-switcher.exe"),
    ("loopdeck-plugin-mixer.exe", "loopdeck-plugin-volume-mixer.exe"),
    ("loopdeck-plugin-clipboard.exe", "loopdeck-plugin-clipboard-history.exe"),
    ("loopdeck-plugin-appbridge.exe", "loopdeck-plugin-chrome-vscode.exe"),
];

fn resolve_plugin_executable(cmd0: &str, plugin_dir: &Path, exe_dir: Option<&Path>) -> PathBuf {
    let local = plugin_dir.join(cmd0);
    if local.is_file() {
        return local;
    }
    let has_separator = cmd0.contains('/') || cmd0.contains('\\');
    if !has_separator {
        if let Some(dir) = exe_dir {
            let sibling = dir.join(cmd0);
            if sibling.is_file() {
                return sibling;
            }
            let renamed = RENAMED_PROGRAMS.iter().find(|(old, _)| old.eq_ignore_ascii_case(cmd0));
            if let Some((_, new)) = renamed {
                let sibling = dir.join(new);
                if sibling.is_file() {
                    return sibling;
                }
            }
        }
    }
    PathBuf::from(cmd0)
}

fn is_timeout_or_would_block(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn an_old_plugin_program_name_finds_the_renamed_program() {
        let root = std::env::temp_dir().join(format!("loopdeck-renamed-{}", std::process::id()));
        let (bin, plugin) = (root.join("bin"), root.join("plugin"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&plugin).unwrap();
        for (old, new) in RENAMED_PROGRAMS {
            std::fs::write(bin.join(new), "").unwrap();
            assert_eq!(resolve_plugin_executable(old, &plugin, Some(&bin)), bin.join(new));
            // A program that really has the old name still wins.
            std::fs::write(bin.join(old), "").unwrap();
            assert_eq!(resolve_plugin_executable(old, &plugin, Some(&bin)), bin.join(old));
        }
        assert_eq!(resolve_plugin_executable("other.exe", &plugin, Some(&bin)), PathBuf::from("other.exe"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    struct TestClient {
        ws: WebSocket<TcpStream>,
    }

    fn connect_and_register(url: &str, token: &str) -> TestClient {
        let stream = TcpStream::connect(url.trim_start_matches("ws://").trim_end_matches("/v1"))
            .expect("tcp connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (mut ws, _) = tungstenite::client(url, stream).expect("ws handshake");
        let reg = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "plugin.register",
            "params": { "token": token }
        });
        ws.send(Message::Text(reg.to_string().into())).unwrap();
        let reply = ws.read().expect("register reply");
        assert!(reply.to_text().unwrap().contains("result"), "{reply:?}");
        TestClient { ws }
    }

    fn read_text(c: &mut TestClient) -> String {
        loop {
            match c.ws.read().expect("read") {
                Message::Text(t) => return t.to_string(),
                _ => continue,
            }
        }
    }

    fn wait_for<F: Fn() -> bool>(f: F) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if f() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn temp_plugins_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("loopdeck_ipc_{}_{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn old_socket_disconnect_does_not_drop_reconnected_plugin() {
        let dir = temp_plugins_dir("reconnect");
        let mgr = PluginManager::start("127.0.0.1:0", &dir).unwrap();
        mgr.register_test_token("demo", "tok");

        let a = connect_and_register(mgr.ws_url(), "tok");
        let mut b = connect_and_register(mgr.ws_url(), "tok");
        // B owns the map entry now; close A and wait for its thread to finish.
        drop(a);
        assert!(wait_for(|| {
            while let Some(ev) = mgr.try_recv_event() {
                if matches!(ev, PluginEvent::Disconnected { .. }) {
                    return true;
                }
            }
            false
        }));

        mgr.invoke_action("demo", "act", &serde_json::json!({}), "press");
        let msg = read_text(&mut b);
        assert!(msg.contains("action.trigger") || msg.contains("act"), "{msg}");
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One dial detent is a `press` + `release` pair and the plugin answers the `release`.
    /// Coarse guard against a large stall (such as a 40-200 ms delayed ACK) in that exchange.
    #[test]
    fn press_release_round_trip_is_fast() {
        let dir = temp_plugins_dir("latency");
        let mgr = PluginManager::start("127.0.0.1:0", &dir).unwrap();
        mgr.register_test_token("demo", "tok3");
        let mut c = connect_and_register(mgr.ws_url(), "tok3");
        let _ = c.ws.get_ref().set_nodelay(true);
        let mut samples = Vec::new();
        for i in 0..40u64 {
            // Vary the phase relative to the server's polling.
            thread::sleep(Duration::from_millis(20 + i % 13));
            let start = Instant::now();
            mgr.invoke_action("demo", "act", &serde_json::json!({}), "press");
            mgr.invoke_action("demo", "act", &serde_json::json!({}), "release");
            read_text(&mut c);
            assert!(read_text(&mut c).contains("release"));
            c.ws
                .send(Message::Text(
                    r#"{"jsonrpc":"2.0","method":"tile.update","params":{"target_action_id":"act","text":"1"}}"#.into(),
                ))
                .unwrap();
            while !matches!(mgr.try_recv_event(), Some(PluginEvent::TileUpdate(_))) {
                assert!(start.elapsed() < Duration::from_secs(5), "no tile update");
                thread::yield_now();
            }
            samples.push(start.elapsed());
        }
        samples.sort();
        let (median, worst) = (samples[samples.len() / 2], samples[samples.len() - 1]);
        println!("round trip median {median:?}, worst {worst:?}");
        assert!(median < Duration::from_millis(25), "median {median:?}, worst {worst:?}");
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_request_gets_method_not_found_but_notification_is_silent() {
        let (tx, _rx) = mpsc::channel();
        let reply = handle_plugin_message(
            "p",
            r#"{"jsonrpc":"2.0","id":7,"method":"nope.nothing"}"#,
            &tx,
        )
        .expect("reply owed");
        let v: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(v["error"]["code"], -32601);
        assert_eq!(v["id"], 7);
        assert!(
            handle_plugin_message("p", r#"{"jsonrpc":"2.0","method":"nope.nothing"}"#, &tx)
                .is_none()
        );
    }

    #[test]
    fn unknown_request_over_socket_receives_error_reply() {
        let dir = temp_plugins_dir("rpc");
        let mgr = PluginManager::start("127.0.0.1:0", &dir).unwrap();
        mgr.register_test_token("demo", "tok2");
        let mut c = connect_and_register(mgr.ws_url(), "tok2");
        c.ws
            .send(Message::Text(
                r#"{"jsonrpc":"2.0","id":9,"method":"bogus"}"#.to_owned().into(),
            ))
            .unwrap();
        let v: Value = serde_json::from_str(&read_text(&mut c)).unwrap();
        assert_eq!(v["error"]["code"], -32601);
        mgr.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugin_log_path_is_sanitized() {
        let p = plugin_log_path(Path::new("logs"), "../evil id:1");
        assert_eq!(p, Path::new("logs").join("plugin-___evil_id_1.log"));
    }

    #[test]
    fn plugin_log_truncates_when_over_limit_and_appends_otherwise() {
        let dir = temp_plugins_dir("log").join("nested");
        let path = dir.join("plugin-x.log");
        {
            let mut f = open_plugin_log(&path).unwrap();
            f.write_all(b"one\n").unwrap();
        }
        {
            let mut f = open_plugin_log(&path).unwrap();
            f.write_all(b"two\n").unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");

        std::fs::write(&path, vec![b'x'; (PLUGIN_LOG_MAX_BYTES + 1) as usize]).unwrap();
        {
            let mut f = open_plugin_log(&path).unwrap();
            f.write_all(b"fresh\n").unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fresh\n");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    fn dummy_plugin(id: &str, command: &str) -> DiscoveredPlugin {
        DiscoveredPlugin {
            dir: PathBuf::from("plugins").join(id),
            manifest: crate::manifest::PluginManifest {
                id: id.to_owned(),
                name: String::new(),
                version: String::new(),
                command: vec![command.to_owned()],
                enabled: true,
                capabilities: Vec::new(),
            },
        }
    }

    fn dummy_child(id: &str, command: &str, token: &str, faulted: bool) -> SupervisedChild {
        SupervisedChild {
            plugin: dummy_plugin(id, command),
            token: token.to_owned(),
            child: None,
            launched_at: None,
            consecutive_failures: if faulted { 5 } else { 0 },
            next_restart_at: None,
            faulted,
        }
    }

    #[test]
    fn reconcile_updates_tokens_children_and_faulted_state() {
        let tokens: TokenMap = Arc::new(Mutex::new(HashMap::new()));
        let conns: ConnMap = Arc::new(Mutex::new(HashMap::new()));
        {
            let mut t = tokens.lock().unwrap();
            t.insert("t-keep".into(), "keep".into());
            t.insert("t-gone".into(), "gone".into());
            t.insert("t-chg".into(), "chg".into());
        }
        let mut children = vec![
            dummy_child("keep", "a", "t-keep", true),
            dummy_child("gone", "a", "t-gone", false),
            dummy_child("chg", "old", "t-chg", true),
        ];
        reconcile_children(
            &mut children,
            vec![
                dummy_plugin("keep", "a"),
                dummy_plugin("chg", "new"),
                dummy_plugin("fresh", "a"),
            ],
            &tokens,
            &conns,
        );
        let ids: Vec<&str> = children.iter().map(|c| c.plugin.manifest.id.as_str()).collect();
        assert_eq!(ids, vec!["keep", "chg", "fresh"]);
        // Faulted plugins get another chance, changed commands are adopted, new ones start now.
        assert!(!children[0].faulted && children[0].next_restart_at.is_some());
        assert_eq!(children[0].consecutive_failures, 0);
        assert_eq!(children[1].plugin.manifest.command, vec!["new"]);
        assert!(!children[1].faulted && children[1].next_restart_at.is_some());
        assert!(children[2].next_restart_at.is_some());
        let t = tokens.lock().unwrap();
        assert!(!t.values().any(|id| id == "gone"));
        assert_eq!(t.get(&children[2].token).map(String::as_str), Some("fresh"));
        assert_eq!(t.get("t-keep").map(String::as_str), Some("keep"));
    }

    #[test]
    fn tile_update_and_adjustment_value_carry_optional_params() {
        let (tx, rx) = mpsc::channel();
        handle_plugin_message(
            "p",
            r#"{"jsonrpc":"2.0","method":"tile.update","params":{"target_action_id":"a","params":{"n":1},"text":"x"}}"#,
            &tx,
        );
        handle_plugin_message(
            "p",
            r#"{"jsonrpc":"2.0","method":"tile.update","params":{"target_action_id":"a","text":"y"}}"#,
            &tx,
        );
        handle_plugin_message(
            "p",
            r#"{"jsonrpc":"2.0","method":"adjustment.value","params":{"adjustment_id":"v","params":{"k":"z"},"display_value":"5%"}}"#,
            &tx,
        );
        match rx.try_recv().unwrap() {
            PluginEvent::TileUpdate(u) => assert_eq!(u.params, Some(serde_json::json!({"n": 1}))),
            other => panic!("{other:?}"),
        }
        match rx.try_recv().unwrap() {
            PluginEvent::TileUpdate(u) => assert_eq!(u.params, None),
            other => panic!("{other:?}"),
        }
        match rx.try_recv().unwrap() {
            PluginEvent::AdjustmentValue { params, display_value, .. } => {
                assert_eq!(params, Some(serde_json::json!({"k": "z"})));
                assert_eq!(display_value, "5%");
            }
            other => panic!("{other:?}"),
        }
    }

    fn big_b64(decoded: usize) -> String {
        BASE64_STANDARD.encode(vec![7u8; decoded])
    }

    #[test]
    fn oversized_tile_image_is_rejected_with_32602_when_an_id_is_present() {
        let (tx, rx) = mpsc::channel();
        let msg = format!(
            r#"{{"jsonrpc":"2.0","id":9,"method":"tile.update","params":{{"target_action_id":"a","image_base64":"{}"}}}}"#,
            big_b64(MAX_TILE_IMAGE_BYTES + 1)
        );
        let reply = handle_plugin_message("p", &msg, &tx).expect("an id gets an error reply");
        let v: serde_json::Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(v["error"]["code"], -32602);
        assert_eq!(v["id"], 9);
        assert!(rx.try_recv().is_err(), "no tile update may be forwarded");
    }

    #[test]
    fn oversized_tile_image_without_id_is_dropped_silently() {
        let (tx, rx) = mpsc::channel();
        let msg = format!(
            r#"{{"jsonrpc":"2.0","method":"tile.update","params":{{"target_action_id":"a","image_base64":"{}"}}}}"#,
            big_b64(MAX_TILE_IMAGE_BYTES * 4)
        );
        assert!(handle_plugin_message("p", &msg, &tx).is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn tile_image_at_the_limit_is_accepted_and_length_check_skips_decoding() {
        let (tx, rx) = mpsc::channel();
        let msg = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tile.update","params":{{"target_action_id":"a","image_base64":"{}"}}}}"#,
            big_b64(MAX_TILE_IMAGE_BYTES)
        );
        assert!(handle_plugin_message("p", &msg, &tx).is_none());
        match rx.try_recv().unwrap() {
            PluginEvent::TileUpdate(u) => {
                assert_eq!(u.icon_bytes.map(|b| b.len()), Some(MAX_TILE_IMAGE_BYTES))
            }
            other => panic!("{other:?}"),
        }
        // Not even valid base64, but far too long: rejected by length before any decoding.
        let junk = "!".repeat(MAX_TILE_IMAGE_BYTES * 2);
        assert!(matches!(decode_tile_image(&junk), Err(TileImageError::TooLarge(_))));
        // Invalid base64 within the limit keeps the old lenient behaviour (no icon).
        let msg = r#"{"jsonrpc":"2.0","id":2,"method":"tile.update","params":{"target_action_id":"a","image_base64":"!!!"}}"#;
        assert!(handle_plugin_message("p", msg, &tx).is_none());
        match rx.try_recv().unwrap() {
            PluginEvent::TileUpdate(u) => assert!(u.icon_bytes.is_none()),
            other => panic!("{other:?}"),
        }
    }
}
