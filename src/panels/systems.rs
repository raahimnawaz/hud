//! Systems: a declarative catalogue of applications with a detail view. No
//! application is named in this code; each is a few lines of YAML.
//!
//! detect: bundle (macOS .app) | path | which | process | always
//! launch: open | exec | url
//! inspect: CLI probes run for the selected app only, paused in observe mode.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, StatefulWidget, Table, TableState, Widget, Wrap};
use serde_yaml::Value as Yaml;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::core::action::{Action, Command, Danger};
use crate::core::config::{expand_path, Config};
use crate::core::platform::Platform;
use crate::core::portable;
use crate::core::target::Target;
use crate::ui::theme::Theme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Absent,
    Installed,
    Running,
}

#[derive(Clone, Debug)]
pub struct Inspect {
    pub label: String,
    pub argv: Vec<String>,
    pub parse: String,
    pub max: usize,
    pub empty: String,
    pub timeout: f32,
}

#[derive(Clone, Debug, Default)]
pub struct InspectResult {
    pub label: String,
    pub rows: Vec<String>,
    pub note: String,
}

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    pub cpu: f32,
    pub rss_mb: f64,
    pub started: u64,
}

#[derive(Clone, Debug)]
pub struct App {
    pub id: String,
    pub name: String,
    pub glyph: String,
    pub detect: Yaml,
    pub launch: Yaml,
    /// How to open one file: argv with `{}` for the path (optional).
    pub open_file: Option<Vec<String>>,
    pub actions: Vec<Yaml>,
    pub inspectors: Vec<Inspect>,
    pub status: Status,
    pub proc: Option<Proc>,
    pub results: Vec<InspectResult>,
}

fn s(v: &Yaml, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(String::from)
}

fn argv(v: Option<&Yaml>) -> Option<Vec<String>> {
    v?.as_sequence().map(|s| s.iter().filter_map(|x| x.as_str().map(String::from)).collect())
}

impl App {
    pub fn from_yaml(raw: &Yaml, platform: Platform) -> Option<App> {
        let id = s(raw, "id")?;
        let block = match raw.get("platforms") {
            Some(p) => p.get(platform.id())?.clone(),
            None => raw.clone(),
        };
        let inspect_raw = block.get("inspect").or_else(|| raw.get("inspect")).and_then(|v| v.as_sequence()).cloned().unwrap_or_default();
        let inspectors = inspect_raw
            .iter()
            .filter_map(|i| {
                Some(Inspect {
                    label: s(i, "label").unwrap_or_else(|| "INFO".into()),
                    argv: argv(i.get("exec"))?,
                    parse: s(i, "parse").unwrap_or_else(|| "lines".into()),
                    max: i.get("max").and_then(|v| v.as_u64()).unwrap_or(6) as usize,
                    empty: s(i, "empty").unwrap_or_else(|| "—".into()),
                    timeout: i.get("timeout").and_then(|v| v.as_f64()).unwrap_or(5.0) as f32,
                })
            })
            .collect();
        Some(App {
            name: s(raw, "name").unwrap_or_else(|| id.to_uppercase()),
            glyph: s(raw, "glyph").unwrap_or_else(|| "·".into()),
            detect: block.get("detect").cloned().unwrap_or(Yaml::Null),
            launch: block.get("launch").cloned().unwrap_or(Yaml::Null),
            open_file: argv(block.get("open_file").or_else(|| raw.get("open_file"))),
            actions: block.get("actions").or_else(|| raw.get("actions")).and_then(|v| v.as_sequence()).cloned().unwrap_or_default(),
            inspectors,
            id,
            status: Status::Absent,
            proc: None,
            results: vec![],
        })
    }

    /// The word a running process of this app has in its name, lowercase.
    pub fn process_word(&self) -> String {
        s(&self.detect, "process").unwrap_or_else(|| self.os_name()).to_lowercase()
    }

    /// The name the OS knows the app by ("Webots", not "WEBOTS").
    pub fn os_name(&self) -> String {
        if let Some(n) = s(&self.detect, "app_name") {
            return n;
        }
        for k in ["bundle", "path"] {
            if let Some(p) = s(&self.detect, k) {
                return PathBuf::from(p).file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            }
        }
        s(&self.detect, "which").unwrap_or_else(|| self.name.clone())
    }

    pub fn installed_path(&self) -> Option<String> {
        for k in ["bundle", "path"] {
            if let Some(p) = s(&self.detect, k) {
                let p = expand_path(&p);
                return p.exists().then(|| p.to_string_lossy().into_owned());
            }
        }
        if let Some(cmd) = s(&self.detect, "which") {
            return which(&cmd);
        }
        if self.detect.get("always").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Some(s(&self.launch, "url").unwrap_or_else(|| "web".into()));
        }
        None
    }

    pub fn matches(&self, name: &str, exe: &str) -> bool {
        if let Some(w) = s(&self.detect, "process") {
            return !name.is_empty() && name.to_lowercase().contains(&w.to_lowercase());
        }
        if let Some(b) = s(&self.detect, "bundle") {
            return !exe.is_empty() && exe.starts_with(&b);
        }
        if let Some(p) = s(&self.detect, "path") {
            return exe == p;
        }
        if let Some(c) = s(&self.detect, "which") {
            return !name.is_empty() && name.eq_ignore_ascii_case(&c);
        }
        false
    }

    pub fn launch_action(&self) -> Option<Action> {
        let title = format!("Launch {}", self.name);
        if let Some(t) = s(&self.launch, "open") {
            let t = crate::core::config::expand_path(&t).to_string_lossy().into_owned();
            return Some(Action::from_vec(title, vec!["open".into(), t], Danger::Safe).detached());
        }
        if let Some(a) = argv(self.launch.get("exec")) {
            return Some(Action::from_vec(title, a, Danger::Safe).detached());
        }
        s(&self.launch, "url").map(|u| Action::from_vec(format!("Open {}", self.name), vec!["open".into(), u], Danger::Safe).detached())
    }
}

pub fn which(cmd: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(cmd)).find(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned())
}

fn normalize_error(raw: &str) -> String {
    let text = raw.trim();
    if text.is_empty() {
        return "unavailable".into();
    }
    let mut first = text.lines().next().unwrap_or("").trim().to_string();
    let low = first.to_lowercase();
    if low.contains("connect") && ["docker", "daemon", "socket", "/var/run", ".sock"].iter().any(|k| low.contains(k)) {
        return "daemon not running".into();
    }
    if low.contains("timed out") {
        return first;
    }
    if low.contains("command not found") || low.contains("no such file") {
        return "not on PATH".into();
    }
    if low.contains("permission denied") {
        return "permission denied".into();
    }
    for p in ["error during connect:", "cannot connect to", "error:", "fatal:"] {
        if low.starts_with(p) {
            first = first[p.len()..].trim().to_string();
            break;
        }
    }
    if first.chars().count() <= 46 {
        return first;
    }
    let cut: String = first.chars().take(46).collect();
    format!("{}…", cut.rsplit_once(' ').map(|(a, _)| a).unwrap_or(&cut))
}

/// The one failure every probe shares ("daemon not running" three times),
/// or None when the results differ and each needs its own line.
pub fn probe_summary(results: &[InspectResult]) -> Option<String> {
    let first = results.first()?;
    (results.len() > 1 && !first.note.is_empty() && results.iter().all(|r| r.note == first.note && r.rows.is_empty())).then(|| first.note.clone())
}

pub fn run_inspector(spec: &Inspect, target: &Target) -> InspectResult {
    let mut r = InspectResult { label: spec.label.clone(), ..Default::default() };
    if portable::observing() {
        r.note = "paused in observe mode".into();
        return r;
    }
    let done = target.host.run(&spec.argv, Duration::from_secs_f32(spec.timeout));
    if !done.ok() {
        r.note = normalize_error(if done.stderr.trim().is_empty() { &done.stdout } else { &done.stderr });
        return r;
    }
    let lines: Vec<String> = done.stdout.lines().filter(|l| !l.trim().is_empty()).map(|l| l.trim_end().to_string()).collect();
    r.rows = match spec.parse.as_str() {
        "count" => vec![lines.len().to_string()],
        "first" => lines.into_iter().take(1).collect(),
        _ => {
            let mut v: Vec<String> = lines.iter().take(spec.max).cloned().collect();
            if spec.parse != "raw" && lines.len() > spec.max {
                v.push(format!("… +{} more", lines.len() - spec.max));
            }
            v
        }
    };
    if r.rows.is_empty() {
        r.rows = vec![spec.empty.clone()];
    }
    r
}

pub struct SystemsPanel {
    pub apps: Vec<App>,
    pub table: TableState,
    pub show_absent: bool,
    /// Installed apps that are not running are folded into one line until
    /// the owner asks for the list.
    pub show_installed: bool,
    /// None if the OS refused process access: apps still show as installed.
    sys: Option<System>,
    install_cache: Vec<Option<String>>,
    checked: Option<Instant>,
    pub platform: Platform,
}

impl SystemsPanel {
    pub fn new(cfg: &Config) -> Self {
        let platform = Platform::local();
        let apps = cfg.apps.iter().filter_map(|a| App::from_yaml(a, platform)).collect();
        SystemsPanel { apps, table: TableState::default(), show_absent: cfg.show_absent, show_installed: cfg.show_absent, sys: System::new().ok(), install_cache: vec![], checked: None, platform }
    }

    pub fn visible(&self) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.apps.len())
            .filter(|&i| match self.apps[i].status {
                Status::Running => true,
                Status::Installed => self.show_installed,
                Status::Absent => self.show_absent,
            })
            .collect();
        v.sort_by_key(|&i| (self.apps[i].status != Status::Running, self.apps[i].name.clone()));
        v
    }

    pub fn selected(&self) -> Option<usize> {
        self.visible().get(self.table.selected().unwrap_or(0)).copied()
    }

    pub fn move_by(&mut self, d: i32) {
        let n = self.visible().len() as i32;
        if n == 0 {
            return;
        }
        let i = self.table.selected().unwrap_or(0) as i32 + d;
        self.table.select(Some(i.clamp(0, n - 1) as usize));
    }

    pub fn status(&self) -> String {
        let running = self.apps.iter().filter(|a| a.status == Status::Running).count();
        let present = self.apps.iter().filter(|a| a.status != Status::Absent).count();
        format!("{running} running · {present} installed")
    }

    /// One process snapshot matched against installed apps only. Disk
    /// detection is cached for a minute: installs change on a human timescale.
    /// Runs on the scanner thread. `inspect` names the app whose probes to
    /// run: the one selected on screen.
    pub fn scan(&mut self, target: &Target, inspect: Option<&str>) {
        self.refresh();
        let pick = inspect
            .and_then(|id| self.apps.iter().position(|a| a.id == id))
            .or_else(|| self.visible().first().copied());
        if let Some(i) = pick {
            let specs = self.apps[i].inspectors.clone();
            self.apps[i].results = specs.iter().map(|s| run_inspector(s, target)).collect();
        }
    }

    /// Install and running state for every app, without running any probe.
    pub fn refresh(&mut self) {
        if self.checked.map_or(true, |t| t.elapsed() > Duration::from_secs(60)) {
            self.install_cache = self.apps.iter().map(|a| a.installed_path()).collect();
            self.checked = Some(Instant::now());
        }
        if let Some(sys) = &mut self.sys {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing().with_cpu().with_memory().with_exe(UpdateKind::OnlyIfNotSet),
            );
        }
        let empty = std::collections::HashMap::new();
        let procs = self.sys.as_ref().map(|s| s.processes()).unwrap_or(&empty);
        for (i, app) in self.apps.iter_mut().enumerate() {
            app.proc = None;
            let installed = self.install_cache.get(i).cloned().flatten();
            app.status = if installed.is_some() { Status::Installed } else { Status::Absent };
            if installed.is_none() && app.detect.get("process").is_none() {
                continue;
            }
            for (pid, p) in procs {
                let name = p.name().to_string_lossy();
                let exe = p.exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
                if app.matches(&name, &exe) {
                    app.status = Status::Running;
                    app.proc = Some(Proc { pid: pid.as_u32(), cpu: p.cpu_usage(), rss_mb: p.memory() as f64 / 1_048_576.0, started: p.start_time() });
                    break;
                }
            }
        }
    }

    /// Take a snapshot from the scanner, keeping the on-screen selection.
    pub fn absorb(&mut self, apps: Vec<App>) {
        let keep = self.selected().map(|i| self.apps[i].id.clone());
        self.apps = apps;
        let vis = self.visible();
        let pos = keep.and_then(|id| vis.iter().position(|&i| self.apps[i].id == id)).unwrap_or(0);
        self.table.select(if vis.is_empty() { None } else { Some(pos) });
    }

    pub fn selected_id(&self) -> Option<String> {
        self.selected().map(|i| self.apps[i].id.clone())
    }

    /// Rows the table draws: the visible apps plus the folded line.
    pub fn table_rows(&self) -> usize {
        let folded = !self.show_installed && self.apps.iter().any(|a| a.status == Status::Installed);
        self.visible().len() + folded as usize
    }

    pub fn render_table(&mut self, area: Rect, buf: &mut Buffer, t: &Theme, focused: bool) {
        let dim = Style::new().fg(t.dim);
        let folded = if self.show_installed { 0 } else { self.apps.iter().filter(|a| a.status == Status::Installed).count() };
        let mut rows: Vec<Row> = self
            .visible()
            .iter()
            .map(|&i| {
                let a = &self.apps[i];
                let (state, cpu, mem) = match (&a.status, &a.proc) {
                    (Status::Running, Some(p)) => (Span::styled("running", Style::new().fg(t.fg).add_modifier(Modifier::BOLD)), format!("{:.0}", p.cpu), format!("{:.0}", p.rss_mb)),
                    (Status::Running, None) => (Span::styled("running", Style::new().add_modifier(Modifier::BOLD)), "0".into(), "0".into()),
                    (Status::Installed, _) => (Span::styled("installed", dim), "·".into(), "·".into()),
                    _ => (Span::styled("absent", dim), "·".into(), "·".into()),
                };
                Row::new(vec![
                    Line::raw(format!("{} {}", a.glyph, a.name)),
                    Line::from(state),
                    Line::styled(cpu, dim),
                    Line::styled(mem, dim),
                ])
            })
            .collect();
        // Past the last selectable row, so the cursor never lands on it.
        if folded > 0 {
            rows.push(Row::new(vec![Line::styled(format!("+{folded} installed"), dim), Line::styled("i list", dim)]));
        }
        let table = Table::new(rows, [Constraint::Fill(1), Constraint::Length(9), Constraint::Length(4), Constraint::Length(5)])
            .header(Row::new(["APP", "STATE", "CPU", "MEM"]).style(dim))
            .style(Style::new().fg(t.fg));
        let table = crate::ui::widgets::mark_selection(table, t, focused);
        StatefulWidget::render(table, area, buf, &mut self.table);
    }

    pub fn render_detail(&self, area: Rect, buf: &mut Buffer, t: &Theme) {
        let dim = Style::new().fg(t.dim);
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let Some(i) = self.selected() else {
            let installed = self.apps.iter().filter(|a| a.status == Status::Installed).count();
            let msg = if installed > 0 && !self.show_installed { format!("nothing running · {installed} installed · i lists them") } else { "nothing to show".into() };
            Paragraph::new(Line::styled(msg, dim)).wrap(Wrap { trim: false }).render(area, buf);
            return;
        };
        let a = &self.apps[i];
        let status = match a.status {
            Status::Running => "running",
            Status::Installed => "installed",
            Status::Absent => "absent",
        };
        let mut l = vec![Line::styled(a.name.clone(), bold), Line::styled(status, dim), Line::raw("")];
        if let Some(p) = &a.proc {
            let up = crate::panels::projects::format_age(Some(now().saturating_sub(p.started)));
            for (k, v) in [("pid", p.pid.to_string()), ("cpu", format!("{:.1}%", p.cpu)), ("memory", format!("{:.0} MB", p.rss_mb)), ("uptime", up)] {
                l.push(Line::from(vec![Span::styled(format!("{k:<9}"), dim), Span::raw(v)]));
            }
        } else if a.status == Status::Installed {
            l.push(Line::styled(if a.launch_action().is_some() { "not running · enter to start" } else { "not running" }, dim));
        }
        if let Some(note) = probe_summary(&a.results) {
            let labels: Vec<&str> = a.results.iter().map(|r| r.label.as_str()).collect();
            l.push(Line::raw(""));
            l.push(Line::styled(labels.join(" · "), bold));
            l.push(Line::styled(format!("  {note}"), dim));
        }
        for r in a.results.iter().filter(|_| probe_summary(&a.results).is_none()) {
            l.push(Line::raw(""));
            l.push(Line::styled(r.label.clone(), bold));
            if !r.note.is_empty() {
                l.push(Line::styled(format!("  {}", r.note), dim));
            }
            for row in &r.rows {
                l.push(Line::raw(format!("  {row}")));
            }
        }
        Paragraph::new(l).style(Style::new().fg(t.fg)).wrap(Wrap { trim: false }).render(area, buf);
    }

    pub fn commands(&self) -> Vec<Command> {
        let mut out = vec![];
        for a in self.apps.iter().filter(|a| a.status != Status::Absent) {
            if a.status != Status::Running {
                if let Some(action) = a.launch_action() {
                    out.push(Command { id: format!("systems.open.{}", a.id), title: format!("Launch {}", a.name), subtitle: "not running".into(), action, tags: vec!["app".into(), "launch".into(), a.id.clone(), crate::agent::AGENT_SAFE.into()] });
                }
            }
            if let (Status::Running, Some(p)) = (&a.status, &a.proc) {
                out.push(Command {
                    id: format!("systems.quit.{}", a.id),
                    title: format!("Quit {}", a.name),
                    subtitle: format!("pid {} · asks the app to save first", p.pid),
                    action: self.platform.quit_app(p.pid, &a.os_name()),
                    tags: vec!["app".into(), "quit".into(), a.id.clone()],
                });
                out.push(Command {
                    id: format!("systems.kill.{}", a.id),
                    title: format!("Force-kill {}", a.name),
                    subtitle: format!("pid {} · unsaved work is lost", p.pid),
                    action: self.platform.kill_app(p.pid, &a.os_name()),
                    tags: vec!["app".into(), "kill".into(), a.id.clone()],
                });
            }
            for extra in &a.actions {
                if let Some(av) = argv(extra.get("exec")) {
                    let title = s(extra, "title").unwrap_or_else(|| "action".into());
                    let declared = s(extra, "danger");
                    let mut tags = vec!["app".into(), a.id.clone()];
                    // Only an action its owner marked safe runs for an agent unasked.
                    if declared.as_deref().is_some_and(|d| d.eq_ignore_ascii_case("safe")) {
                        tags.push(crate::agent::AGENT_SAFE.into());
                    }
                    out.push(Command {
                        id: format!("systems.{}.{}", a.id, s(extra, "key").unwrap_or_else(|| "x".into())),
                        title: format!("{}: {}", a.name, title),
                        subtitle: av.join(" ").chars().take(60).collect(),
                        action: Action::from_vec(title, av, Danger::parse(declared.as_deref())).detached(),
                        tags,
                    });
                }
            }
        }
        out
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_as_one_calm_phrase() {
        assert_eq!(normalize_error("Cannot connect to the Docker daemon at unix:///var/run/docker.sock."), "daemon not running");
        assert_eq!(normalize_error("zsh: command not found: kicad-cli"), "not on PATH");
        assert_eq!(normalize_error(""), "unavailable");
        assert_eq!(normalize_error("fatal: bad thing"), "bad thing");
    }

    #[test]
    fn catalogue_entries_parse_for_this_platform() {
        let cfg = Config::load();
        let n = cfg.apps.iter().filter_map(|a| App::from_yaml(a, Platform::local())).count();
        assert!(n > 50, "{n} apps");
    }
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    #[test]
    fn launching_a_bundle_under_home_expands_it() {
        let raw: Yaml = serde_yaml::from_str("{id: fusion, launch: {open: \"~/Applications/Autodesk Fusion.app\"}}").unwrap();
        let a = App::from_yaml(&raw, Platform::MacOS).unwrap().launch_action().unwrap();
        assert!(!a.argv[1].starts_with('~'), "{:?}", a.argv);
    }

    #[test]
    fn open_file_template_is_read() {
        let raw: Yaml = serde_yaml::from_str("{id: rviz2, open_file: [rviz2, -d, \"{}\"]}").unwrap();
        assert_eq!(App::from_yaml(&raw, Platform::Linux).unwrap().open_file, Some(vec!["rviz2".into(), "-d".into(), "{}".into()]));
    }
}

#[cfg(test)]
mod probe_line_tests {
    use super::*;

    fn r(label: &str, note: &str, rows: &[&str]) -> InspectResult {
        InspectResult { label: label.into(), note: note.into(), rows: rows.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn one_shared_failure_reads_once() {
        let v = vec![r("CONTAINERS", "daemon not running", &[]), r("IMAGES", "daemon not running", &[]), r("DISK", "daemon not running", &[])];
        assert_eq!(probe_summary(&v), Some("daemon not running".to_string()));
    }

    #[test]
    fn mixed_results_are_shown_one_by_one() {
        assert_eq!(probe_summary(&[r("A", "x", &[]), r("B", "", &["1"])]), None);
        assert_eq!(probe_summary(&[r("A", "x", &[]), r("B", "y", &[])]), None);
        assert_eq!(probe_summary(&[r("A", "x", &[])]), None, "one probe needs no folding");
    }
}
