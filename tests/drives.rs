//! `hud drive …`: the file work behind drive rules, run as the real binary
//! in a fake HOME, so snapshots land in that HOME's state folder.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home)
        .output()
        .unwrap()
}

fn ok(home: &Path, args: &[&str]) -> String {
    let out = run(home, args);
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn snapshots(home: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { walk(&p, out) } else { out.push(p) }
        }
    }
    let mut out = vec![];
    walk(&home.join(".local/state/hud/snapshots"), &mut out);
    out
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn copy_snapshots_what_it_overwrites() {
    let h = tempfile::tempdir().unwrap();
    let (src, dest) = (h.path().join("src"), h.path().join("card"));
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a.gcode"), "new").unwrap();
    std::fs::write(dest.join("a.gcode"), "old").unwrap();
    let out = ok(h.path(), &["drive", "copy", s(&src.join("a.gcode")), s(&dest)]);
    assert!(out.contains("done: 1 copied, 0 skipped, 1 snapshotted"), "{out}");
    assert_eq!(std::fs::read_to_string(dest.join("a.gcode")).unwrap(), "new");
    let snaps = snapshots(h.path());
    assert_eq!(snaps.len(), 1, "{snaps:?}");
    assert!(snaps[0].ends_with("card/a.gcode"), "{snaps:?}");
    assert_eq!(std::fs::read_to_string(&snaps[0]).unwrap(), "old");
}

#[test]
fn a_newer_destination_file_is_still_snapshotted() {
    let h = tempfile::tempdir().unwrap();
    let (src, dest) = (h.path().join("src"), h.path().join("card"));
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a.uf2"), "older build").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(dest.join("a.uf2"), "newer build").unwrap();
    ok(h.path(), &["drive", "copy", s(&src.join("a.uf2")), s(&dest)]);
    let snaps = snapshots(h.path());
    assert_eq!(snaps.len(), 1);
    assert_eq!(std::fs::read_to_string(&snaps[0]).unwrap(), "newer build");
}

#[test]
fn mirror_never_deletes_and_skips_unchanged() {
    let h = tempfile::tempdir().unwrap();
    let (src, drive) = (h.path().join("rover"), h.path().join("BACKUP"));
    for d in ["src", "target/debug", ".venv/lib", ".git"] {
        std::fs::create_dir_all(src.join(d)).unwrap();
    }
    std::fs::write(src.join("src/main.rs"), "fn main() {}").unwrap();
    std::fs::write(src.join("target/debug/big"), "x").unwrap();
    std::fs::write(src.join(".venv/lib/x.py"), "x").unwrap();
    std::fs::write(src.join(".git/HEAD"), "ref: refs/heads/main").unwrap();
    std::fs::create_dir_all(drive.join("rover")).unwrap();
    std::fs::write(drive.join("rover/keep.txt"), "mine").unwrap();
    let dest = drive.join("rover");

    let first = ok(h.path(), &["drive", "mirror", s(&src), s(&dest)]);
    assert!(first.contains("done: 2 copied"), "{first}");
    assert!(dest.join("src/main.rs").is_file());
    assert!(dest.join(".git/HEAD").is_file());
    assert!(!dest.join("target").exists() && !dest.join(".venv").exists());
    assert_eq!(std::fs::read_to_string(dest.join("keep.txt")).unwrap(), "mine");

    let second = ok(h.path(), &["drive", "mirror", s(&src), s(&dest)]);
    assert!(second.contains("done: 0 copied, 2 skipped"), "{second}");
}

#[test]
fn a_missing_destination_is_no_longer_mounted() {
    let h = tempfile::tempdir().unwrap();
    let src = h.path().join("a.gcode");
    std::fs::write(&src, "x").unwrap();
    let gone = h.path().join("UNPLUGGED");
    let out = run(h.path(), &["drive", "copy", s(&src), s(&gone)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no longer mounted"), "{}", String::from_utf8_lossy(&out.stderr));
    let out = run(h.path(), &["drive", "mirror", s(h.path()), s(&gone.join("rover"))]);
    assert_eq!(out.status.code(), Some(1));
}
