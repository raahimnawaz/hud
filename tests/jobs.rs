//! Jobs in tmux sessions on this machine: started from hud, still running
//! after hud quits, found again on the next start. Each test runs its own
//! tmux server (TMUX_TMPDIR), never the owner's. Skipped without tmux.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

struct Rig {
    // Short path: tmux's socket lives under TMUX_TMPDIR, and macOS caps
    // socket paths at 104 bytes.
    dir: tempfile::TempDir,
}

fn have_tmux() -> bool {
    Command::new("tmux").arg("-V").output().is_ok_and(|o| o.status.success())
}

impl Rig {
    fn new() -> Option<Rig> {
        if !have_tmux() {
            eprintln!("SKIPPED: no tmux on this machine, so nothing here ran");
            return None;
        }
        let dir = tempfile::Builder::new().prefix("hj").tempdir_in("/tmp").unwrap();
        let d = dir.path();
        std::fs::create_dir_all(d.join("h/.config/hud")).unwrap();
        std::fs::create_dir_all(d.join("demo")).unwrap();
        std::fs::create_dir_all(d.join("t")).unwrap();
        std::fs::write(d.join("h/.config/hud/config.toml"), "[projects]\nroots = []\n[machines]\ntailscale = false\n").unwrap();
        std::fs::write(
            d.join("h/.config/hud/projects.yaml"),
            format!(
                "- id: demo\n  root: {}\n  jobs:\n    - {{name: build, run: [sh, -c, 'echo started in $PWD; sleep 30']}}\n    - {{name: quick, run: [sh, -c, 'echo all done; exit 3']}}\n",
                d.join("demo").display()
            ),
        )
        .unwrap();
        Some(Rig { dir })
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("h")
    }

    fn cmd(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", self.home())
            .env("TERM", "xterm-256color")
            .env("TMUX_TMPDIR", self.dir.path().join("t"));
        c
    }

    fn hud(&self, args: &[&str]) -> String {
        let out = self.cmd(env!("CARGO_BIN_EXE_hud")).args(args).output().unwrap();
        assert!(out.status.success(), "hud {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Press keys in a hud that then quits, as the owner would.
    fn keys(&self, keys: &str) -> String {
        self.hud(&["--snapshot", "160x48", "--keys", keys])
    }

    fn sessions(&self) -> Vec<Value> {
        let v: Value = serde_json::from_str(&self.hud(&["sessions", "--json"])).unwrap();
        v["sessions"].as_array().cloned().unwrap_or_default()
    }

    fn session(&self, job: &str) -> Option<Value> {
        self.sessions().into_iter().find(|s| s["job"] == job)
    }

    fn wait_for(&self, what: &str, ok: impl Fn(&Rig) -> bool) {
        let t = Instant::now();
        while !ok(self) {
            assert!(t.elapsed() < Duration::from_secs(10), "timed out waiting for {what}: {:?}", self.sessions());
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.cmd("tmux").arg("kill-server").output();
    }
}

fn out(s: &Value) -> String {
    s["output"].as_array().map(|l| l.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

#[test]
fn a_job_started_from_hud_outlives_hud_and_is_picked_up_again() {
    let Some(rig) = Rig::new() else { return };
    rig.keys(":start build\\n");
    // That hud has quit; the job has not.
    rig.wait_for("build to print", |r| r.session("build").is_some_and(|s| out(&s).contains("started in")));
    let s = rig.session("build").unwrap();
    assert!(s["name"].as_str().unwrap().starts_with("hud-demo-build-"), "{s}");
    assert_eq!(s["project"], "demo");
    assert_eq!(s["target"], "local");
    assert_eq!(s["running"], true, "{s}");
    assert!(out(&s).contains(&rig.dir.path().join("demo").display().to_string()), "ran in the project: {s}");
    // A new hud finds it and shows its output in the jobs tab.
    let screen = rig.keys("4");
    assert!(screen.contains("JOBS"), "{screen}");
    let row = screen.lines().find(|l| l.contains("build") && l.contains("running")).unwrap_or_else(|| panic!("no running build row:\n{screen}"));
    assert!(row.contains("demo"), "{row}");
    assert!(screen.contains("started in"), "its output:\n{screen}");
}

#[test]
fn a_finished_job_keeps_its_output_and_exit_status() {
    let Some(rig) = Rig::new() else { return };
    rig.keys(":start quick\\n");
    rig.wait_for("quick to finish", |r| r.session("quick").is_some_and(|s| s["running"] == false));
    let s = rig.session("quick").unwrap();
    assert_eq!(s["exit"], 3, "{s}");
    assert!(out(&s).contains("all done"), "{s}");
    let screen = rig.keys("4");
    assert!(screen.lines().any(|l| l.contains("quick") && l.contains("exit 3")), "{screen}");
}

#[test]
fn starting_a_running_job_again_leaves_it_alone() {
    let Some(rig) = Rig::new() else { return };
    rig.keys(":start build\\n");
    rig.wait_for("build", |r| r.session("build").is_some());
    let first = rig.session("build").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    rig.keys(":start build\\n");
    let all: Vec<_> = rig.sessions().into_iter().filter(|s| s["job"] == "build").collect();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["created"], first["created"], "the running job was replaced");
}

#[test]
fn stopping_a_job_asks_first_then_ends_it() {
    let Some(rig) = Rig::new() else { return };
    rig.keys(":start build\\n");
    rig.wait_for("build", |r| r.session("build").is_some());
    let asked = rig.keys(":stop build\\n");
    assert!(asked.contains("to confirm"), "stop asks first:\n{asked}");
    let v: Value = serde_json::from_str(&rig.hud(&["actions", "--json"])).unwrap();
    let stop = v["actions"].as_array().unwrap().iter().find(|a| a["id"].as_str().is_some_and(|i| i.starts_with("jobs.stop.local.hud-demo-build-"))).cloned().unwrap_or_else(|| panic!("{v}"));
    assert_eq!(stop["danger"], "CAUTION");
    assert!(rig.session("build").is_some(), "stopped without a yes");
    rig.keys(":stop build\\ny");
    rig.wait_for("build to go", |r| r.session("build").is_none());
}

#[test]
fn jobs_are_offered_and_agents_must_ask_to_start_them() {
    let Some(rig) = Rig::new() else { return };
    let v: Value = serde_json::from_str(&rig.hud(&["actions", "--json"])).unwrap();
    let a = v["actions"].as_array().unwrap().iter().find(|a| a["id"].as_str().is_some_and(|i| i.starts_with("jobs.start.hud-demo-build-"))).cloned().unwrap_or_else(|| panic!("{v}"));
    assert_eq!(a["target"], "local");
    let tags: Vec<&str> = a["tags"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(!tags.contains(&"agent-safe"), "{tags:?}");
}

#[test]
fn no_tmux_server_means_no_sessions_not_an_error() {
    let Some(rig) = Rig::new() else { return };
    assert!(rig.sessions().is_empty());
    // tmux makes its socket folder to look, but no socket: no server.
    let sockets = walk(&rig.dir.path().join("t"));
    assert!(!sockets.iter().any(|p| p.file_name().is_some_and(|n| n == "default")), "listing started a tmux server: {sockets:?}");
}

fn walk(d: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

#[test]
fn a_finished_job_starts_again_in_place() {
    let Some(rig) = Rig::new() else { return };
    rig.keys(":start quick\\n");
    rig.wait_for("quick to finish", |r| r.session("quick").is_some_and(|s| s["running"] == false));
    let first = rig.session("quick").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    let screen = rig.keys(":restart quick\\n");
    assert!(screen.contains("Restart quick · demo — done"), "{screen}");
    rig.wait_for("a new run", |r| r.session("quick").is_some_and(|s| s["created"] != first["created"]));
}
