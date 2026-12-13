//! Registry of connected bridge clients (Chrome / VS Code) with routing by role.

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::sync::Mutex;

use serde_json::Value;

/// Which application a bridge client speaks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Chrome,
    Vscode,
}

impl Role {
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "chrome" => Some(Role::Chrome),
            "vscode" => Some(Role::Vscode),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Chrome => "chrome",
            Role::Vscode => "vscode",
        }
    }
}

/// Notifications from the server threads to the plugin main loop.
#[derive(Debug, Clone, PartialEq)]
pub enum HubEvent {
    /// Connection set or reported state of `role` changed; re-read [`Hub::snapshot`].
    Changed(Role),
    /// A client answered a command.
    CommandResult {
        role: Role,
        id: String,
        ok: bool,
        error: Option<String>,
    },
}

/// Current view of one role: whether a client is connected and its last pushed state.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub connected: bool,
    pub state: Value,
}

struct Client {
    conn_id: u64,
    /// Highest rank is the active client (newest connection or most recently focused window).
    rank: u64,
    tx: Sender<String>,
    state: Value,
}

struct Inner {
    clients: HashMap<Role, Vec<Client>>,
    next_rank: u64,
    next_conn: u64,
}

pub struct Hub {
    token: String,
    inner: Mutex<Inner>,
    events: Mutex<Sender<HubEvent>>,
}

impl Hub {
    pub fn new(token: String, events: Sender<HubEvent>) -> Hub {
        Hub {
            token,
            inner: Mutex::new(Inner {
                clients: HashMap::new(),
                next_rank: 1,
                next_conn: 1,
            }),
            events: Mutex::new(events),
        }
    }

    fn emit(&self, ev: HubEvent) {
        if let Ok(tx) = self.events.lock() {
            let _ = tx.send(ev);
        }
    }

    /// Constant-time token comparison.
    pub fn token_ok(&self, candidate: &str) -> bool {
        let a = self.token.as_bytes();
        let b = candidate.as_bytes();
        let mut diff = a.len() ^ b.len();
        for i in 0..a.len().max(b.len()) {
            let x = a.get(i).copied().unwrap_or(0);
            let y = b.get(i).copied().unwrap_or(0);
            diff |= (x ^ y) as usize;
        }
        diff == 0
    }

    /// Adds an authenticated client; the newest connection becomes the active one.
    pub fn register(&self, role: Role, tx: Sender<String>) -> u64 {
        let conn_id = {
            let mut g = self.inner.lock().expect("hub lock");
            let conn_id = g.next_conn;
            g.next_conn += 1;
            let rank = g.next_rank;
            g.next_rank += 1;
            g.clients.entry(role).or_default().push(Client {
                conn_id,
                rank,
                tx,
                state: Value::Null,
            });
            conn_id
        };
        self.emit(HubEvent::Changed(role));
        conn_id
    }

    pub fn unregister(&self, role: Role, conn_id: u64) {
        {
            let mut g = self.inner.lock().expect("hub lock");
            if let Some(list) = g.clients.get_mut(&role) {
                list.retain(|c| c.conn_id != conn_id);
            }
        }
        self.emit(HubEvent::Changed(role));
    }

    /// Stores a client's state. `focused: true` makes this client the routing target.
    pub fn update_state(&self, role: Role, conn_id: u64, state: Value) {
        {
            let mut g = self.inner.lock().expect("hub lock");
            let focused = state.get("focused").and_then(Value::as_bool) == Some(true);
            let new_rank = g.next_rank;
            if focused {
                g.next_rank += 1;
            }
            if let Some(c) = g
                .clients
                .get_mut(&role)
                .and_then(|l| l.iter_mut().find(|c| c.conn_id == conn_id))
            {
                c.state = state;
                if focused {
                    c.rank = new_rank;
                }
            }
        }
        self.emit(HubEvent::Changed(role));
    }

    pub fn report_result(&self, role: Role, id: String, ok: bool, error: Option<String>) {
        self.emit(HubEvent::CommandResult { role, id, ok, error });
    }

    pub fn snapshot(&self, role: Role) -> Snapshot {
        let g = self.inner.lock().expect("hub lock");
        match g
            .clients
            .get(&role)
            .and_then(|l| l.iter().max_by_key(|c| c.rank))
        {
            Some(c) => Snapshot {
                connected: true,
                state: c.state.clone(),
            },
            None => Snapshot {
                connected: false,
                state: Value::Null,
            },
        }
    }

    pub fn is_connected(&self, role: Role) -> bool {
        self.snapshot(role).connected
    }

    /// Sends `text` to the active client of `role` only. False when none is connected.
    pub fn send(&self, role: Role, text: String) -> bool {
        let g = self.inner.lock().expect("hub lock");
        g.clients
            .get(&role)
            .and_then(|l| l.iter().max_by_key(|c| c.rank))
            .is_some_and(|c| c.tx.send(text).is_ok())
    }
}
