//! The Files tab's by-tool view, through the real binary and a fake HOME
//! holding one git repo.

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]).args(args).output().unwrap().status.success();
    assert!(ok);
}

fn home() -> tempfile::TempDir {
    let h = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(h.path().join(".config/hud")).unwrap();
    std::fs::write(h.path().join(".config/hud/config.toml"), "[projects]\nroots = [\"~\"]\n").unwrap();
    let repo = h.path().join("rover");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("board.kicad_sch"), "").unwrap();
    std::fs::write(repo.join("src/main.rs"), "").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "x"]);
    h
}

fn hud(home: &Path, keys: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(["--snapshot", "120x40", "--keys", keys])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home)
        .env("TERM", "xterm-256color")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn files_tab_opens_by_tool() {
    let h = home();
    let s = hud(h.path(), "2");
    assert!(s.contains("by tool"), "{s}");
    assert!(s.contains("KICAD"), "{s}");
    assert!(s.contains("CODE · rust"), "{s}");
}

#[test]
fn v_switches_to_folders() {
    let h = home();
    let s = hud(h.path(), "2v");
    assert!(s.contains("1 folders · 1 files"), "{s}");
    assert!(!s.contains("CODE · rust"), "{s}");
}

#[test]
fn big_repos_say_they_are_capped() {
    let h = home();
    for i in 0..=5000 {
        std::fs::write(h.path().join(format!("rover/src/f{i}.rs")), "").unwrap();
    }
    let s = hud(h.path(), "2");
    assert!(s.contains("first 5000 files"), "{s}");
}

#[test]
fn folder_keys_do_not_reach_the_hidden_grid() {
    let h = home();
    let s = hud(h.path(), "2.v");
    assert!(!s.contains("hidden shown"), "{s}");
}
