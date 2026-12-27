//! In-process loopback tests of the bridge server.

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use appbridge::hub::{Hub, HubEvent, Role};
use appbridge::logic::Core;
use appbridge::server::{BridgeServer, BRIDGE_PATH};
use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, WebSocket};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";

struct Fixture {
    hub: Arc<Hub>,
    server: BridgeServer,
    events: Receiver<HubEvent>,
}

fn fixture() -> Fixture {
    let (tx, rx) = mpsc::channel();
    let hub = Arc::new(Hub::new(TOKEN.to_owned(), tx));
    let server = BridgeServer::start(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), Arc::clone(&hub)).unwrap();
    Fixture { hub, server, events: rx }
}

fn dial(addr: SocketAddr, origin: Option<&str>) -> Result<WebSocket<TcpStream>, tungstenite::Error> {
    let mut req = format!("ws://{addr}{BRIDGE_PATH}").into_client_request().unwrap();
    if let Some(o) = origin {
        req.headers_mut().insert("Origin", o.parse().unwrap());
    }
    let stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    tungstenite::client(req, stream).map(|(ws, _)| ws).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(e) => e,
        tungstenite::HandshakeError::Interrupted(_) => tungstenite::Error::ConnectionClosed,
    })
}

fn hello(ws: &mut WebSocket<TcpStream>, role: &str, token: &str) {
    ws.send(Message::Text(json!({"type": "hello", "role": role, "token": token}).to_string().into()))
        .unwrap();
}

/// Reads the next text message, or None on close / error / timeout.
fn next_text(ws: &mut WebSocket<TcpStream>, wait: Duration) -> Option<Value> {
    ws.get_ref().set_read_timeout(Some(wait)).unwrap();
    loop {
        match ws.read() {
            Ok(Message::Text(t)) => return serde_json::from_str(t.as_ref()).ok(),
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

fn wait_for(f: impl Fn() -> bool) {
    wait_up_to(Duration::from_secs(3), f);
}

fn wait_up_to(limit: Duration, f: impl Fn() -> bool) {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("condition not reached in time");
}

fn connect_as(fx: &Fixture, role: &str) -> WebSocket<TcpStream> {
    let mut ws = dial(fx.server.local_addr(), None).unwrap();
    hello(&mut ws, role, TOKEN);
    let welcome = next_text(&mut ws, Duration::from_secs(3)).expect("welcome");
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["role"], role);
    ws
}

#[test]
fn hello_with_wrong_token_is_closed() {
    let fx = fixture();
    let mut ws = dial(fx.server.local_addr(), None).unwrap();
    hello(&mut ws, "chrome", "wrong-token");
    assert!(next_text(&mut ws, Duration::from_secs(3)).is_none(), "server must close, not welcome");
    assert!(!fx.hub.is_connected(Role::Chrome));
}

#[test]
fn hello_with_unknown_role_is_closed() {
    let fx = fixture();
    let mut ws = dial(fx.server.local_addr(), None).unwrap();
    hello(&mut ws, "firefox", TOKEN);
    assert!(next_text(&mut ws, Duration::from_secs(3)).is_none());
}

#[test]
fn web_origin_is_rejected_at_handshake() {
    let fx = fixture();
    assert!(dial(fx.server.local_addr(), Some("https://evil.example")).is_err());
    assert!(dial(fx.server.local_addr(), Some("http://localhost:8080")).is_err());
}

#[test]
fn extension_and_absent_origin_are_accepted() {
    let fx = fixture();
    let mut ws = dial(fx.server.local_addr(), Some("chrome-extension://abcdefghijklmnopabcdefghijklmnop")).unwrap();
    hello(&mut ws, "chrome", TOKEN);
    assert_eq!(next_text(&mut ws, Duration::from_secs(3)).unwrap()["type"], "welcome");
    let mut node = dial(fx.server.local_addr(), None).unwrap();
    hello(&mut node, "vscode", TOKEN);
    assert_eq!(next_text(&mut node, Duration::from_secs(3)).unwrap()["type"], "welcome");
}

#[test]
fn wrong_path_is_rejected() {
    let fx = fixture();
    let addr = fx.server.local_addr();
    let req = format!("ws://{addr}/other").into_client_request().unwrap();
    let stream = TcpStream::connect(addr).unwrap();
    assert!(tungstenite::client(req, stream).is_err());
}

#[test]
fn command_for_chrome_is_routed_only_to_chrome_client() {
    let fx = fixture();
    let mut chrome = connect_as(&fx, "chrome");
    let mut vscode = connect_as(&fx, "vscode");
    wait_for(|| fx.hub.is_connected(Role::Chrome) && fx.hub.is_connected(Role::Vscode));

    assert!(fx.hub.send(Role::Chrome, json!({"type": "command", "id": "c1", "command": "tab.new", "args": {}}).to_string()));
    let got = next_text(&mut chrome, Duration::from_secs(3)).expect("chrome gets the command");
    assert_eq!(got["command"], "tab.new");
    assert!(next_text(&mut vscode, Duration::from_millis(300)).is_none(), "vscode must not see it");

    assert!(fx.hub.send(Role::Vscode, json!({"type": "command", "id": "c2", "command": "git.pull", "args": []}).to_string()));
    assert_eq!(next_text(&mut vscode, Duration::from_secs(3)).unwrap()["command"], "git.pull");
    assert!(next_text(&mut chrome, Duration::from_millis(300)).is_none(), "chrome must not see it");
}

#[test]
fn state_message_updates_snapshot_and_tile_params() {
    let fx = fixture();
    let mut chrome = connect_as(&fx, "chrome");
    wait_for(|| fx.hub.is_connected(Role::Chrome));
    chrome
        .send(Message::Text(
            json!({"type": "state", "state": {"title": "Docs", "host": "example.org", "tabs": 4, "audible": false, "muted": true}})
                .to_string()
                .into(),
        ))
        .unwrap();
    wait_for(|| fx.hub.snapshot(Role::Chrome).state["tabs"] == 4);

    let snap = fx.hub.snapshot(Role::Chrome);
    let mut core = Core::new();
    let tiles = core.on_changed(Role::Chrome, &snap);
    let tabs = tiles.iter().find(|t| t["params"]["field"] == "tabs").unwrap();
    assert_eq!(tabs["target_action_id"], "chrome_status");
    assert_eq!(tabs["text"], "4");
    let audio = tiles.iter().find(|t| t["params"]["field"] == "audio").unwrap();
    assert_eq!(audio["text"], "muted");
    assert!(fx.events.try_iter().any(|e| e == HubEvent::Changed(Role::Chrome)));
}

#[test]
fn command_result_reaches_the_hub_events() {
    let fx = fixture();
    let mut vs = connect_as(&fx, "vscode");
    wait_for(|| fx.hub.is_connected(Role::Vscode));
    vs.send(Message::Text(json!({"type": "result", "id": "c9", "ok": false, "error": "command not allowed"}).to_string().into()))
        .unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    let mut seen = false;
    while Instant::now() < end && !seen {
        seen = fx.events.try_iter().any(|e| {
            matches!(e, HubEvent::CommandResult { id, ok: false, .. } if id == "c9")
        });
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(seen);
}

#[test]
fn offline_press_sends_no_client_message_but_marks_tile() {
    let fx = fixture();
    let mut vscode = connect_as(&fx, "vscode"); // only VS Code is up
    wait_for(|| fx.hub.is_connected(Role::Vscode));
    let mut core = Core::new();
    let out = core.on_trigger("chrome", &json!({"command": "tab.new"}), "press", |r| fx.hub.is_connected(r));
    assert!(out.send.is_none());
    assert_eq!(out.tiles[0]["subtext"], "offline");
    assert!(next_text(&mut vscode, Duration::from_millis(300)).is_none());
}

#[test]
fn disconnect_makes_role_offline() {
    let fx = fixture();
    let mut chrome = connect_as(&fx, "chrome");
    wait_for(|| fx.hub.is_connected(Role::Chrome));
    chrome.close(None).unwrap();
    let _ = chrome.flush();
    drop(chrome);
    wait_for(|| !fx.hub.is_connected(Role::Chrome));
}

#[test]
fn most_recently_focused_vscode_window_gets_the_commands() {
    let fx = fixture();
    let mut a = connect_as(&fx, "vscode");
    let mut b = connect_as(&fx, "vscode");
    wait_for(|| fx.hub.is_connected(Role::Vscode));
    // b connected last, so it is active; focusing a flips that.
    a.send(Message::Text(json!({"type": "state", "state": {"focused": true, "workspace": "A"}}).to_string().into()))
        .unwrap();
    wait_for(|| fx.hub.snapshot(Role::Vscode).state["workspace"] == "A");
    assert!(fx.hub.send(Role::Vscode, json!({"type": "command", "id": "x", "command": "git.pull", "args": []}).to_string()));
    assert_eq!(next_text(&mut a, Duration::from_secs(3)).unwrap()["command"], "git.pull");
    assert!(next_text(&mut b, Duration::from_millis(300)).is_none());
}

/// Cross-language check: the real Node WebSocket client from the VS Code extension talks to this
/// server. Skipped when `node` is not on PATH.
#[test]
fn node_vscode_client_roundtrip() {
    let node = std::process::Command::new("node").arg("--version").output();
    if node.is_err() {
        eprintln!("node not on PATH; skipping");
        return;
    }
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../extensions/vscode/test/smoke-client.js");
    let fx = fixture();
    let port = fx.server.local_addr().port().to_string();
    let mut child = std::process::Command::new("node")
        .arg(&script)
        .arg(&port)
        .arg(TOKEN)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // Starting Node took more than 3 s on a fresh GitHub runner.
    wait_up_to(Duration::from_secs(30), || {
        fx.hub.snapshot(Role::Vscode).state["workspace"] == "smoke"
    });
    assert!(fx.hub.send(
        Role::Vscode,
        json!({"type": "command", "id": "n1", "command": "git.pull", "args": []}).to_string()
    ));
    let end = Instant::now() + Duration::from_secs(5);
    let mut ok = false;
    while Instant::now() < end && !ok {
        ok = fx
            .events
            .try_iter()
            .any(|e| matches!(e, HubEvent::CommandResult { id, ok: true, .. } if id == "n1"));
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(ok, "node client must answer the command");
}
