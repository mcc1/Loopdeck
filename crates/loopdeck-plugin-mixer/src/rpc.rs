//! Minimal blocking JSON-RPC 2.0 / WebSocket client for the Choice A plugin protocol.
//! (Same small loop as the clock plugin; each plugin keeps its own copy on purpose.)

use std::io;
use std::net::TcpStream;
use std::time::Duration;

use serde_json::{json, Value};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Message, WebSocket};

/// A daemon -> plugin notification this plugin cares about.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    Trigger {
        action: String,
        params: Value,
        event: String,
    },
    Turn {
        adjustment: String,
        params: Value,
        delta: i32,
    },
    Render {
        action: String,
        params: Value,
    },
    Shutdown,
}

/// Parses one text frame; `None` for anything this plugin ignores.
pub fn parse_inbound(text: &str) -> Option<Inbound> {
    let v: Value = serde_json::from_str(text).ok()?;
    let p = &v["params"];
    let s = |key: &str| p[key].as_str().unwrap_or("").to_owned();
    match v["method"].as_str()? {
        "action.trigger" => Some(Inbound::Trigger {
            action: s("action_id"),
            params: p["params"].clone(),
            event: p["event"].as_str().unwrap_or("press").to_owned(),
        }),
        "adjustment.turn" => Some(Inbound::Turn {
            adjustment: s("adjustment_id"),
            params: p["params"].clone(),
            delta: p["delta"].as_i64().unwrap_or(0).clamp(-1000, 1000) as i32,
        }),
        "tile.render" => Some(Inbound::Render {
            action: s("action_id"),
            params: p["params"].clone(),
        }),
        "lifecycle.shutdown" => Some(Inbound::Shutdown),
        _ => None,
    }
}

pub enum Poll {
    Msg(Inbound),
    Idle,
    Closed,
}

pub struct Client {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)
}

impl Client {
    /// Connects using `LOOPDECK_WS_URL` / `LOOPDECK_TOKEN` and registers the given ids.
    pub fn connect(actions: &[&str], adjustments: &[&str]) -> Option<Client> {
        let url = std::env::var("LOOPDECK_WS_URL").ok()?;
        let token = std::env::var("LOOPDECK_TOKEN").ok()?;
        let (mut ws, _) = connect(&url).ok()?;
        if let MaybeTlsStream::Plain(tcp) = ws.get_ref() {
            let _ = tcp.set_nodelay(true);
            let _ = tcp.set_read_timeout(Some(Duration::from_millis(50)));
        }
        let register = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "plugin.register",
            "params": {
                "token": token,
                "protocol_version": "1.0",
                "actions": actions,
                "adjustments": adjustments,
            }
        })
        .to_string();
        ws.send(Message::Text(register.into())).ok()?;
        let reply = loop {
            match ws.read() {
                Ok(Message::Text(t)) => break t,
                Ok(Message::Close(_)) => return None,
                Ok(_) => {}
                Err(tungstenite::Error::Io(ref e)) if is_timeout(e) => {}
                Err(_) => return None,
            }
        };
        let parsed: Value = serde_json::from_str(reply.as_ref()).ok()?;
        if parsed.get("error").is_some() || parsed.get("result").is_none() {
            return None;
        }
        Some(Client { ws })
    }

    pub fn send(&mut self, msg: &Value) -> bool {
        self.ws.send(Message::Text(msg.to_string().into())).is_ok()
    }

    /// Waits up to ~50 ms for one inbound message.
    pub fn poll(&mut self) -> Poll {
        match self.ws.read() {
            Ok(Message::Text(t)) => match parse_inbound(t.as_ref()) {
                Some(m) => Poll::Msg(m),
                None => Poll::Idle,
            },
            Ok(Message::Ping(p)) => {
                let _ = self.ws.send(Message::Pong(p));
                Poll::Idle
            }
            Ok(Message::Close(_)) => Poll::Closed,
            Ok(_) => Poll::Idle,
            Err(tungstenite::Error::Io(ref e)) if is_timeout(e) => Poll::Idle,
            Err(_) => Poll::Closed,
        }
    }

    pub fn close(&mut self) {
        let _ = self.ws.close(None);
    }
}

/// Visual content of a tile; `None` fields leave the profile's own value untouched.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tile {
    pub text: Option<String>,
    pub subtext: Option<String>,
    pub bg: Option<&'static str>,
    pub accent: Option<&'static str>,
    pub badge: Option<String>,
    pub png_base64: Option<String>,
}

/// `tile.update` for `action`; `params` is echoed (unless null) so only the matching button changes.
pub fn tile_update_msg(action: &str, params: &Value, tile: &Tile) -> Value {
    let mut p = json!({"target_action_id": action});
    if !params.is_null() {
        p["params"] = params.clone();
    }
    if let Some(v) = &tile.text {
        p["text"] = json!(v);
    }
    if let Some(v) = &tile.subtext {
        p["subtext"] = json!(v);
    }
    if let Some(v) = &tile.badge {
        p["badge"] = json!(v);
    }
    if let Some(bg) = tile.bg {
        p["bg_color"] = json!(bg);
    }
    if let Some(accent) = tile.accent {
        p["accent_color"] = json!(accent);
    }
    if let Some(b64) = &tile.png_base64 {
        p["image_base64"] = json!(b64);
        p["image_format"] = json!("png");
    }
    json!({"jsonrpc": "2.0", "method": "tile.update", "params": p})
}

/// `adjustment.value` notification.
pub fn adjustment_value_msg(adjustment: &str, params: &Value, display: &str, normalized: Option<f32>) -> Value {
    let mut p = json!({"adjustment_id": adjustment, "display_value": display});
    if !params.is_null() {
        p["params"] = params.clone();
    }
    if let Some(n) = normalized {
        p["normalized"] = json!(n);
    }
    json!({"jsonrpc": "2.0", "method": "adjustment.value", "params": p})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_daemon_notifications() {
        let t = r#"{"jsonrpc":"2.0","method":"action.trigger","params":{"action_id":"window","params":{"index":2},"event":"long_press"}}"#;
        assert_eq!(
            parse_inbound(t),
            Some(Inbound::Trigger {
                action: "window".into(),
                params: json!({"index": 2}),
                event: "long_press".into()
            })
        );
        let t = r#"{"method":"adjustment.turn","params":{"adjustment_id":"x","params":null,"delta":-3}}"#;
        assert_eq!(
            parse_inbound(t),
            Some(Inbound::Turn { adjustment: "x".into(), params: Value::Null, delta: -3 })
        );
        let t = r#"{"method":"tile.render","params":{"action_id":"a","params":{"index":0},"width":90,"height":90}}"#;
        assert!(matches!(parse_inbound(t), Some(Inbound::Render { .. })));
        assert_eq!(parse_inbound(r#"{"method":"lifecycle.shutdown","params":{}}"#), Some(Inbound::Shutdown));
        assert_eq!(parse_inbound(r#"{"method":"nope"}"#), None);
        assert_eq!(parse_inbound("not json"), None);
    }

    #[test]
    fn tile_update_echoes_params_and_image() {
        let tile = Tile {
            text: Some("t".into()),
            png_base64: Some("AAAA".into()),
            accent: Some("#fff"),
            ..Tile::default()
        };
        let m = tile_update_msg("window", &json!({"index": 1}), &tile);
        assert_eq!(m["params"]["params"], json!({"index": 1}));
        assert_eq!(m["params"]["image_format"], "png");
        assert_eq!(m["params"]["accent_color"], "#fff");
        let m = tile_update_msg("window", &Value::Null, &Tile::default());
        assert!(m["params"].get("params").is_none());
        assert!(m["params"].get("image_base64").is_none());
        assert!(m["params"].get("text").is_none());
    }

    #[test]
    fn adjustment_value_shape() {
        let m = adjustment_value_msg("master_volume", &Value::Null, "45%", Some(0.45));
        assert_eq!(m["params"]["display_value"], "45%");
        assert!(m["params"].get("params").is_none());
    }
}
