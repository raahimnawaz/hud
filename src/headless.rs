//! One-shot commands for scripts and agents: scan once, print JSON, exit.
//! No TUI, no audit entries, nothing written. Observe mode applies as in the
//! TUI: no other program's tools are started, and the output says so.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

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
use crate::panels::projects::{discover, scan, scan_these, Project, ProjectsPanel, RepoState};
use crate::panels::systems::{run_inspector, Status, SystemsPanel};

pub const COMMANDS: [&str; 9] = ["status", "files", "bom", "apps", "machines", "drives", "sessions", "actions", "mcp"];

/// Flags whose next argument is their value, not a command word.
const VALUED: [&str; 8] = ["--portable", "--snapshot", "--keys", "--theme", "--svg", "--wait", "--after", "--make-stick"];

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
        ("status", None) => status(cfg, false),
        ("status", Some("dirty")) => status(cfg, true),
        ("status", Some(project)) => status_of(cfg, project)?,
        ("apps", n) => apps(cfg, n)?,
        ("machines", _) => machines(cfg),
        ("drives", _) => drives(cfg),
        ("sessions", _) => sessions(cfg),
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

/// Uncommitted files listed per repo; `dirty` always gives the full count.
const CHANGES_LISTED: usize = 50;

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
        // With no upstream there is nothing to be ahead of or behind: null,
        // never a 0 that reads as "in step".
        "upstream": null_if_empty(&r.upstream),
        "ahead": if r.upstream.is_empty() { Value::Null } else { r.ahead.into() },
        "behind": if r.upstream.is_empty() { Value::Null } else { r.behind.into() },
        "dirty": r.dirty,
        "changes": r.changes.iter().take(CHANGES_LISTED).map(|c| json!({ "path": c.path, "state": c.state, "staged": c.staged })).collect::<Vec<_>>(),
        "last_commit_age_s": r.age,
        "last_commit_at": at(r.age),
        // A behind count is only as fresh as the last fetch.
        "last_fetch_age_s": r.fetched,
        "last_fetch_at": at(r.fetched),
        "error": null_if_empty(&r.error),
    })
}

/// Every project, or with `dirty_only` those with uncommitted files in the
/// main repo or in any other checkout.
fn status(cfg: &Config, dirty_only: bool) -> Value {
    let projects: Vec<Value> = scan(cfg, &Target::local())
        .iter()
        .filter(|p| !dirty_only || p.dirty() > 0 || p.checkout_states.iter().any(|c| c.dirty > 0))
        .map(project_status)
        .collect();
    json!({ "projects": projects })
}

/// One project's status, named like `files` names one; only it is scanned.
pub fn status_of(cfg: &Config, query: &str) -> Result<Value, String> {
    let mut projects = discover(cfg);
    let names: Vec<(&str, &str)> = projects.iter().map(|p| (p.id.as_str(), p.name.as_str())).collect();
    let i = find(&names, query, "project")?;
    let one = scan_these(cfg, &Target::local(), vec![projects.swap_remove(i)]);
    Ok(json!({ "projects": one.iter().map(project_status).collect::<Vec<_>>() }))
}

fn project_status(p: &Project) -> Value {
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
        "branches": p.branches.iter().map(|b| json!({ "name": b.name, "last_commit_age_s": b.age, "last_commit_at": at(b.age), "upstream": null_if_empty(&b.upstream), "track": null_if_empty(&b.track) })).collect::<Vec<_>>(),
        "recent_commits": p.commits.iter().map(|(subject, age)| json!({ "subject": subject, "age_s": age, "at": at(*age) })).collect::<Vec<_>>(),
    })
}

/// A moment given as seconds ago, as local time with its offset
/// (2026-10-03T14:02:11-07:00): readable, and still exact.
fn at(age: Option<u64>) -> Value {
    let Some(age) = age else { return Value::Null };
    let when = chrono::Local::now() - chrono::Duration::seconds(age.min(i64::MAX as u64) as i64);
    Value::from(when.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
}

fn project_head(p: &Project) -> Value {
    json!({ "id": p.id, "name": p.name, "root": p.root.display().to_string() })
}

fn entry(f: &FileEntry, now: SystemTime) -> Value {
    json!({
        "path": f.rel.to_string_lossy(),
        "size": f.size,
        "modified": f.modified.and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()),
        // Seconds ago, like `last_commit_age_s`; 0 for a clock running behind.
        "modified_age_s": f.modified.map(|m| now.duration_since(m).map_or(0, |d| d.as_secs())),
        "modified_at": f.modified.map(|m| chrono::DateTime::<chrono::Local>::from(m).to_rfc3339_opts(chrono::SecondsFormat::Secs, false)),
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
    let now = SystemTime::now();
    let groups: Vec<Value> = listing
        .groups
        .iter()
        .map(|g| {
            json!({
                "tool_id": g.tool_id,
                "tool_name": g.tool_name,
                "installed": installed(&g.tool_id),
                "count": g.files.len(),
                "files": g.files.iter().map(|f| entry(f, now)).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "project": project_head(p),
        "groups": groups,
        "other_count": listing.other.len(),
        "other": listing.other.iter().map(|f| entry(f, now)).collect::<Vec<_>>(),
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

fn drive_panel(cfg: &Config) -> crate::panels::drives::DrivesPanel {
    let mut d = crate::panels::drives::DrivesPanel::default();
    d.poll(&discover(cfg), cfg, true);
    d
}

/// Drives and serial ports beside hud, what each drive's rule offers (an
/// agent sees no owner-only offer, such as erase) and why a rule offered
/// nothing.
fn drives(cfg: &Config) -> Value {
    let d = drive_panel(cfg);
    let offers: Vec<Value> = d
        .commands
        .iter()
        .filter(|c| !c.tags.iter().any(|t| t == crate::agent::OWNER_ONLY))
        .map(|c| json!({ "id": c.id, "title": c.title, "danger": c.action.danger.name() }))
        .collect();
    json!({
        "drives": d.drives,
        "ports": d.ports,
        "offers": offers,
        "notes": d.notes.iter().map(|(what, note)| json!({ "on": what, "note": note })).collect::<Vec<_>>(),
    })
}

fn machines(cfg: &Config) -> Value {
    let mut ms = machines::discover(cfg);
    machines::probe_all(&mut ms);
    json!({ "machines": ms.iter().map(|m| {
        let mut v = json!({ "name": m.name, "host": m.host, "port": m.port, "source": m.source, "online": m.online });
        if m.alias.is_some() {
            v["platform"] = json!(m.platform.map(|p| p.id()));
            v["detail"] = json!(m.detail);
        }
        v
    }).collect::<Vec<_>>() })
}

/// `text` with every path outside `roots` cut to its file name, wherever it
/// sits: after a space, a quote, `=`, `(` or a newline, ending at a
/// quote, bracket or `:`. A string that is wholly a path counts as one path,
/// spaces and all. `..` is resolved before the check, so it cannot climb out
/// of a root.
pub fn redact_paths(text: &str, roots: &[&Path]) -> String {
    if !text.contains('\n') && starts_path(text) {
        return judge(text.trim_end(), roots);
    }
    const BEFORE: &str = " \t\n'\"=(:[,<`{";
    const AFTER: &str = " \t\n'\"()[]{},:<>;`";
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let at_start = i == 0 || BEFORE.contains(chars[i - 1]);
        if at_start && starts_path(&chars[i..].iter().collect::<String>()) {
            // A drive letter's colon belongs to the path.
            let mut j = i + if chars[i].is_ascii_alphabetic() { 3 } else { 1 };
            while j < chars.len() && !AFTER.contains(chars[j]) {
                j += 1;
            }
            let mut token: String = chars[i..j].iter().collect();
            let mut tail = String::new();
            while token.ends_with('.') {
                token.pop();
                tail.push('.');
            }
            out.push_str(&judge(&token, roots));
            out.push_str(&tail);
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn starts_path(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('/') || s.starts_with("~/") || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\')
}

/// The path itself if it lies inside a root, else `…/<file name>`.
fn judge(token: &str, roots: &[&Path]) -> String {
    let expanded = match token.strip_prefix("~/") {
        Some(rest) => portable::home().join(rest),
        None => std::path::PathBuf::from(token),
    };
    let mut clean = std::path::PathBuf::new();
    for c in expanded.components() {
        match c {
            std::path::Component::ParentDir => {
                clean.pop();
            }
            std::path::Component::CurDir => {}
            other => clean.push(other),
        }
    }
    let windows = token.as_bytes().get(1) == Some(&b':');
    if !windows && roots.iter().any(|r| clean.starts_with(r)) {
        return token.to_string();
    }
    match token.rsplit(['/', '\\']).find(|p| !p.is_empty()) {
        Some(name) if name != token => format!("…/{name}"),
        _ => "…".into(),
    }
}

fn command(c: &Command, roots: &[&Path]) -> Value {
    json!({
        "id": c.id,
        "title": c.title,
        "subtitle": redact_paths(&c.subtitle, roots),
        "danger": c.action.danger.name(),
        "target": c.action.target.clone().unwrap_or_else(|| "local".into()),
        "tags": c.tags,
    })
}

/// The actions hud offers, as the palette lists them. With a project, only
/// that project's own. No argv: it names install paths and system binaries
/// outside the project roots, and an agent acts by id.
/// Which configured hosts to probe over SSH for their power actions.
pub enum Remote<'a> {
    All,
    /// Only this alias: an agent asking for one remote action.
    Only(&'a str),
    None,
}

/// Every action hud offers on this machine, as the window would list them,
/// duplicates kept so an id two commands share can be refused. Remote power
/// actions need a probe, which can take seconds, so the caller says which.
pub fn offered(cfg: &Config, remote: Remote) -> Vec<Command> {
    let projects = discover(cfg);
    let mut out = ProjectsPanel { projects, ..Default::default() }.commands();
    let mut sys = SystemsPanel::new(cfg);
    sys.refresh();
    out.extend(sys.commands());
    // This machine, and each configured host that answers over SSH.
    let mut targets = BTreeMap::from([("local".to_string(), Target::local())]);
    let mut ms = machines::discover(cfg);
    ms.retain(|m| match (&remote, &m.alias) {
        (Remote::All, Some(_)) => true,
        (Remote::Only(a), Some(alias)) => alias == a,
        _ => false,
    });
    machines::probe_all(&mut ms);
    for m in ms {
        let (Some(alias), Some(true)) = (m.alias, m.online) else { continue };
        let allow_power = cfg.hosts.iter().any(|h| h.alias == alias && h.allow_power);
        let platform = m.platform.unwrap_or(crate::core::platform::Platform::Linux);
        targets.insert(alias.clone(), Target { host: crate::core::host::Host::Ssh { alias, allow_power }, platform, online: true, detail: String::new() });
    }
    out.extend(power_commands(&targets));
    out.extend(drive_panel(cfg).commands);
    let hosts: Vec<(String, crate::core::host::Host)> = targets.iter().map(|(k, t)| (k.clone(), t.host.clone())).collect();
    let found = crate::panels::jobs::scan(hosts, false).0;
    out.extend(crate::panels::jobs::session_commands(&found, &targets));
    crate::panels::jobs::restart_finished(&mut out, &found);
    out
}

/// hud's tmux sessions here and on each configured host. Observe mode
/// lists this machine only: reaching a host writes ssh state.
fn sessions(cfg: &Config) -> Value {
    let mut hosts = vec![("local".to_string(), crate::core::host::Host::Local)];
    if !portable::observing() {
        hosts.extend(cfg.hosts.iter().map(|h| (h.alias.clone(), crate::core::host::Host::Ssh { alias: h.alias.clone(), allow_power: false })));
    }
    let (found, errors) = crate::panels::jobs::scan(hosts, true);
    // Job output and tmux's errors can name any path: keep only the projects'.
    let projects = discover(cfg);
    let roots: Vec<&Path> = projects.iter().map(|p| p.root.as_path()).collect();
    json!({
        "sessions": found.iter().map(|s| json!({
            "target": s.target, "name": s.name, "project": s.project, "job": s.job,
            "created": s.created, "attached": s.attached, "running": s.running, "exit": s.exit,
            "output": s.output.iter().map(|l| redact_paths(l, &roots)).collect::<Vec<_>>(),
            "kind": s.kind.id(), "progress": crate::core::session::progress(&s.output),
        })).collect::<Vec<_>>(),
        "errors": errors.iter().map(|(t, e)| json!({ "target": t, "error": redact_paths(e, &roots) })).collect::<Vec<_>>(),
    })
}

fn actions(cfg: &Config, project: Option<&Project>) -> Value {
    let projects = discover(cfg);
    let roots: Vec<&Path> = projects.iter().map(|p| p.root.as_path()).collect();
    let cmds = match project {
        Some(p) => App::unique(ProjectsPanel { projects: vec![p.clone()], ..Default::default() }.commands()),
        None => App::unique(offered(cfg, Remote::All)),
    };
    // What an agent may not ask for, it is not shown either.
    let cmds: Vec<&Command> = cmds.iter().filter(|c| !c.tags.iter().any(|t| t == crate::agent::OWNER_ONLY)).collect();
    let mut doc = json!({ "actions": cmds.iter().map(|c| command(c, &roots)).collect::<Vec<_>>() });
    if let Some(p) = project {
        doc["project"] = project_head(p);
    }
    doc
}

#[cfg(test)]
mod redact_tests {
    use super::*;
    use std::path::PathBuf;

    fn r(text: &str) -> String {
        let root = PathBuf::from("/home/me/rover");
        redact_paths(text, &[root.as_path()])
    }

    #[test]
    fn paths_outside_the_roots_are_cut_to_their_file_name() {
        assert_eq!(r("open /Applications/Foo.app"), "open …/Foo.app");
        assert_eq!(r("error\n/opt/secret/a.c:3: bad"), "error\n…/a.c:3: bad");
        assert_eq!(r("--file=/opt/secret/Makefile"), "--file=…/Makefile");
        assert_eq!(r("cd '/opt/q/x' && ls"), "cd '…/x' && ls");
        assert_eq!(r("(/opt/paren/b)"), "(…/b)");
        assert_eq!(r("see ~/private/notes.txt"), "see …/notes.txt");
        assert_eq!(r(r"C:\Users\me\secret.txt"), "…/secret.txt");
    }

    #[test]
    fn a_whole_string_path_with_spaces_is_one_path() {
        assert_eq!(r("/opt/sp ace/dir/f"), "…/f");
    }

    #[test]
    fn paths_inside_a_root_stay_and_dot_dot_cannot_escape() {
        assert_eq!(r("open /home/me/rover/board.kicad_sch"), "open /home/me/rover/board.kicad_sch");
        assert_eq!(r("/home/me/rover/../../etc/passwd"), "…/passwd");
        assert_eq!(r("no paths here: 3/4 done"), "no paths here: 3/4 done");
    }
}
