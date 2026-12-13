//! Choice A local WebSocket JSON-RPC 2.0 plugin server and child supervisor.

pub mod manifest;
pub mod protocol;
pub mod server;

use thiserror::Error;

pub use manifest::{
    discover_plugins, plan_reconcile, unknown_capabilities, DiscoveredPlugin, PluginManifest,
    ReconcilePlan, KNOWN_CAPABILITIES,
};
pub use server::{PluginEvent, PluginManager, PluginTileUpdate};

/// Errors returned by the local IPC server and manifest loader.
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("non-loopback IPC bind rejected: {0}")]
    NonLoopbackAddr(String),

    #[error("invalid IPC configuration: {0}")]
    Validation(String),
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
    use base64::Engine;
    use serde_json::{json, Value};
    use tungstenite::{connect, Message};

    use super::*;

    fn recv_event_matching<F>(mgr: &PluginManager, mut pred: F) -> PluginEvent
    where
        F: FnMut(&PluginEvent) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some(ev) = mgr.try_recv_event() {
                if pred(&ev) {
                    return ev;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for expected PluginEvent");
    }

    #[test]
    fn websocket_ipc_auth_tile_action_and_shutdown() {
        let empty_dir = std::env::temp_dir().join("loopdeck_ipc_test_empty_plugins");
        let _ = std::fs::create_dir_all(&empty_dir);
        let mgr = PluginManager::start("127.0.0.1:0", &empty_dir).expect("start IPC server");
        mgr.register_test_token("demo", "secret-token-123");

        // 1. Invalid token must be rejected with an RPC error / close.
        let (mut bad_ws, _) = connect(mgr.ws_url()).expect("connect bad client");
        bad_ws
            .send(Message::Text(
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "plugin.register",
                    "params": {
                        "token": "wrong-token",
                        "actions": ["clock"],
                        "adjustments": []
                    }
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        let bad_resp = bad_ws.read().expect("read error response");
        let bad_json: Value = serde_json::from_str(bad_resp.to_text().unwrap()).unwrap();
        assert!(bad_json.get("error").is_some());
        let _ = bad_ws.close(None);

        // 2. Valid token succeeds and emits Connected.
        let (mut ws, _) = connect(mgr.ws_url()).expect("connect valid client");
        ws.send(Message::Text(
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "plugin.register",
                "params": {
                    "token": "secret-token-123",
                    "protocol_version": "1.0",
                    "actions": ["clock"],
                    "adjustments": ["dial"]
                }
            })
            .to_string()
            .into(),
        ))
        .unwrap();

        let ok_msg = ws.read().expect("register ack");
        let ok_json: Value = serde_json::from_str(ok_msg.to_text().unwrap()).unwrap();
        assert_eq!(ok_json["result"]["ok"], json!(true));
        assert_eq!(ok_json["result"]["plugin_id"], json!("demo"));

        match recv_event_matching(&mgr, |ev| matches!(ev, PluginEvent::Connected { .. })) {
            PluginEvent::Connected {
                plugin_id,
                actions,
                adjustments,
            } => {
                assert_eq!(plugin_id, "demo");
                assert_eq!(actions, vec!["clock"]);
                assert_eq!(adjustments, vec!["dial"]);
            }
            _ => unreachable!(),
        }

        // 3. `tile.update` with text + colors + base64 bytes emits TileUpdate.
        let raw_png_stub = b"\x89PNG\r\n\x1a\nfake";
        ws.send(Message::Text(
            json!({
                "jsonrpc": "2.0",
                "method": "tile.update",
                "params": {
                    "target_action_id": "clock",
                    "text": "12:34:56",
                    "subtext": "Thu",
                    "fg_color": "#FFFFFF",
                    "bg_color": "#112233",
                    "accent_color": "#38BDF8",
                    "badge": "LIVE",
                    "image_base64": BASE64_STANDARD.encode(raw_png_stub),
                    "image_format": "png"
                }
            })
            .to_string()
            .into(),
        ))
        .unwrap();

        match recv_event_matching(&mgr, |ev| matches!(ev, PluginEvent::TileUpdate(_))) {
            PluginEvent::TileUpdate(tile) => {
                assert_eq!(tile.plugin_id, "demo");
                assert_eq!(tile.action_id, "clock");
                assert_eq!(tile.text.as_deref(), Some("12:34:56"));
                assert_eq!(tile.accent_color.as_deref(), Some("#38BDF8"));
                assert_eq!(tile.icon_bytes.as_deref(), Some(raw_png_stub.as_slice()));
            }
            _ => unreachable!(),
        }

        // 4. `invoke_action` delivers `action.trigger` to client.
        mgr.invoke_action("demo", "clock", &json!({"mode": "24h"}), "press");
        let trigger_msg = ws.read().expect("read action.trigger");
        let trigger_json: Value = serde_json::from_str(trigger_msg.to_text().unwrap()).unwrap();
        assert_eq!(trigger_json["method"], json!("action.trigger"));
        assert_eq!(trigger_json["params"]["action_id"], json!("clock"));
        assert_eq!(trigger_json["params"]["event"], json!("press"));
        assert_eq!(trigger_json["params"]["params"]["mode"], json!("24h"));

        // 5. `shutdown` delivers `lifecycle.shutdown` to client.
        mgr.shutdown();
        let shut_msg = ws.read().expect("read lifecycle.shutdown");
        let shut_json: Value = serde_json::from_str(shut_msg.to_text().unwrap()).unwrap();
        assert_eq!(shut_json["method"], json!("lifecycle.shutdown"));

        let _ = std::fs::remove_dir_all(Path::new(&empty_dir));
    }
}
