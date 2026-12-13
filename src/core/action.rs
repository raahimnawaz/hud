//! Every side effect is an Action carrying a danger level and a target.
//!
//! Nothing calls a subprocess directly. Panels build Actions; the app decides
//! what confirmation an Action needs from its danger, and only then runs it.
//! `argv` is always a list: nothing here builds a shell string.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Danger {
    /// Reversible and cheap: launch an app, open an editor.
    Safe,
    /// Recoverable but disruptive: graceful quit, sleep, lock, log out.
    Caution,
    /// Loses unsaved work or ends the session: force-kill, restart, shut down.
    Destructive,
}

impl Danger {
    pub fn name(self) -> &'static str {
        match self {
            Danger::Safe => "SAFE",
            Danger::Caution => "CAUTION",
            Danger::Destructive => "DESTRUCTIVE",
        }
    }

    /// From an apps.yaml `danger:` value. Absent is SAFE; a value hud does
    /// not know, such as a typo, is CAUTION rather than SAFE.
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(str::to_ascii_lowercase).as_deref() {
            None | Some("safe") => Danger::Safe,
            Some("destructive") => Danger::Destructive,
            Some(_) => Danger::Caution,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerOp {
    Shutdown,
    Restart,
    Sleep,
    Lock,
    Logout,
}

#[derive(Clone, Debug)]
pub struct Action {
    pub title: String,
    pub argv: Vec<String>,
    pub danger: Danger,
    /// Spawn and forget rather than waiting for output (GUI app launches).
    pub detach: bool,
    /// Host power operation, checked against the target's allow_power in the
    /// runner so no caller can route around it.
    pub is_power: bool,
    /// Key into the target registry; None means this machine.
    pub target: Option<String>,
    /// Asked for by an agent through `hud mcp`, not by the owner's keys.
    pub agent: bool,
    /// For a DESTRUCTIVE action, what the owner types to confirm it, such as
    /// the name of the drive it erases; None types CONFIRM or the host alias.
    pub phrase: Option<String>,
}

impl Action {
    pub fn new(title: impl Into<String>, argv: &[&str], danger: Danger) -> Self {
        Action {
            title: title.into(),
            argv: argv.iter().map(|s| s.to_string()).collect(),
            danger,
            detach: false,
            is_power: false,
            target: None,
            agent: false,
            phrase: None,
        }
    }

    pub fn from_vec(title: impl Into<String>, argv: Vec<String>, danger: Danger) -> Self {
        Action { title: title.into(), argv, danger, detach: false, is_power: false, target: None, agent: false, phrase: None }
    }

    pub fn detached(mut self) -> Self {
        self.detach = true;
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct Completed {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Completed {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    pub fn fail(msg: impl Into<String>) -> Self {
        Completed { code: 1, stdout: String::new(), stderr: msg.into() }
    }
}

/// A palette entry.
#[derive(Clone, Debug)]
pub struct Command {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub action: Action,
    /// Extra words for the fuzzy matcher (repo paths, app ids).
    pub tags: Vec<String>,
}
