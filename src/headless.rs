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

pub const COMMANDS: [&str; 6] = ["status", "files", "bom", "apps", "machines", "actions"];

/// Flags whose next argument is their value, not a command word.
const VALUED: [&str; 7] = ["--portable", "--snapshot", "--keys", "--theme", "--svg", "--wait", "--make-stick"];

/// The words on the command line that are not flags or flag values.
pub fn positionals(args: &[String]) -> Vec<String> {
    let mut out = vec![];
    let mut skip = false;
    for a in args.iter().skip(1) {
        if skip {
            skip = false;
        } else if VALUED.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with('-') {
            out.push(a.clone());
        }
    }
    out
}

/// Run the command named by `words` and return the exit code.
pub fn run(words: &[String], cfg: &Config) -> i32 {
    let observe = portable::active().is_some() && !portable::KnownMachines::load(None).is_known(&portable::machine_id());
    portable::set_observing(observe);
    let name = words.get(1).map(String::as_str);
    let body = match (words[0].as_str(), name) {
        ("status", _) => status(cfg),
        ("apps", n) => apps(cfg, n),
        ("machines", _) => machines(cfg),
        ("actions", None) => actions(cfg, None),
        (cmd @ ("files" | "bom" | "actions"), Some(n)) => {
            let projects = discover(cfg);
            match find(&projects, n) {
                Ok(p) => match cmd {
                    "files" => files(cfg, p),
                    "bom" => bom(p),
                    _ => actions(cfg, Some(p)),
                },
                Err(msg) => {
                    eprintln!("hud: {msg}");
                    return 2;
                }
            }
        }
        (cmd @ ("files" | "bom"), None) => {
            eprintln!("usage: hud {cmd} <project> --json");
            return 2;
        }
        (other, _) => {
            eprintln!("hud: unknown command '{other}'; commands: {}", COMMANDS.join(", "));
            return 2;
        }
    };
    let mut doc = json!({ "schema": 1, "hud": env!("CARGO_PKG_VERSION"), "mode": if observe { "observe" } else { "normal" } });
    if let (Value::Object(d), Value::Object(b)) = (&mut doc, body) {
        d.extend(b);
    }
    // A closed pipe (`| head`) is the reader's choice, not an error.
    let _ = writeln!(std::io::stdout(), "{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
    0
}

/// Exact id, then exact name, then a unique case-insensitive id prefix.
fn find<'a>(projects: &'a [Project], name: &str) -> Result<&'a Project, String> {
    if let Some(p) = projects.iter().find(|p| p.id == name).or_else(|| projects.iter().find(|p| p.name == name)) {
        return Ok(p);
    }
    let lower = name.to_lowercase();
    let hits: Vec<&Project> = projects.iter().filter(|p| p.id.to_lowercase().starts_with(&lower)).collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("no project matches '{name}'; projects: {}", projects.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", "))),
        many => Err(format!("'{name}' matches {}", many.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

fn repo(r: &RepoState) -> Value {
    json!({
        "path": r.path.display().to_string(),
        "is_repo": r.is_repo,
        "branch": r.branch,
        "ahead": r.ahead,
        "behind": r.behind,
        "dirty": r.dirty,
        "last_commit_age_s": r.age,
        "error": if r.error.is_empty() { Value::Null } else { Value::from(r.error.clone()) },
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
                "repos": p.repos.iter().map(repo).collect::<Vec<_>>(),
                "checkouts": p.checkout_states.iter().map(repo).collect::<Vec<_>>(),
                "branches": p.branches.iter().map(|b| json!({ "name": b.name, "last_commit_age_s": b.age, "upstream": b.track })).collect::<Vec<_>>(),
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
fn apps(cfg: &Config, name: Option<&str>) -> Value {
    let mut sys = SystemsPanel::new(cfg);
    sys.refresh();
    let known = sys.apps.len();
    let target = Target::local();
    let list: Vec<Value> = sys
        .apps
        .iter()
        .filter(|a| a.status != Status::Absent)
        .filter(|a| name.is_none_or(|n| a.id == n))
        .map(|a| {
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
    if let (Some(n), true) = (name, list.is_empty()) {
        return json!({ "apps": [], "known": known, "note": format!("'{n}' is not a known installed app") });
    }
    json!({ "apps": list, "known": known })
}

fn machines(cfg: &Config) -> Value {
    let mut ms = machines::discover(cfg);
    machines::probe_all(&mut ms);
    json!({ "machines": ms.iter().map(|m| json!({ "name": m.name, "host": m.host, "port": m.port, "source": m.source, "online": m.online })).collect::<Vec<_>>() })
}

fn command(c: &Command) -> Value {
    json!({
        "id": c.id,
        "title": c.title,
        "subtitle": c.subtitle,
        "danger": c.action.danger.name(),
        "target": c.action.target.clone().unwrap_or_else(|| "local".into()),
        "argv": c.action.argv,
        "tags": c.tags,
    })
}

/// The actions hud offers, as the palette lists them. With a project, only
/// that project's own.
fn actions(cfg: &Config, project: Option<&Project>) -> Value {
    let cmds = match project {
        Some(p) => ProjectsPanel { projects: vec![p.clone()], ..Default::default() }.commands(),
        None => {
            let mut out = ProjectsPanel { projects: discover(cfg), ..Default::default() }.commands();
            let mut sys = SystemsPanel::new(cfg);
            sys.refresh();
            out.extend(sys.commands());
            // Remote hosts are not probed here, so only this machine's.
            out.extend(power_commands(&BTreeMap::from([("local".to_string(), Target::local())])));
            out
        }
    };
    let mut doc = json!({ "actions": App::unique(cmds).iter().map(command).collect::<Vec<_>>() });
    if let Some(p) = project {
        doc["project"] = project_head(p);
    }
    doc
}
