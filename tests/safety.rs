//! End to end: the real binary, a fresh stick and an empty fake HOME. These
//! are the promises portable mode makes to the owner of a machine hud has
//! never seen: it runs nothing and writes nothing until unlocked, and every
//! outcome lands in the stick's audit log.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Rig {
    _dir: tempfile::TempDir,
    stick: PathBuf,
    home: PathBuf,
    marker: PathBuf,
}

/// A stick with one harmless action on it: touch a marker file.
fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (stick, home) = (dir.path().join("stick"), dir.path().join("home"));
    let marker = dir.path().join("marker");
    std::fs::create_dir_all(stick.join("hud-data/config")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(stick.join("hud-portable.toml"), "version = 1\n").unwrap();
    std::fs::write(
        stick.join("hud-data/config/apps.yaml"),
        format!(
            "- id: probe\n  name: PROBE\n  detect: {{always: true}}\n  actions:\n    - {{key: t, title: touch marker, exec: [touch, {}]}}\n",
            marker.display()
        ),
    )
    .unwrap();
    Rig { _dir: dir, stick, home, marker }
}

fn hud(r: &Rig, keys: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(["--portable", r.stick.to_str().unwrap(), "--snapshot", "140x45", "--keys", keys])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", &r.home)
        .env("TERM", "xterm-256color")
        .current_dir(&r.stick)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn files(root: &Path) -> Vec<String> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            out.push(e.path().strip_prefix(root).unwrap().display().to_string());
            if e.path().is_dir() {
                stack.push(e.path());
            }
        }
    }
    out
}

fn outcomes(r: &Rig) -> Vec<serde_json::Value> {
    std::fs::read_to_string(r.stick.join("hud-data/audit.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn machine_name() -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hud")).arg("--machine-name").output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn unknown_machine_runs_nothing_and_writes_nothing() {
    let r = rig();
    let screen = hud(&r, ":touch marker\n\\e");
    assert!(screen.contains("PORTABLE · OBSERVE"), "{screen}");
    assert!(!r.marker.exists(), "the action ran in observe mode");
    assert_eq!(files(&r.home), Vec::<String>::new(), "hud wrote to the host");
    let log = outcomes(&r);
    assert_eq!(log.iter().map(|e| e["outcome"].as_str().unwrap()).collect::<Vec<_>>(), ["blocked: observe mode"]);
    assert!(!r.stick.join("hud-data/known-machines.json").exists());
}

#[test]
fn unlock_runs_the_action_and_is_remembered() {
    let r = rig();
    let screen = hud(&r, &format!(":touch marker\n{}\n", machine_name()));
    assert!(screen.contains("PORTABLE · UNLOCKED"), "{screen}");
    // The action is detached, so give touch a moment.
    for _ in 0..50 {
        if r.marker.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(r.marker.exists(), "the unlocked action did not run");
    assert_eq!(files(&r.home), Vec::<String>::new(), "hud wrote to the host");
    let log = outcomes(&r);
    assert_eq!(log.iter().map(|e| e["outcome"].as_str().unwrap()).collect::<Vec<_>>(), ["unlocked", "done"]);
    assert_eq!(log[1]["argv"], serde_json::json!(["touch", r.marker.display().to_string()]));

    // A second session on the same machine starts unlocked.
    std::fs::remove_file(&r.marker).unwrap();
    assert!(hud(&r, "").contains("PORTABLE · UNLOCKED"));
}

#[test]
fn a_tampered_stick_refuses_to_start() {
    let r = rig();
    let exe = r.stick.join("bin/macos-arm64/hud/hud");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_hud"), &exe).unwrap();
    // Hash the stick as built, then change the program on it.
    let out = Command::new("shasum").args(["-a", "256"]).arg(&exe).output().unwrap();
    let digest = String::from_utf8(out.stdout).unwrap().split_whitespace().next().unwrap().to_string();
    std::fs::write(r.stick.join("manifest.json"), format!("{{\"version\":1,\"files\":{{\"bin/macos-arm64/hud/hud\":\"{digest}\"}}}}")).unwrap();
    let ok = Command::new(&exe).args(["--snapshot", "80x24"]).env("HOME", &r.home).output().unwrap();
    assert!(ok.status.success(), "the intact stick should start: {}", String::from_utf8_lossy(&ok.stderr));
    std::fs::OpenOptions::new().append(true).open(&exe).map(|mut f| std::io::Write::write_all(&mut f, b"x")).unwrap().unwrap();
    let bad = Command::new(&exe).args(["--snapshot", "80x24"]).env("HOME", &r.home).output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("does not match"));
}

#[test]
fn observe_mode_does_not_make_tmux_folders() {
    if Command::new("tmux").arg("-V").output().is_err() {
        return;
    }
    let r = rig();
    let tmp = r.home.parent().unwrap().join("tmuxtmp");
    std::fs::create_dir_all(&tmp).unwrap();
    for args in [vec!["--snapshot", "140x45"], vec!["sessions", "--json"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_hud"))
            .arg("--portable")
            .arg(&r.stick)
            .args(&args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", &r.home)
            .env("TERM", "xterm-256color")
            .env("TMUX_TMPDIR", &tmp)
            .current_dir(&r.stick)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    assert_eq!(files(&tmp), Vec::<String>::new(), "observe mode wrote tmux's folder");
}
