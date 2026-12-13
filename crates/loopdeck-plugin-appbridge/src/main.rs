//! Loopdeck plugin `appbridge`: Chrome and VS Code command/status bridge.

use std::net::{Ipv4Addr, SocketAddr};
use std::process::ExitCode;
use std::sync::mpsc;
use std::sync::Arc;

use appbridge::hub::Hub;
use appbridge::server::BridgeServer;
use appbridge::{plugin, token, DEFAULT_PORT};

fn parse_port() -> Result<u16, String> {
    let mut port = std::env::var("LOOPDECK_APPBRIDGE_PORT").ok();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--port" {
            port = args.next();
        } else if let Some(v) = a.strip_prefix("--port=") {
            port = Some(v.to_owned());
        }
    }
    match port {
        None => Ok(DEFAULT_PORT),
        Some(p) => p.trim().parse::<u16>().map_err(|e| format!("bad port '{p}': {e}")),
    }
}

fn main() -> ExitCode {
    let (Ok(ws_url), Ok(daemon_token)) = (
        std::env::var("LOOPDECK_WS_URL"),
        std::env::var("LOOPDECK_TOKEN"),
    ) else {
        eprintln!("appbridge: LOOPDECK_WS_URL / LOOPDECK_TOKEN missing (run it through loopdeck-daemon)");
        return ExitCode::from(2);
    };
    let port = match parse_port() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("appbridge: {e}");
            return ExitCode::from(2);
        }
    };
    let token_path = token::default_token_path();
    let bridge_token = match token::load_or_create(&token_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("appbridge: cannot read or create {}: {e}", token_path.display());
            return ExitCode::from(1);
        }
    };

    let (tx, rx) = mpsc::channel();
    let hub = Arc::new(Hub::new(bridge_token, tx));
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let server = match BridgeServer::start(addr, Arc::clone(&hub)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("appbridge: cannot bind {addr}: {e}");
            return ExitCode::from(1);
        }
    };
    eprintln!(
        "appbridge: listening on ws://{}{} (token file {})",
        server.local_addr(),
        appbridge::server::BRIDGE_PATH,
        token_path.display()
    );

    let result = plugin::run(&ws_url, &daemon_token, hub, rx);
    drop(server);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("appbridge: {e}");
            ExitCode::from(1)
        }
    }
}
