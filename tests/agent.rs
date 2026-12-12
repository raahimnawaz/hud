//! Agent actions end to end: `hud mcp`'s run_action, the open hud window as
//! the approver, a fake HOME. Two harmless actions touch marker files: one
//! SAFE, one marked CAUTION.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

struct Rig {
    _dir: tempfile::TempDir,
    home: PathBuf,
    safe: PathBuf,
    risky: PathBuf,
}

fn rig(agent_config: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let (safe, risky) = (dir.path().join("safe-marker"), dir.path().join("risky-marker"));
    std::fs::create_dir_all(home.join(".config/hud")).unwrap();
    std::fs::write(home.join(".config/hud/config.toml"), format!("[projects]\nroots = []\n{agent_config}\n")).unwrap();
    std::fs::write(home.join(".config/hud/apps.yaml"), apps_yaml(&safe, &risky)).unwrap();
    Rig { _dir: dir, home, safe, risky }
}

fn apps_yaml(safe: &Path, risky: &Path) -> String {
    format!(
        "- id: probe\n  name: PROBE\n  detect: {{always: true}}\n  actions:\n    - {{key: s, title: touch safe, danger: safe, exec: [touch, {}]}}\n    - {{key: c, title: touch risky, danger: caution, exec: [touch, {}]}}\n    - {{key: u, title: touch unmarked, exec: [touch, {}.unmarked]}}\n",
        safe.display(),
        risky.display(),
        safe.display()
    )
}

fn base(cmd: &mut Command, home: &Path) {
    cmd.env_clear().env("PATH", std::env::var("PATH").unwrap()).env("HOME", home).env("TERM", "xterm-256color");
}

/// One run_action call through a fresh `hud mcp`: the tool result.
fn agent(home: &Path, extra: &[&str], id: &str) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hud"));
    cmd.args(extra).arg("mcp");
    base(&mut cmd, home);
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for msg in [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "run_action", "arguments": { "id": id } } }),
    ] {
        writeln!(stdin, "{msg}").unwrap();
    }
    stdin.flush().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let _init = lines.next().unwrap().unwrap();
    let reply: Value = serde_json::from_str(&lines.next().expect("no reply").unwrap()).unwrap();
    drop(stdin);
    let _ = child.wait();
    assert_eq!(reply["id"], 2, "{reply}");
    reply["result"].clone()
}

fn outcome(result: &Value) -> String {
    result["structuredContent"]["outcome"].as_str().unwrap_or_else(|| panic!("no outcome: {result}")).to_string()
}

fn audit(home: &Path) -> Vec<Value> {
    audit_at(&home.join(".local/state/hud/audit.log"))
}

fn audit_at(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn socket(home: &Path) -> PathBuf {
    home.join(".local/state/hud/hud.sock")
}

/// The hud window, in snapshot mode: it lives `wait` seconds, then presses
/// `keys`, then exits. Returns once its approval socket is up.
fn window(r: &Rig, wait: u32, keys: &str) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hud"));
    cmd.args(["--snapshot", "140x45", "--wait", &wait.to_string(), "--keys", keys]);
    base(&mut cmd, &r.home);
    let child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let t = Instant::now();
    while !socket(&r.home).exists() {
        assert!(t.elapsed() < Duration::from_secs(10), "the window never opened its socket");
        std::thread::sleep(Duration::from_millis(20));
    }
    child
}

fn appears(p: &Path) -> bool {
    for _ in 0..100 {
        if p.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn screen(child: Child) -> String {
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

#[test]
fn safe_runs_without_a_window_and_is_logged_as_the_agent() {
    let r = rig("");
    let res = agent(&r.home, &[], "systems.probe.s");
    assert_eq!(outcome(&res), "done", "{res}");
    assert_eq!(res["isError"], false);
    assert!(appears(&r.safe));
    let log = audit(&r.home);
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0]["actor"], "agent");
    assert_eq!(log[0]["outcome"], "done");
}

#[test]
fn the_approve_everything_setting_holds_safe_actions_too() {
    let r = rig("[agent]\napproval = \"all\"\n");
    let res = agent(&r.home, &[], "systems.probe.s");
    assert_eq!(outcome(&res), "refused", "{res}");
    assert_eq!(res["isError"], true);
    assert!(!appears(&r.safe));
    assert_eq!(audit(&r.home)[0]["actor"], "agent");
}

#[test]
fn a_risky_action_needs_an_open_window() {
    let r = rig("");
    let res = agent(&r.home, &[], "systems.probe.c");
    assert_eq!(outcome(&res), "refused", "{res}");
    assert!(res["content"][0]["text"].as_str().unwrap().contains("approval"), "{res}");
    assert!(!appears(&r.risky));
    let log = audit(&r.home);
    assert_eq!((log[0]["actor"].as_str(), log[0]["danger"].as_str()), (Some("agent"), Some("CAUTION")), "{log:?}");
}

#[test]
fn unknown_ids_are_refused() {
    let r = rig("");
    let res = agent(&r.home, &[], "rm -rf /");
    assert_eq!(res["isError"], true, "{res}");
    assert!(res["content"][0]["text"].as_str().unwrap().contains("list_actions"), "{res}");
    let log = audit(&r.home);
    assert_eq!(log.len(), 1, "refusals are logged too: {log:?}");
    assert_eq!(log[0]["actor"], "agent");
    assert!(log[0]["outcome"].as_str().unwrap().starts_with("refused"), "{log:?}");
}

#[test]
fn observe_mode_refuses_everything() {
    let r = rig("");
    let stick = tempfile::tempdir().unwrap();
    std::fs::write(stick.path().join("hud-portable.toml"), "version = 1\n").unwrap();
    std::fs::create_dir_all(stick.path().join("hud-data/config")).unwrap();
    std::fs::write(stick.path().join("hud-data/config/apps.yaml"), apps_yaml(&r.safe, &r.risky)).unwrap();
    let res = agent(&r.home, &["--portable", stick.path().to_str().unwrap()], "systems.probe.s");
    assert_eq!(outcome(&res), "blocked", "{res}");
    assert!(!appears(&r.safe));
    let log = audit_at(&stick.path().join("hud-data/audit.log"));
    assert_eq!(log[0]["outcome"], "blocked: observe mode");
    assert_eq!(log[0]["actor"], "agent");
}

#[test]
fn the_window_runs_a_risky_action_once_the_owner_presses_y() {
    let r = rig("");
    let w = window(&r, 4, "Y");
    let mode = std::fs::metadata(socket(&r.home)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "socket mode {mode:o}");
    let res = agent(&r.home, &[], "systems.probe.c");
    assert_eq!(outcome(&res), "done", "{res}");
    assert!(appears(&r.risky));
    screen(w);
    assert!(!socket(&r.home).exists(), "the socket outlived the window");
    let log = audit(&r.home);
    assert_eq!(log.last().unwrap()["actor"], "agent", "{log:?}");
    assert_eq!(log.last().unwrap()["outcome"], "done");
}

#[test]
fn a_denied_request_runs_nothing() {
    let r = rig("");
    let w = window(&r, 4, "\\e");
    let res = agent(&r.home, &[], "systems.probe.c");
    assert_eq!(outcome(&res), "denied", "{res}");
    assert_eq!(res["isError"], true);
    screen(w);
    assert!(!appears(&r.risky));
    let log = audit(&r.home);
    assert_eq!((log[0]["actor"].as_str(), log[0]["outcome"].as_str()), (Some("agent"), Some("cancelled")), "{log:?}");
}

#[test]
fn an_unanswered_request_times_out_and_runs_nothing() {
    let r = rig("[agent]\ntimeout = 1\n");
    let w = window(&r, 5, "");
    let res = agent(&r.home, &[], "systems.probe.c");
    assert_eq!(outcome(&res), "timed out", "{res}");
    screen(w);
    assert!(!appears(&r.risky));
    assert_eq!(audit(&r.home)[0]["outcome"], "timed out");
}

#[test]
fn the_window_marks_an_agent_request_and_shows_the_command() {
    let r = rig("");
    let w = window(&r, 3, "");
    let t = std::thread::spawn({
        let home = r.home.clone();
        move || agent(&home, &[], "systems.probe.c")
    });
    let s = screen(w);
    assert!(s.contains("AGENT REQUEST"), "{s}");
    assert!(s.contains("touch"), "the exact command is shown:\n{s}");
    // The window closed with the request open: the agent hears so.
    assert_eq!(t.join().unwrap()["isError"], true);
    assert!(!appears(&r.risky));
}

#[test]
fn safe_through_the_window_runs_without_a_dialog() {
    let r = rig("");
    let w = window(&r, 4, "");
    let res = agent(&r.home, &[], "systems.probe.s");
    assert_eq!(outcome(&res), "done", "{res}");
    assert!(appears(&r.safe));
    let s = screen(w);
    assert!(!s.contains("AGENT REQUEST"), "{s}");
    assert_eq!(audit(&r.home)[0]["actor"], "agent");
}

#[test]
fn with_the_setting_the_window_asks_even_for_safe() {
    let r = rig("[agent]\napproval = \"all\"\n");
    let w = window(&r, 4, "\\e");
    let res = agent(&r.home, &[], "systems.probe.s");
    assert_eq!(outcome(&res), "denied", "{res}");
    screen(w);
    assert!(!appears(&r.safe));
}

/// The owner's own confirm, cancelled: nothing runs, and the log says who.
#[test]
fn a_cancelled_confirm_runs_nothing() {
    let r = rig("");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hud"));
    cmd.args(["--snapshot", "140x45", "--keys", ":touch risky\\n\\e"]);
    base(&mut cmd, &r.home);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    assert!(!appears(&r.risky));
    let log = audit(&r.home);
    assert_eq!((log[0]["actor"].as_str(), log[0]["outcome"].as_str()), (Some("owner"), Some("cancelled")), "{log:?}");
}

#[test]
fn a_lowercase_y_does_not_approve_an_agent_request() {
    let r = rig("");
    let w = window(&r, 3, "y");
    let res = agent(&r.home, &[], "systems.probe.c");
    screen(w);
    assert_ne!(outcome(&res), "done", "{res}");
    assert!(!appears(&r.risky));
}

#[test]
fn an_action_not_marked_safe_waits_for_the_owner() {
    let r = rig("");
    let res = agent(&r.home, &[], "systems.probe.u");
    assert_eq!(outcome(&res), "refused", "an apps.yaml action without danger: safe is CAUTION for agents: {res}");
    assert!(!appears(&r.safe.with_extension("unmarked")));
}

#[test]
fn engaging_a_project_waits_for_the_owner() {
    let r = rig("");
    std::fs::write(r.home.join(".config/hud/config.toml"), "[projects]\nroots = [\"~\"]\n").unwrap();
    let repo = r.home.join("rover");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(Command::new("git").arg("-C").arg(&repo).args(["init", "-q"]).status().unwrap().success());
    let res = agent(&r.home, &[], "projects.engage.rover");
    assert_eq!(outcome(&res), "refused", "engage opens a terminal and sources scripts: {res}");
}

#[test]
fn a_request_that_waited_in_the_queue_lapses_on_time() {
    let r = rig("[agent]\ntimeout = 2\n");
    let w = window(&r, 3, "");
    let first = std::thread::spawn({
        let home = r.home.clone();
        move || agent(&home, &[], "systems.probe.c")
    });
    std::thread::sleep(Duration::from_millis(300));
    let second = agent(&r.home, &[], "systems.probe.c");
    screen(w);
    assert_eq!(outcome(&first.join().unwrap()), "timed out");
    assert_eq!(outcome(&second), "timed out", "its clock started when it arrived: {second}");
    assert!(!appears(&r.risky));
}

#[test]
fn an_unknown_danger_is_not_safe() {
    let r = rig("");
    std::fs::write(
        r.home.join(".config/hud/apps.yaml"),
        format!("- id: probe\n  name: PROBE\n  detect: {{always: true}}\n  actions:\n    - {{key: t, title: typo, danger: destuctive, exec: [touch, {}]}}\n", r.risky.display()),
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hud"));
    cmd.args(["actions", "--json"]);
    base(&mut cmd, &r.home);
    let v: Value = serde_json::from_slice(&cmd.output().unwrap().stdout).unwrap();
    let a = v["actions"].as_array().unwrap().iter().find(|a| a["id"] == "systems.probe.t").unwrap().clone();
    assert_eq!(a["danger"], "CAUTION", "{a}");
}
