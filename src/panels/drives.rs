//! The Drives tab: drives mounted beside hud with what their rule offers,
//! and serial ports with the board behind each.

use std::path::PathBuf;
use std::time::{Duration, Instant};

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

#[derive(Default)]
pub struct DrivesPanel {
    pub drives: Vec<Drive>,
    pub ports: Vec<Port>,
    pub commands: Vec<Command>,
    pub notes: Vec<(String, String)>,
    sel: usize,
    last: Option<Instant>,
    /// What the offers were worked out from; they are redone when it changes.
    key: String,
}

impl DrivesPanel {
    /// Re-list drives and ports at most every 3 s (now, when `force`), and
    /// work out the offers again when what is plugged in or the projects
    /// changed. Observe mode lists and offers nothing to run.
    pub fn poll(&mut self, projects: &[Project], cfg: &Config, force: bool) {
        if !force && self.last.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.last = Some(Instant::now());
        self.drives = drives::list();
        self.ports = serial::ports();
        let key = format!(
            "{:?}|{:?}|{:?}",
            self.drives.iter().map(|d| &d.mount).collect::<Vec<_>>(),
            self.ports.iter().map(|p| &p.path).collect::<Vec<_>>(),
            projects.iter().map(|p| &p.id).collect::<Vec<_>>()
        );
        if key == self.key && !force {
            return;
        }
        self.key = key;
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("hud"));
        let roots: Vec<(String, PathBuf)> = projects.iter().map(|p| (p.id.clone(), p.root.clone())).collect();
        let (mut cmds, mut notes) = driverules::offers(&self.drives, &driverules::load(), &roots, &exe);
        if self.ports.iter().any(|p| p.family.as_deref() == Some("esp32s3")) {
            let images: Vec<(String, PathBuf, Option<PathBuf>)> = projects.iter().map(|p| (p.id.clone(), p.root.clone(), flash_image(cfg, &p.id))).collect();
            let (c, n) = serial::flash_commands(&self.ports, &images, serial::esptool().as_deref());
            cmds.extend(c);
            notes.extend(n);
        }
        self.commands = if portable::observing() { vec![] } else { cmds };
        self.notes = notes;
        self.sel = self.sel.min(self.rows().saturating_sub(1));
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
