//! Live vitals: per-core CPU, memory, network rates, top processes. Sampled
//! once a second on its own thread; the UI only draws the latest sample.

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Sparkline, Widget};
use sysinfo::{Networks, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};

use crate::ui::theme::Theme;

const HISTORY: usize = 120;

#[derive(Clone, Default)]
pub struct Vitals {
    pub cores: Vec<f32>,
    pub cpu: VecDeque<u64>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub rx: VecDeque<u64>,
    pub tx: VecDeque<u64>,
    pub load: f64,
    pub top: Vec<(String, f32, u64)>,
    pub ready: bool,
}

fn push(q: &mut VecDeque<u64>, v: u64) {
    q.push_back(v);
    while q.len() > HISTORY {
        q.pop_front();
    }
}

/// One row per app: "Google Chrome Helper (Renderer)" folds into "Google
/// Chrome", summing CPU and memory, with a count when there are several.
/// Busiest first.
pub fn group_processes(procs: Vec<(String, f32, u64)>) -> Vec<(String, f32, u64)> {
    let mut groups: Vec<(String, f32, u64, usize)> = vec![];
    for (name, cpu, mem) in procs {
        let base = name.split(" Helper").next().unwrap_or(&name).trim().to_string();
        match groups.iter_mut().find(|g| g.0 == base) {
            Some(g) => {
                g.1 += cpu;
                g.2 += mem;
                g.3 += 1;
            }
            None => groups.push((base, cpu, mem, 1)),
        }
    }
    groups.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.cmp(&a.2)));
    groups.into_iter().map(|(n, c, m, k)| (if k > 1 { format!("{n} ×{k}") } else { n }, c, m)).collect()
}

/// `name` in at most `w` characters, cutting the name and keeping any
/// "×N" count whole.
pub fn fit_name(name: &str, w: usize) -> String {
    if name.chars().count() <= w {
        return name.to_string();
    }
    let (base, count) = match name.rsplit_once(" ×") {
        Some((b, c)) => (b, format!(" ×{c}")),
        None => (name, String::new()),
    };
    let room = w.saturating_sub(count.chars().count() + 1);
    format!("{}…{count}", base.chars().take(room).collect::<String>())
}

/// Only the processes whose name contains one of `words` (lowercase): the
/// list `[vitals] processes = "apps"` shows, for sharing a screen.
pub fn only_apps(procs: Vec<(String, f32, u64)>, words: &[String]) -> Vec<(String, f32, u64)> {
    procs.into_iter().filter(|(n, _, _)| words.iter().any(|w| n.to_lowercase().contains(w.as_str()))).collect()
}

/// `apps`: Some(process words) to list only the known apps' processes.
pub fn spawn_sampler<M: Send + 'static>(tx: Sender<M>, wrap: fn(Vitals) -> M, apps: Option<Vec<String>>) {
    std::thread::spawn(move || {
        let Ok(mut sys) = System::new_with_specifics(RefreshKind::nothing()) else { return };
        let Ok(mut nets) = Networks::new_with_refreshed_list() else { return };
        let mut v = Vitals::default();
        let mut last = Instant::now();
        loop {
            if !crate::app::visible() {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            sys.refresh_cpu_usage();
            sys.refresh_memory();
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_cpu().with_memory());
            nets.refresh(true);
            let dt = last.elapsed().as_secs_f64().max(0.2);
            last = Instant::now();
            v.cores = sys.cpus().iter().map(|c| c.usage()).collect();
            push(&mut v.cpu, sys.global_cpu_usage().round() as u64);
            v.mem_used = sys.used_memory();
            v.mem_total = sys.total_memory();
            v.swap_used = sys.used_swap();
            // Loopback is the machine talking to itself, not network.
            let (rx, txb) = nets
                .iter()
                .filter(|(n, _)| !n.to_string_lossy().starts_with("lo"))
                .fold((0, 0), |(r, t), (_, d)| (r + d.received(), t + d.transmitted()));
            push(&mut v.rx, (rx as f64 / dt) as u64);
            push(&mut v.tx, (txb as f64 / dt) as u64);
            v.load = System::load_average().map(|l| l.one).unwrap_or(0.0);
            let ncpu = v.cores.len().max(1) as f32;
            let top: Vec<(String, f32, u64)> =
                sys.processes().values().map(|p| (p.name().to_string_lossy().into_owned(), p.cpu_usage() / ncpu, p.memory())).collect();
            let top = match &apps {
                Some(words) => only_apps(top, words),
                None => top,
            };
            let mut top = group_processes(top);
            top.truncate(6);
            v.top = top;
            // The first CPU sample has no interval to measure over.
            if v.cpu.len() > 1 {
                v.ready = true;
                if tx.send(wrap(v.clone())).is_err() {
                    return;
                }
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

pub fn human_bytes(b: u64) -> String {
    let units = ["B", "K", "M", "G", "T"];
    let mut x = b as f64;
    let mut i = 0;
    while x >= 1024.0 && i < units.len() - 1 {
        x /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b}B") } else if x < 10.0 { format!("{x:.1}{}", units[i]) } else { format!("{x:.0}{}", units[i]) }
}

const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// A horizontal meter: filled cells in the accent, the rest a faint track.
pub fn meter(frac: f64, width: usize, t: &Theme) -> Vec<Span<'static>> {
    let n = ((frac.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    vec![Span::styled("━".repeat(n), Style::new().fg(t.accent)), Span::styled("─".repeat(width - n), Style::new().fg(t.faint))]
}

impl Vitals {
    pub fn render(&self, area: Rect, buf: &mut Buffer, t: &Theme) {
        let dim = Style::new().fg(t.dim);
        let head = Style::new().fg(t.dim).add_modifier(Modifier::BOLD);
        if !self.ready {
            Paragraph::new(Line::styled(" sampling…", dim)).render(area, buf);
            return;
        }
        let [cpu_h, cores, cpu_s, mem, net_h, net_s, _, procs] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(area);
        let w = area.width as usize;
        let now = self.cpu.back().copied().unwrap_or(0);
        Paragraph::new(Line::from(vec![
            Span::styled(" CPU", head),
            Span::styled(format!("  {} cores · load {:.2}", self.cores.len(), self.load), dim),
        ]))
        .render(cpu_h, buf);
        Paragraph::new(Line::styled(format!("{now:>3}% "), Style::new().fg(t.fg).add_modifier(Modifier::BOLD)))
            .alignment(ratatui::layout::Alignment::Right)
            .render(cpu_h, buf);
        // One glyph per core, height = load: the eDEX core grid in a line.
        let core_line: String = self.cores.iter().map(|c| BARS[((c / 100.0 * 7.0).round() as usize).min(7)]).collect();
        Paragraph::new(Line::from(vec![Span::raw(" "), Span::styled(core_line, Style::new().fg(t.accent))])).render(cores, buf);
        let hist: Vec<u64> = self.cpu.iter().rev().take(w.saturating_sub(2)).rev().copied().collect();
        Sparkline::default().data(&hist).max(100).style(Style::new().fg(t.primary)).render(cpu_s.inner(ratatui::layout::Margin::new(1, 0)), buf);

        let frac = self.mem_used as f64 / self.mem_total.max(1) as f64;
        let [m1, m2] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(mem);
        Paragraph::new(Line::from(vec![
            Span::styled(" MEM", head),
            Span::styled(format!("  {} / {}", human_bytes(self.mem_used), human_bytes(self.mem_total)), dim),
            Span::styled(if self.swap_used > 0 { format!(" · swap {}", human_bytes(self.swap_used)) } else { String::new() }, dim),
        ]))
        .render(m1, buf);
        let mut bar = vec![Span::raw(" ")];
        bar.extend(meter(frac, w.saturating_sub(2), t));
        Paragraph::new(Line::from(bar)).render(m2, buf);

        let rx = self.rx.back().copied().unwrap_or(0);
        let tx = self.tx.back().copied().unwrap_or(0);
        Paragraph::new(Line::from(vec![
            Span::styled(" NET", head),
            Span::styled(format!("  ↓ {}/s  ↑ {}/s", human_bytes(rx), human_bytes(tx)), dim),
        ]))
        .render(net_h, buf);
        let half = (w.saturating_sub(3)) / 2;
        let [a, b] = Layout::horizontal([Constraint::Length(half as u16 + 1), Constraint::Fill(1)]).spacing(1).areas(net_s);
        let take = |q: &VecDeque<u64>| q.iter().rev().take(half).rev().copied().collect::<Vec<u64>>();
        let (rxs, txs) = (take(&self.rx), take(&self.tx));
        // A floor of 64 KB/s, so an idle link reads as idle, not as a peak.
        let peak = rxs.iter().chain(&txs).copied().max().unwrap_or(0).max(64 * 1024);
        Sparkline::default().data(&rxs).max(peak).style(Style::new().fg(t.accent)).render(a.inner(ratatui::layout::Margin::new(1, 0)), buf);
        Sparkline::default().data(&txs).max(peak).style(Style::new().fg(t.primary)).render(b, buf);

        let name_w = w.saturating_sub(14).max(6);
        let mut lines = vec![Line::styled(format!(" {:<nw$}{:>5} {:>5}", "PROCESS", "CPU", "MEM", nw = name_w - 1), head)];
        for (name, cpu, mem) in &self.top {
            let n = fit_name(name, name_w - 1);
            lines.push(Line::from(vec![
                Span::raw(format!(" {n:<width$}", width = name_w - 1)),
                Span::styled(format!("{cpu:>4.0}% {:>5}", human_bytes(*mem)), dim),
            ]));
        }
        Paragraph::new(lines).render(procs, buf);
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_apps_only_list_keeps_known_apps_and_drops_the_rest() {
        let procs = vec![("KiCad".to_string(), 3.0, 10), ("Spotify".to_string(), 9.0, 10), ("com.docker.backend".to_string(), 1.0, 10)];
        let kept = only_apps(procs, &["kicad".into(), "com.docker".into()]);
        let names: Vec<&str> = kept.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["KiCad", "com.docker.backend"]);
    }

    use super::*;

    #[test]
    fn bytes_read_naturally() {
        assert_eq!(human_bytes(512), "512B");
        assert_eq!(human_bytes(1536), "1.5K");
        assert_eq!(human_bytes(16 * 1024 * 1024 * 1024), "16G");
    }
}

#[cfg(test)]
mod group_tests {
    use super::*;

    #[test]
    fn helpers_fold_into_their_app() {
        let procs = vec![
            ("Google Chrome".to_string(), 2.0, 400),
            ("Google Chrome Helper (Renderer)".to_string(), 10.0, 300),
            ("Google Chrome Helper".to_string(), 1.0, 100),
            ("zsh".to_string(), 0.5, 5),
        ];
        let g = group_processes(procs);
        assert_eq!(g[0], ("Google Chrome ×3".to_string(), 13.0, 800));
        assert_eq!(g[1], ("zsh".to_string(), 0.5, 5));
    }
}

#[cfg(test)]
mod fit_tests {
    use super::*;

    #[test]
    fn the_count_survives_a_short_column() {
        assert_eq!(fit_name("mdworker_shared ×12", 14), "mdworker_… ×12");
        assert_eq!(fit_name("zsh", 14), "zsh");
        assert_eq!(fit_name("a_very_long_process", 8), "a_very_…");
    }
}
