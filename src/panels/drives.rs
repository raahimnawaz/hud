//! The Drives tab: drives mounted beside hud with what their rule offers,
//! and serial ports with the board behind each.

use std::path::PathBuf;
use std::time::Duration;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::core::action::Command;
use crate::core::config::Config;
use crate::core::drives::{self, Drive};
use crate::core::serial::{self, Port};
use crate::core::{driverules, portable};
use crate::panels::projects::Project;
use crate::panels::vitals::human_bytes;
use crate::ui::theme::Theme;

const EVERY: Duration = Duration::from_secs(3);

/// Commands to offer, and notes on what couldn't be offered.
pub type Offers = (Vec<Command>, Vec<(String, String)>);

/// A project as drive rules see it: id, root, its own ESP32 image.
pub type ProjectRef = (String, PathBuf, Option<PathBuf>);

/// One scan, sent from the drive thread: what is plugged in, and the offers
/// when they were worked out again (None: unchanged since the last scan).
pub struct Scan {
    pub drives: Vec<Drive>,
    pub ports: Vec<Port>,
    pub offers: Option<Offers>,
}

/// Works out offers only when the drives, ports or projects change: that
/// is a walk of project trees, and an esptool lookup that can start Python.
#[derive(Default)]
pub struct Scanner {
    key: String,
    esptool: Option<Option<Vec<String>>>,
}

impl Scanner {
    pub fn offers_if_changed(&mut self, drives: &[Drive], ports: &[Port], projects: &[ProjectRef], exe: &std::path::Path) -> Option<Offers> {
        let key = format!(
            "{:?}|{:?}|{:?}",
            drives.iter().map(|d| (&d.mount, &d.name)).collect::<Vec<_>>(),
            ports.iter().map(|p| &p.path).collect::<Vec<_>>(),
            projects
        );
        if key == self.key {
            return None;
        }
        self.key = key;
        let roots: Vec<(String, PathBuf)> = projects.iter().map(|(id, root, _)| (id.clone(), root.clone())).collect();
        let (mut cmds, mut notes) = driverules::offers(drives, &driverules::load(), &roots, exe);
        if ports.iter().any(|p| p.family.as_deref() == Some("esp32s3")) {
            let tool = self.esptool.get_or_insert_with(serial::esptool).clone();
            let (c, n) = serial::flash_commands(ports, projects, tool.as_deref());
            cmds.extend(c);
            notes.extend(n);
        }
        Some((cmds, notes))
    }

    /// Work the offers out afresh next scan, as for a firmware rebuilt
    /// while its board stayed plugged in (the owner pressed r).
    pub fn forget(&mut self) {
        self.key.clear();
    }

    /// List what is plugged in now, and the offers if they changed.
    pub fn scan(&mut self, projects: &[ProjectRef]) -> Scan {
        let drives = drives::list();
        let ports = serial::ports();
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("hud"));
        let offers = self.offers_if_changed(&drives, &ports, projects, &exe);
        Scan { drives, ports, offers }
    }
}

/// Projects as drive rules need them, with each one's `flash_image`.
pub fn project_refs(projects: &[Project], cfg: &Config) -> Vec<ProjectRef> {
    projects.iter().map(|p| (p.id.clone(), p.root.clone(), flash_image(cfg, &p.id))).collect()
}

/// The drive thread: a scan once the first project list arrives, then
/// every 3 s, sent with `wrap`. A project list on `projects` is used from
/// the next scan, at once; with `true` the offers are worked out afresh.
/// Ends when either channel closes.
pub fn spawn<M: Send + 'static>(projects: std::sync::mpsc::Receiver<(Vec<ProjectRef>, bool)>, tx: std::sync::mpsc::Sender<M>, wrap: fn(Scan) -> M) {
    std::thread::spawn(move || {
        let mut scanner = Scanner::default();
        // Offers name projects: the first scan waits for the first list.
        let Ok((mut current, _)) = projects.recv() else { return };
        loop {
            if tx.send(wrap(scanner.scan(&current))).is_err() {
                return;
            }
            let mut take = |(p, fresh): (Vec<ProjectRef>, bool)| {
                current = p;
                if fresh {
                    scanner.forget();
                }
            };
            match projects.recv_timeout(EVERY) {
                Ok(m) => take(m),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return,
            }
            while let Ok(m) = projects.try_recv() {
                take(m);
            }
        }
    });
}

#[derive(Default)]
pub struct DrivesPanel {
    pub drives: Vec<Drive>,
    pub ports: Vec<Port>,
    pub commands: Vec<Command>,
    pub notes: Vec<(String, String)>,
    sel: usize,
}

impl DrivesPanel {
    /// Take a scan from the drive thread. Observe mode offers nothing to run.
    pub fn absorb(&mut self, s: Scan) {
        self.drives = s.drives;
        self.ports = s.ports;
        if let Some((cmds, notes)) = s.offers {
            self.commands = cmds;
            self.notes = notes;
        }
        if portable::observing() {
            self.commands.clear();
        }
        self.sel = self.sel.min(self.rows().saturating_sub(1));
    }

    /// One scan here and now, for the one-shot JSON commands.
    pub fn scan_now(projects: &[Project], cfg: &Config) -> DrivesPanel {
        let mut p = DrivesPanel::default();
        p.absorb(Scanner::default().scan(&project_refs(projects, cfg)));
        p
    }

    fn rows(&self) -> usize {
        self.drives.len() + self.ports.len()
    }

    pub fn move_by(&mut self, d: i32) {
        let n = self.rows();
        if n > 0 {
            self.sel = (self.sel as i32 + d).clamp(0, n as i32 - 1) as usize;
        }
    }

    /// What enter narrows the palette to: the drive's name or the port.
    pub fn selected_query(&self) -> Option<String> {
        match self.drives.get(self.sel) {
            Some(d) => Some(d.name.clone()),
            None => self.ports.get(self.sel - self.drives.len()).map(|p| p.path.clone()),
        }
    }

    pub fn status(&self) -> String {
        format!("{} drives · {} ports", self.drives.len(), self.ports.len())
    }

    /// One line on what the drive's rule offers: "mirror · 3 projects",
    /// "flash · blink.uf2 (pico-fw, 2h ago)", or "no rule".
    fn offer(&self, d: &Drive) -> String {
        let mine = |kind: &str| self.commands.iter().filter(move |c| c.tags.iter().any(|t| t == kind) && c.tags.get(1) == Some(&d.name)).collect::<Vec<_>>();
        let mut parts = vec![];
        let mirrors = mine("mirror");
        if !mirrors.is_empty() {
            parts.push(format!("mirror · {} project{}", mirrors.len(), if mirrors.len() == 1 { "" } else { "s" }));
        }
        for c in mine("copy") {
            let t = c.title.strip_suffix(&format!(" to {}", d.name)).unwrap_or(&c.title);
            let (verb, rest) = t.split_once(' ').unwrap_or((t, ""));
            parts.push(format!("{} · {rest}", verb.to_lowercase()));
        }
        if d.stick {
            return "the stick hud runs from".into();
        }
        if parts.is_empty() { "no rule".into() } else { parts.join(" · ") }
    }

    pub fn render(&self, area: Rect, buf: &mut Buffer, t: &Theme, focused: bool) {
        let bold = Style::new().fg(t.fg).add_modifier(Modifier::BOLD);
        let dim = Style::new().fg(t.dim);
        let row = |i: usize| if focused && i == self.sel { Style::new().fg(t.accent).add_modifier(Modifier::BOLD) } else { Style::new().fg(t.fg) };
        let mut l = vec![Line::styled(format!("DRIVES  {}", self.drives.len()), bold)];
        if self.drives.is_empty() {
            l.push(Line::styled("  nothing plugged in", dim));
        }
        for (i, d) in self.drives.iter().enumerate() {
            l.push(Line::from(vec![
                Span::styled(format!("  {:<16} ", d.name), row(i)),
                Span::styled(format!("{:>12}  ", format!("{}/{}", human_bytes(d.used), human_bytes(d.total))), dim),
                Span::styled(format!("{:<7}", d.fs), dim),
                Span::raw(self.offer(d)),
            ]));
        }
        l.push(Line::raw(""));
        l.push(Line::styled(format!("SERIAL  {}", self.ports.len()), bold));
        if self.ports.is_empty() {
            l.push(Line::styled("  no serial ports", dim));
        }
        for (k, p) in self.ports.iter().enumerate() {
            let ids = match (p.vid, p.pid) {
                (Some(v), Some(d)) => format!("{v:04x}:{d:04x}"),
                _ => String::new(),
            };
            l.push(Line::from(vec![
                Span::styled(format!("  {:<26} ", p.path), row(self.drives.len() + k)),
                Span::raw(format!("{:<22}", p.board.clone().unwrap_or_else(|| "unknown".into()))),
                Span::styled(ids, dim),
            ]));
        }
        if !self.notes.is_empty() {
            l.push(Line::raw(""));
            l.push(Line::styled("NOTES", bold));
            for (what, note) in &self.notes {
                l.push(Line::styled(format!("  {what}: {note}"), Style::new().fg(t.warning)));
            }
        }
        Paragraph::new(l).render(area, buf);
    }
}

/// A project's own ESP32 image from projects.yaml (`flash_image:`).
fn flash_image(cfg: &Config, id: &str) -> Option<PathBuf> {
    cfg.projects
        .iter()
        .find(|p| p.get("id").and_then(|v| v.as_str()) == Some(id))
        .and_then(|p| p.get("flash_image")?.as_str().map(crate::core::config::expand_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(name: &str) -> Drive {
        Drive { name: name.into(), mount: PathBuf::from(format!("/Volumes/{name}")), device: String::new(), used: 0, total: 1, fs: "exfat".into(), removable: true, boot: false, stick: false }
    }

    #[test]
    fn offers_are_worked_out_only_when_what_is_plugged_in_changes() {
        let mut s = Scanner::default();
        let projects = vec![("rover".to_string(), PathBuf::from("/p/rover"), None)];
        let exe = PathBuf::from("/bin/hud");
        assert!(s.offers_if_changed(&[d("BACKUP")], &[], &projects, &exe).is_some(), "the first scan works them out");
        assert!(s.offers_if_changed(&[d("BACKUP")], &[], &projects, &exe).is_none(), "the same drives and projects: no walk");
        let more = vec![projects[0].clone(), ("wing".to_string(), PathBuf::from("/p/wing"), None)];
        assert!(s.offers_if_changed(&[d("BACKUP")], &[], &more, &exe).is_some(), "a new project");
        assert!(s.offers_if_changed(&[d("BACKUP"), d("RPI-RP2")], &[], &more, &exe).is_some(), "a new drive");
        assert!(s.offers_if_changed(&[d("BACKUP"), d("RPI-RP2")], &[], &more, &exe).is_none());
        s.forget();
        assert!(s.offers_if_changed(&[d("BACKUP"), d("RPI-RP2")], &[], &more, &exe).is_some(), "r: a new build is looked for");
    }
}
