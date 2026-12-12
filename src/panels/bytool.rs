//! A project's files grouped by the tool that uses them, from the list git
//! already keeps (tracked plus new, never ignored).

use crate::core::filetypes::FileTypes;
use crate::panels::projects::format_age;
use crate::panels::vitals::human_bytes;
use crate::ui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const MAX_FILES: usize = 5000;

#[derive(Clone, Debug, Default)]
pub struct ProjectFiles {
    pub groups: Vec<Group>,
    /// Files no tool claims, newest first; listed when the row is opened.
    pub other: Vec<FileEntry>,
    pub truncated: bool,
    pub note: String,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub tool_id: String,
    pub tool_name: String,
    pub files: Vec<FileEntry>,
}

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub rel: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// Run a NUL-separated listing, keeping at most MAX_FILES paths: it stops
/// reading (and kills the lister) at the cap or after `timeout`.
fn list_paths(mut cmd: std::process::Command, timeout: std::time::Duration) -> Result<(Vec<Vec<u8>>, bool), &'static str> {
    use std::io::BufRead;
    use std::process::Stdio;
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null()).spawn().map_err(|_| "not a git repo")?;
    let stdout = child.stdout.take().ok_or("not a git repo")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut paths = vec![];
        for p in std::io::BufReader::new(stdout).split(0).map_while(Result::ok) {
            if !p.is_empty() {
                paths.push(p);
            }
            if paths.len() > MAX_FILES {
                break;
            }
        }
        let _ = tx.send(paths);
    });
    let Ok(mut paths) = rx.recv_timeout(timeout) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("git timed out");
    };
    let truncated = paths.len() > MAX_FILES;
    if truncated {
        let _ = child.kill();
        paths.truncate(MAX_FILES);
    }
    let ok = child.wait().map(|s| s.success()).unwrap_or(false);
    if !ok && !truncated {
        return Err("not a git repo");
    }
    Ok((paths, truncated))
}

pub fn scan_files(root: &Path, types: &FileTypes) -> ProjectFiles {
    let mut out = ProjectFiles::default();
    // --no-optional-locks: reading a repo must never rewrite its index.
    let mut git = std::process::Command::new("git");
    git.args(["--no-optional-locks", "-C"]).arg(root).args(["ls-files", "-co", "--exclude-standard", "-z"]);
    let (paths, truncated) = match list_paths(git, std::time::Duration::from_secs(8)) {
        Ok(v) => v,
        Err(why) => {
            out.note = why.into();
            return out;
        }
    };
    out.truncated = truncated;
    for raw in paths {
        let rel = PathBuf::from(String::from_utf8_lossy(&raw).into_owned());
        let Ok(meta) = std::fs::metadata(root.join(&rel)) else { continue };
        let entry = FileEntry { rel, size: meta.len(), modified: meta.modified().ok() };
        let Some(owner) = types.owner(&entry.rel) else {
            out.other.push(entry);
            continue;
        };
        match out.groups.iter_mut().find(|g| g.tool_id == owner.tool_id && g.tool_name == owner.tool_name) {
            Some(g) => g.files.push(entry),
            None => out.groups.push(Group { tool_id: owner.tool_id, tool_name: owner.tool_name, files: vec![entry] }),
        }
    }
    for g in &mut out.groups {
        g.files.sort_by(|a, b| b.modified.cmp(&a.modified));
    }
    out.other.sort_by(|a, b| b.modified.cmp(&a.modified));
    out.groups.sort_by(|a, b| b.files[0].modified.cmp(&a.files[0].modified));
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Group(usize),
    File(usize, usize),
    Other,
    OtherFile(usize),
}

/// What a row is, independent of where it sits: a rescan every 10 s can
/// reorder groups, so the selection and the open group are kept by name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Key {
    Group(String, String),
    File(String, String, PathBuf),
    Other,
    OtherFile(PathBuf),
}

const OTHER: (&str, &str) = ("other", "");

/// Selection and the one expanded group. Reset when the project changes.
#[derive(Clone, Debug, Default)]
pub struct ByToolView {
    /// Last known row index, the fallback when the selected row disappears.
    at: usize,
    sel: Option<Key>,
    open: Option<(String, String)>,
    root: PathBuf,
    scroll: usize,
}

impl ByToolView {
    pub fn follow(&mut self, root: &Path) {
        if self.root != root {
            *self = ByToolView { root: root.to_path_buf(), ..Default::default() };
        }
    }

    fn is_open(&self, id: &str, name: &str) -> bool {
        self.open.as_ref().is_some_and(|(i, n)| i == id && n == name)
    }

    pub fn rows(&self, f: &ProjectFiles) -> Vec<Row> {
        let mut rows = vec![];
        for (g, group) in f.groups.iter().enumerate() {
            rows.push(Row::Group(g));
            if self.is_open(&group.tool_id, &group.tool_name) {
                rows.extend((0..group.files.len()).map(|i| Row::File(g, i)));
            }
        }
        if !f.other.is_empty() {
            rows.push(Row::Other);
            if self.is_open(OTHER.0, OTHER.1) {
                rows.extend((0..f.other.len()).map(Row::OtherFile));
            }
        }
        rows
    }

    fn key(f: &ProjectFiles, row: Row) -> Key {
        match row {
            Row::Group(g) => Key::Group(f.groups[g].tool_id.clone(), f.groups[g].tool_name.clone()),
            Row::File(g, i) => Key::File(f.groups[g].tool_id.clone(), f.groups[g].tool_name.clone(), f.groups[g].files[i].rel.clone()),
            Row::Other => Key::Other,
            Row::OtherFile(i) => Key::OtherFile(f.other[i].rel.clone()),
        }
    }

    /// The selected row's index in `f`, found by name; if it is gone, the
    /// last index, clamped to what is there now.
    pub fn cursor(&mut self, f: &ProjectFiles) -> usize {
        let rows = self.rows(f);
        let found = self.sel.as_ref().and_then(|k| rows.iter().position(|&r| &Self::key(f, r) == k));
        self.at = found.unwrap_or(self.at).min(rows.len().saturating_sub(1));
        self.at
    }

    fn select(&mut self, f: &ProjectFiles, i: usize) {
        let rows = self.rows(f);
        self.at = i.min(rows.len().saturating_sub(1));
        self.sel = rows.get(self.at).map(|&r| Self::key(f, r));
    }

    pub fn move_by(&mut self, f: &ProjectFiles, d: i32) {
        let c = self.cursor(f) as i64;
        self.select(f, (c + d as i64).max(0) as usize);
    }

    /// On a group: expand it, or close it if open. On a file: (tool, path),
    /// with tool "other" for files no tool claims.
    pub fn activate(&mut self, f: &ProjectFiles) -> Option<(String, PathBuf)> {
        let c = self.cursor(f);
        let row = self.rows(f).get(c).copied()?;
        let toggle = |v: &mut Self, id: &str, name: &str| {
            v.open = if v.is_open(id, name) { None } else { Some((id.into(), name.into())) };
        };
        match row {
            Row::Group(g) => {
                toggle(self, &f.groups[g].tool_id, &f.groups[g].tool_name);
                let i = self.rows(f).iter().position(|r| *r == Row::Group(g)).unwrap_or(0);
                self.select(f, i);
                None
            }
            Row::Other => {
                toggle(self, OTHER.0, OTHER.1);
                let i = self.rows(f).iter().position(|r| *r == Row::Other).unwrap_or(0);
                self.select(f, i);
                None
            }
            Row::File(g, i) => Some((f.groups[g].tool_id.clone(), f.groups[g].files[i].rel.clone())),
            Row::OtherFile(i) => Some((OTHER.0.into(), f.other[i].rel.clone())),
        }
    }

    pub fn render(&mut self, project: &str, f: &ProjectFiles, area: Rect, buf: &mut Buffer, t: &Theme, focused: bool, tool: &dyn Fn(&str) -> (String, bool)) {
        let dim = Style::new().fg(t.dim);
        let [head, body] = Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(area);
        let mut left = vec![Span::styled(project.to_string(), Style::new().fg(t.fg).add_modifier(Modifier::BOLD)), Span::styled(" · by tool", dim)];
        if f.truncated {
            left.push(Span::styled(format!("  first {MAX_FILES} files"), Style::new().fg(t.warning)));
        }
        if !f.note.is_empty() {
            left.push(Span::styled(format!("  {}", f.note), dim));
        }
        Paragraph::new(Line::from(left)).render(head, buf);
        Paragraph::new(Line::styled("v folders", dim)).alignment(Alignment::Right).render(head, buf);

        let cursor = self.cursor(f);
        let rows = self.rows(f);
        if rows.is_empty() {
            Paragraph::new(Line::styled(if f.note.is_empty() { "no files yet" } else { "" }, dim)).render(body, buf);
            return;
        }
        let h = body.height as usize;
        if cursor < self.scroll {
            self.scroll = cursor;
        } else if cursor >= self.scroll + h {
            self.scroll = cursor + 1 - h;
        }
        let now = SystemTime::now();
        let age = |m: Option<SystemTime>| format_age(m.and_then(|m| now.duration_since(m).ok()).map(|d| d.as_secs()));
        let w = body.width as usize;
        for (k, row) in rows.iter().enumerate().skip(self.scroll).take(h) {
            let y = body.y + (k - self.scroll) as u16;
            let sel = k == cursor && focused;
            let base = if sel { Style::new().bg(t.surface) } else { Style::new() };
            buf.set_style(Rect::new(body.x, y, body.width, 1), base);
            let line = match *row {
                Row::Group(g) => {
                    let grp = &f.groups[g];
                    let (glyph, installed) = tool(&grp.tool_id);
                    let name_style = if installed { Style::new().fg(t.fg) } else { dim };
                    let newest = &grp.files[0];
                    let mark = if self.is_open(&grp.tool_id, &grp.tool_name) { "▾" } else { "▸" };
                    Line::from(vec![
                        Span::styled(format!("{mark} {glyph} "), Style::new().fg(t.accent)),
                        Span::styled(format!("{:<16}", grp.tool_name), name_style.add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{:>5}   ", grp.files.len()), dim),
                        Span::styled(clip(&newest.rel.to_string_lossy(), w.saturating_sub(40)), Style::new().fg(t.fg)),
                        Span::styled(format!("  {}", age(newest.modified)), dim),
                    ])
                }
                Row::File(..) | Row::OtherFile(_) => {
                    let e = match *row {
                        Row::File(g, i) => &f.groups[g].files[i],
                        Row::OtherFile(i) => &f.other[i],
                        _ => unreachable!(),
                    };
                    Line::from(vec![
                        Span::raw("      "),
                        Span::styled(format!("{:<width$}", clip(&e.rel.to_string_lossy(), w.saturating_sub(22)), width = w.saturating_sub(22)), Style::new().fg(t.fg)),
                        Span::styled(format!("{:>7} {:>4}", human_bytes(e.size), age(e.modified)), dim),
                    ])
                }
                Row::Other => {
                    let mark = if self.is_open(OTHER.0, OTHER.1) { "▾" } else { "▸" };
                    Line::styled(format!("{mark}   {:<16}{:>5}", "other", f.other.len()), dim)
                }
            };
            Paragraph::new(line).style(base).render(Rect::new(body.x, y, body.width, 1), buf);
        }
    }
}

fn clip(s: &str, w: usize) -> String {
    if s.chars().count() <= w { s.into() } else { format!("…{}", s.chars().rev().take(w.saturating_sub(1)).collect::<Vec<_>>().into_iter().rev().collect::<String>()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::process::Command;
    use std::time::Duration;

    fn types() -> FileTypes {
        let apps = crate::core::catalog::CATALOGS.iter().flat_map(|(_, t)| crate::core::config::yaml_list(t)).collect::<Vec<_>>();
        FileTypes::from_apps(&apps)
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]).args(args).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    }

    fn put(dir: &Path, rel: &str, age_s: u64) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let f = File::create(&p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(age_s)).unwrap();
    }

    fn repo(files: &[(&str, u64)], commit: bool) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        git(d.path(), &["init", "-q"]);
        for (f, age) in files {
            put(d.path(), f, *age);
        }
        if commit {
            git(d.path(), &["add", "-A"]);
            git(d.path(), &["commit", "-qm", "x"]);
        }
        d
    }

    fn all(f: &ProjectFiles) -> Vec<PathBuf> {
        f.groups.iter().flat_map(|g| g.files.iter().map(|e| e.rel.clone())).collect()
    }

    #[test]
    fn groups_by_tool_newest_first() {
        let r = repo(&[("board.kicad_sch", 10), ("worlds/yard.wbt", 20), ("src/main.rs", 30), ("notes.zzz", 5)], true);
        let f = scan_files(r.path(), &types());
        let ids: Vec<_> = f.groups.iter().map(|g| g.tool_id.as_str()).collect();
        assert_eq!(ids, ["kicad", "webots", "code"]);
        assert_eq!(f.other.len(), 1);
    }

    #[test]
    fn ignored_files_are_absent() {
        let r = repo(&[(".gitignore", 1), (".venv/a.py", 1), ("b.py", 1)], false);
        std::fs::write(r.path().join(".gitignore"), ".venv/\n").unwrap();
        let f = scan_files(r.path(), &types());
        assert!(!all(&f).iter().any(|p| p.starts_with(".venv")));
        assert!(all(&f).contains(&PathBuf::from("b.py")));
    }

    #[test]
    fn untracked_files_are_included() {
        let r = repo(&[("a.rs", 100)], true);
        put(r.path(), "new.ipynb", 1);
        let f = scan_files(r.path(), &types());
        assert_eq!(f.groups[0].tool_id, "jupyter");
    }

    #[test]
    fn awkward_names_survive() {
        let r = repo(&[("my board ü \"x\".kicad_pcb", 1)], true);
        let f = scan_files(r.path(), &types());
        assert_eq!(f.groups[0].files[0].rel, PathBuf::from("my board ü \"x\".kicad_pcb"));
    }

    #[test]
    fn not_a_repo_is_a_note() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "a.rs", 1);
        let f = scan_files(d.path(), &types());
        assert!(f.groups.is_empty());
        assert_eq!(f.note, "not a git repo");
    }

    #[test]
    fn big_repos_are_capped() {
        let r = repo(&[], false);
        for i in 0..=MAX_FILES {
            File::create(r.path().join(format!("f{i}.rs"))).unwrap();
        }
        let f = scan_files(r.path(), &types());
        assert!(f.truncated);
        assert_eq!(f.groups.iter().map(|g| g.files.len()).sum::<usize>() + f.other.len(), MAX_FILES);
    }

    fn sample() -> ProjectFiles {
        let e = |p: &str| FileEntry { rel: PathBuf::from(p), size: 1, modified: None };
        ProjectFiles {
            groups: vec![
                Group { tool_id: "kicad".into(), tool_name: "KICAD".into(), files: vec![e("a.kicad_sch"), e("b.kicad_pcb")] },
                Group { tool_id: "code".into(), tool_name: "CODE · rust".into(), files: vec![e("main.rs")] },
            ],
            other: vec![e("notes.zzz"), e("data.bin")],
            ..Default::default()
        }
    }

    #[test]
    fn enter_expands_then_opens() {
        let f = sample();
        let mut v = ByToolView::default();
        assert_eq!(v.activate(&f), None);
        assert_eq!(v.rows(&f)[1], Row::File(0, 0));
        v.move_by(&f, 1);
        assert_eq!(v.activate(&f), Some(("kicad".into(), PathBuf::from("a.kicad_sch"))));
    }

    #[test]
    fn rows_end_with_other_when_present() {
        let f = sample();
        assert_eq!(ByToolView::default().rows(&f), [Row::Group(0), Row::Group(1), Row::Other]);
    }

    #[test]
    fn enter_on_an_open_group_closes_it_and_cursor_stays_in_range() {
        let f = sample();
        let mut v = ByToolView::default();
        v.activate(&f);
        v.move_by(&f, 10);
        assert_eq!(v.rows(&f)[v.cursor(&f)], Row::Other);
        v.move_by(&f, -10);
        v.activate(&f);
        assert_eq!(v.rows(&f), [Row::Group(0), Row::Group(1), Row::Other]);
        v.move_by(&f, -5);
        assert_eq!(v.cursor(&f), 0);
    }

    #[test]
    fn selection_follows_its_file_when_a_rescan_reorders_groups() {
        let f = sample();
        let mut v = ByToolView::default();
        v.activate(&f);
        v.move_by(&f, 2);
        let mut again = sample();
        again.groups.swap(0, 1);
        assert_eq!(v.activate(&again), Some(("kicad".into(), PathBuf::from("b.kicad_pcb"))));
    }

    #[test]
    fn cursor_is_clamped_when_rows_shrink() {
        let f = sample();
        let mut v = ByToolView::default();
        v.activate(&f);
        v.move_by(&f, 10);
        let fewer = ProjectFiles { groups: vec![f.groups[1].clone()], ..Default::default() };
        assert_eq!(v.cursor(&fewer), 0);
    }

    #[test]
    fn other_opens_and_lists_its_files() {
        let f = sample();
        let mut v = ByToolView::default();
        v.move_by(&f, 2);
        assert_eq!(v.activate(&f), None);
        assert_eq!(v.rows(&f).last(), Some(&Row::OtherFile(1)));
        v.move_by(&f, 1);
        assert_eq!(v.activate(&f), Some(("other".into(), PathBuf::from("notes.zzz"))));
    }

    #[test]
    fn a_stuck_lister_times_out() {
        let t = std::time::Instant::now();
        let mut c = Command::new("sleep");
        c.arg("5");
        assert_eq!(list_paths(c, Duration::from_millis(200)).unwrap_err(), "git timed out");
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn an_endless_listing_stops_at_the_cap() {
        let mut c = Command::new("sh");
        c.args(["-c", "while :; do printf 'a.rs\\0'; done"]);
        let (paths, truncated) = list_paths(c, Duration::from_secs(5)).unwrap();
        assert!(truncated);
        assert_eq!(paths.len(), MAX_FILES);
    }
}
