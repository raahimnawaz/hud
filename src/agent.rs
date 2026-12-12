//! Agent actions: the path from `hud mcp`'s run_action to the owner.
//!
//! The open hud window listens on a socket only its user can open
//! (`<state dir>/hud.sock`, mode 0600). `hud mcp` sends one line, the id of
//! an action hud offers, and waits for one line back with the outcome. The
//! window looks the id up in its own list and runs its own copy of the
//! action, so nothing sent over the socket can name a command. Whether the
//! owner is asked is the window's decision too.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::Duration;

use serde_json::{json, Value};

use crate::core::action::{Action, Danger};
use crate::core::config::Config;
use crate::core::portable;

pub fn socket_path() -> PathBuf {
    portable::state_dir().join("hud.sock")
}

/// Whether an agent's action waits for the owner: CAUTION and DESTRUCTIVE
/// always do, SAFE ones only under `[agent] approval = "all"`.
pub fn needs_owner(action: &Action, cfg: &Config) -> bool {
    action.danger != Danger::Safe || cfg.agent_approve_all
}

/// One request from an agent, handed to the window's event loop. Dropping
/// `reply` unanswered tells the agent the window closed.
pub struct Request {
    pub id: String,
    pub reply: Sender<Value>,
}

/// Removes the socket when the window exits.
pub struct Listening(PathBuf);

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Start answering agents. None when another hud window already does, or
/// the socket cannot be made; hud then works as before, without agents.
pub fn listen<M: Send + 'static>(tx: Sender<M>, wrap: fn(Request) -> M) -> Option<Listening> {
    let path = socket_path();
    let dir = path.parent()?;
    std::fs::create_dir_all(dir).ok()?;
    // hud's own state: the audit log and this socket. Nobody else's to read.
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return None;
        }
        std::fs::remove_file(&path).ok()?;
    }
    let listener = UnixListener::bind(&path).ok()?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).ok()?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || answer(stream, tx, wrap));
        }
    });
    Some(Listening(path))
}

fn answer<M>(stream: UnixStream, tx: Sender<M>, wrap: fn(Request) -> M) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new((&stream).take(4096)).read_line(&mut line).is_err() {
        return;
    }
    let reply = match serde_json::from_str::<Value>(&line).ok().and_then(|v| v.get("id").and_then(Value::as_str).map(String::from)) {
        Some(id) => {
            let (reply, answer) = std::sync::mpsc::channel();
            if tx.send(wrap(Request { id, reply })).is_err() {
                return;
            }
            match answer.recv() {
                Ok(v) => v,
                Err(_) => return,
            }
        }
        None => json!({ "outcome": "refused", "message": "expected {\"id\": \"<action id>\"}" }),
    };
    let mut w = &stream;
    let _ = writeln!(w, "{reply}");
}

pub enum Asked {
    Answered(Value),
    NoWindow,
    /// The window took the request and closed before answering.
    Closed,
}

/// Hand an action id to the open window and wait for its outcome.
pub fn ask_window(id: &str, cfg: &Config) -> Asked {
    let Ok(stream) = UnixStream::connect(socket_path()) else {
        return Asked::NoWindow;
    };
    // The window decides the timeout; this only stops a hung window
    // holding the agent forever.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(cfg.agent_timeout + 30)));
    let mut w = &stream;
    if writeln!(w, "{}", json!({ "id": id })).is_err() {
        return Asked::Closed;
    }
    let mut line = String::new();
    match BufReader::new((&stream).take(1 << 20)).read_line(&mut line) {
        Ok(n) if n > 0 => serde_json::from_str(&line).map(Asked::Answered).unwrap_or(Asked::Closed),
        _ => Asked::Closed,
    }
}
