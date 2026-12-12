//! One-shot commands for scripts and agents: scan once, print JSON, exit.
//! No TUI, no audit entries, nothing written. Observe mode applies as in the
//! TUI: no other program's tools are started, and the output says so.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde_json::{json, Value};

use crate::app::{power_commands, App};
use crate::core::action::Command;
use crate::core::config::Config;
use crate::core::filetypes::FileTypes;
use crate::core::portable;
use crate::core::target::Target;
use crate::kicad::{build_bom, pick_root};
use crate::panels::bytool::{scan_files, FileEntry};
use crate::panels::machines;
use crate::panels::projects::{discover, scan, Project, ProjectsPanel, RepoState};
use crate::panels::systems::{run_inspector, Status, SystemsPanel};

pub const COMMANDS: [&str; 7] = ["status", "files", "bom", "apps", "machines", "actions", "mcp"];

/// Flags whose next argument is their value, not a command word.
const VALUED: [&str; 7] = ["--portable", "--snapshot", "--keys", "--theme", "--svg", "--wait", "--make-stick"];

/// The words on the command line that are not flags or flag values.
pub fn positionals(args: &[String]) -> Vec<String> {
    let mut out = vec![];
    let mut value_next = false;
    for a in args.iter().skip(1) {
        let is_flag = a.starts_with('-');
        // A value never starts with '-': `--snapshot --keys x` has none.
        if std::mem::take(&mut value_next) && !is_flag {
            continue;
        }
        if VALUED.contains(&a.as_str()) {
            value_next = true;
        } else if !is_flag {
            out.push(a.clone());
        }
    }
    out
}

/// Decide observe mode once, as the TUI does: a stick on a machine it has
/// not been unlocked on starts no other program's tools.
pub fn enter_mode() -> bool {
    let observe = portable::active().is_some() && !portable::KnownMachines::load(None).is_known(&portable::machine_id());
    portable::set_observing(observe);
    observe
}

/// The document for one command, as `hud <cmd> [name] --json` prints it.
/// Err is a message for the caller: a bad or ambiguous name, or a usage
/// mistake.
pub fn document(cmd: &str, name: Option<&str>, cfg: &Config) -> Result<Value, String> {
    let body = match (cmd, name) {
        ("status", _) => status(cfg),
        ("apps", n) => apps(cfg, n)?,
        ("machines", _) => machines(cfg),
        ("actions", None) => actions(cfg, None),
        (cmd @ ("files" | "bom" | "actions"), Some(n)) => {
            let projects = discover(cfg);
            let names: Vec<(&str, &str)> = projects.iter().map(|p| (p.id.as_str(), p.name.as_str())).collect();
            let p = &projects[find(&names, n, "project")?];
            match cmd {
                "files" => files(cfg, p),
                "bom" => bom(p),
                _ => actions(cfg, Some(p)),
            }
        }
        (cmd @ ("files" | "bom"), None) => return Err(format!("usage: hud {cmd} <project> --json")),
        (other, _) => return Err(format!("unknown command '{other}'; commands: {}", COMMANDS.join(", "))),
    };
    Ok(with_header(body))
}

/// `"schema"`, `"hud"` and `"mode"` first, then the body's fields.
pub fn with_header(body: Value) -> Value {
    let mut doc = json!({ "schema": 1, "hud": env!("CARGO_PKG_VERSION"), "mode": if portable::observing() { "observe" } else { "normal" } });
    if let (Value::Object(d), Value::Object(b)) = (&mut doc, body) {
        d.extend(b);
    }
    doc
}

/// Run the command named by `words` and return the exit code.
pub fn run(words: &[String], cfg: &Config) -> i32 {
    enter_mode();
    if words[0] == "mcp" {
        return crate::mcp::serve(cfg);
    }
    let doc = match document(&words[0], words.get(1).map(String::as_str), cfg) {
        Ok(d) => d,
        Err(msg) => {
            eprintln!("hud: {msg}");
            return 2;
        }
    };
    match writeln!(std::io::stdout(), "{}", serde_json::to_string_pretty(&doc).unwrap_or_default()) {
        Ok(()) => 0,
        // A closed pipe (`| head`) is the reader's choice, not an error.
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => 0,
        Err(e) => {
            eprintln!("hud: could not write the output: {e}");
            1
        }
    }
}

/// Which of `names` (id, display name) `query` means: an exact id, then an
/// exact name, then either ignoring case, then a unique id prefix ignoring
/// case. Two equally good matches are ambiguous, never a silent pick.
fn find(names: &[(&str, &str)], query: &str, kind: &str) -> Result<usize, String> {
    let all = || names.iter().map(|(id, _)| *id).collect::<Vec<_>>().join(", ");
    if query.is_empty() {
        return Err(format!("name a {kind}; {kind}s: {}", all()));
    }
    let q = query.to_lowercase();
    let tiers: [&dyn Fn(&str, &str) -> bool; 4] = [
        &|id, _| id == query,
        &|_, name| name == query,
        &|id, name| id.to_lowercase() == q || name.to_lowercase() == q,
        &|id, _| id.to_lowercase().starts_with(&q),
    ];
    for tier in tiers {
        let hits: Vec<usize> = (0..names.len()).filter(|&i| tier(names[i].0, names[i].1)).collect();
        match hits.as_slice() {
            [] => continue,
            [one] => return Ok(*one),
            many => return Err(format!("'{query}' matches {}", many.iter().map(|&i| names[i].0).collect::<Vec<_>>().join(", "))),
        }
    }
    Err(format!("no {kind} matches '{query}'; {kind}s: {}", all()))
}

fn null_if_empty(s: &str) -> Value {
    if s.is_empty() { Value::Null } else { Value::from(s) }
}

/// A repo or checkout; `root` makes a path inside the project relative.
fn repo(r: &RepoState, root: Option<&Path>) -> Value {
    let path = match root.and_then(|root| r.path.strip_prefix(root).ok()) {
        Some(p) if p.as_os_str().is_empty() => ".".to_string(),
        Some(p) => p.to_string_lossy().into_owned(),
        None => r.path.display().to_string(),
    };
    json!({
        "path": path,
        "is_repo": r.is_repo,
        "branch": null_if_empty(&r.branch),
        "ahead": r.ahead,
        "behind": r.behind,
        "dirty": r.dirty,
        "last_commit_age_s": r.age,
        "error": null_if_empty(&r.error),
    })
}

fn status(cfg: &Config) -> Value {
    let projects: Vec<Value> = scan(cfg, &Target::local())
        .iter()
        .map(|p| {
            let state = if p.repos.iter().any(|r| !r.error.is_empty()) {
                "error"
            } else if p.dirty() > 0 {
                "dirty"
            } else {
                "clean"
            };
            json!({
                "id": p.id,
                "name": p.name,
                "root": p.root.display().to_string(),
                "configured": !p.derived,
                "branch": p.branch_summary(),
                "state": state,
                "dirty": p.dirty(),
                "tags": p.caps.tags(),
                "repos": p.repos.iter().map(|r| repo(r, Some(&p.root))).collect::<Vec<_>>(),
                "checkouts": p.checkout_states.iter().map(|r| repo(r, None)).collect::<Vec<_>>(),
                "branches": p.branches.iter().map(|b| json!({ "name": b.name, "last_commit_age_s": b.age, "upstream": null_if_empty(&b.track) })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({ "projects": projects })
}

fn project_head(p: &Project) -> Value {
    json!({ "id": p.id, "name": p.name, "root": p.root.display().to_string() })
}

fn entry(f: &FileEntry) -> Value {
    json!({
        "path": f.rel.to_string_lossy(),
        "size": f.size,
        "modified": f.modified.and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()),
    })
}

fn files(cfg: &Config, p: &Project) -> Value {
    let listing = scan_files(&p.root, &FileTypes::from_apps(&cfg.apps));
    let platform = crate::core::platform::Platform::local();
    let installed = |tool: &str| -> Value {
        cfg.apps
            .iter()
            .filter_map(|a| crate::panels::systems::App::from_yaml(a, platform))
            .find(|a| a.id == tool)
            .map_or(Value::Null, |a| Value::from(a.installed_path().is_some()))
    };
    let groups: Vec<Value> = listing
        .groups
        .iter()
        .map(|g| {
            json!({
                "tool_id": g.tool_id,
                "tool_name": g.tool_name,
                "installed": installed(&g.tool_id),
                "files": g.files.iter().map(entry).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "project": project_head(p),
        "groups": groups,
        "other": listing.other.iter().map(entry).collect::<Vec<_>>(),
        "truncated": listing.truncated,
        "note": if listing.note.is_empty() { Value::Null } else { Value::from(listing.note) },
    })
}

fn bom(p: &Project) -> Value {
    let Some(root) = pick_root(&p.caps.schematics) else {
        return json!({ "project": project_head(p), "schematic": null, "total": 0, "sheets": 0, "lines": [], "unfootprinted": [], "ready": false, "error": null });
    };
    let b = build_bom(&root);
    json!({
        "project": project_head(p),
        "schematic": rel(&root, &p.root),
        "total": b.total,
        "sheets": b.sheets,
        "lines": b.lines.iter().map(|l| json!({ "value": l.value, "footprint": l.footprint, "quantity": l.quantity(), "references": l.references })).collect::<Vec<_>>(),
        "unfootprinted": b.unfootprinted,
        "ready": b.error.is_empty() && b.ready(),
        "error": if b.error.is_empty() { Value::Null } else { Value::from(b.error) },
    })
}

fn rel(path: &Path, root: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned()
}

/// Installed and running tools. Probes run only for an app named on the
/// command line: one CLI per installed tool would make every call slow.
fn apps(cfg: &Config, name: Option<&str>) -> Result<Value, String> {
    let mut sys = SystemsPanel::new(cfg);
    sys.refresh();
    let known = sys.apps.len();
    let present: Vec<usize> = (0..sys.apps.len()).filter(|&i| sys.apps[i].status != Status::Absent).collect();
    let pick = match name {
        Some(n) => {
            let names: Vec<(&str, &str)> = present.iter().map(|&i| (sys.apps[i].id.as_str(), sys.apps[i].name.as_str())).collect();
            Some(present[find(&names, n, "installed app")?])
        }
        None => None,
    };
    let target = Target::local();
    let list: Vec<Value> = present
        .iter()
        .filter(|&&i| pick.is_none_or(|p| p == i))
        .map(|&i| {
            let a = &sys.apps[i];
            let mut v = json!({
                "id": a.id,
                "name": a.name,
                "status": if a.status == Status::Running { "running" } else { "installed" },
            });
            if let Some(p) = &a.proc {
                v["pid"] = json!(p.pid);
                v["rss_mb"] = json!((p.rss_mb * 10.0).round() / 10.0);
                v["started"] = json!(p.started);
            }
            if name.is_some() {
                v["probes"] = a.inspectors.iter().map(|s| run_inspector(s, &target)).map(|r| json!({ "label": r.label, "rows": r.rows, "note": if r.note.is_empty() { Value::Null } else { Value::from(r.note) } })).collect();
            }
            v
        })
        .collect();
    Ok(json!({ "apps": list, "known": known }))
}

fn machines(cfg: &Config) -> Value {
    let mut ms = machines::discover(cfg);
    machines::probe_all(&mut ms);
    json!({ "machines": ms.iter().map(|m| json!({ "name": m.name, "host": m.host, "port": m.port, "source": m.source, "online": m.online })).collect::<Vec<_>>() })
}

/// `text` with every absolute path outside `roots` cut to its file name.
pub fn outside_paths_trimmed(text: &str, roots: &[&Path]) -> String {
    text.split(' ')
        .map(|w| {
            let p = Path::new(w);
            if w.starts_with('/') && !roots.iter().any(|r| p.starts_with(r)) {
                p.file_name().map_or("…".into(), |n| format!("…/{}", n.to_string_lossy()))
            } else {
                w.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn command(c: &Command, roots: &[&Path]) -> Value {
    json!({
        "id": c.id,
        "title": c.title,
        "subtitle": outside_paths_trimmed(&c.subtitle, roots),
        "danger": c.action.danger.name(),
        "target": c.action.target.clone().unwrap_or_else(|| "local".into()),
        "tags": c.tags,
    })
}

/// The actions hud offers, as the palette lists them. With a project, only
/// that project's own. No argv: it names install paths and system binaries
/// outside the project roots, and an agent acts by id.
fn actions(cfg: &Config, project: Option<&Project>) -> Value {
    let projects = discover(cfg);
    let roots: Vec<&Path> = projects.iter().map(|p| p.root.as_path()).collect();
    let cmds = match project {
        Some(p) => ProjectsPanel { projects: vec![p.clone()], ..Default::default() }.commands(),
        None => {
            let mut out = ProjectsPanel { projects: projects.clone(), ..Default::default() }.commands();
            let mut sys = SystemsPanel::new(cfg);
            sys.refresh();
            out.extend(sys.commands());
            // Remote hosts are not probed here, so only this machine's.
            out.extend(power_commands(&BTreeMap::from([("local".to_string(), Target::local())])));
            out
        }
    };
    let mut doc = json!({ "actions": App::unique(cmds).iter().map(|c| command(c, &roots)).collect::<Vec<_>>() });
    if let Some(p) = project {
        doc["project"] = project_head(p);
    }
    doc
}
