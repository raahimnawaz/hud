//! hud's own job runner, for this machine when it has no tmux (a borrowed
//! machine, a stick). `hud __runner start` hands the job to a detached
//! watcher in its own session and returns at once; the watcher runs the job
//! with its output in a log and writes the exit status when it ends. Each
//! job is a folder under the state dir: meta, pid, lock, log, exit. Like
//! tmux, the folder is the record, so a restarted hud finds the job again.
//!
//! The watcher holds an exclusive lock on DIR/lock for as long as it lives,
//! and only it writes DIR/pid, after taking the lock. A job counts as
//! running only while that lock is held, never on a pid alone: a pid outlives
//! its process and can name a stranger's later (after a crash, a reboot, a
//! stick moved to another machine), and hud must never signal one. Unix only;
//! elsewhere local jobs need tmux.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::core::portable;
use crate::core::session::{parse_capture, Kind, Session};

pub fn root() -> PathBuf {
    portable::state_dir().join("jobs")
}

/// Is the machine able to use tmux for local jobs?
pub fn have_tmux() -> bool {
    crate::panels::systems::which("tmux").is_some()
}

/// Local jobs go through the runner: no tmux, and a system it works on.
pub fn in_use() -> bool {
    cfg!(unix) && !have_tmux()
}

#[cfg(unix)]
fn try_lock(f: &std::fs::File) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    // SAFETY: flock on a descriptor this process owns.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(false)
    } else {
        Err(e)
    }
}

/// Is a watcher alive and holding this job's lock?
#[cfg(unix)]
fn held(dir: &Path) -> bool {
    match std::fs::File::open(dir.join("lock")) {
        // Taking it means nobody holds it; it is let go again on drop.
        Ok(f) => matches!(try_lock(&f), Ok(false)),
        Err(_) => false,
    }
}

#[cfg(not(unix))]
fn held(_: &Path) -> bool {
    false
}

#[cfg(unix)]
fn group_alive(pgid: i32) -> bool {
    // SAFETY: signal 0 only checks that the group has a member.
    unsafe { libc::kill(-pgid, 0) == 0 }
}

fn read(dir: &Path, f: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(f)).ok().map(|s| s.trim().to_string())
}

fn running(dir: &Path) -> bool {
    read(dir, "exit").is_none() && held(dir)
}

/// The argv that starts a job through the runner: this hud binary.
pub fn start_argv(name: &str, project: &str, job: &str, dir: &str, run: &[String]) -> Vec<String> {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "hud".into());
    let mut v = vec![exe, "__runner".into(), "start".into(), root().join(name).to_string_lossy().into_owned(), project.into(), job.into(), dir.into(), "--".into()];
    v.extend(run.iter().cloned());
    v
}

pub fn stop_argv(name: &str) -> Vec<String> {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "hud".into());
    vec![exe, "__runner".into(), "stop".into(), root().join(name).to_string_lossy().into_owned()]
}

/// A terminal following the job's log.
pub fn follow_line(name: &str) -> String {
    format!("tail -n 200 -f {}", crate::core::host::shell_quote(&root().join(name).join("log").to_string_lossy()))
}

/// Every job the runner holds.
pub fn list(capture: bool) -> Vec<Session> {
    let mut out = vec![];
    if !cfg!(unix) {
        return out;
    }
    for e in std::fs::read_dir(root()).into_iter().flatten().flatten() {
        let dir = e.path();
        let Some(meta) = read(&dir, "meta").and_then(|m| serde_json::from_str::<serde_json::Value>(&m).ok()) else { continue };
        let exit = read(&dir, "exit").and_then(|x| x.parse().ok());
        out.push(Session {
            target: "local".into(),
            name: e.file_name().to_string_lossy().into_owned(),
            project: meta["project"].as_str().unwrap_or("").into(),
            job: meta["job"].as_str().unwrap_or("").into(),
            created: meta["created"].as_u64().unwrap_or(0),
            attached: false,
            running: running(&dir),
            exit,
            output: if capture { tail(&dir.join("log")) } else { vec![] },
            kind: Kind::Runner,
        });
    }
    out
}

fn tail(log: &Path) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(log) else { return vec![] };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(16 * 1024)));
    let mut buf = vec![];
    let _ = f.read_to_end(&mut buf);
    parse_capture(&String::from_utf8_lossy(&buf))
}

/// `hud __runner start|watch|stop ...`. Returns the exit code.
pub fn main(args: &[String]) -> i32 {
    if !cfg!(unix) {
        eprintln!("hud: the job runner needs a Unix system; install tmux");
        return 2;
    }
    match args.first().map(String::as_str) {
        Some("start") => start(&args[1..]),
        Some("watch") => watch(&args[1..]),
        Some("stop") => stop(args.get(1).map(PathBuf::from)),
        _ => {
            eprintln!("hud: __runner start|watch|stop");
            2
        }
    }
}

fn split(args: &[String]) -> Option<(&[String], &[String])> {
    let at = args.iter().position(|a| a == "--")?;
    Some((&args[..at], &args[at + 1..]))
}

fn start(args: &[String]) -> i32 {
    let Some(([dir, project, job, cwd], run)) = split(args) else {
        eprintln!("hud: __runner start DIR PROJECT JOB CWD -- ARGV");
        return 2;
    };
    if run.is_empty() {
        eprintln!("hud: nothing to run");
        return 2;
    }
    let dir = PathBuf::from(dir);
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else { return 2 };
    if std::fs::create_dir_all(parent).is_err() {
        return 1;
    }
    // One start of a job at a time: two at once (the owner and an agent)
    // must not both clear the folder. Held until the watcher holds its own.
    let Ok(gate) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(parent.join(format!(".{}.start", name.to_string_lossy()))) else { return 1 };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: a blocking flock on a descriptor this process owns.
        unsafe { libc::flock(gate.as_raw_fd(), libc::LOCK_EX) };
    }
    if running(&dir) {
        eprintln!("already running: stop it first");
        return 1;
    }
    // A finished job's folder gives way to the new run.
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("hud: {}: {e}", dir.display());
        return 1;
    }
    let created = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let meta = serde_json::json!({ "project": project, "job": job, "created": created, "cwd": cwd, "run": run });
    if std::fs::write(dir.join("meta"), meta.to_string()).is_err() {
        return 1;
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| "hud".into());
    let mut cmd = Command::new(exe);
    cmd.args(["__runner", "watch"]).arg(&dir).arg(cwd).arg("--").args(run).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe. The watcher leads its own
        // session: it outlives this process and hud, and one signal to its
        // group stops the job with it.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("hud: could not start the runner: {e}");
            return 1;
        }
    };
    // The watcher writes its pid once it holds the lock.
    let t = std::time::Instant::now();
    while read(&dir, "pid").is_none() {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if t.elapsed() > std::time::Duration::from_secs(5) {
            eprintln!("hud: the runner did not start");
            return 1;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(gate);
    // The watcher is reaped by init once this process exits.
    if read(&dir, "pid").is_some() { 0 } else { 1 }
}

fn watch(args: &[String]) -> i32 {
    let Some(([dir, cwd], run)) = split(args) else { return 2 };
    let dir = PathBuf::from(dir);
    // Kept open, and so locked, until this process ends.
    let Ok(lock) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("lock")) else { return 1 };
    #[cfg(unix)]
    if !matches!(try_lock(&lock), Ok(true)) {
        return 1;
    }
    if std::fs::write(dir.join("pid"), std::process::id().to_string()).is_err() {
        return 1;
    }
    let Ok(log) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("log")) else { return 1 };
    let Ok(err) = log.try_clone() else { return 1 };
    let status = Command::new(&run[0]).args(&run[1..]).current_dir(cwd).stdin(Stdio::null()).stdout(log).stderr(err).status();
    let code = match status {
        Ok(s) => s.code().unwrap_or_else(|| {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                128 + s.signal().unwrap_or(0)
            }
            #[cfg(not(unix))]
            1
        }),
        Err(e) => {
            if let Ok(mut l) = std::fs::OpenOptions::new().append(true).open(dir.join("log")) {
                use std::io::Write;
                let _ = writeln!(l, "hud: could not run {}: {e}", run[0]);
            }
            127
        }
    };
    let _ = std::fs::write(dir.join("exit"), code.to_string());
    drop(lock);
    0
}

/// End the job and its whole group, then clear its folder, as kill-session
/// does for a tmux job. Only a job whose watcher still holds the lock is
/// signalled; its group is waited on, not just the watcher, so a job that
/// ignores TERM still gets KILL.
fn stop(dir: Option<PathBuf>) -> i32 {
    let ok = |d: &Path| d.join("meta").is_file() && d.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "jobs") && d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("hud-"));
    let Some(dir) = dir.filter(|d| ok(d)) else {
        eprintln!("hud: not a job folder");
        return 2;
    };
    #[cfg(unix)]
    if running(&dir) {
        if let Some(pgid) = read(&dir, "pid").and_then(|p| p.parse::<i32>().ok()).filter(|p| *p > 1) {
            // SAFETY: getpgid only reads; the watcher leads its own group
            // (setsid), so a pid that is not a group leader is not ours.
            if unsafe { libc::getpgid(pgid) } == pgid {
                // SAFETY: a negative pid signals the job's own group.
                unsafe { libc::kill(-pgid, libc::SIGTERM) };
                let t = std::time::Instant::now();
                while group_alive(pgid) && t.elapsed() < std::time::Duration::from_secs(3) {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                if group_alive(pgid) {
                    unsafe { libc::kill(-pgid, libc::SIGKILL) };
                }
            }
        }
    }
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("hud: {}: {e}", dir.display());
            1
        }
    }
}
