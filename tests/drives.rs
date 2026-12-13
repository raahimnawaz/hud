//! `hud drive …`: the file work behind drive rules, run as the real binary
//! in a fake HOME, so snapshots land in that HOME's state folder.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// hud sees `mounts` as the drives plugged in (HUD_TEST_DRIVES); every
/// folder under HOME named in CAPITALS or "card" is listed as a drive.
fn fixture(home: &Path) -> PathBuf {
    let mut drives = vec![];
    for e in std::fs::read_dir(home).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if e.path().is_dir() && (n == "card" || (n.chars().all(|c| c.is_ascii_uppercase()) && n != "UNPLUGGED")) {
            drives.push(format!(r#"{{"name":"{n}","mount":"{}","device":"","used":0,"total":1,"fs":"exfat","removable":true,"boot":false,"stick":false}}"#, e.path().display()));
        }
    }
    let f = home.join("drives.json");
    std::fs::write(&f, format!(r#"{{"drives":[{}],"ports":[]}}"#, drives.join(","))).unwrap();
    f
}

fn run(home: &Path, args: &[&str]) -> Output {
    let f = fixture(home);
    Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home)
        .env("HUD_TEST_DRIVES", f)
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

#[test]
fn eject_waits_for_a_running_copy() {
    let h = tempfile::tempdir().unwrap();
    let mount = h.path().join("BACKUP");
    std::fs::create_dir_all(&mount).unwrap();
    // A mirror holds the drive's lock while a slow source is read: here a
    // stand-in that holds it through `hud drive hold` for 600 ms.
    let f = fixture(h.path());
    let mut holder = Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(["drive", "hold", s(&mount), "600"])
        .env("HUD_TEST_DRIVES", &f)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", h.path())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(holder.stdout.take().unwrap()), &mut line).unwrap();
    assert_eq!(line.trim(), "holding");
    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(["drive", "eject", s(&mount)])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", h.path())
        .env("HUD_TEST_EJECT", "1")
        .output()
        .unwrap();
    let waited = started.elapsed();
    holder.wait().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("waiting for a copy to"), "{text}");
    assert!(text.contains("ejected"), "{text}");
    assert!(waited.as_millis() >= 200, "eject returned after {waited:?}, before the copy let go");
}

#[test]
fn erase_refuses_the_boot_volume_from_the_command_line() {
    let h = tempfile::tempdir().unwrap();
    let out = run(h.path(), &["drive", "erase", "/"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_folder_left_where_a_drive_was_is_not_written_to() {
    let h = tempfile::tempdir().unwrap();
    let src = h.path().join("a.gcode");
    std::fs::write(&src, "x").unwrap();
    // A mount point that outlived its drive: the folder is there, no drive is.
    let stale = h.path().join("UNPLUGGED");
    std::fs::create_dir_all(&stale).unwrap();
    let out = run(h.path(), &["drive", "copy", s(&src), s(&stale)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no longer mounted"));
    assert!(!stale.join("a.gcode").exists(), "nothing may land on the disk under it");
    let out = run(h.path(), &["drive", "mirror", s(h.path()), s(&stale.join("rover"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!stale.join("rover").exists());
}

#[test]
fn copies_to_one_drive_share_one_lock_however_the_path_is_written() {
    let h = tempfile::tempdir().unwrap();
    let mount = h.path().join("BACKUP");
    std::fs::create_dir_all(mount.join("sub")).unwrap();
    let a = h.path().join("a.txt");
    std::fs::write(&a, "x").unwrap();
    // A trailing slash and a folder inside the drive still copy, under the drive's own lock.
    assert!(run(h.path(), &["drive", "copy", s(&a), &format!("{}/", s(&mount))]).status.success());
    assert!(run(h.path(), &["drive", "copy", s(&a), s(&mount.join("sub"))]).status.success());
    // Eject keys on the drive's mount as listed; `hold` takes that same lock.
    assert!(run(h.path(), &["drive", "hold", s(&mount), "0"]).status.success());
    let locks: Vec<_> = std::fs::read_dir(h.path().join(".local/state/hud/drive-locks")).unwrap().collect();
    assert_eq!(locks.len(), 1, "copy and eject must share one lock: {locks:?}");
}

#[test]
fn two_copies_in_one_second_keep_both_snapshots() {
    let h = tempfile::tempdir().unwrap();
    let (src, dest) = (h.path().join("src"), h.path().join("card"));
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("a.gcode"), "original").unwrap();
    std::fs::write(src.join("a.gcode"), "first").unwrap();
    ok(h.path(), &["drive", "copy", s(&src.join("a.gcode")), s(&dest)]);
    std::fs::write(src.join("a.gcode"), "second").unwrap();
    ok(h.path(), &["drive", "copy", s(&src.join("a.gcode")), s(&dest)]);
    let mut kept: Vec<String> = snapshots(h.path()).iter().map(|p| std::fs::read_to_string(p).unwrap()).collect();
    kept.sort();
    assert_eq!(kept, ["first", "original"], "the original must survive a second copy");
}
