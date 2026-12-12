//! A live SSH host: a throwaway sshd on 127.0.0.1, run as this user with
//! its own keys, so hud's SSH path runs for real without touching the
//! machine's settings or the real ~/.ssh. Skipped where there is no sshd.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const SSHD: &str = "/usr/sbin/sshd";

struct Live {
    // Short path: macOS caps a socket path at 104 bytes and ssh's control
    // socket lives under the home.
    dir: tempfile::TempDir,
    sshd: Option<Child>,
}

impl Live {
    fn home(&self) -> PathBuf {
        self.dir.path().join("h")
    }

    fn start(extra_hud_config: &str) -> Option<Live> {
        if !Path::new(SSHD).exists() {
            eprintln!("no {SSHD}: skipped");
            return None;
        }
        let dir = tempfile::Builder::new().prefix("hs").tempdir_in("/tmp").unwrap();
        let d = dir.path();
        let home = d.join("h");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join(".config/hud")).unwrap();
        let keygen = |f: &Path| assert!(Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", ""]).arg("-f").arg(f).status().unwrap().success());
        keygen(&d.join("hostkey"));
        keygen(&home.join(".ssh/id_ed25519"));
        std::fs::copy(home.join(".ssh/id_ed25519.pub"), d.join("authorized_keys")).unwrap();
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        std::fs::write(
            d.join("sshd_config"),
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {0}/hostkey\nAuthorizedKeysFile {0}/authorized_keys\nPidFile {0}/sshd.pid\nStrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n",
                d.display()
            ),
        )
        .unwrap();
        let user = String::from_utf8(Command::new("whoami").output().unwrap().stdout).unwrap().trim().to_string();
        std::fs::write(
            home.join(".ssh/config"),
            format!("Host testbox\n  HostName 127.0.0.1\n  Port {port}\n  User {user}\n  IdentityFile {}\n  IdentitiesOnly yes\n", home.join(".ssh/id_ed25519").display()),
        )
        .unwrap();
        std::fs::write(home.join(".config/hud/config.toml"), format!("[projects]\nroots = []\n[hosts.testbox]\n{extra_hud_config}\n")).unwrap();
        let sshd = Command::new(SSHD).args(["-D", "-e", "-f"]).arg(d.join("sshd_config")).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let t = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(t.elapsed() < Duration::from_secs(5), "sshd never listened");
            std::thread::sleep(Duration::from_millis(30));
        }
        Some(Live { dir, sshd: Some(sshd) })
    }

    /// Take the host down as a shutdown would: the listener and every
    /// session it started, so the control master's connection drops too.
    fn stop(&mut self) {
        if let Some(mut c) = self.sshd.take() {
            fn tree(pid: u32, out: &mut Vec<u32>) {
                let kids = Command::new("pgrep").arg("-P").arg(pid.to_string()).output().unwrap();
                for k in String::from_utf8_lossy(&kids.stdout).split_whitespace().filter_map(|p| p.parse().ok()) {
                    tree(k, out);
                }
                out.push(pid);
            }
            let mut pids = vec![];
            tree(c.id(), &mut pids);
            let _ = Command::new("kill").args(pids.iter().map(u32::to_string)).status();
            let _ = c.wait();
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    fn hud(&self, args: &[&str]) -> (i32, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_hud"))
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", self.home())
            .env("TERM", "xterm-256color")
            .output()
            .unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    fn testbox(&self) -> Value {
        let (code, out, err) = self.hud(&["machines", "--json"]);
        assert_eq!(code, 0, "{err}");
        let v: Value = serde_json::from_str(&out).unwrap();
        v["machines"].as_array().unwrap().iter().find(|m| m["name"] == "testbox").cloned().unwrap_or_else(|| panic!("no testbox in {v}"))
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop();
    }
}

#[test]
fn a_configured_host_is_reached_over_ssh_and_its_platform_read() {
    let Some(live) = Live::start("") else { return };
    let m = live.testbox();
    assert_eq!(m["online"], true, "{m}");
    assert_eq!(m["source"], "hud");
    assert_eq!(m["platform"], if cfg!(target_os = "macos") { "macos" } else { "linux" }, "{m}");
}

#[test]
fn ssh_writes_only_inside_huds_home_and_keeps_a_control_master() {
    let Some(live) = Live::start("") else { return };
    assert_eq!(live.testbox()["online"], true);
    let ssh = live.home().join(".ssh");
    assert!(ssh.join("known_hosts").exists(), "the host key went somewhere else");
    let sockets: Vec<_> = std::fs::read_dir(&ssh).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("cm-")).collect();
    assert_eq!(sockets.len(), 1, "no control master socket under {}", ssh.display());
    // Warm: the next probe rides the master, no new handshake.
    let t = Instant::now();
    assert_eq!(live.testbox()["online"], true);
    assert!(t.elapsed() < Duration::from_secs(2), "warm probe took {:?}", t.elapsed());
}

#[test]
fn a_host_that_goes_down_reads_offline_without_an_error() {
    let Some(mut live) = Live::start("") else { return };
    assert_eq!(live.testbox()["online"], true);
    live.stop();
    let t = Instant::now();
    let m = live.testbox();
    assert_eq!(m["online"], false, "{m}");
    assert!(m["detail"].as_str().is_some_and(|d| !d.is_empty()), "say why: {m}");
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
}

#[test]
fn the_console_shows_the_remote_host_and_its_platform() {
    let Some(live) = Live::start("") else { return };
    let (code, screen, err) = live.hud(&["--snapshot", "140x45", "--wait", "2"]);
    assert_eq!(code, 0, "{err}");
    let line = screen.lines().find(|l| l.contains("testbox")).unwrap_or_else(|| panic!("no testbox:\n{screen}"));
    assert!(line.contains("●"), "online dot: {line}");
    assert!(line.contains(if cfg!(target_os = "macos") { "macos" } else { "linux" }), "{line}");
}

#[test]
fn an_online_host_offers_power_actions_that_stay_gated() {
    let Some(live) = Live::start("") else { return };
    let (_, out, _) = live.hud(&["actions", "--json"]);
    let v: Value = serde_json::from_str(&out).unwrap();
    let a = v["actions"].as_array().unwrap().iter().find(|a| a["id"] == "power.Restart.testbox").cloned().unwrap_or_else(|| panic!("no remote restart in {v}"));
    assert_eq!(a["danger"], "DESTRUCTIVE");
    assert_eq!(a["target"], "testbox");
}
