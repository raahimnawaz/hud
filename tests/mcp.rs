//! `hud mcp` over pipes, as Claude Code or another MCP client drives it:
//! newline-delimited JSON-RPC 2.0 on stdin and stdout, a fake HOME.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use serde_json::{json, Value};

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]).args(args).output().unwrap().status.success();
    assert!(ok);
}

const SCH: &str = r#"(kicad_sch (version 20231120)
  (symbol (lib_id "Device:R") (property "Reference" "R1") (property "Value" "10k") (property "Footprint" "R_0603"))
)"#;

fn home() -> tempfile::TempDir {
    let h = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(h.path().join(".config/hud")).unwrap();
    std::fs::write(h.path().join(".config/hud/config.toml"), "[projects]\nroots = [\"~\"]\n").unwrap();
    std::fs::write(
        h.path().join(".config/hud/apps.yaml"),
        "- id: probe\n  name: PROBE\n  detect: {always: true}\n  inspect:\n    - {label: echo, exec: [echo, hi]}\n",
    )
    .unwrap();
    let repo = h.path().join("rover");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("board.kicad_sch"), SCH).unwrap();
    std::fs::write(repo.join("src/main.rs"), "").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "x"]);
    h
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    out: Receiver<String>,
    next: u64,
}

impl Server {
    fn start(home: &Path, extra: &[&str]) -> Server {
        let mut args: Vec<&str> = extra.to_vec();
        args.push("mcp");
        let mut child = Command::new(env!("CARGO_BIN_EXE_hud"))
            .args(&args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", home)
            .envs(home.join("drives.json").is_file().then(|| ("HUD_TEST_DRIVES", home.join("drives.json"))))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, out) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut s = Server { child, stdin, out, next: 1 };
        let r = s.call("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }));
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18", "{r}");
        s.send_raw(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string());
        s
    }

    fn send_raw(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn recv(&mut self) -> Value {
        let line = self.out.recv_timeout(Duration::from_secs(20)).expect("no reply within 20 s");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send_raw(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string());
        let r = self.recv();
        assert_eq!(r["jsonrpc"], "2.0");
        assert_eq!(r["id"], id, "{r}");
        r
    }

    /// A tool's structured result, after checking the text copy matches.
    fn tool(&mut self, name: &str, args: Value) -> Value {
        let r = self.call("tools/call", json!({ "name": name, "arguments": args }));
        let res = &r["result"];
        assert_eq!(res["isError"], false, "{r}");
        let text: Value = serde_json::from_str(res["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, res["structuredContent"]);
        res["structuredContent"].clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn cli(home: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_hud")).args(args).env_clear().env("PATH", std::env::var("PATH").unwrap()).env("HOME", home).output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

const TOOLS: [&str; 9] = ["list_projects", "project_files", "project_bom", "list_apps", "list_machines", "list_drives", "list_actions", "audit_tail", "run_action"];

#[test]
fn lists_its_tools_with_schemas() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    let r = s.call("tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    let mut want = TOOLS.to_vec();
    want.sort();
    assert_eq!(names, want);
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        assert!(t["description"].as_str().is_some_and(|d| d.len() > 10), "{t}");
        // Only run_action can change anything.
        assert_eq!(t["annotations"]["readOnlyHint"], t["name"] != "run_action", "{t}");
    }
}

#[test]
fn tools_return_the_same_json_as_the_commands() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    assert_eq!(s.tool("project_files", json!({ "project": "rover" })), cli(h.path(), &["files", "rover", "--json"]));
    assert_eq!(s.tool("project_bom", json!({ "project": "ro" })), cli(h.path(), &["bom", "rover", "--json"]));
    assert_eq!(s.tool("list_actions", json!({ "project": "rover" })), cli(h.path(), &["actions", "rover", "--json"]));
    let p = s.tool("list_projects", json!({}));
    assert_eq!(p["schema"], 1);
    assert_eq!(p["projects"][0]["id"], "rover");
    let apps = s.tool("list_apps", json!({ "app": "probe" }));
    assert_eq!(apps["apps"][0]["probes"][0]["rows"], json!(["hi"]));
    assert!(s.tool("list_apps", json!({}))["apps"].is_array());
    assert!(s.tool("list_machines", json!({}))["machines"].is_array());
    assert!(s.tool("list_actions", json!({}))["actions"].as_array().unwrap().len() > 3);
}

#[test]
fn a_bad_name_is_a_tool_error_with_candidates() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    let r = s.call("tools/call", json!({ "name": "project_files", "arguments": { "project": "nope" } }));
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("rover"), "{r}");
    let r = s.call("tools/call", json!({ "name": "project_files", "arguments": {} }));
    assert_eq!(r["result"]["isError"], true, "a missing project is a tool error: {r}");
}

#[test]
fn protocol_errors_follow_json_rpc() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    assert_eq!(s.call("ping", json!({}))["result"], json!({}));
    assert_eq!(s.call("tools/call", json!({ "name": "rm_rf", "arguments": {} }))["error"]["code"], -32602);
    assert_eq!(s.call("resources/list", json!({}))["error"]["code"], -32601);
    s.send_raw("{not json");
    let r = s.recv();
    assert_eq!(r["error"]["code"], -32700, "{r}");
    assert_eq!(r["id"], Value::Null);
    // A notification gets no reply: the next answer is for the next request.
    s.send_raw(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": {} }).to_string());
    assert_eq!(s.call("ping", json!({}))["result"], json!({}));
}

#[test]
fn an_unknown_protocol_version_gets_one_the_server_speaks() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    let r = s.call("initialize", json!({ "protocolVersion": "1999-01-01", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } }));
    let v = r["result"]["protocolVersion"].as_str().unwrap();
    assert!(v.starts_with("20") && v != "1999-01-01", "{r}");
    assert_eq!(r["result"]["serverInfo"]["name"], "hud");
}

#[test]
fn audit_tail_returns_recent_lines_without_outside_paths() {
    let h = home();
    let log = h.path().join(".local/state/hud/audit.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let root = h.path().join("rover").display().to_string();
    let lines = [
        json!({ "action": "old", "argv": ["true"], "outcome": "done" }),
        json!({ "action": "Launch FOO", "argv": ["open", "/Applications/Foo.app"], "outcome": "done" }),
        json!({ "action": "Reveal", "argv": ["open", root], "outcome": "failed", "returncode": 1, "detail": "error\n/opt/secret/a.c:3: bad" }),
    ];
    std::fs::write(&log, lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
    let mut s = Server::start(h.path(), &[]);
    let v = s.tool("audit_tail", json!({ "lines": 2 }));
    let entries = v["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{v}");
    assert_eq!(entries[0]["argv"], json!(["open", "…/Foo.app"]));
    assert_eq!(entries[1]["argv"], json!(["open", root]));
    assert!(entries[1].get("detail").is_none(), "error text can quote any path: {v}");
    assert_eq!(entries[1]["returncode"], 1);
    assert_eq!(s.tool("audit_tail", json!({}))["entries"].as_array().unwrap().len(), 3);
}

#[test]
fn list_projects_can_keep_only_dirty_ones() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    assert_eq!(s.tool("list_projects", json!({ "dirty_only": true }))["projects"], json!([]));
    std::fs::write(h.path().join("rover/new.txt"), "x").unwrap();
    // A different argument is a different cache entry, so this rescans.
    let v = s.tool("list_projects", json!({ "dirty_only": false }));
    assert_eq!(v["projects"][0]["repos"][0]["changes"][0]["path"], "new.txt", "{v}");
}

#[test]
fn reads_are_cached_for_a_few_seconds() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    assert_eq!(s.tool("list_projects", json!({}))["projects"][0]["dirty"], 0);
    std::fs::write(h.path().join("rover/new.txt"), "x").unwrap();
    assert_eq!(s.tool("list_projects", json!({}))["projects"][0]["dirty"], 0, "a burst of calls should not rescan");
}

#[test]
fn closing_stdin_ends_the_server() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    // Swap in a dead pipe so the real stdin closes.
    let (_r, w) = std::io::pipe().unwrap();
    drop(std::mem::replace(&mut s.stdin, ChildStdin::from(std::os::fd::OwnedFd::from(w))));
    let mut done = None;
    for _ in 0..100 {
        if let Some(st) = s.child.try_wait().unwrap() {
            done = Some(st);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(done.is_some_and(|s| s.success()), "{done:?}");
}

#[test]
fn observe_mode_is_reported_and_probes_stay_paused() {
    let h = home();
    let stick = tempfile::tempdir().unwrap();
    std::fs::write(stick.path().join("hud-portable.toml"), "version = 1\n").unwrap();
    std::fs::create_dir_all(stick.path().join("hud-data/config")).unwrap();
    std::fs::copy(h.path().join(".config/hud/apps.yaml"), stick.path().join("hud-data/config/apps.yaml")).unwrap();
    std::fs::write(stick.path().join("hud-data/config/config.toml"), format!("[projects]\nroots = [\"{}\"]\n", h.path().display())).unwrap();
    let mut s = Server::start(h.path(), &["--portable", stick.path().to_str().unwrap()]);
    let v = s.tool("list_apps", json!({ "app": "probe" }));
    assert_eq!(v["mode"], "observe");
    assert_eq!(v["apps"][0]["probes"][0]["note"], "paused in observe mode", "{v}");
    assert_eq!(s.tool("list_projects", json!({}))["mode"], "observe");
}

#[test]
fn invalid_utf8_is_a_parse_error_not_the_end() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    s.stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\",\"x\":\"\xff\"}\n").unwrap();
    s.stdin.flush().unwrap();
    assert_eq!(s.recv()["error"]["code"], -32700);
    assert_eq!(s.call("ping", json!({}))["result"], json!({}));
}

#[test]
fn ids_must_be_strings_or_numbers() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    for bad in [json!(null), json!({ "a": 1 })] {
        s.send_raw(&json!({ "jsonrpc": "2.0", "id": bad, "method": "ping" }).to_string());
        let r = s.recv();
        assert_eq!(r["error"]["code"], -32600, "{r}");
        assert_eq!(r["id"], Value::Null);
    }
    s.send_raw(&json!({ "jsonrpc": "2.0", "id": "abc", "method": "ping" }).to_string());
    assert_eq!(s.recv()["id"], "abc");
}

#[test]
fn a_batch_gets_a_batch_of_replies() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    s.send_raw(&json!([
        { "jsonrpc": "2.0", "id": 1, "method": "ping" },
        { "jsonrpc": "2.0", "method": "notifications/initialized" },
        { "jsonrpc": "2.0", "id": 2, "method": "ping" }
    ]).to_string());
    let r = s.recv();
    let ids: Vec<&Value> = r.as_array().expect("an array").iter().map(|x| &x["id"]).collect();
    assert_eq!(ids, [&json!(1), &json!(2)]);
}

#[test]
fn errors_are_not_cached_and_whole_floats_count_as_integers() {
    let h = home();
    let mut s = Server::start(h.path(), &[]);
    let r = s.call("tools/call", json!({ "name": "project_files", "arguments": { "project": "later" } }));
    assert_eq!(r["result"]["isError"], true);
    let repo = h.path().join("later");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    assert_eq!(s.tool("project_files", json!({ "project": "later" }))["project"]["id"], "later");
    assert_eq!(s.tool("audit_tail", json!({ "lines": 2.0 }))["entries"], json!([]));
}

#[test]
fn list_projects_can_name_one_even_one_called_dirty() {
    let h = home();
    let other = h.path().join("dirty");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("a.txt"), "").unwrap();
    git(&other, &["init", "-q"]);
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-qm", "x"]);
    let mut s = Server::start(h.path(), &[]);
    let ids = |v: &Value| v["projects"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(ids(&s.tool("list_projects", json!({ "project": "ROV" }))), ["rover"]);
    assert_eq!(ids(&s.tool("list_projects", json!({ "project": "dirty" }))), ["dirty"], "a project name, not the filter");
    assert_eq!(ids(&s.tool("list_projects", json!({ "project": "rover", "dirty_only": true }))), Vec::<String>::new());
    std::fs::write(h.path().join("rover/new.txt"), "x").unwrap();
    assert_eq!(ids(&s.tool("list_projects", json!({ "project": "rover", "dirty_only": true, "x": 1 }))), ["rover"]);
}

#[test]
fn list_drives_matches_the_command_and_erase_is_refused() {
    let h = home();
    let fixture = h.path().join("drives.json");
    std::fs::write(&fixture, r#"{"drives":[{"name":"BACKUP","mount":"/Volumes/BACKUP","device":"","used":1,"total":2,"fs":"exfat","removable":true,"boot":false,"stick":false}],"ports":[]}"#).unwrap();
    let mut s = Server::start(h.path(), &[]);
    let v = s.tool("list_drives", json!({}));
    assert_eq!(v["drives"][0]["name"], "BACKUP", "{v}");
    let out = Command::new(env!("CARGO_BIN_EXE_hud")).args(["drives", "--json"]).env_clear().env("PATH", std::env::var("PATH").unwrap()).env("HOME", h.path()).env("HUD_TEST_DRIVES", &fixture).output().unwrap();
    assert_eq!(v, serde_json::from_slice::<Value>(&out.stdout).unwrap());
    let r = s.call("tools/call", json!({ "name": "run_action", "arguments": { "id": "drives.erase.BACKUP" } }));
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("owner's"), "{r}");
}
