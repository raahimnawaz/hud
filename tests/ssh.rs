//! A live SSH host: a throwaway sshd on 127.0.0.1, run as this user with
//! its own keys, so hud's SSH path runs for real without touching the
//! machine's settings or the real ~/.ssh. Skipped where there is no sshd.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn sshd() -> Option<&'static str> {
    ["/usr/sbin/sshd", "/usr/bin/sshd", "/usr/local/sbin/sshd"].into_iter().find(|p| Path::new(p).exists())
}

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
        Live::start_in("hs", extra_hud_config)
    }

    fn start_in(prefix: &str, extra_hud_config: &str) -> Option<Live> {
        let Some(sshd) = sshd() else {
            eprintln!("SKIPPED: no sshd on this machine, so nothing here ran");
            return None;
        };
        let dir = tempfile::Builder::new().prefix(prefix).tempdir_in("/tmp").unwrap();
        let d = dir.path();
        let home = d.join("h");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join(".config/hud")).unwrap();
        // The remote side's own tmux server, kept apart from the owner's.
        std::fs::create_dir_all(d.join("t")).unwrap();
        std::fs::create_dir_all(d.join("rt")).unwrap();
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
                "Port {port}\nListenAddress 127.0.0.1\nHostKey \"{0}/hostkey\"\nAuthorizedKeysFile \"{0}/authorized_keys\"\nPidFile \"{0}/sshd.pid\"\nStrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nSetEnv \"TMUX_TMPDIR={0}/rt\" \"PATH={1}\"\n",
                d.display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .unwrap();
        let user = String::from_utf8(Command::new("whoami").output().unwrap().stdout).unwrap().trim().to_string();
        std::fs::write(
            home.join(".ssh/config"),
            format!("Host testbox\n  HostName 127.0.0.1\n  Port {port}\n  User {user}\n  IdentityFile \"{}\"\n  IdentitiesOnly yes\n", home.join(".ssh/id_ed25519").display()),
        )
        .unwrap();
        std::fs::write(home.join(".config/hud/config.toml"), format!("[projects]\nroots = []\n[hosts.testbox]\n{extra_hud_config}\n")).unwrap();
        let log_path = d.join("sshd.log");
        let log = std::fs::File::create(&log_path).unwrap();
        let child = Command::new(sshd).args(["-D", "-e", "-f"]).arg(d.join("sshd_config")).stdout(Stdio::null()).stderr(log).spawn().unwrap();
        // Owned before waiting, so a failed start still stops it.
        let live = Live { dir, sshd: Some(child) };
        let t = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            if t.elapsed() > Duration::from_secs(5) {
                panic!("sshd never listened: {}", std::fs::read_to_string(&log_path).unwrap_or_default());
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        Some(live)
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
            .env("TMUX_TMPDIR", self.dir.path().join("t"))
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
        // $TMUX would win over TMUX_TMPDIR and name the owner's server.
        for t in ["t", "rt"] {
            let _ = Command::new("tmux").arg("kill-server").env_remove("TMUX").env("TMUX_TMPDIR", self.dir.path().join(t)).output();
        }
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

#[test]
fn a_home_with_a_space_in_its_path_still_works() {
    let Some(live) = Live::start_in("h s", "") else { return };
    let m = live.testbox();
    assert_eq!(m["online"], true, "{m}");
    assert!(live.home().join(".ssh/known_hosts").exists());
}

#[test]
fn a_local_agent_action_does_not_wait_on_ssh_probes() {
    let Some(live) = Live::start("") else { return };
    let home = live.home();
    // A second host that never answers: TEST-NET, nothing is there.
    let mut cfg = std::fs::read_to_string(home.join(".ssh/config")).unwrap();
    cfg.push_str("Host deadhost\n  HostName 192.0.2.1\n");
    std::fs::write(home.join(".ssh/config"), cfg).unwrap();
    let toml = home.join(".config/hud/config.toml");
    let t = std::fs::read_to_string(&toml).unwrap();
    std::fs::write(&toml, format!("{t}[hosts.deadhost]\n")).unwrap();
    let marker = live.dir.path().join("touched");
    std::fs::write(home.join(".config/hud/apps.yaml"), format!("- id: probe\n  name: PROBE\n  detect: {{always: true}}\n  actions:\n    - {{key: s, title: touch, danger: safe, exec: [touch, {}]}}\n", marker.display())).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_hud"))
        .arg("mcp")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    use std::io::{BufRead, BufReader, Write};
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"t","version":"0"}}}}}}"#).unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    lines.next().unwrap().unwrap();
    let t = Instant::now();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"run_action","arguments":{{"id":"systems.probe.s"}}}}}}"#).unwrap();
    let reply: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    let took = t.elapsed();
    drop(stdin);
    let _ = child.wait();
    assert_eq!(reply["result"]["structuredContent"]["outcome"], "done", "{reply}");
    assert!(took < Duration::from_secs(2), "a local action waited {took:?} on probing a dead host");
}

#[test]
fn a_job_on_a_remote_host_runs_there_and_outlives_hud() {
    if Command::new("tmux").arg("-V").output().is_err() {
        eprintln!("SKIPPED: no tmux");
        return;
    }
    let Some(live) = Live::start("") else { return };
    let remote = live.dir.path().join("remote dir");
    std::fs::create_dir_all(&remote).unwrap();
    std::fs::create_dir_all(live.dir.path().join("p")).unwrap();
    std::fs::write(
        live.home().join(".config/hud/projects.yaml"),
        format!(
            "- id: demo\n  root: {}\n  jobs:\n    - {{name: build, target: testbox, dir: \"{}\", run: [sh, -c, 'echo remote in $PWD; sleep 30']}}\n",
            live.dir.path().join("p").display(),
            remote.display()
        ),
    )
    .unwrap();
    let (code, screen, err) = live.hud(&["--snapshot", "160x48", "--keys", ":start build\\n"]);
    assert_eq!(code, 0, "{err}");
    assert!(screen.contains("Start build · demo — done"), "{screen}");
    let t = Instant::now();
    let s = loop {
        let (_, out, _) = live.hud(&["sessions", "--json"]);
        let v: Value = serde_json::from_str(&out).unwrap();
        let hit = v["sessions"].as_array().unwrap().iter().find(|s| s["job"] == "build" && s["output"].to_string().contains("remote in")).cloned();
        if let Some(s) = hit {
            break s;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "no remote build: {v}");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(s["target"], "testbox", "{s}");
    assert_eq!(s["running"], true);
    assert!(s["output"].to_string().contains("remote dir"), "ran in the remote dir: {s}");
}

#[test]
fn an_agent_can_name_a_remote_job() {
    if Command::new("tmux").arg("-V").output().is_err() {
        eprintln!("SKIPPED: no tmux");
        return;
    }
    let Some(live) = Live::start("") else { return };
    std::fs::create_dir_all(live.dir.path().join("p")).unwrap();
    std::fs::write(
        live.home().join(".config/hud/projects.yaml"),
        format!("- id: demo\n  root: {}\n  jobs:\n    - {{name: build, target: testbox, run: [sleep, '30']}}\n", live.dir.path().join("p").display()),
    )
    .unwrap();
    let (code, screen, err) = live.hud(&["--snapshot", "160x48", "--keys", ":start build\\n"]);
    assert_eq!(code, 0, "{err}");
    assert!(screen.contains("— done"), "{screen}");
    let (_, out, _) = live.hud(&["sessions", "--json"]);
    let v: Value = serde_json::from_str(&out).unwrap();
    let name = v["sessions"][0]["name"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
    // No hud window is open: a CAUTION stop is refused for want of the
    // owner, not because hud does not know the job.
    use std::io::{BufRead, BufReader, Write};
    let mut child = Command::new(env!("CARGO_BIN_EXE_hud"))
        .arg("mcp")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", live.home())
        .env("TMUX_TMPDIR", live.dir.path().join("t"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"t","version":"0"}}}}}}"#).unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"run_action","arguments":{{"id":"jobs.stop.testbox.{name}"}}}}}}"#).unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    lines.next().unwrap().unwrap();
    let reply: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    drop(stdin);
    let _ = child.wait();
    let r = &reply["result"]["structuredContent"];
    assert_eq!(r["outcome"], "refused", "{reply}");
    assert!(!r.to_string().contains("unknown action id"), "{reply}");
}
