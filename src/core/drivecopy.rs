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
    let result = match a.as_slice() {
        ["copy", src, dest] => copy(Path::new(src), Path::new(dest)),
        ["mirror", src, dest] => mirror(Path::new(src), Path::new(dest)),
        _ => {
            eprintln!("usage: hud drive copy FILE DEST_DIR | mirror SRC_DIR DEST_DIR");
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

#[derive(Default)]
struct Tally {
    copied: usize,
    skipped: usize,
    snapshotted: usize,
}

/// Where a copy to `mount` holds its lock; eject waits on the same file.
pub fn drive_lock(mount: &Path) -> PathBuf {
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
    if !dest_dir.is_dir() {
        return Err(gone(dest_dir));
    }
    let name = src.file_name().ok_or_else(|| format!("{} is not a file", src.display()))?;
    let mount = mount_of(dest_dir);
    let _lock = lock(&mount, &format!("waiting for another copy to {}", mount.display())).map_err(|e| e.to_string())?;
    let mut t = Tally::default();
    let snaps = snapshot_root();
    put(src, &dest_dir.join(name), &mount, &snaps, false, &mut t)?;
    println!("copied 1/1 (100%) {}", name.to_string_lossy());
    Ok(t)
}

fn mirror(src: &Path, dest: &Path) -> Result<Tally, String> {
    let parent = dest.parent().unwrap_or(dest);
    if !parent.is_dir() {
        return Err(gone(parent));
    }
    if !src.is_dir() {
        return Err(format!("{} is not a folder", src.display()));
    }
    let mount = mount_of(parent);
    let _lock = lock(&mount, &format!("waiting for another copy to {}", mount.display())).map_err(|e| e.to_string())?;
    let mut files = vec![];
    walk(src, Path::new(""), &mut files);
    let snaps = snapshot_root();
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

fn snapshot_root() -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    portable::state_dir().join("snapshots").join(stamp)
}

/// Copy one file; when `skip_same`, a destination with the same size and
/// modified time is left alone. Anything overwritten is snapshotted first.
fn put(src: &Path, dest: &Path, mount: &Path, snaps: &Path, skip_same: bool, t: &mut Tally) -> Result<(), String> {
    let sm = fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if let Ok(dm) = fs::metadata(dest) {
        if skip_same && dm.len() == sm.len() && dm.modified().ok() == sm.modified().ok() {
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
