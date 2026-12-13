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
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::core::action::{Action, Command, Danger};
use crate::core::config::Config;
use crate::core::portable;

pub fn socket_path() -> PathBuf {
    portable::state_dir().join("hud.sock")
}

/// The tag on the few commands an agent may run unasked: reveal a project
/// in the file manager, launch an app, and apps.yaml actions their owner
/// marked `danger: safe`. Everything else is at least CAUTION for an agent:
/// engage opens a terminal and sources the project's own scripts, VS Code
/// can run tasks on open, and an unmarked apps.yaml action runs any argv.
pub const AGENT_SAFE: &str = "agent-safe";

/// A command tagged this is the owner's alone: an agent can neither list
/// nor ask for it, such as erasing a drive.
pub const OWNER_ONLY: &str = "owner-only";

/// The one command with this id, as an agent's action: marked as the
/// agent's, and raised to CAUTION unless it is tagged agent-safe. Two
/// commands with one id is an error, not a choice.
pub fn resolve(cmds: Vec<Command>, id: &str) -> Result<Action, String> {
    let mut hits = cmds.into_iter().filter(|c| c.id == id);
    let (Some(cmd), None) = (hits.next(), hits.next()) else {
        return Err(format!("hud offers no single action {id:?}; list_actions gives the ids"));
    };
    if cmd.tags.iter().any(|t| t == OWNER_ONLY) {
        return Err(format!("{id} is the owner's to run; agents can't ask for it"));
    }
    let mut action = cmd.action;
    action.agent = true;
    if !cmd.tags.iter().any(|t| t == AGENT_SAFE) {
        action.danger = action.danger.max(Danger::Caution);
    }
    Ok(action)
}

/// A stand-in for the audit log when the id named nothing hud offers.
pub fn unknown(id: &str) -> Action {
    let mut a = Action::from_vec(format!("unknown action {id}"), vec![], Danger::Safe);
    a.agent = true;
    a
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
    /// When it reached the window: its lapse clock starts here, not when
    /// it is shown, so a request queued behind another cannot outlive it.
    pub at: Instant,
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
            if tx.send(wrap(Request { id, reply, at: Instant::now() })).is_err() {
                return;
            }
            match answer.recv() {
                Ok(v) => v,
                Err(_) => return,
            }
        }
        // Logged by the window like any unknown id.
        None => {
            let (reply, answer) = std::sync::mpsc::channel();
            let _ = tx.send(wrap(Request { id: "(malformed request)".into(), reply, at: Instant::now() }));
            answer.recv().unwrap_or_else(|_| json!({ "outcome": "refused", "message": "expected {\"id\": \"<action id>\"}" }))
        }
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

#[cfg(test)]
mod owner_only_tests {
    use super::*;
    use crate::core::action::{Action, Command, Danger};

    #[test]
    fn owner_only_commands_cannot_be_resolved() {
        let cmd = Command {
            id: "drives.erase.BACKUP".into(),
            title: "Erase BACKUP".into(),
            subtitle: String::new(),
            action: Action::new("Erase BACKUP", &["true"], Danger::Destructive),
            tags: vec![OWNER_ONLY.into()],
        };
        let err = resolve(vec![cmd], "drives.erase.BACKUP").unwrap_err();
        assert!(err.contains("owner's"), "{err}");
    }
}
