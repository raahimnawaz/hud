//! The audit log: one JSON line per action hud was asked to run, whatever the
//! outcome (done, failed, cancelled, denied, blocked). Each line is fsynced
//! before the result is shown, so pulling a stick cannot lose it.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::core::action::Action;
use crate::core::portable;

pub struct AuditLog {
    pub path: PathBuf,
    machine: String,
    machine_id: String,
    user: String,
}

impl AuditLog {
    pub fn new(path: Option<PathBuf>) -> Self {
        AuditLog {
            path: path.unwrap_or_else(|| portable::state_dir().join("audit.log")),
            machine: portable::machine_name(),
            machine_id: portable::machine_id(),
            user: std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_else(|_| "unknown".into()),
        }
    }

    pub fn record(&self, action: &Action, target: &str, outcome: &str, code: Option<i32>, detail: &str) -> Value {
        let mut entry = json!({
            "time": now_iso(),
            "machine": self.machine,
            "machine_id": self.machine_id,
            "user": self.user,
            "actor": if action.agent { "agent" } else { "owner" },
            "target": target,
            "action": action.title,
            "argv": action.argv,
            "danger": action.danger.name(),
            "outcome": outcome,
        });
        if let Some(c) = code {
            entry["returncode"] = c.into();
        }
        if !detail.is_empty() {
            entry["detail"] = detail.chars().take(500).collect::<String>().into();
        }
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "{entry}");
            let _ = f.flush();
            let _ = f.sync_all();
        }
        entry
    }

    #[cfg(test)]
    pub fn tail(&self, n: usize) -> Vec<Value> {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(n)..].iter().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }
}

/// UTC, second precision, `+00:00` suffix: the format the Python hud wrote.
pub fn now_iso() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::Danger;

    #[test]
    fn records_every_field() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(Some(dir.path().join("audit.log")));
        let a = Action::new("Restart", &["shutdown", "-r", "now"], Danger::Destructive);
        log.record(&a, "rig-01 (linux)", "failed", Some(1), "permission denied");
        let e = &log.tail(5)[0];
        assert_eq!(e["action"], "Restart");
        assert_eq!(e["argv"], json!(["shutdown", "-r", "now"]));
        assert_eq!(e["danger"], "DESTRUCTIVE");
        assert_eq!(e["outcome"], "failed");
        assert_eq!(e["returncode"], 1);
    }

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20433), (2025, 12, 11));
    }
}
