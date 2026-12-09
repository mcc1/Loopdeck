//! Local loopback WebSocket JSON-RPC 2.0 server and plugin child-process supervisor.

use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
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

use crate::manifest::{discover_plugins, DiscoveredPlugin};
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
        display_value: String,
        normalized: Option<f32>,
    },
}

type ConnMap = Arc<Mutex<HashMap<String, mpsc::Sender<String>>>>;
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
        let supervisor_handle = thread::Builder::new()
            .name("loopdeck-ipc-supervisor".to_owned())
            .spawn(move || {
                run_supervisor_loop(supervised, &sup_ws_url, sup_stop, sup_events);
            })?;

        Ok(Self {
            ws_url,
            stop,
            event_rx,
            expected_tokens,
            connections,
            accept_handle: Some(accept_handle),
            supervisor_handle: Some(supervisor_handle),
        })
    }

    /// Returns the actual bound `ws://127.0.0.1:<port>/v1` URL.
    pub fn ws_url(&self) -> &str {
        &self.ws_url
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
            guard.get(plugin).cloned()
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
            guard.values().cloned().collect()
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
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(25)));
    let _ = ws.get_ref().set_write_timeout(Some(Duration::from_millis(1_000)));

    let Some((plugin_id, out_rx)) =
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
                handle_plugin_message(&plugin_id, txt.as_ref(), &event_tx);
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
        let mut guard = connections.lock().expect("conn lock");
        guard.remove(&plugin_id);
    }
    let _ = event_tx.send(PluginEvent::Disconnected { plugin_id });
}

fn authenticate_plugin(
    ws: &mut WebSocket<TcpStream>,
    stop: &AtomicBool,
    expected_tokens: &TokenMap,
    connections: &ConnMap,
    event_tx: &mpsc::Sender<PluginEvent>,
) -> Option<(String, mpsc::Receiver<String>)> {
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
                {
                    let mut guard = connections.lock().expect("conn lock");
                    guard.insert(plugin_id.clone(), out_tx);
                }
                if ws
                    .send(Message::Text(build_register_ok(rpc.id, &plugin_id).into()))
                    .is_err()
                {
                    let mut guard = connections.lock().expect("conn lock");
                    guard.remove(&plugin_id);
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
                return Some((plugin_id, out_rx));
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

fn handle_plugin_message(plugin_id: &str, raw: &str, event_tx: &mpsc::Sender<PluginEvent>) {
    let Ok(rpc) = serde_json::from_str::<IncomingRpc>(raw) else {
        warn!("plugin '{plugin_id}' sent invalid JSON-RPC payload");
        return;
    };

    match rpc.method.as_str() {
        "tile.update" => match serde_json::from_value::<TileUpdatePayload>(rpc.params) {
            Ok(payload) => {
                let icon_bytes = payload.image_base64.as_deref().and_then(|b64| {
                    BASE64_STANDARD
                        .decode(b64.trim())
                        .map_err(|err| {
                            warn!("plugin '{plugin_id}' sent invalid base64 icon: {err}");
                        })
                        .ok()
                });
                let _ = event_tx.send(PluginEvent::TileUpdate(PluginTileUpdate {
                    plugin_id: plugin_id.to_owned(),
                    action_id: payload.target_action_id,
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
                    display_value: payload.display_value,
                    normalized: payload.normalized,
                });
            }
            Err(err) => warn!("plugin '{plugin_id}' sent invalid adjustment.value: {err}"),
        },
        other => {
            debug!("ignoring unknown RPC method '{other}' from plugin '{plugin_id}'");
        }
    }
}

fn run_supervisor_loop(
    mut children: Vec<SupervisedChild>,
    ws_url: &str,
    stop: Arc<AtomicBool>,
    event_tx: mpsc::Sender<PluginEvent>,
) {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    while !stop.load(Ordering::Relaxed) {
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
                        info!(
                            "spawned plugin '{}' from {}",
                            item.plugin.manifest.id,
                            item.plugin.dir.display()
                        );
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
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd.spawn()
        .map_err(|e| format!("spawn '{}': {e}", resolved_prog.display()))
}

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
