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
    path: String,
}

fn have_tmux() -> bool {
    Command::new("tmux").arg("-V").output().is_ok_and(|o| o.status.success())
}

impl Rig {
    fn new() -> Option<Rig> {
        Rig::with_path(std::env::var("PATH").unwrap())
    }

    /// A machine without tmux: only the system's own directories on PATH.
    fn without_tmux() -> Rig {
        let path = "/usr/bin:/bin:/usr/sbin:/sbin".to_string();
        assert!(!path.split(':').any(|d| Path::new(d).join("tmux").exists()), "tmux is in a system directory here");
        let mut r = Rig::build(path);
        r.path = "/usr/bin:/bin:/usr/sbin:/sbin".into();
        r
    }

    fn with_path(path: String) -> Option<Rig> {
        if !have_tmux() {
            eprintln!("SKIPPED: no tmux on this machine, so nothing here ran");
            return None;
        }
        Some(Rig::build(path))
    }

    fn build(path: String) -> Rig {
        let dir = tempfile::Builder::new().prefix("hj").tempdir_in("/tmp").unwrap();
        let d = dir.path();
        std::fs::create_dir_all(d.join("h/.config/hud")).unwrap();
        std::fs::create_dir_all(d.join("demo")).unwrap();
        std::fs::create_dir_all(d.join("t")).unwrap();
        std::fs::write(d.join("h/.config/hud/config.toml"), "[projects]\nroots = []\n[machines]\ntailscale = false\n").unwrap();
        std::fs::write(
            d.join("h/.config/hud/projects.yaml"),
            format!(
                "- id: demo\n  root: {}\n  jobs:\n    - {{name: build, run: [sh, -c, 'echo started in $PWD; sleep 30']}}\n    - {{name: quick, run: [sh, -c, 'echo all done; exit 3']}}\n    - {{name: copy, run: [sh, -c, 'echo copied 3/10; sleep 30']}}\n    - {{name: lost, run: [sh, -c, 'echo ran in $PWD'], dir: /nonexistent/hud-dir}}\n    - {{name: leak, run: [sh, -c, 'echo reading /private/outside/secret.txt; sleep 30']}}\n",
                d.join("demo").display()
            ),
        )
        .unwrap();
        Rig { dir, path }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("h")
    }

    fn cmd(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.env_clear()
            .env("PATH", &self.path)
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
        let _ = self.cmd("tmux").env("PATH", std::env::var("PATH").unwrap()).arg("kill-server").output();
        // Jobs the runner started: stop their process groups.
        // Only those still going: a finished job's pid may be someone else's now.
        for pid in std::fs::read_dir(self.home().join(".local/state/hud/jobs")).into_iter().flatten().flatten().filter(|e| !e.path().join("exit").exists()).filter_map(|e| std::fs::read_to_string(e.path().join("pid")).ok()) {
            let _ = Command::new("kill").arg("--").arg(format!("-{}", pid.trim())).output();
        }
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

#[test]
fn a_job_ending_while_hud_is_open_is_announced() {
    let Some(rig) = Rig::new() else { return };
    let screen = rig.hud(&["--snapshot", "160x48", "--keys", ":start quick\\n", "--after", "4"]);
    assert!(screen.contains("quick · demo failed · exit 3"), "{screen}");
}

#[test]
fn progress_is_read_from_the_output() {
    let Some(rig) = Rig::new() else { return };
    rig.keys(":start copy\\n");
    rig.wait_for("copy to print", |r| r.session("copy").is_some_and(|s| out(&s).contains("copied")));
    assert_eq!(rig.session("copy").unwrap()["progress"], 30);
    let screen = rig.keys("4");
    assert!(screen.lines().any(|l| l.contains("copy") && l.contains("30%")), "{screen}");
}

#[test]
fn a_running_job_is_cancelled_from_the_palette() {
    let Some(rig) = Rig::new() else { return };
    rig.keys(":start build\\n");
    rig.wait_for("build", |r| r.session("build").is_some());
    rig.keys(":cancel build\\ny");
    rig.wait_for("build to go", |r| r.session("build").is_none());
}

#[test]
fn without_tmux_a_job_still_outlives_hud() {
    let rig = Rig::without_tmux();
    let screen = rig.keys(":start build\\n");
    assert!(screen.contains("Start build · demo — done"), "{screen}");
    rig.wait_for("build to print", |r| r.session("build").is_some_and(|s| out(&s).contains("started in")));
    let s = rig.session("build").unwrap();
    assert_eq!(s["running"], true, "{s}");
    assert_eq!(s["kind"], "runner");
    assert_eq!(s["target"], "local");
    let pid: i32 = std::fs::read_to_string(rig.home().join(".local/state/hud/jobs").join(s["name"].as_str().unwrap()).join("pid")).unwrap().trim().parse().unwrap();
    assert!(alive(pid), "the job's process");
    // A second start leaves it alone.
    rig.keys(":start build\\n");
    assert_eq!(rig.session("build").unwrap()["created"], s["created"]);
    // Stop asks, then ends the whole group.
    rig.keys(":stop build\\ny");
    rig.wait_for("build to go", |r| r.session("build").is_none());
    let t = Instant::now();
    while alive(pid) {
        assert!(t.elapsed() < Duration::from_secs(5), "the job outlived stop");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn without_tmux_a_finished_job_keeps_its_exit_status() {
    let rig = Rig::without_tmux();
    rig.keys(":start quick\\n");
    rig.wait_for("quick to end", |r| r.session("quick").is_some_and(|s| s["running"] == false));
    let s = rig.session("quick").unwrap();
    assert_eq!(s["exit"], 3, "{s}");
    assert!(out(&s).contains("all done"));
    // And starts again over it.
    std::thread::sleep(Duration::from_millis(1100));
    rig.keys(":start quick\\n");
    rig.wait_for("a new run", |r| r.session("quick").is_some_and(|x| x["created"] != s["created"]));
}

fn alive(pid: i32) -> bool {
    Command::new("kill").arg("-0").arg(pid.to_string()).output().is_ok_and(|o| o.status.success())
}

fn jobs_dir(rig: &Rig) -> PathBuf {
    rig.home().join(".local/state/hud/jobs")
}

fn runner(rig: &Rig, args: &[&str]) -> std::process::Output {
    rig.cmd(env!("CARGO_BIN_EXE_hud")).arg("__runner").args(args).output().unwrap()
}

#[test]
fn a_stale_job_folder_never_signals_a_stranger() {
    use std::os::unix::process::CommandExt;
    let rig = Rig::without_tmux();
    // Someone else's program, leading its own group, holding a pid an old
    // job folder still names (the watcher died without writing its exit).
    let mut stranger = Command::new("sleep").arg("60").process_group(0).spawn().unwrap();
    let dir = jobs_dir(&rig).join("hud-demo-build-0000");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("meta"), r#"{"project":"demo","job":"build","created":1}"#).unwrap();
    std::fs::write(dir.join("pid"), stranger.id().to_string()).unwrap();
    let s = rig.session("build").unwrap();
    assert_eq!(s["running"], false, "a stale pid is not a running job: {s}");
    assert!(runner(&rig, &["stop", dir.to_str().unwrap()]).status.success());
    std::thread::sleep(Duration::from_millis(300));
    let still = stranger.try_wait().unwrap().is_none();
    let _ = stranger.kill();
    let _ = stranger.wait();
    assert!(still, "stop signalled a process that was not the job");
}

#[test]
fn stop_ends_a_job_that_ignores_the_polite_signal() {
    let rig = Rig::without_tmux();
    std::fs::write(
        rig.home().join(".config/hud/projects.yaml"),
        format!("- id: demo\n  root: {}\n  jobs:\n    - {{name: stubborn, run: [sh, -c, 'trap \"\" TERM; echo ready; sleep 40']}}\n", rig.dir.path().join("demo").display()),
    )
    .unwrap();
    rig.keys(":start stubborn\\n");
    rig.wait_for("ready", |r| r.session("stubborn").is_some_and(|s| out(&s).contains("ready")));
    let name = rig.session("stubborn").unwrap()["name"].as_str().unwrap().to_string();
    let pgid = std::fs::read_to_string(jobs_dir(&rig).join(&name).join("pid")).unwrap().trim().to_string();
    rig.keys(":stop stubborn\\ny");
    rig.wait_for("it to go", |r| r.session("stubborn").is_none());
    let t = Instant::now();
    loop {
        let left = Command::new("pgrep").arg("-g").arg(&pgid).output().unwrap();
        if left.stdout.is_empty() {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(6), "still running in the job's group: {}", String::from_utf8_lossy(&left.stdout));
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn two_starts_at_once_leave_one_job() {
    let rig = Rig::without_tmux();
    let dir = jobs_dir(&rig).join("hud-demo-race-0000");
    let d = dir.to_str().unwrap().to_string();
    let cwd = rig.dir.path().join("demo").to_str().unwrap().to_string();
    let codes: Vec<bool> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..4).map(|_| sc.spawn(|| runner(&rig, &["start", &d, "demo", "race", &cwd, "--", "sleep", "30"]).status.success())).collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(codes.iter().filter(|c| **c).count(), 1, "{codes:?}");
    std::thread::sleep(Duration::from_millis(300));
    let s = rig.session("race").unwrap_or_else(|| panic!("{:?}", rig.sessions()));
    assert_eq!(s["running"], true, "{s}");
}

#[test]
fn a_job_whose_folder_is_missing_fails_instead_of_running_at_home() {
    let Some(rig) = Rig::new() else { return };
    rig.keys(":start lost\\n");
    rig.wait_for("lost to end", |r| r.session("lost").is_some_and(|s| s["running"] == false));
    let s = rig.session("lost").unwrap();
    assert_ne!(s["exit"], 0, "{s}");
    assert!(!out(&s).contains("ran in"), "it ran somewhere else: {s}");
}

#[test]
fn sessions_json_shows_no_paths_outside_the_projects() {
    let Some(rig) = Rig::new() else { return };
    rig.keys(":start leak\\n");
    rig.wait_for("leak to print", |r| r.session("leak").is_some_and(|s| out(&s).contains("reading")));
    let raw = String::from_utf8(rig.cmd(env!("CARGO_BIN_EXE_hud")).args(["sessions", "--json"]).output().unwrap().stdout).unwrap();
    assert!(!raw.contains("/private/outside"), "{raw}");
}
