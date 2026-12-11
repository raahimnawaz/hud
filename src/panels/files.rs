//! Filesystem: an icon grid of the selected project's folder, in the spirit
//! of eDEX's file browser, with the disks it lives on underneath. Reading a
//! folder is the only thing it does on its own; opening a file goes through
//! the same gate as every other action.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};
use sysinfo::Disks;

use crate::core::portable::home;
use crate::panels::vitals::{human_bytes, meter};
use crate::ui::theme::Theme;

const CELL_W: u16 = 14;
const CELL_H: u16 = 3;
const MAX_ENTRIES: usize = 600;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dir,
    Code,
    Doc,
    Image,
    Data,
    Archive,
    Exec,
    Other,
}

impl Kind {
    fn of(name: &str, is_dir: bool, exec: bool) -> Kind {
        if is_dir {
            return Kind::Dir;
        }
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "rs" | "py" | "c" | "h" | "cpp" | "hpp" | "js" | "ts" | "tsx" | "jsx" | "go" | "java" | "kt" | "swift" | "sh" | "zsh" | "lua" | "m"
            | "jl" | "cu" | "ino" | "toml" | "yaml" | "yml" | "html" | "css" => Kind::Code,
            "md" | "txt" | "rst" | "pdf" | "tex" | "doc" | "docx" => Kind::Doc,
            "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "bmp" | "tif" | "tiff" | "mov" | "mp4" => Kind::Image,
            "csv" | "json" | "jsonl" | "parquet" | "npz" | "npy" | "h5" | "hdf5" | "pt" | "pth" | "onnx" | "db" | "sqlite" | "kicad_sch"
            | "kicad_pcb" | "stl" | "step" | "ipynb" => Kind::Data,
            "zip" | "gz" | "tgz" | "xz" | "bz2" | "7z" | "tar" | "dmg" | "whl" => Kind::Archive,
            _ if exec => Kind::Exec,
            _ => Kind::Other,
        }
    }

    /// Two-cell glyphs that survive any monospace font.
    fn glyph(self) -> &'static str {
        match self {
            Kind::Dir => "▟▙",
            Kind::Code => "</>",
            Kind::Doc => "≡",
            Kind::Image => "◩",
            Kind::Data => "▦",
            Kind::Archive => "▣",
            Kind::Exec => "▶",
            Kind::Other => "◇",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    pub hidden: bool,
}

#[derive(Clone, Debug)]
pub struct Disk {
    pub name: String,
    pub mount: PathBuf,
    pub used: u64,
    pub total: u64,
    pub removable: bool,
}

pub struct FilesView {
    pub root: PathBuf,
    pub cwd: PathBuf,
    pub entries: Vec<Entry>,
    pub cursor: usize,
    pub show_hidden: bool,
    pub error: String,
    cols: usize,
    scroll: usize,
    pub disks: Vec<Disk>,
    disks_at: Option<Instant>,
}

pub fn read_entries(dir: &Path, show_hidden: bool) -> Result<Vec<Entry>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut out: Vec<Entry> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let hidden = name.starts_with('.');
            if hidden && !show_hidden {
                return None;
            }
            // Follow symlinks for the kind, so a linked folder opens.
            let md = std::fs::metadata(e.path()).or_else(|_| e.metadata()).ok()?;
            #[cfg(unix)]
            let exec = std::os::unix::fs::PermissionsExt::mode(&md.permissions()) & 0o111 != 0;
            #[cfg(not(unix))]
            let exec = false;
            Some(Entry { kind: Kind::of(&name, md.is_dir(), exec), size: md.len(), hidden, name })
        })
        .take(MAX_ENTRIES)
        .collect();
    out.sort_by(|a, b| (b.kind == Kind::Dir).cmp(&(a.kind == Kind::Dir)).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(out)
}

/// Disks worth showing: the boot volume and anything mounted under /Volumes
/// or /media (sticks included), not the system's own APFS sub-volumes.
pub fn list_disks() -> Vec<Disk> {
    let Ok(disks) = Disks::new_with_refreshed_list() else { return vec![] };
    let mut out: Vec<Disk> = disks
        .iter()
        .filter(|d| {
            let m = d.mount_point().to_string_lossy();
            d.total_space() > 0 && (m == "/" || m.starts_with("/Volumes/") || m.starts_with("/media/") || m.starts_with("/run/media/") || m.starts_with("/mnt/") || cfg!(windows))
        })
        .map(|d| Disk {
            name: {
                let n = d.name().to_string_lossy().into_owned();
                if n.is_empty() { d.mount_point().display().to_string() } else { n }
            },
            mount: d.mount_point().to_path_buf(),
            used: d.total_space().saturating_sub(d.available_space()),
            total: d.total_space(),
            removable: d.is_removable(),
        })
        .collect();
    out.sort_by_key(|d| (d.mount != Path::new("/"), d.mount.clone()));
    out.dedup_by(|a, b| a.mount == b.mount);
    out
}

pub fn tilde(p: &Path) -> String {
    let h = home();
    match p.strip_prefix(&h) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

impl FilesView {
    pub fn new() -> Self {
        FilesView {
            root: PathBuf::new(),
            cwd: PathBuf::new(),
            entries: vec![],
            cursor: 0,
            show_hidden: false,
            error: String::new(),
            cols: 1,
            scroll: 0,
            disks: vec![],
            disks_at: None,
        }
    }

    /// Follow the selected project: a new project resets to its root, the
    /// same one keeps wherever you have browsed to.
    pub fn follow(&mut self, root: &Path) {
        if self.root != root {
            self.root = root.to_path_buf();
            self.cwd = root.to_path_buf();
            self.cursor = 0;
            self.scroll = 0;
            self.reload();
        }
    }

    pub fn reload(&mut self) {
        match read_entries(&self.cwd, self.show_hidden) {
            Ok(e) => {
                self.entries = e;
                self.error.clear();
            }
            Err(e) => {
                self.entries.clear();
                self.error = e;
            }
        }
        self.cursor = self.cursor.min(self.entries.len().saturating_sub(1));
    }

    pub fn selected_path(&self) -> Option<PathBuf> {
        self.entries.get(self.cursor).map(|e| self.cwd.join(&e.name))
    }

    pub fn move_by(&mut self, dx: i32, dy: i32) {
        if self.entries.is_empty() {
            return;
        }
        let i = self.cursor as i32 + dx + dy * self.cols as i32;
        self.cursor = i.clamp(0, self.entries.len() as i32 - 1) as usize;
    }

    /// Enter a folder; a file returns its path for the caller to open.
    pub fn activate(&mut self) -> Option<PathBuf> {
        let e = self.entries.get(self.cursor)?.clone();
        let p = self.cwd.join(&e.name);
        if e.kind == Kind::Dir {
            self.cwd = p;
            self.cursor = 0;
            self.scroll = 0;
            self.reload();
            None
        } else {
            Some(p)
        }
    }

    pub fn up(&mut self) {
        if let Some(parent) = self.cwd.parent().map(Path::to_path_buf) {
            let from = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned());
            self.cwd = parent;
            self.reload();
            if let Some(f) = from {
                self.cursor = self.entries.iter().position(|e| e.name == f).unwrap_or(0);
            }
        }
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.reload();
    }

    fn refresh_disks(&mut self) {
        if self.disks_at.map_or(true, |t| t.elapsed() > Duration::from_secs(10)) {
            self.disks = list_disks();
            self.disks_at = Some(Instant::now());
        }
    }

    pub fn render(&mut self, area: Rect, buf: &mut Buffer, t: &Theme, focused: bool) {
        self.refresh_disks();
        let dim = Style::new().fg(t.dim);
        let shown_disks = self.disks.len().min(3) as u16;
        let [path_r, grid, disk_r] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1), Constraint::Length(shown_disks + 1)]).areas(area);

        let rel = tilde(&self.cwd);
        let dirs = self.entries.iter().filter(|e| e.kind == Kind::Dir).count();
        Paragraph::new(Line::from(vec![
            Span::styled(rel, Style::new().fg(t.fg).add_modifier(Modifier::BOLD)),
            Span::styled(format!("   {dirs} folders · {} files", self.entries.len() - dirs), dim),
            Span::styled(if self.show_hidden { " · hidden shown" } else { "" }, dim),
        ]))
        .render(path_r, buf);

        if !self.error.is_empty() {
            Paragraph::new(Line::styled(format!("cannot read this folder: {}", self.error), Style::new().fg(t.warning))).render(grid, buf);
        } else if self.entries.is_empty() {
            Paragraph::new(Line::styled("empty folder", dim)).render(grid, buf);
        } else {
            self.render_grid(grid, buf, t, focused);
        }

        let mut lines = vec![Line::raw("")];
        let bar_w = (disk_r.width as usize).saturating_sub(40).clamp(8, 40);
        let here = self.disks.iter().filter(|d| self.cwd.starts_with(&d.mount)).max_by_key(|d| d.mount.as_os_str().len()).map(|d| d.mount.clone());
        for d in self.disks.iter().take(3) {
            let mark = if Some(&d.mount) == here.as_ref() { "▸" } else { " " };
            let name: String = format!("{}{}", d.name, if d.removable { " ⏏" } else { "" }).chars().take(16).collect();
            let mut spans = vec![Span::styled(format!("{mark} {name:<16} "), if mark == "▸" { Style::new().fg(t.fg) } else { dim })];
            spans.extend(meter(d.used as f64 / d.total.max(1) as f64, bar_w, t));
            spans.push(Span::styled(format!("  {} of {} free", human_bytes(d.total - d.used), human_bytes(d.total)), dim));
            lines.push(Line::from(spans));
        }
        Paragraph::new(lines).render(disk_r, buf);
    }

    fn render_grid(&mut self, area: Rect, buf: &mut Buffer, t: &Theme, focused: bool) {
        let cols = (area.width / CELL_W).max(1) as usize;
        let rows = (area.height / CELL_H).max(1) as usize;
        self.cols = cols;
        let row_of = self.cursor / cols;
        if row_of < self.scroll {
            self.scroll = row_of;
        } else if row_of >= self.scroll + rows {
            self.scroll = row_of + 1 - rows;
        }
        for (i, e) in self.entries.iter().enumerate().skip(self.scroll * cols).take(rows * cols) {
            let k = i - self.scroll * cols;
            let cell = Rect::new(area.x + (k % cols) as u16 * CELL_W, area.y + (k / cols) as u16 * CELL_H, CELL_W, CELL_H.min(area.height));
            let selected = i == self.cursor;
            let base = if selected && focused {
                Style::new().bg(t.surface)
            } else {
                Style::new()
            };
            buf.set_style(Rect::new(cell.x, cell.y, cell.width - 1, 2), base);
            let icon_style = match e.kind {
                Kind::Dir => Style::new().fg(t.accent),
                Kind::Code | Kind::Exec => Style::new().fg(t.primary),
                _ => Style::new().fg(t.dim),
            };
            let icon_style = if e.hidden { icon_style.fg(t.faint) } else { icon_style };
            let name_style = if selected { Style::new().fg(t.fg).add_modifier(Modifier::BOLD) } else if e.hidden { Style::new().fg(t.faint) } else { Style::new().fg(t.fg) };
            let w = (CELL_W - 2) as usize;
            let name: String = if e.name.chars().count() > w { format!("{}…", e.name.chars().take(w - 1).collect::<String>()) } else { e.name.clone() };
            let centre = |s: &str| {
                let n = s.chars().count();
                let pad = (CELL_W as usize - 1).saturating_sub(n) / 2;
                format!("{}{}", " ".repeat(pad), s)
            };
            buf.set_string(cell.x, cell.y, centre(e.kind.glyph()), icon_style.patch(base));
            if cell.y + 1 < area.y + area.height {
                buf.set_string(cell.x, cell.y + 1, centre(&name), name_style.patch(base));
            }
        }
    }

    pub fn status(&self) -> String {
        match self.entries.get(self.cursor) {
            Some(e) if e.kind == Kind::Dir => format!("{}/", e.name),
            Some(e) => format!("{} · {}", e.name, human_bytes(e.size)),
            None => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_first_and_hidden_on_request() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("zeta")).unwrap();
        std::fs::write(d.path().join("alpha.rs"), "").unwrap();
        std::fs::write(d.path().join(".secret"), "").unwrap();
        let e = read_entries(d.path(), false).unwrap();
        assert_eq!(e.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["zeta", "alpha.rs"]);
        assert_eq!(e[1].kind, Kind::Code);
        assert_eq!(read_entries(d.path(), true).unwrap().len(), 3);
    }

    #[test]
    fn browsing_down_and_back_up_keeps_place() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("b/inner")).unwrap();
        std::fs::create_dir(d.path().join("a")).unwrap();
        let mut v = FilesView::new();
        v.follow(d.path());
        v.cursor = 1;
        assert_eq!(v.activate(), None);
        assert!(v.cwd.ends_with("b"));
        v.up();
        assert_eq!(v.entries[v.cursor].name, "b");
    }
}
