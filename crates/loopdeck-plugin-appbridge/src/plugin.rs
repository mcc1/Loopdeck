//! Loopdeck IPC client side: registers the bridge actions and pumps events both ways.

use std::io;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Message};

use crate::hub::{Hub, HubEvent, Role};
use crate::logic::{Core, ACTIONS};

#[derive(Debug, Deserialize)]
struct RpcMsg {
    method: Option<String>,
    #[serde(default)]
    params: Value,
    result: Option<Value>,
    error: Option<Value>,
}

fn tile_msg(params: &Value) -> Message {
    Message::Text(
        json!({"jsonrpc": "2.0", "method": "tile.update", "params": params})
            .to_string()
            .into(),
    )
}

/// Runs until the daemon asks for shutdown or the connection drops.
pub fn run(ws_url: &str, token: &str, hub: Arc<Hub>, events: Receiver<HubEvent>) -> Result<(), String> {
    let (mut ws, _) = connect(ws_url).map_err(|e| format!("connect to loopdeck-ipc failed: {e}"))?;
    if let MaybeTlsStream::Plain(tcp) = ws.get_ref() {
        let _ = tcp.set_nodelay(true);
        let _ = tcp.set_read_timeout(Some(Duration::from_millis(50)));
    }
    let register = json!({
        "jsonrpc": "2.0", "id": 1, "method": "plugin.register",
        "params": {
            "token": token, "protocol_version": "1.0",
            "actions": ACTIONS, "adjustments": []
        }
    });
    ws.send(Message::Text(register.to_string().into()))
        .map_err(|e| format!("send plugin.register: {e}"))?;
    loop {
        match ws.read() {
            Ok(Message::Text(txt)) => {
                let parsed: RpcMsg = serde_json::from_str(txt.as_ref()).map_err(|e| e.to_string())?;
                if parsed.error.is_some() || parsed.result.is_none() {
                    return Err("plugin.register rejected".to_owned());
                }
                break;
            }
            Ok(Message::Close(_)) => return Err("closed during register".to_owned()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
            Err(e) => return Err(e.to_string()),
        }
    }

    let mut core = Core::new();
    for role in [Role::Chrome, Role::Vscode] {
        for t in core.status_tiles(role, &hub.snapshot(role), true) {
            let _ = ws.send(tile_msg(&t));
        }
    }

    loop {
        // Bridge -> daemon.
        loop {
            match events.try_recv() {
                Ok(HubEvent::Changed(role)) => {
                    for t in core.on_changed(role, &hub.snapshot(role)) {
                        ws.send(tile_msg(&t)).map_err(|e| e.to_string())?;
                    }
                }
                Ok(HubEvent::CommandResult { id, ok, error, .. }) => {
                    if !ok {
                        eprintln!("command {id} failed: {}", error.as_deref().unwrap_or("?"));
                    }
                    for t in core.on_result(&id, ok, error.as_deref()) {
                        ws.send(tile_msg(&t)).map_err(|e| e.to_string())?;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }

        // Daemon -> bridge.
        match ws.read() {
            Ok(Message::Text(txt)) => {
                let Ok(rpc) = serde_json::from_str::<RpcMsg>(txt.as_ref()) else {
                    continue;
                };
                match rpc.method.as_deref() {
                    Some("action.trigger") => {
                        let action = rpc.params["action_id"].as_str().unwrap_or("");
                        let event = rpc.params["event"].as_str().unwrap_or("press");
                        let params = if rpc.params["params"].is_null() {
                            json!({})
                        } else {
                            rpc.params["params"].clone()
                        };
                        let out = core.on_trigger(action, &params, event, |r| hub.is_connected(r));
                        let mut tiles = out.tiles;
                        if let Some((role, text)) = out.send {
                            if !hub.send(role, text) {
                                // Client vanished between the check and the send.
                                tiles.extend(core.on_trigger(action, &params, event, |_| false).tiles);
                            }
                        }
                        for t in tiles {
                            ws.send(tile_msg(&t)).map_err(|e| e.to_string())?;
                        }
                    }
                    Some("tile.render") => {
                        let action = rpc.params["action_id"].as_str().unwrap_or("");
                        let params = if rpc.params["params"].is_null() {
                            json!({})
                        } else {
                            rpc.params["params"].clone()
                        };
                        for t in core.on_render(action, &params, &|r| hub.snapshot(r)) {
                            ws.send(tile_msg(&t)).map_err(|e| e.to_string())?;
                        }
                    }
                    Some("lifecycle.shutdown") => {
                        let _ = ws.close(None);
                        return Ok(());
                    }
                    _ => {}
                }
            }
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
}
