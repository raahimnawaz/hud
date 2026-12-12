//! Portable mode: hud running from a USB stick.
//!
//! A stick is a folder holding `hud-portable.toml`. Everything hud writes goes
//! under `<stick>/hud-data/`: settings, the audit log, known machines, SSH
//! sockets. The host is read, never written to. File formats match the Python
//! hud, so a stick works with either.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub const MARKER: &str = "hud-portable.toml";

#[derive(Clone, Debug)]
pub struct Stick {
    pub root: PathBuf,
}

impl Stick {
    pub fn data(&self) -> PathBuf {
        self.root.join("hud-data")
    }
    pub fn config(&self) -> PathBuf {
        self.data().join("config")
    }
    pub fn ssh(&self) -> PathBuf {
        self.data().join("ssh")
    }
}

static ACTIVE: OnceLock<Stick> = OnceLock::new();
static OBSERVING: AtomicBool = AtomicBool::new(false);

/// Where the stick is, or None when hud runs normally: `--portable PATH`,
/// then `HUD_PORTABLE_ROOT`, then the folders above the running program.
pub fn find_root(args: &[String]) -> Option<PathBuf> {
    if let Some(i) = args.iter().position(|a| a == "--portable") {
        if let Some(p) = args.get(i + 1) {
            return Some(absolute(Path::new(p)));
        }
    }
    if let Ok(env) = std::env::var("HUD_PORTABLE_ROOT") {
        if !env.is_empty() {
            return Some(absolute(Path::new(&env)));
        }
    }
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    exe.ancestors().skip(1).find(|p| p.join(MARKER).is_file()).map(Path::to_path_buf)
}

fn absolute(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join(p))
}

/// Point every write at the stick. Call once, before anything reads config.
pub fn activate(root: PathBuf) -> std::io::Result<Stick> {
    let stick = Stick { root };
    for d in [stick.config(), stick.data().join("cache"), stick.data().join("state"), stick.ssh()] {
        std::fs::create_dir_all(d)?;
    }
    let _ = ACTIVE.set(stick.clone());
    Ok(stick)
}

pub fn active() -> Option<&'static Stick> {
    ACTIVE.get()
}

/// While true, hud starts no other program's tools on the host: they write
/// their own logs and caches there (`code --version` leaves 14 files).
pub fn set_observing(v: bool) {
    OBSERVING.store(v, Ordering::SeqCst);
}

pub fn observing() -> bool {
    OBSERVING.load(Ordering::SeqCst)
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default()
}

/// The account's own home, from the user database rather than $HOME. ssh
/// reads ~/.ssh from here whatever $HOME says.
/// Looked up once: with a directory service behind it the lookup can be slow.
#[cfg(unix)]
pub fn account_home() -> Option<PathBuf> {
    static HOME: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        use std::ffi::CStr;
        let mut size = 4096;
        loop {
            let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
            let mut buf = vec![0 as libc::c_char; size];
            let mut out: *mut libc::passwd = std::ptr::null_mut();
            // SAFETY: getpwuid_r writes into pw and buf, both live for the
            // call, and sets out to &pw on success; pw_dir points into buf,
            // which is read before it is dropped.
            let rc = unsafe { libc::getpwuid_r(libc::getuid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) };
            if rc == libc::ERANGE && size < 1 << 20 {
                size *= 4;
                continue;
            }
            if rc != 0 || out.is_null() || pw.pw_dir.is_null() {
                return None;
            }
            let dir = unsafe { CStr::from_ptr(pw.pw_dir) };
            return Some(PathBuf::from(dir.to_string_lossy().into_owned()));
        }
    })
    .clone()
}

#[cfg(not(unix))]
pub fn account_home() -> Option<PathBuf> {
    None
}

pub fn state_dir() -> PathBuf {
    if let Some(s) = active() {
        return s.data();
    }
    let base = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local").join("state"));
    base.join("hud")
}

/// `%C` is a hash of the connection, which keeps the socket path short:
/// macOS caps Unix socket paths near 104 bytes.
pub fn control_path() -> String {
    control_path_for(active())
}

pub fn control_path_for(stick: Option<&Stick>) -> String {
    match stick {
        Some(s) => s.ssh().join("cm-%C").to_string_lossy().into_owned(),
        // %C is a hash of host, port and user: short enough for macOS's
        // 104-byte socket path limit under most homes.
        None => home().join(".ssh/cm-%C").to_string_lossy().into_owned(),
    }
}

/// A stable id for this computer, hashed so the stick never stores the raw
/// hardware identifier. Same recipe as the Python hud.
pub fn machine_id() -> String {
    let mut raw = String::new();
    if cfg!(target_os = "macos") {
        if let Ok(out) = std::process::Command::new("ioreg").args(["-rd1", "-c", "IOPlatformExpertDevice"]).output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if line.contains("IOPlatformUUID") {
                    raw = line.rsplit('=').next().unwrap_or("").trim().trim_matches('"').to_string();
                }
            }
        }
    } else if cfg!(target_os = "linux") {
        for p in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
            if let Ok(s) = std::fs::read_to_string(p) {
                raw = s.trim().to_string();
                break;
            }
        }
    } else if cfg!(target_os = "windows") {
        if let Ok(out) = std::process::Command::new("reg")
            .args(["query", r"HKLM\SOFTWARE\Microsoft\Cryptography", "/v", "MachineGuid"])
            .output()
        {
            raw = String::from_utf8_lossy(&out.stdout).split_whitespace().last().unwrap_or("").to_string();
        }
    }
    if raw.is_empty() {
        raw = full_hostname();
    }
    let digest = Sha256::digest(raw.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn full_hostname() -> String {
    hostname::get().map(|h| h.to_string_lossy().into_owned()).unwrap_or_else(|_| "unknown".into())
}

/// The short host name: what you type to unlock an unknown machine.
pub fn machine_name() -> String {
    full_hostname().split('.').next().unwrap_or("unknown").to_string()
}

pub struct KnownMachines {
    path: PathBuf,
    data: Map<String, Value>,
}

impl KnownMachines {
    pub fn load(path: Option<PathBuf>) -> Self {
        let path = path.unwrap_or_else(|| state_dir().join("known-machines.json"));
        let data = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        KnownMachines { path, data }
    }

    pub fn is_known(&self, id: &str) -> bool {
        self.data.contains_key(id)
    }

    pub fn remember(&mut self, id: &str, name: &str) -> std::io::Result<()> {
        let mut entry = Map::new();
        entry.insert("name".into(), name.into());
        entry.insert("first_unlocked".into(), crate::core::audit::now_iso().into());
        self.data.insert(id.into(), Value::Object(entry));
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&self.data)?)?;
        std::fs::rename(tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_beats_env() {
        let args = vec!["hud".to_string(), "--portable".into(), "/tmp/flag".into()];
        assert_eq!(find_root(&args).unwrap().file_name().unwrap(), "flag");
    }

    #[test]
    fn machine_id_is_hashed_and_stable() {
        let id = machine_id();
        assert_eq!(id.len(), 16);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(id, machine_id());
    }

    #[test]
    fn known_machines_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known.json");
        let mut k = KnownMachines::load(Some(path.clone()));
        assert!(!k.is_known("abc"));
        k.remember("abc", "garage-pc").unwrap();
        assert!(KnownMachines::load(Some(path.clone())).is_known("abc"));
        // The file format is shared with sticks written by older builds.
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(doc["abc"]["name"], "garage-pc");
    }
}

#[cfg(test)]
mod stick_tests {
    use super::*;

    #[test]
    fn ssh_sockets_live_on_the_stick() {
        let stick = Stick { root: PathBuf::from("/Volumes/HUD") };
        let p = control_path_for(Some(&stick));
        assert!(p.starts_with("/Volumes/HUD/hud-data/ssh/"), "{p}");
        // macOS caps socket paths near 104 bytes; %C keeps it short.
        assert!(p.ends_with("%C"));
        // Off a stick: hud's home, which ssh would not pick on its own when
        // $HOME is not the account's home.
        assert_eq!(control_path_for(None), home().join(".ssh/cm-%C").to_string_lossy());
    }
}
