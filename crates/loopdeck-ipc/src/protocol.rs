//! JSON-RPC 2.0 wire types and message builders for the Choice A plugin IPC protocol.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Generic incoming JSON-RPC 2.0 request/notification envelope from a plugin.
#[derive(Debug, Clone, Deserialize)]
pub struct IncomingRpc {
    #[serde(default)]
    pub jsonrpc: Option<String>,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// Parameters for `plugin.register`.
#[derive(Debug, Clone, Deserialize)]
pub struct RegisterParams {
    pub token: String,
    #[serde(default)]
    pub protocol_version: Option<String>,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub adjustments: Vec<String>,
}

/// Parameters for `tile.update` sent by a plugin when a tile should redraw.
#[derive(Debug, Clone, Deserialize)]
pub struct TileUpdatePayload {
    pub target_action_id: String,
    /// Targets only buttons whose `params` equal this object; absent updates every button.
    #[serde(default)]
    pub params: Option<Value>,
    pub text: Option<String>,
    pub subtext: Option<String>,
    pub fg_color: Option<String>,
    pub bg_color: Option<String>,
    pub accent_color: Option<String>,
    pub badge: Option<String>,
    pub image_base64: Option<String>,
    pub image_format: Option<String>,
}

/// Parameters for `adjustment.value` sent by a plugin to report encoder feedback.
#[derive(Debug, Clone, Deserialize)]
pub struct AdjustmentValuePayload {
    pub adjustment_id: String,
    /// Which `value_from` buttons this value is for; absent means every button of the adjustment.
    #[serde(default)]
    pub params: Option<Value>,
    pub display_value: String,
    pub normalized: Option<f32>,
}

/// Outgoing JSON-RPC 2.0 success response for `plugin.register`.
pub fn build_register_ok(id: Option<Value>, plugin_id: &str) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "result": {
            "ok": true,
            "plugin_id": plugin_id,
            "protocol_version": "1.0"
        }
    }))
    .unwrap_or_default()
}

/// Outgoing JSON-RPC 2.0 error response.
pub fn build_rpc_error(id: Option<Value>, code: i32, message: &str) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "error": {
            "code": code,
            "message": message
        }
    }))
    .unwrap_or_default()
}

/// Notification sent from daemon to plugin when a button bound to `action_id` is triggered.
pub fn build_action_trigger(action_id: &str, params: &Value, event: &str) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "method": "action.trigger",
        "params": {
            "action_id": action_id,
            "params": params,
            "event": event
        }
    }))
    .unwrap_or_default()
}

/// Notification sent from daemon to plugin when an encoder bound to `adjustment_id` turns.
pub fn build_adjustment_turn(adjustment_id: &str, params: &Value, delta: i32) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "method": "adjustment.turn",
        "params": {
            "adjustment_id": adjustment_id,
            "params": params,
            "delta": delta
        }
    }))
    .unwrap_or_default()
}

/// Notification sent from daemon to plugin requesting an updated tile for a newly visible slot.
pub fn build_tile_render(action_id: &str, params: &Value) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "method": "tile.render",
        "params": {
            "action_id": action_id,
            "params": params,
            "width": 90,
            "height": 90
        }
    }))
    .unwrap_or_default()
}

/// Notification broadcast to all connected plugins prior to daemon exit.
pub fn build_lifecycle_shutdown() -> String {
    serde_json::to_string(&RpcNotification {
        jsonrpc: "2.0",
        method: "lifecycle.shutdown",
        params: json!({}),
    })
    .unwrap_or_default()
}

#[derive(Serialize)]
struct RpcNotification {
    jsonrpc: &'static str,
    method: &'static str,
    params: Value,
}
