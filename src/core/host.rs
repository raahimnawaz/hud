//! Where commands run: this machine, or another one over SSH.
//!
//! SSH hosts are stored as an alias from ~/.ssh/config and nothing else: no
//! hostname, user or credential. ControlMaster multiplexing keeps a polling
//! console from paying a full handshake on every refresh.

use std::io::Read;
use std::process::{Command as Proc, Stdio};
use std::time::Duration;

use wait_timeout::ChildExt;

use crate::core::action::Completed;
use crate::core::platform::Platform;
use crate::core::portable;

#[derive(Clone, Debug)]
pub enum Host {
    Local,
    Ssh { alias: String, allow_power: bool },
}

impl Host {
    pub fn is_local(&self) -> bool {
        matches!(self, Host::Local)
    }

    pub fn alias(&self) -> &str {
        match self {
            Host::Local => "local",
            Host::Ssh { alias, .. } => alias,
        }
    }

    /// The local argv that runs `argv` on this host. ssh hands its command to
    /// the remote login shell, so every element is quoted.
    pub fn wrap(&self, argv: &[String]) -> Vec<String> {
        match self {
            Host::Local => argv.to_vec(),
            Host::Ssh { alias, .. } => {
                let remote = argv.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" ");
                let mut out: Vec<String> = vec!["ssh".into()];
                // ssh reads the account's ~/.ssh, not $HOME's. When hud runs
                // with another home (a stick, a test), point ssh at that one,
                // so hud's ssh never reads or writes the real ~/.ssh.
                let home = portable::home();
                let ssh_dir = home.join(".ssh");
                if portable::account_home().is_some_and(|a| a != home) && ssh_dir.join("config").exists() {
                    out.push("-F".into());
                    out.push(ssh_dir.join("config").to_string_lossy().into_owned());
                }
                for opt in [
                    "BatchMode=yes".to_string(),
                    "StrictHostKeyChecking=accept-new".to_string(),
                    "ConnectTimeout=5".to_string(),
                    "ControlMaster=auto".to_string(),
                    format!("ControlPath={}", portable::control_path()),
                    "ControlPersist=10m".to_string(),
                    "ServerAliveInterval=15".to_string(),
                    format!("UserKnownHostsFile={}", ssh_dir.join("known_hosts").display()),
                ] {
                    out.push("-o".into());
                    out.push(opt);
                }
                out.push(alias.clone());
                out.push("--".into());
                out.push(remote);
                out
            }
        }
    }

    pub fn run(&self, argv: &[String], timeout: Duration) -> Completed {
        if !self.is_local() {
            ensure_ssh_dir();
        }
        run_local(&self.wrap(argv), timeout)
    }

    /// Reach the host and read what it runs. Err says why it could not:
    /// ssh's own last line (refused, timed out, permission denied).
    pub fn probe(&self) -> Result<Platform, String> {
        let r = self.run(&["uname".into(), "-s".into()], Duration::from_secs(8));
        match r.code {
            0 => Ok(match r.stdout.trim() {
                "Darwin" => Platform::MacOS,
                s if s.starts_with("MINGW") || s.starts_with("MSYS") || s.starts_with("CYGWIN") => Platform::Windows,
                _ => Platform::Linux,
            }),
            127 => Err("ssh is not installed here".into()),
            // 255 is ssh's own failure: the host was never reached.
            255 => Err(last_line(&r.stderr).unwrap_or_else(|| "unreachable".into())),
            // hud's own timeout: connected or not, it never answered.
            _ if r.stderr.starts_with("timed out after") => Err(format!("no answer: {}", r.stderr.trim())),
            // Reached, but no uname: Windows' own OpenSSH, with cmd as the shell.
            _ => Ok(Platform::Windows),
        }
    }

    pub fn spawn(&self, argv: &[String]) {
        let argv = self.wrap(argv);
        if argv.is_empty() {
            return;
        }
        // Launch failure shows up as the app never turning RUNNING; there is
        // nothing useful to raise into the UI.
        let _ = Proc::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

fn last_line(s: &str) -> Option<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).last().map(String::from)
}

/// ssh wants its directory to exist for known_hosts and control sockets.
fn ensure_ssh_dir() {
    let d = portable::home().join(".ssh");
    if !d.exists() {
        let _ = std::fs::create_dir_all(&d);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
        }
    }
}

pub fn run_local(argv: &[String], timeout: Duration) -> Completed {
    if argv.is_empty() {
        return Completed::fail("empty command");
    }
    let mut child = match Proc::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return Completed {
                code: 127,
                stdout: String::new(),
                stderr: format!("{}: {}", argv[0], e),
            }
        }
    };
    // Read the pipes on their own threads so a chatty command cannot fill a
    // pipe buffer and deadlock against the wait below.
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let out_t = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = out.read_to_end(&mut s);
        s
    });
    let err_t = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = err.read_to_end(&mut s);
        s
    });
    let status = match child.wait_timeout(timeout) {
        Ok(Some(s)) => s.code().unwrap_or(1),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return Completed::fail(format!("timed out after {:.0}s", timeout.as_secs_f32()));
        }
    };
    Completed {
        code: status,
        stdout: String::from_utf8_lossy(&out_t.join().unwrap_or_default()).into_owned(),
        stderr: String::from_utf8_lossy(&err_t.join().unwrap_or_default()).into_owned(),
    }
}

pub fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_quotes_every_argument() {
        let h = Host::Ssh { alias: "rig".into(), allow_power: false };
        let w = h.wrap(&["echo".into(), "a b".into(), "it's".into()]);
        assert_eq!(w.last().unwrap(), "echo 'a b' 'it'\"'\"'s'");
        assert_eq!(w[w.len() - 3], "rig");
    }

    #[test]
    fn timeout_kills_the_child() {
        let r = run_local(&["sleep".into(), "5".into()], Duration::from_millis(200));
        assert!(!r.ok());
        assert!(r.stderr.contains("timed out"));
    }
}
