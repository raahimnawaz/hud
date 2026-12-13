//! Projects: every git repo becomes a project, with extra checkouts folded
//! under their main repo. Selecting one shows its checkouts, branches and
//! what the folder holds.

use crate::core::filetypes::FileTypes;
use crate::panels::bytool::{scan_files, ProjectFiles};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, Table, TableState, Widget, StatefulWidget, Wrap};

use crate::core::action::{Action, Command, Danger};
use crate::core::config::{expand_path, Config};
use crate::core::host::shell_quote;
use crate::core::target::Target;
use crate::panels::detect::{detect, Caps};
use crate::panels::group::group_checkouts;
use crate::ui::theme::Theme;

#[derive(Clone, Debug, Default)]
pub struct RepoState {
    pub path: PathBuf,
    pub branch: String,
    pub ahead: u32,
    pub behind: u32,
    pub dirty: u32,
    pub age: Option<u64>,
    /// The branch it tracks, as `origin/main`; empty when it tracks none, and
    /// then ahead and behind mean nothing.
    pub upstream: String,
    /// Seconds since the last `git fetch` here, from FETCH_HEAD's time;
    /// None if it was never fetched or the repo is on another machine.
    pub fetched: Option<u64>,
    pub error: String,
    pub is_repo: bool,
    /// The uncommitted files, as `git status` lists them.
    pub changes: Vec<Change>,
}

/// One uncommitted file: its path inside the repo, what happened to it
/// (`modified`, `added`, `deleted`, `renamed`, `conflict`, `untracked`) and
/// whether that change is staged.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub path: String,
    pub state: &'static str,
    pub staged: bool,
}

impl RepoState {
    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
pub struct Branch {
    pub name: String,
    pub age: Option<u64>,
    /// The branch it tracks, as `origin/main`; empty for none.
    pub upstream: String,
    /// How it stands against that branch: `[ahead 2]`, `[gone]`; empty when
    /// in step or tracking none.
    pub track: String,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub root: PathBuf,
    pub repo_paths: Vec<PathBuf>,
    pub checkouts: Vec<PathBuf>,
    pub caps: Caps,
    pub derived: bool,
    pub repos: Vec<RepoState>,
    pub checkout_states: Vec<RepoState>,
    pub branches: Vec<Branch>,
    pub files: ProjectFiles,
    /// The last few commits on the root repo: subject and age.
    pub commits: Vec<(String, Option<u64>)>,
    /// From projects.yaml: commands hud runs as tmux sessions.
    pub jobs: Vec<crate::core::session::Job>,
}

impl Project {
    pub fn dirty(&self) -> u32 {
        self.repos.iter().filter(|r| r.is_repo).map(|r| r.dirty).sum()
    }
    pub fn branch_summary(&self) -> String {
        let mut b: Vec<&str> = self.repos.iter().filter(|r| r.is_repo && r.error.is_empty()).map(|r| r.branch.as_str()).collect();
        b.dedup();
        match b.len() {
            0 => "—".into(),
            1 => b[0].into(),
            n => format!("{n} branches"),
        }
    }
}

pub fn format_age(s: Option<u64>) -> String {
    match s {
        None => "—".into(),
        Some(s) if s < 3600 => format!("{}m", s / 60),
        Some(s) if s < 86400 => format!("{}h", s / 3600),
        Some(s) if s < 365 * 86400 => format!("{}d", s / 86400),
        Some(s) => format!("{}y", s / (365 * 86400)),
    }
}

pub fn parse_status_v2(out: &str) -> (String, u32, u32, u32) {
    let (mut branch, mut ahead, mut behind, mut dirty) = ("?".to_string(), 0, 0, 0);
    for line in out.lines() {
        if let Some(b) = line.strip_prefix("# branch.head ") {
            branch = b.trim().into();
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            for part in ab.split_whitespace() {
                if let Some(n) = part.strip_prefix('+') {
                    ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix('-') {
                    behind = n.parse().unwrap_or(0);
                }
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            dirty += 1;
        }
    }
    (branch, ahead, behind, dirty)
}

/// The tracked branch from `git status --porcelain=v2 --branch`, or "".
pub fn parse_upstream(out: &str) -> String {
    out.lines().find_map(|l| l.strip_prefix("# branch.upstream ")).map(|u| u.trim().to_string()).unwrap_or_default()
}

/// The file lines of `git status --porcelain=v2`. Paths may hold spaces, so
/// each kind of line is split into exactly its own number of fields.
pub fn parse_changes(out: &str) -> Vec<Change> {
    out.lines()
        .filter_map(|line| {
            let fields = |n: usize| line.splitn(n, ' ').collect::<Vec<_>>();
            let (xy, path, state) = match line.get(..2)? {
                "? " => ("..", line[2..].to_string(), "untracked"),
                "1 " => {
                    let f = fields(9);
                    let xy = *f.get(1)?;
                    let state = if xy.contains('D') {
                        "deleted"
                    } else if xy.starts_with('A') {
                        "added"
                    } else {
                        "modified"
                    };
                    (xy, f.get(8)?.to_string(), state)
                }
                // `path<TAB>original path`: the new name is the one on disk.
                "2 " => {
                    let f = fields(10);
                    (*f.get(1)?, f.get(9)?.split('\t').next()?.to_string(), "renamed")
                }
                "u " => {
                    let f = fields(11);
                    (*f.get(1)?, f.get(10)?.to_string(), "conflict")
                }
                _ => return None,
            };
            let staged = state != "untracked" && state != "conflict" && !xy.starts_with('.');
            Some(Change { path, state, staged })
        })
        .collect()
}

pub fn parse_branches(out: &str, now: u64) -> Vec<Branch> {
    out.lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let name = p.next()?.to_string();
            if name.is_empty() {
                return None;
            }
            let age = p.next().and_then(|t| t.parse::<u64>().ok()).map(|t| now.saturating_sub(t));
            let upstream = p.next().unwrap_or("").to_string();
            Some(Branch { name, age, upstream, track: p.next().unwrap_or("").to_string() })
        })
        .collect()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn git(path: &Path, args: &[&str]) -> Vec<String> {
    // --no-optional-locks: reading a repo must never rewrite its index.
    let mut v: Vec<String> = vec!["git".into(), "--no-optional-locks".into(), "-C".into(), path.to_string_lossy().into()];
    v.extend(args.iter().map(|s| s.to_string()));
    v
}

fn inspect(path: &Path, target: &Target) -> RepoState {
    let mut s = RepoState { path: path.to_path_buf(), branch: "?".into(), is_repo: true, ..Default::default() };
    let r = target.host.run(&git(path, &["status", "--porcelain=v2", "--branch"]), Duration::from_secs(8));
    if !r.ok() {
        if r.stderr.to_lowercase().contains("not a git repository") {
            s.is_repo = false;
        } else {
            s.error = r.stderr.lines().next().unwrap_or("git failed").chars().take(40).collect();
        }
        return s;
    }
    (s.branch, s.ahead, s.behind, s.dirty) = parse_status_v2(&r.stdout);
    s.changes = parse_changes(&r.stdout);
    s.upstream = parse_upstream(&r.stdout);
    if target.host.is_local() {
        s.fetched = fetched(path);
    }
    let log = target.host.run(&git(path, &["log", "-1", "--format=%ct"]), Duration::from_secs(8));
    if let Ok(t) = log.stdout.trim().parse::<u64>() {
        s.age = Some(now().saturating_sub(t));
    }
    s
}

/// Seconds since FETCH_HEAD was written, which every fetch and pull does.
fn fetched(path: &Path) -> Option<u64> {
    let r = crate::core::host::run_local(&git(path, &["rev-parse", "--git-path", "FETCH_HEAD"]), Duration::from_secs(8));
    let rel = r.stdout.trim();
    if !r.ok() || rel.is_empty() {
        return None;
    }
    let modified = std::fs::metadata(path.join(rel)).ok()?.modified().ok()?;
    Some(SystemTime::now().duration_since(modified).map_or(0, |d| d.as_secs()))
}

fn commits(path: &Path, target: &Target) -> Vec<(String, Option<u64>)> {
    let r = target.host.run(&git(path, &["log", "-3", "--format=%ct%x09%s"]), Duration::from_secs(8));
    if !r.ok() {
        return vec![];
    }
    r.stdout
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(t, subject)| (subject.to_string(), t.parse::<u64>().ok().map(|t| now().saturating_sub(t))))
        .collect()
}

fn branches(path: &Path, target: &Target) -> Vec<Branch> {
    let r = target.host.run(
        &git(path, &["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)%09%(committerdate:unix)%09%(upstream:short)%09%(upstream:track)", "refs/heads"]),
        Duration::from_secs(8),
    );
    if r.ok() { parse_branches(&r.stdout, now()) } else { vec![] }
}

/// Run `f` over `items` on up to 8 threads, keeping order.
fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = Mutex::new(0usize);
    let out: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..8.min(items.len().max(1)) {
            s.spawn(|| loop {
                let i = {
                    let mut n = next.lock().unwrap();
                    let i = *n;
                    *n += 1;
                    i
                };
                if i >= items.len() {
                    break;
                }
                let r = f(&items[i]);
                out.lock().unwrap()[i] = Some(r);
            });
        }
    });
    out.into_inner().unwrap().into_iter().map(|r| r.unwrap()).collect()
}

pub fn discover(cfg: &Config) -> Vec<Project> {
    let mut repos = vec![];
    for root in &cfg.project_roots {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        entries.sort();
        repos.extend(entries.into_iter().filter(|e| e.join(".git").exists()));
    }
    let mut found: Vec<Project> = group_checkouts(&repos)
        .into_iter()
        .map(|g| {
            let name = g.main.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            Project {
                id: name.clone(),
                name,
                caps: detect(&g.main),
                root: g.main.clone(),
                repo_paths: vec![g.main],
                checkouts: g.others,
                derived: true,
                repos: vec![],
                checkout_states: vec![],
                branches: vec![],
                files: ProjectFiles::default(),
                commits: vec![],
                jobs: vec![],
            }
        })
        .collect();
    for raw in &cfg.projects {
        let Some(id) = raw.get("id").and_then(|v| v.as_str()) else { continue };
        let root = expand_path(raw.get("root").and_then(|v| v.as_str()).unwrap_or("~"));
        let repos: Vec<PathBuf> = raw
            .get("repos")
            .and_then(|v| v.as_sequence())
            .map(|s| s.iter().filter_map(|r| r.as_str()).map(expand_path).collect())
            .unwrap_or_else(|| vec![root.clone()]);
        let p = Project {
            id: id.into(),
            name: raw.get("name").and_then(|v| v.as_str()).unwrap_or(id).into(),
            caps: detect(&root),
            root,
            repo_paths: repos,
            checkouts: vec![],
            derived: false,
            repos: vec![],
            checkout_states: vec![],
            branches: vec![],
            files: ProjectFiles::default(),
            commits: vec![],
            jobs: crate::core::session::jobs_from_yaml(raw),
        };
        found.retain(|f| f.id != p.id);
        found.push(p);
    }
    found.sort_by(|a, b| (a.derived, &a.name).cmp(&(b.derived, &b.name)));
    found
}

pub fn scan(cfg: &Config, target: &Target) -> Vec<Project> {
    scan_these(cfg, target, discover(cfg))
}

/// Fill in git state and files for the projects given, as `discover` made them.
pub fn scan_these(cfg: &Config, target: &Target, mut projects: Vec<Project>) -> Vec<Project> {
    let paths: Vec<PathBuf> = projects.iter().flat_map(|p| p.repo_paths.iter().chain(p.checkouts.iter()).cloned()).collect();
    let states = par_map(&paths, |p| inspect(p, target));
    let roots: Vec<PathBuf> = projects.iter().map(|p| p.root.clone()).collect();
    let branch_lists = par_map(&roots, |r| branches(r, target));
    let types = FileTypes::from_apps(&cfg.apps);
    let file_lists = par_map(&roots, |r| scan_files(r, &types));
    let commit_lists = par_map(&roots, |r| commits(r, target));
    for (((p, b), files), log) in projects.iter_mut().zip(branch_lists).zip(file_lists).zip(commit_lists) {
        p.files = files;
        p.commits = log;
        p.repos = p.repo_paths.iter().filter_map(|rp| states.iter().find(|s| &s.path == rp).cloned()).collect();
        p.checkout_states = p.checkouts.iter().filter_map(|rp| states.iter().find(|s| &s.path == rp).cloned()).collect();
        p.branches = b;
    }
    projects
}

#[derive(Default)]
pub struct ProjectsPanel {
    pub projects: Vec<Project>,
    pub table: TableState,
    pub loaded: bool,
}

impl ProjectsPanel {
    pub fn status(&self) -> String {
        if !self.loaded {
            return "scanning".into();
        }
        if self.projects.is_empty() {
            return "no projects found".into();
        }
        let dirty = self.projects.iter().filter(|p| p.dirty() > 0).count();
        format!("{} projects · {} dirty", self.projects.len(), dirty)
    }

    pub fn selected(&self) -> Option<&Project> {
        self.projects.get(self.table.selected().unwrap_or(0))
    }

    pub fn absorb(&mut self, projects: Vec<Project>) {
        let keep = self.selected().map(|p| p.id.clone());
        self.projects = projects;
        self.loaded = true;
        let idx = keep.and_then(|id| self.projects.iter().position(|p| p.id == id)).unwrap_or(0);
        self.table.select(if self.projects.is_empty() { None } else { Some(idx) });
    }

    pub fn move_by(&mut self, d: i32) {
        if self.projects.is_empty() {
            return;
        }
        let i = self.table.selected().unwrap_or(0) as i32 + d;
        self.table.select(Some(i.clamp(0, self.projects.len() as i32 - 1) as usize));
    }

    pub fn render_table(&mut self, area: Rect, buf: &mut Buffer, t: &Theme, focused: bool) {
        let rows: Vec<Row> = self
            .projects
            .iter()
            .map(|p| {
                let state = if p.repos.iter().any(|r| !r.error.is_empty()) {
                    Span::styled("error", Style::new().fg(t.error))
                } else if p.dirty() > 0 {
                    Span::styled(format!("✎ {}", p.dirty()), Style::new().fg(t.warning))
                } else {
                    Span::styled("clean", Style::new().fg(t.dim))
                };
                let mut branch = vec![Span::styled(p.branch_summary(), Style::new().fg(t.branch))];
                if !p.checkouts.is_empty() {
                    branch.push(Span::styled(format!(" +{}", p.checkouts.len()), Style::new().fg(t.dim)));
                }
                let stack = p.caps.tags().into_iter().take(3).collect::<Vec<_>>().join(", ");
                Row::new(vec![
                    Line::from(Span::styled(p.name.clone(), if p.derived { Style::new() } else { Style::new().add_modifier(Modifier::BOLD) })),
                    Line::from(branch),
                    Line::from(state),
                    Line::from(Span::styled(if stack.is_empty() { "·".into() } else { stack }, Style::new().fg(t.dim))),
                ])
            })
            .collect();
        let header = Row::new(["PROJECT", "BRANCH", "STATE", "STACK"]).style(Style::new().fg(t.dim));
        let table = Table::new(rows, [Constraint::Fill(3), Constraint::Fill(2), Constraint::Length(7), Constraint::Fill(2)])
            .header(header)
            .style(Style::new().fg(t.fg));
        let table = crate::ui::widgets::mark_selection(table, t, focused);
        StatefulWidget::render(table, area, buf, &mut self.table);
    }

    pub fn detail_lines(&self, t: &Theme) -> Vec<Line<'static>> {
        let Some(p) = self.selected() else {
            return vec![Line::styled("no projects", Style::new().fg(t.dim))];
        };
        let dim = Style::new().fg(t.dim);
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let mut l: Vec<Line> = vec![Line::styled(p.name.clone(), bold)];
        let state = |r: &RepoState| -> Vec<Span<'static>> {
            if !r.error.is_empty() {
                return vec![Span::styled(r.error.clone(), Style::new().fg(t.error))];
            }
            let mut s = vec![Span::styled(r.branch.clone(), Style::new().fg(t.branch))];
            s.push(if r.dirty > 0 { Span::styled(format!(" · ✎{} uncommitted", r.dirty), Style::new().fg(t.warning)) } else { Span::styled(" · clean", dim) });
            if r.ahead > 0 {
                s.push(Span::styled(format!(" · ↑{}", r.ahead), Style::new().fg(t.success)));
            }
            if r.behind > 0 {
                s.push(Span::styled(format!(" · ↓{}", r.behind), Style::new().fg(t.error)));
            }
            s
        };
        // One repo at the root reads as one line with the path.
        let single = matches!(p.repos.as_slice(), [r] if r.path == p.root && r.is_repo);
        let mut path = vec![Span::styled(crate::panels::files::tilde(&p.root), dim)];
        if single {
            path.push(Span::styled(" · ", dim));
            path.extend(state(&p.repos[0]));
        }
        l.push(Line::from(path));

        let key = Style::new().fg(t.accent);
        let n = commands_for(p).len();
        l.push(Line::raw(""));
        l.push(Line::from(vec![
            Span::styled("e", key), Span::raw(" engage   "),
            Span::styled("c", key), Span::raw(" VS Code   "),
            Span::styled("f", key), Span::raw(" Finder   "),
            Span::styled("enter", key), Span::styled(format!(" all {n} actions"), dim),
        ]));

        if !p.files.groups.is_empty() || !p.files.other.is_empty() {
            let mut parts: Vec<String> = p.files.groups.iter().map(|g| format!("{} {}", g.tool_name, g.files.len())).collect();
            if !p.files.other.is_empty() {
                parts.push(format!("other {}", p.files.other.len()));
            }
            l.push(Line::raw(""));
            l.push(Line::from(vec![Span::styled("FILES  ", bold), Span::raw(parts.join(" · ")), Span::styled("   2 to browse", dim)]));
        }

        if !p.commits.is_empty() {
            l.push(Line::raw(""));
            l.push(Line::styled("RECENT", bold));
            for (subject, age) in &p.commits {
                l.push(Line::from(vec![Span::styled(format!("  {:>4}  ", format_age(*age)), dim), Span::raw(subject.chars().take(60).collect::<String>())]));
            }
        }

        if !single {
            let repos: Vec<&RepoState> = p.repos.iter().filter(|r| r.is_repo).collect();
            if !repos.is_empty() {
                l.push(Line::raw(""));
                l.push(Line::styled(format!("REPOS  {}", repos.len()), bold));
                for r in repos {
                    let mut s = vec![Span::raw(format!("  {:<28} ", r.name()))];
                    s.extend(state(r));
                    l.push(Line::from(s));
                }
            }
        }
        let repo_line = |r: &RepoState, indent: &str| -> Line<'static> {
            let mut s = vec![Span::raw(format!("{indent}{:<28} ", r.name()))];
            s.extend(state(r));
            s.push(Span::styled(format!("  {}", format_age(r.age)), dim));
            Line::from(s)
        };
        if !p.checkout_states.is_empty() {
            l.push(Line::raw(""));
            l.push(Line::styled(format!("OTHER CHECKOUTS  {}", p.checkout_states.len()), bold));
            for r in &p.checkout_states {
                l.push(repo_line(r, "  "));
            }
        }
        if p.branches.len() > 1 {
            let out: Vec<&str> = p.repos.iter().chain(p.checkout_states.iter()).map(|r| r.branch.as_str()).collect();
            l.push(Line::raw(""));
            l.push(Line::styled(format!("BRANCHES  {}", p.branches.len()), bold));
            for b in p.branches.iter().take(12) {
                let mark = if out.contains(&b.name.as_str()) { "● " } else { "  " };
                let mut s = vec![
                    Span::styled(format!("  {mark}"), Style::new().fg(t.success)),
                    Span::styled(format!("{:<30} ", b.name.chars().take(30).collect::<String>()), Style::new().fg(t.branch)),
                    Span::styled(format!("{:>4}", format_age(b.age)), dim),
                ];
                if !b.track.is_empty() {
                    s.push(Span::styled(format!("  {}", b.track), if b.track.contains("gone") { Style::new().fg(t.error) } else { dim }));
                }
                l.push(Line::from(s));
            }
            if p.branches.len() > 12 {
                l.push(Line::styled(format!("    +{} older", p.branches.len() - 12), dim));
            }
        }
        if let Some(o) = &p.caps.ros_overlay {
            l.push(Line::raw(""));
            l.push(Line::styled("ROS 2 OVERLAY", bold));
            l.push(Line::styled(format!("  {}", o.strip_prefix(&p.root).unwrap_or(o).display()), dim));
        }
        if let Some(c) = &p.caps.compose {
            l.push(Line::raw(""));
            l.push(Line::styled("COMPOSE", bold));
            l.push(Line::styled(format!("  {}", c.file_name().unwrap_or_default().to_string_lossy()), dim));
        }
        if !p.caps.sim_worlds.is_empty() {
            l.push(Line::raw(""));
            l.push(Line::styled("SIM WORLDS", bold));
            for w in p.caps.sim_worlds.iter().take(4) {
                l.push(Line::styled(format!("  {}", w.file_name().unwrap_or_default().to_string_lossy()), dim));
            }
        }
        l.extend(crate::kicad::detail_lines(&p.caps, t));
        l
    }

    pub fn render_detail(&self, area: Rect, buf: &mut Buffer, t: &Theme) {
        Paragraph::new(self.detail_lines(t)).style(Style::new().fg(t.fg)).wrap(Wrap { trim: false }).render(area, buf);
    }

    pub fn commands(&self) -> Vec<Command> {
        self.projects.iter().flat_map(commands_for).collect()
    }
}

/// Every action hud offers for one project, most used first.
pub fn commands_for(p: &Project) -> Vec<Command> {
    let mut out = vec![];
    let root = p.root.to_string_lossy().into_owned();
    let mut setup = vec![];
    if let Some(o) = &p.caps.ros_overlay {
        setup.push(format!("source {}", shell_quote(&o.to_string_lossy())));
    } else if let Some(v) = &p.caps.venv {
        setup.push(format!("source {}/bin/activate", shell_quote(&v.to_string_lossy())));
    }
    if let Some(c) = &p.caps.compose {
        setup.push(format!("docker compose -f {} up -d", shell_quote(&c.to_string_lossy())));
    }
    out.push(Command {
        id: format!("projects.engage.{}", p.id),
        title: format!("Engage {}", p.name),
        subtitle: { let t = p.caps.tags().join(" · "); if t.is_empty() { "editor + shell".into() } else { t } },
        action: terminal_action(&format!("Engage {}", p.name), &p.root, if setup.is_empty() { None } else { Some(setup.join(" && ")) }),
        tags: vec!["project".into(), "engage".into(), p.id.clone(), root.clone()],
    });
    out.push(Command {
        id: format!("projects.code.{}", p.id),
        title: format!("Open {} in VS Code", p.name),
        subtitle: root.clone(),
        action: Action::from_vec("Open in VS Code", vec!["open".into(), "-a".into(), "Visual Studio Code".into(), root.clone()], Danger::Safe).detached(),
        tags: vec!["project".into(), "code".into(), p.id.clone()],
    });
    if let Some(c) = &p.caps.compose {
        let cs = c.to_string_lossy().into_owned();
        out.push(Command {
            id: format!("projects.up.{}", p.id),
            title: format!("{}: compose up", p.name),
            subtitle: c.file_name().unwrap_or_default().to_string_lossy().into(),
            action: Action::from_vec(format!("{} compose up", p.name), vec!["docker".into(), "compose".into(), "-f".into(), cs.clone(), "up".into(), "-d".into()], Danger::Caution),
            tags: vec!["project".into(), "docker".into(), p.id.clone()],
        });
        out.push(Command {
            id: format!("projects.down.{}", p.id),
            title: format!("{}: compose down", p.name),
            subtitle: "stops the project's containers".into(),
            action: Action::from_vec(format!("{} compose down", p.name), vec!["docker".into(), "compose".into(), "-f".into(), cs, "down".into()], Danger::Destructive),
            tags: vec!["project".into(), "docker".into(), "stop".into(), p.id.clone()],
        });
    }
    for w in p.caps.sim_worlds.iter().take(4) {
        let name = w.file_name().unwrap_or_default().to_string_lossy().into_owned();
        out.push(Command {
            id: format!("projects.sim.{}.{}", p.id, name),
            title: format!("{}: open {}", p.name, name),
            subtitle: "Webots world".into(),
            action: Action::from_vec(format!("Open {name}"), vec!["open".into(), "-a".into(), "Webots".into(), w.to_string_lossy().into()], Danger::Safe).detached(),
            tags: vec!["project".into(), "sim".into(), p.id.clone()],
        });
    }
    out.extend(crate::panels::jobs::start_commands(p));
    out.push(Command {
        id: format!("projects.reveal.{}", p.id),
        title: format!("Reveal {} in Finder", p.name),
        subtitle: root.clone(),
        action: Action::from_vec("Reveal", vec!["open".into(), root], Danger::Safe).detached(),
        tags: vec!["project".into(), "finder".into(), p.id.clone(), crate::agent::AGENT_SAFE.into()],
    });
    out
}

/// Open a terminal at `cwd`, optionally running `command` first. A ROS 2
/// overlay only affects the shell that sources it, so it goes on the
/// launched shell's command line.
fn terminal_action(title: &str, cwd: &Path, command: Option<String>) -> Action {
    let cd = format!("cd {}", shell_quote(&cwd.to_string_lossy()));
    let inner = match command {
        Some(c) => format!("{cd} && {c} && exec $SHELL"),
        None => format!("{cd} && exec $SHELL"),
    };
    terminal_command(title, inner)
}

/// Open a terminal window running `line` through the login shell.
pub fn terminal_command(title: &str, line: String) -> Action {
    let ghostty = "/Applications/Ghostty.app/Contents/MacOS/ghostty";
    let argv: Vec<String> = if Path::new(ghostty).exists() {
        vec![ghostty.into(), "-e".into(), "/bin/zsh".into(), "-lc".into(), line]
    } else {
        let escaped = line.replace('\\', "\\\\").replace('"', "\\\"");
        vec!["osascript".into(), "-e".into(), format!("tell application \"Terminal\" to do script \"{escaped}\"")]
    };
    Action::from_vec(title, argv, Danger::Safe).detached()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_v2() {
        let out = "# branch.oid abc\n# branch.head main\n# branch.ab +2 -1\n1 .M N... x\n? new\n";
        assert_eq!(parse_status_v2(out), ("main".into(), 2, 1, 2));
    }

    #[test]
    fn changes_name_each_file_and_keep_spaces() {
        let out = "# branch.head main\n\
            1 .M N... 100644 100644 100644 a b src/my file.rs\n\
            1 A. N... 000000 100644 100644 a b new.rs\n\
            1 .D N... 100644 100644 000000 a b gone.rs\n\
            2 R. N... 100644 100644 100644 a b R100 to name.rs\tfrom.rs\n\
            u UU N... 100644 100644 100644 100644 a b c both.rs\n\
            ? notes.txt\n";
        let c = parse_changes(out);
        let got: Vec<(&str, &str, bool)> = c.iter().map(|c| (c.path.as_str(), c.state, c.staged)).collect();
        assert_eq!(
            got,
            [
                ("src/my file.rs", "modified", false),
                ("new.rs", "added", true),
                ("gone.rs", "deleted", false),
                ("to name.rs", "renamed", true),
                ("both.rs", "conflict", false),
                ("notes.txt", "untracked", false),
            ]
        );
        assert_eq!(c.len() as u32, parse_status_v2(out).3, "one change per counted line");
    }

    #[test]
    fn branch_list() {
        let b = parse_branches("main\t1000\torigin/main\t\naero\t900\torigin/aero\t[ahead 2]\nold\tx\torigin/old\t[gone]\nlocal\t800\t\t\n", 1100);
        assert_eq!(b.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["main", "aero", "old", "local"]);
        assert_eq!(b[0].age, Some(100));
        assert_eq!(b[1].track, "[ahead 2]");
        assert_eq!((b[0].upstream.as_str(), b[0].track.as_str()), ("origin/main", ""));
        assert_eq!((b[3].upstream.as_str(), b[3].track.as_str()), ("", ""));
        assert_eq!(parse_upstream("# branch.oid abc\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +1 -0\n"), "origin/main");
        assert_eq!(parse_upstream("# branch.oid abc\n# branch.head main\n"), "");
        assert_eq!(b[2].age, None);
    }

    #[test]
    fn ages() {
        assert_eq!(format_age(Some(120)), "2m");
        assert_eq!(format_age(Some(7200)), "2h");
        assert_eq!(format_age(Some(3 * 86400)), "3d");
    }
}
