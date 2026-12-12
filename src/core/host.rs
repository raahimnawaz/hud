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
                // ssh goes by the account's ~/.ssh, not $HOME's. When hud runs
                // with another home (a stick, a test), point ssh at that
                // home's config and known_hosts. ssh's default key files
                // still come from the account's ~/.ssh unless that config
                // names others. With the account's own home, the user's own
                // ssh settings stand untouched.
                let home = portable::home();
                let ssh_dir = home.join(".ssh");
                let other_home = !home.as_os_str().is_empty() && portable::account_home().is_some_and(|a| !same_dir(&a, &home));
                let mut extra: Vec<String> = vec![];
                if other_home {
                    if ssh_dir.join("config").exists() {
                        out.push("-F".into());
                        out.push(ssh_dir.join("config").to_string_lossy().into_owned());
                    }
                    // Quoted: a home with a space would split the value.
                    extra.push(format!("UserKnownHostsFile=\"{}\"", ssh_dir.join("known_hosts").display()));
                }
                for opt in [
                    "BatchMode=yes".to_string(),
                    "StrictHostKeyChecking=accept-new".to_string(),
                    "ConnectTimeout=5".to_string(),
                    "ControlMaster=auto".to_string(),
                    format!("ControlPath=\"{}\"", portable::control_path()),
                    "ControlPersist=10m".to_string(),
                    "ServerAliveInterval=15".to_string(),
                ]
                .into_iter()
                .chain(extra)
                {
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
    /// Ok(None): reached, but what it runs could not be told.
    pub fn probe(&self) -> Result<Option<Platform>, String> {
        let r = self.run(&["uname".into(), "-s".into()], Duration::from_secs(8));
        // hud's own timeout: connected or not, it never answered.
        if r.stderr.starts_with("timed out after") {
            return Err(format!("no answer: {}", r.stderr.trim()));
        }
        classify(r.code, &r.stdout, &r.stderr)
    }

    pub fn spawn(&self, argv: &[String]) {
        let argv = self.wrap(argv);
        if argv.is_empty() {
            return;
        }
        // Launch failure shows up as the app never turning RUNNING; there is
        // nothing useful to raise into the UI.
        if let Ok(mut child) = Proc::new(&argv[0]).args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            // Reaped when it ends, so short-lived helpers leave no zombies.
            std::thread::spawn(move || child.wait());
        }
    }
}

/// What `ssh host uname -s` came back with.
fn classify(code: i32, stdout: &str, stderr: &str) -> Result<Option<Platform>, String> {
    // Spawning ssh itself failed: run_local reports it as "ssh: <error>".
    if code == 127 && stderr.starts_with("ssh:") {
        return Err("ssh is not installed here".into());
    }
    // 255 is ssh's own failure: the host was never reached.
    if code == 255 {
        return Err(last_line(stderr).unwrap_or_else(|| "unreachable".into()));
    }
    if code == 0 {
        // The last line: a login shell may print a greeting first.
        let answer = last_line(stdout).unwrap_or_default();
        return Ok(Some(match answer.as_str() {
            "Darwin" => Platform::MacOS,
            s if s.starts_with("MINGW") || s.starts_with("MSYS") || s.starts_with("CYGWIN") => Platform::Windows,
            "Linux" => Platform::Linux,
            _ => return Ok(None),
        }));
    }
    // Windows' own OpenSSH runs cmd or PowerShell, which has no uname.
    if stderr.contains("is not recognized") {
        return Ok(Some(Platform::Windows));
    }
    // Reached, but uname did not answer: a restricted shell, a bare system.
    Ok(None)
}

fn same_dir(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

fn last_line(s: &str) -> Option<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).last().map(String::from)
}

/// ssh wants its directory to exist for known_hosts and control sockets.
fn ensure_ssh_dir() {
    let home = portable::home();
    if home.as_os_str().is_empty() {
        return;
    }
    let d = home.join(".ssh");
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
    // A word starting with '=' is zsh's "path of this command" expansion.
    if !s.is_empty() && !s.starts_with('=') && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c)) {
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
    fn a_leading_equals_is_quoted_for_zsh() {
        assert_eq!(shell_quote("=hud-demo-build:"), "'=hud-demo-build:'");
        assert_eq!(shell_quote("BatchMode=yes"), "BatchMode=yes");
        let out = std::process::Command::new("zsh").arg("-c").arg(format!("printf %s {}", shell_quote("=nosuchcommand"))).output();
        if let Ok(o) = out {
            assert_eq!(String::from_utf8_lossy(&o.stdout), "=nosuchcommand", "{}", String::from_utf8_lossy(&o.stderr));
        }
    }

    #[test]
    fn with_the_accounts_own_home_ssh_keeps_its_own_known_hosts() {
        // The test process runs with the real $HOME.
        let w = Host::Ssh { alias: "rig".into(), allow_power: false }.wrap(&["true".into()]);
        assert!(!w.iter().any(|a| a.starts_with("UserKnownHostsFile")), "{w:?}");
        assert!(!w.iter().any(|a| a == "-F"), "{w:?}");
    }

    #[test]
    fn the_probe_reads_hosts_as_they_are() {
        use Platform::*;
        let ok = |out: &str| classify(0, out, "");
        assert_eq!(ok("Darwin\n"), Ok(Some(MacOS)));
        assert_eq!(ok("welcome to the lab\nDarwin\n"), Ok(Some(MacOS)), "shell rc noise before the answer");
        assert_eq!(ok("Linux\n"), Ok(Some(Linux)));
        assert_eq!(ok("MINGW64_NT-10.0\n"), Ok(Some(Windows)));
        assert_eq!(classify(1, "", "'uname' is not recognized as an internal or external command"), Ok(Some(Windows)));
        assert_eq!(classify(127, "", "zsh:1: command not found: uname"), Ok(None), "reached, platform unknown");
        assert_eq!(classify(1, "", "This account is restricted"), Ok(None), "a restricted shell is not Windows");
        assert!(classify(127, "", "ssh: No such file or directory").unwrap_err().contains("not installed"));
        assert!(classify(255, "", "ssh: connect to host x port 22: Connection refused").unwrap_err().contains("refused"));
    }

    #[test]
    fn timeout_kills_the_child() {
        let r = run_local(&["sleep".into(), "5".into()], Duration::from_millis(200));
        assert!(!r.ok());
        assert!(r.stderr.contains("timed out"));
    }
}
