//! `hud drive copy|mirror`: the file work behind drive rules. Run as hud
//! itself, so an Action stays an argv and the same code runs on every OS.
//! Nothing here deletes at the destination; a file about to be overwritten
//! is first saved under `snapshots/` in hud's state folder.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::core::portable;

/// Folders a mirror leaves out: rebuilt from the project, never its record.
const SKIP_DIRS: [&str; 6] = [".venv", "venv", "target", "node_modules", "__pycache__", ".pio"];

pub fn main(args: &[String]) -> i32 {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["eject", mount] => return eject(Path::new(mount)),
        ["erase", mount] => return erase(Path::new(mount)),
        // Tests only: hold a drive's lock as a running copy would.
        ["hold", mount, ms] if cfg!(debug_assertions) => {
            let _l = lock(Path::new(mount), "").expect("lock");
            println!("holding");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            std::thread::sleep(std::time::Duration::from_millis(ms.parse().unwrap_or(0)));
            return 0;
        }
        _ => {}
    }
    let result = match a.as_slice() {
        ["copy", src, dest] => copy(Path::new(src), Path::new(dest)),
        ["mirror", src, dest] => mirror(Path::new(src), Path::new(dest)),
        _ => {
            eprintln!("usage: hud drive copy FILE DEST_DIR | mirror SRC_DIR DEST_DIR | eject MOUNT | erase MOUNT");
            return 2;
        }
    };
    match result {
        Ok(t) => {
            println!("done: {} copied, {} skipped, {} snapshotted", t.copied, t.skipped, t.snapshotted);
            0
        }
        Err(e) => {
            eprintln!("hud: {e}");
            1
        }
    }
}

/// The drive mounted at `mount`, as hud lists drives now.
fn mounted(mount: &Path) -> Option<crate::core::drives::Drive> {
    let mount: PathBuf = mount.components().collect();
    crate::core::drives::list().into_iter().find(|d| d.mount == mount)
}

/// The listed drive `path` is on: the one whose mount is the longest
/// prefix. None when no drive holds it, as for a folder left where a drive
/// was mounted: writing there would fill the disk under it.
fn drive_for(path: &Path) -> Option<crate::core::drives::Drive> {
    let path: PathBuf = path.components().collect();
    crate::core::drives::list().into_iter().filter(|d| path.starts_with(&d.mount)).max_by_key(|d| d.mount.components().count())
}

/// Wait for any copy to the drive, then eject it.
fn eject(mount: &Path) -> i32 {
    let _lock = match lock(mount, &format!("waiting for a copy to {} to finish", mount.display())) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hud: {e}");
            return 1;
        }
    };
    // Tests stand in for the OS's eject; release builds never do.
    if cfg!(debug_assertions) && std::env::var_os("HUD_TEST_EJECT").is_some() {
        println!("ejected {}", mount.display());
        return 0;
    }
    let Some(d) = mounted(mount) else {
        eprintln!("hud: {}", gone(mount));
        return 1;
    };
    let Some(argv) = crate::core::drives::eject_argv(crate::core::platform::Platform::local(), &d) else {
        eprintln!("hud: refusing to eject {}: the boot volume, the stick, or an OS hud doesn't eject on", mount.display());
        return 2;
    };
    finish(&argv, &format!("ejected {}", d.name))
}

/// Erase the drive in its own format and name. Checked again here, whatever
/// offered it: never the boot volume, never the stick.
fn erase(mount: &Path) -> i32 {
    let stick = portable::active().map(|s| mount_of(&s.root));
    if mount == Path::new("/") || stick.as_deref() == Some(mount) {
        eprintln!("hud: refusing to erase {}: it is the boot volume or the stick hud runs from", mount.display());
        return 2;
    }
    let Some(d) = mounted(mount) else {
        eprintln!("hud: {}", gone(mount));
        return 1;
    };
    let Some(argv) = crate::core::drives::erase_argv(crate::core::platform::Platform::local(), &d) else {
        eprintln!("hud: refusing to erase {}: hud can't recreate its format ({}) here", mount.display(), d.fs);
        return 2;
    };
    let _lock = match lock(mount, &format!("waiting for a copy to {} to finish", mount.display())) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hud: {e}");
            return 1;
        }
    };
    finish(&argv, &format!("erased {}", d.name))
}

fn finish(argv: &[String], done: &str) -> i32 {
    let c = crate::core::host::run_local(argv, std::time::Duration::from_secs(120));
    print!("{}", c.stdout);
    if c.ok() {
        println!("{done}");
        0
    } else {
        eprint!("{}", c.stderr);
        1
    }
}

#[derive(Default)]
struct Tally {
    copied: usize,
    skipped: usize,
    snapshotted: usize,
}

/// Where a copy to `mount` holds its lock; eject waits on the same file.
pub fn drive_lock(mount: &Path) -> PathBuf {
    // One key however the path is written: "/Volumes/X/" is "/Volumes/X".
    let mount: PathBuf = mount.components().collect();
    let hash = Sha256::digest(mount.to_string_lossy().as_bytes());
    let hex: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    portable::state_dir().join("drive-locks").join(hex)
}

/// An exclusive flock held until dropped. `waiting` is printed once if
/// another holder makes this one wait.
pub struct Lock(#[allow(dead_code)] File);

pub fn lock(mount: &Path, waiting: &str) -> std::io::Result<Lock> {
    let path = drive_lock(mount);
    fs::create_dir_all(path.parent().unwrap())?;
    let f = File::options().create(true).truncate(false).write(true).open(&path)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            println!("{waiting}");
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(Lock(f))
}

/// The volume `path` lives on: the highest ancestor on the same device.
pub fn mount_of(path: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(dev) = fs::metadata(path).map(|m| m.dev()) else { return path.to_path_buf() };
        let mut mount = path.to_path_buf();
        for a in path.ancestors().skip(1) {
            match fs::metadata(a) {
                Ok(m) if m.dev() == dev => mount = a.to_path_buf(),
                _ => break,
            }
        }
        mount
    }
    #[cfg(not(unix))]
    {
        path.ancestors().last().unwrap_or(path).to_path_buf()
    }
}

fn gone(dest: &Path) -> String {
    format!("{} is no longer mounted", dest.display())
}

fn copy(src: &Path, dest_dir: &Path) -> Result<Tally, String> {
    let drive = drive_for(dest_dir).filter(|_| dest_dir.is_dir()).ok_or_else(|| gone(dest_dir))?;
    let name = src.file_name().ok_or_else(|| format!("{} is not a file", src.display()))?;
    let _lock = lock(&drive.mount, &format!("waiting for another copy to {}", drive.name)).map_err(|e| e.to_string())?;
    let mut t = Tally::default();
    let snaps = snapshot_root().join(&drive.name);
    put(src, &dest_dir.join(name), &drive.mount, &snaps, false, &mut t)?;
    println!("copied 1/1 (100%) {}", name.to_string_lossy());
    Ok(t)
}

fn mirror(src: &Path, dest: &Path) -> Result<Tally, String> {
    let parent = dest.parent().unwrap_or(dest);
    let drive = drive_for(parent).filter(|_| parent.is_dir()).ok_or_else(|| gone(parent))?;
    if !src.is_dir() {
        return Err(format!("{} is not a folder", src.display()));
    }
    let mount = drive.mount.clone();
    let _lock = lock(&mount, &format!("waiting for another copy to {}", drive.name)).map_err(|e| e.to_string())?;
    let mut files = vec![];
    walk(src, Path::new(""), &mut files);
    let snaps = snapshot_root().join(&drive.name);
    let mut t = Tally::default();
    let total = files.len().max(1);
    for (i, rel) in files.iter().enumerate() {
        put(&src.join(rel), &dest.join(rel), &mount, &snaps, true, &mut t)?;
        println!("copied {}/{} ({}%) {}", i + 1, files.len(), (i + 1) * 100 / total, rel.display());
    }
    Ok(t)
}

/// Every regular file under `dir`, relative to the mirror's source, with
/// SKIP_DIRS left out. Symlinks are not followed.
fn walk(root: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root.join(rel)) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(ft) = e.file_type() else { continue };
        let r = rel.join(e.file_name());
        if ft.is_dir() {
            if !SKIP_DIRS.iter().any(|s| e.file_name() == *s) {
                walk(root, &r, out);
            }
        } else if ft.is_file() {
            out.push(r);
        }
    }
}

/// A new folder per run: the time, then the process id, so two runs in
/// one second never write into each other's snapshots.
fn snapshot_root() -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    portable::state_dir().join("snapshots").join(format!("{stamp}-{}", std::process::id()))
}

/// Whether a copy still matches its source. Drives keep coarse clocks
/// (exFAT 10 ms, FAT32 2 s), so times within 2 s are the same time.
fn unchanged(src_len: u64, src: std::time::SystemTime, dst_len: u64, dst: std::time::SystemTime) -> bool {
    let apart = src.duration_since(dst).or_else(|_| dst.duration_since(src)).unwrap_or_default();
    src_len == dst_len && apart <= std::time::Duration::from_secs(2)
}

/// Copy one file; when `skip_same`, a destination with the same size and
/// modified time is left alone. Anything overwritten is snapshotted first.
fn put(src: &Path, dest: &Path, mount: &Path, snaps: &Path, skip_same: bool, t: &mut Tally) -> Result<(), String> {
    let sm = fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if let Ok(dm) = fs::metadata(dest) {
        let same = match (sm.modified(), dm.modified()) {
            (Ok(a), Ok(b)) => unchanged(sm.len(), a, dm.len(), b),
            _ => false,
        };
        if skip_same && same {
            t.skipped += 1;
            return Ok(());
        }
        let rel = dest.strip_prefix(mount).unwrap_or(dest);
        let keep = snaps.join(rel.strip_prefix("/").unwrap_or(rel));
        fs::create_dir_all(keep.parent().unwrap()).map_err(|e| e.to_string())?;
        fs::copy(dest, &keep).map_err(|e| format!("snapshot of {}: {e}", dest.display()))?;
        t.snapshotted += 1;
    }
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    fs::copy(src, dest).map_err(|e| format!("{} → {}: {e}", src.display(), dest.display()))?;
    if let Ok(m) = sm.modified() {
        let _ = File::options().write(true).open(dest).and_then(|f| f.set_modified(m));
    }
    t.copied += 1;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn coarse_drive_clocks_still_count_as_unchanged() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_nanos(1_797_112_451_148_020_358);
        let exfat = SystemTime::UNIX_EPOCH + Duration::from_nanos(1_797_112_451_140_000_000);
        let fat32 = t - Duration::from_millis(1_900);
        assert!(unchanged(10, t, 10, exfat), "exFAT keeps 10 ms");
        assert!(unchanged(10, t, 10, fat32), "FAT32 keeps 2 s");
        assert!(!unchanged(10, t, 10, t - Duration::from_secs(3)));
        assert!(!unchanged(10, t, 11, t), "a different size is a change");
    }
}
