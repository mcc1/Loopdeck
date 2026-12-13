//! Loopback-only WebSocket server for the Chrome and VS Code extensions.
//!
//! Handshake rules (see AGENTS.md): sockets are put back into blocking mode with a handshake
//! timeout *before* `accept_hdr`; the short read timeout is applied only after it succeeds.

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tungstenite::{accept_hdr_with_config, Message, WebSocket};

use crate::hub::{Hub, Role};

/// URL path the extensions connect to.
pub const BRIDGE_PATH: &str = "/bridge";
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// Only extension contexts and non-browser clients (no `Origin`) may connect.
pub fn origin_allowed(origin: Option<&str>) -> bool {
    match origin {
        None => true,
        Some(o) => o.starts_with("chrome-extension://") && o.len() > "chrome-extension://".len(),
    }
}

/// Guards against DNS rebinding: the `Host` header must name a loopback host.
pub fn host_allowed(host: Option<&str>) -> bool {
    let Some(host) = host else { return true };
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    matches!(name, "127.0.0.1" | "localhost" | "::1")
}

pub struct BridgeServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl BridgeServer {
    /// Binds `addr` (must be loopback) and serves until dropped.
    pub fn start(addr: SocketAddr, hub: Arc<Hub>) -> io::Result<BridgeServer> {
        if !addr.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "app bridge only binds loopback addresses",
            ));
        }
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let bound = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let accept_stop = Arc::clone(&stop);
        let accept = thread::Builder::new()
            .name("appbridge-accept".to_owned())
            .spawn(move || accept_loop(listener, accept_stop, hub))?;
        Ok(BridgeServer {
            addr: bound,
            stop,
            accept: Some(accept),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for BridgeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
    }
}

fn accept_loop(listener: TcpListener, stop: Arc<AtomicBool>, hub: Arc<Hub>) {
    let mut handles: Vec<JoinHandle<()>> = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if !peer.ip().is_loopback() {
                    continue; // dropped: non-loopback peer
                }
                let hub = Arc::clone(&hub);
                let stop = Arc::clone(&stop);
                if let Ok(h) = thread::Builder::new()
                    .name("appbridge-conn".to_owned())
                    .spawn(move || handle_connection(stream, stop, hub))
                {
                    handles.retain(|h| !h.is_finished());
                    handles.push(h);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
    for h in handles {
        let _ = h.join();
    }
}

fn reject(status: StatusCode, msg: &str) -> ErrorResponse {
    tungstenite::http::Response::builder()
        .status(status)
        .body(Some(msg.to_owned()))
        .expect("http error response")
}

fn close_policy(ws: &mut WebSocket<TcpStream>, reason: &str) {
    let _ = ws.close(Some(CloseFrame {
        code: CloseCode::Policy,
        reason: reason.to_owned().into(),
    }));
    let _ = ws.flush();
}

fn handle_connection(stream: TcpStream, stop: Arc<AtomicBool>, hub: Arc<Hub>) {
    // Accepted sockets inherit the listener's non-blocking mode on Windows: restore blocking
    // mode and a handshake timeout before the handshake.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(HELLO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_nodelay(true);

    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(MAX_MESSAGE_BYTES);
    cfg.max_frame_size = Some(MAX_MESSAGE_BYTES);

    let mut ws = match accept_hdr_with_config(
        stream,
        |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
            if req.uri().path() != BRIDGE_PATH {
                return Err(reject(StatusCode::NOT_FOUND, "expected /bridge"));
            }
            let origin = req.headers().get("origin").and_then(|v| v.to_str().ok());
            if !origin_allowed(origin) {
                return Err(reject(StatusCode::FORBIDDEN, "origin not allowed"));
            }
            let host = req.headers().get("host").and_then(|v| v.to_str().ok());
            if !host_allowed(host) {
                return Err(reject(StatusCode::FORBIDDEN, "host not allowed"));
            }
            Ok(resp)
        },
        Some(cfg),
    ) {
        Ok(ws) => ws,
        Err(_) => return,
    };
    // Short read timeout only after the handshake succeeded.
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(25)));
    let _ = ws.get_ref().set_write_timeout(Some(Duration::from_millis(1_000)));

    let Some(role) = await_hello(&mut ws, &stop, &hub) else {
        return;
    };

    let (tx, rx) = mpsc::channel::<String>();
    let conn_id = hub.register(role, tx);
    let _ = ws.send(Message::Text(
        json!({"type": "welcome", "role": role.as_str()}).to_string().into(),
    ));

    'main: while !stop.load(Ordering::Relaxed) {
        while let Ok(text) = rx.try_recv() {
            if ws.send(Message::Text(text.into())).is_err() {
                break 'main;
            }
        }
        match ws.read() {
            Ok(Message::Text(txt)) => {
                let Ok(msg) = serde_json::from_str::<Value>(txt.as_ref()) else {
                    continue;
                };
                match msg.get("type").and_then(Value::as_str) {
                    Some("state") => {
                        if let Some(state) = msg.get("state") {
                            hub.update_state(role, conn_id, state.clone());
                        }
                    }
                    Some("result") => {
                        let id = msg.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                        let ok = msg.get("ok").and_then(Value::as_bool).unwrap_or(false);
                        let error = msg.get("error").and_then(Value::as_str).map(str::to_owned);
                        hub.report_result(role, id, ok, error);
                    }
                    Some("keepalive") => {
                        let _ = ws.send(Message::Text(json!({"type": "pong"}).to_string().into()));
                    }
                    _ => {}
                }
            }
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
            Err(_) => break,
        }
    }
    hub.unregister(role, conn_id);
    let _ = ws.close(None);
    let _ = ws.flush();
}

/// Waits for `{ "type": "hello", "role", "token" }`; closes the socket on anything else.
fn await_hello(ws: &mut WebSocket<TcpStream>, stop: &AtomicBool, hub: &Hub) -> Option<Role> {
    let deadline = Instant::now() + HELLO_TIMEOUT;
    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Text(txt)) => {
                let msg: Option<Value> = serde_json::from_str(txt.as_ref()).ok();
                let role = msg
                    .as_ref()
                    .filter(|m| m.get("type").and_then(Value::as_str) == Some("hello"))
                    .and_then(|m| m.get("role").and_then(Value::as_str))
                    .and_then(Role::parse);
                let token = msg
                    .as_ref()
                    .and_then(|m| m.get("token").and_then(Value::as_str))
                    .unwrap_or("");
                return match role {
                    Some(r) if hub.token_ok(token) => Some(r),
                    _ => {
                        close_policy(ws, "unauthorized");
                        None
                    }
                };
            }
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
            Err(_) => return None,
        }
    }
    close_policy(ws, "hello timeout");
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_rules() {
        assert!(origin_allowed(None));
        assert!(origin_allowed(Some("chrome-extension://abcdefghijklmnop")));
        assert!(!origin_allowed(Some("https://evil.example")));
        assert!(!origin_allowed(Some("http://localhost:3000")));
        assert!(!origin_allowed(Some("null")));
        assert!(!origin_allowed(Some("chrome-extension://")));
        assert!(!origin_allowed(Some("moz-extension://abc")));
    }

    #[test]
    fn host_rules() {
        assert!(host_allowed(None));
        assert!(host_allowed(Some("127.0.0.1:47821")));
        assert!(host_allowed(Some("localhost:47821")));
        assert!(host_allowed(Some("[::1]:47821")));
        assert!(!host_allowed(Some("evil.example:47821")));
        assert!(!host_allowed(Some("127.0.0.1.evil.example")));
    }
}
