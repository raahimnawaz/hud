//! The JOBS tab: hud's tmux sessions on every reachable target, then the
//! selected project's jobs that are not running. Starting, attaching,
//! detaching and stopping all go through Commands, so they get the same
//! confirmation and audit as everything else.

use std::collections::BTreeMap;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::core::action::{Action, Command, Danger};
use crate::core::host::{shell_quote, Host};
use crate::core::portable;
use crate::core::runner;
use crate::core::session::{self, Job, Kind, Session};
use crate::core::target::Target;
use crate::panels::projects::{terminal_command, Project};
use crate::ui::theme::Theme;

/// Every hud session on these hosts, listed in parallel. A host that
/// cannot be listed is reported, not fatal.
pub fn scan(hosts: Vec<(String, Host)>, capture: bool) -> (Vec<Session>, Vec<(String, String)>) {
    // This machine without tmux keeps its jobs in hud's runner instead.
    let local_runner = runner::in_use();
    let handles: Vec<_> = hosts
        .into_iter()
        .filter(|(_, h)| !(h.is_local() && local_runner))
        // Listing with no server makes tmux's socket folder: on a machine
        // hud only observes, look only if tmux already made it.
        .filter(|(_, h)| !(h.is_local() && portable::observing() && !session::local_socket().is_some_and(|s| std::path::Path::new(&s).parent().is_some_and(|d| d.is_dir()))))
        .map(|(key, host)| std::thread::spawn(move || (key.clone(), session::list(&host, &key, capture))))
        .collect();
    let (mut ok, mut errs) = (runner::list(capture), vec![]);
    for h in handles {
        match h.join() {
            Ok((_, Ok(s))) => ok.extend(s),
            Ok((k, Err(e))) => errs.push((k, e)),
            Err(_) => {}
        }
    }
    ok.sort_by(|a, b| (&a.target, &a.name).cmp(&(&b.target, &b.name)));
    (ok, errs)
}

fn target_key(job: &Job) -> String {
    job.target.clone().unwrap_or_else(|| "local".into())
}

/// Start commands for one project's jobs.
pub fn start_commands(p: &Project) -> Vec<Command> {
    let mut out = vec![];
    {
        for j in &p.jobs {
            let name = session::session_name(&p.id, &j.name);
            let dir = session::job_dir(j, &p.root);
            let argv = match (&j.target, runner::in_use()) {
                (None, true) => runner::start_argv(&name, &p.id, &j.name, dir.as_deref().unwrap_or("."), &j.run),
                _ => session::start_argv(&p.id, j, dir.as_deref()),
            };
            let mut a = Action::from_vec(format!("Start {} · {}", j.name, p.name), argv, Danger::Safe);
            a.target = j.target.clone();
            // The session name is the id: unique per project and job, where
            // "<project>.<job>" is not when either holds a dot.
            out.push(Command {
                id: format!("jobs.start.{name}"),
                title: a.title.clone(),
                subtitle: format!("{} · {}", target_key(j), j.run.join(" ")),
                action: a,
                tags: vec!["job".into(), "start".into(), p.id.clone(), j.name.clone()],
            });
        }
    }
    out
}

/// Attach, detach and stop for each session hud found.
pub fn session_commands(sessions: &[Session], targets: &BTreeMap<String, Target>) -> Vec<Command> {
    let mut out = vec![];
    for s in sessions {
        let remote = (s.target != "local").then(|| s.target.clone());
        let label = format!("{} · {}", s.job, s.project);
        let tags = vec!["job".into(), s.project.clone(), s.job.clone(), s.target.clone()];
        if s.kind == Kind::Runner {
            out.push(Command {
                id: format!("jobs.attach.{}.{}", s.target, s.name),
                title: format!("Attach {label}"),
                subtitle: "follows its log in a new terminal".into(),
                action: terminal_command(&format!("Attach {label}"), runner::follow_line(&s.name)),
                tags: [tags.clone(), vec!["attach".into(), "log".into()]].concat(),
            });
            out.push(stop_command(s, &label, runner::stop_argv(&s.name), None, tags));
            continue;
        }
        // Attach opens a real terminal here; for a remote job it runs ssh -t.
        let attach = match &remote {
            None => session::attach_argv(&s.name, true),
            Some(alias) => {
                let host = targets.get(alias).map(|t| t.host.clone()).unwrap_or(Host::Ssh { alias: alias.clone(), allow_power: false });
                let mut w = host.wrap(&session::attach_argv(&s.name, false));
                w.insert(1, "-t".into());
                w
            }
        };
        let line = attach.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" ");
        out.push(Command {
            id: format!("jobs.attach.{}.{}", s.target, s.name),
            title: format!("Attach {label}"),
            subtitle: format!("{} · in a new terminal", s.target),
            action: terminal_command(&format!("Attach {label}"), line),
            tags: [tags.clone(), vec!["attach".into()]].concat(),
        });
        if s.attached {
            let mut a = Action::from_vec(format!("Detach {label}"), session::detach_argv(&s.name), Danger::Safe);
            a.target = remote.clone();
            out.push(Command { id: format!("jobs.detach.{}.{}", s.target, s.name), title: a.title.clone(), subtitle: format!("{} · the job keeps running", s.target), action: a, tags: [tags.clone(), vec!["detach".into()]].concat() });
        }
        out.push(stop_command(s, &label, session::stop_argv(&s.name), remote, tags));
    }
    out
}

/// Stop, which is also how a running job is cancelled.
fn stop_command(s: &Session, label: &str, argv: Vec<String>, remote: Option<String>, tags: Vec<String>) -> Command {
    let mut a = Action::from_vec(format!("Stop {label}"), argv, Danger::Caution);
    a.target = remote;
    let mut words = vec!["stop".to_string()];
    if s.running {
        words.push("cancel".into());
    }
    Command {
        id: format!("jobs.stop.{}.{}", s.target, s.name),
        title: a.title.clone(),
        subtitle: format!("{} · {}", s.target, if s.running { "ends the job" } else { "clears the finished job" }),
        action: a,
        // "cancel build" and "stop build" read straight through the words.
        tags: [words, tags].concat(),
    }
}

/// The session a start action makes, read off its argv: tmux's `-s`, or
/// the runner's folder.
pub fn launched_name(a: &Action) -> Option<String> {
    let v = &a.argv;
    if v.get(1).is_some_and(|x| x == "__runner") && v.get(2).is_some_and(|x| x == "start") {
        return v.get(3).and_then(|d| std::path::Path::new(d).file_name()).map(|n| n.to_string_lossy().into_owned());
    }
    let at = v.iter().position(|x| x == "new-session")?;
    v[at..].windows(2).find(|w| w[0] == "-s").map(|w| w[1].clone())
}

/// A finished job's session still holds its name, so starting it again
/// clears that session first: the start command becomes a restart.
pub fn restart_finished(cmds: &mut [Command], sessions: &[Session]) {
    for c in cmds.iter_mut() {
        let Some(name) = c.id.strip_prefix("jobs.start.") else { continue };
        let target = c.action.target.clone().unwrap_or_else(|| "local".into());
        if sessions.iter().any(|s| s.name == name && s.target == target && !s.running) && c.action.argv.first().is_some_and(|a| a == "tmux") {
            c.action.argv = session::restart_of(&c.action.argv, name);
            c.title = c.title.replacen("Start", "Restart", 1);
            c.action.title = c.title.clone();
        }
    }
}

/// One row of the tab.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Session(usize),
    /// A job of the selected project with no session.
    Idle(String, String),
}

#[derive(Default)]
pub struct JobsPanel {
    pub sessions: Vec<Session>,
    pub errors: Vec<(String, String)>,
    pub sel: usize,
    pub loaded: bool,
}

impl JobsPanel {
    pub fn rows(&self, project: Option<&Project>) -> Vec<Row> {
        let mut rows: Vec<Row> = (0..self.sessions.len()).map(Row::Session).collect();
        if let Some(p) = project {
            for j in &p.jobs {
                if !self.sessions.iter().any(|s| s.project == p.id && s.job == j.name && s.target == target_key(j)) {
                    rows.push(Row::Idle(p.id.clone(), j.name.clone()));
                }
            }
        }
        rows
    }

    pub fn move_by(&mut self, d: i32, project: Option<&Project>) {
        let n = self.rows(project).len() as i32;
        self.sel = if n == 0 { 0 } else { (self.sel as i32 + d).clamp(0, n - 1) as usize };
    }

    /// The command Enter runs on the selected row: attach to a running
    /// job, start an idle one, restart a finished one (its output is on
    /// screen already).
    pub fn enter_id(&self, project: Option<&Project>) -> Option<String> {
        match self.rows(project).get(self.sel)? {
            Row::Session(i) => self.sessions.get(*i).map(|s| if s.running { format!("jobs.attach.{}.{}", s.target, s.name) } else { format!("jobs.start.{}", s.name) }),
            Row::Idle(p, j) => Some(format!("jobs.start.{}", session::session_name(p, j))),
        }
    }

    pub fn session_id(&self, verb: &str, project: Option<&Project>) -> Option<String> {
        match self.rows(project).get(self.sel)? {
            Row::Session(i) => self.sessions.get(*i).map(|s| format!("jobs.{verb}.{}.{}", s.target, s.name)),
            Row::Idle(..) => None,
        }
    }

    pub fn status(&self) -> String {
        let running = self.sessions.iter().filter(|s| s.running).count();
        format!("{} running · {} finished", running, self.sessions.len() - running)
    }

    pub fn render(&self, area: Rect, buf: &mut Buffer, t: &Theme, focused: bool, project: Option<&Project>) {
        let dim = Style::new().fg(t.dim);
        let rows = self.rows(project);
        let mut lines: Vec<Line> = vec![];
        if !self.loaded {
            lines.push(Line::styled("looking for tmux sessions…", dim));
        } else if rows.is_empty() {
            lines.push(Line::styled("No jobs. Add them to a project in projects.yaml:", dim));
            lines.push(Line::styled("  jobs: [{name: build, run: [make], target: workstation}]", dim));
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        for (i, r) in rows.iter().enumerate() {
            let picked = focused && i == self.sel;
            let (dot, state, st, job, proj, target, age) = match r {
                Row::Session(k) => {
                    let s = &self.sessions[*k];
                    let (dot, state, st) = match (s.running, s.exit) {
                        (true, _) => ("●", "running".to_string(), Style::new().fg(t.success)),
                        (false, Some(0)) => ("○", "exit 0".to_string(), dim),
                        (false, Some(c)) => ("○", format!("exit {c}"), Style::new().fg(t.warning)),
                        (false, None) => ("○", "ended".to_string(), dim),
                    };
                    let state = match (s.running, session::progress(&s.output)) {
                        (true, Some(p)) => format!("{} {p:>3}%", bar(p)),
                        _ => state,
                    };
                    let state = if s.attached { format!("{state} ·att") } else { state };
                    (dot, state, st, s.job.clone(), s.project.clone(), s.target.clone(), age(now.saturating_sub(s.created)))
                }
                Row::Idle(p, j) => {
                    let target = project.and_then(|pr| pr.jobs.iter().find(|x| &x.name == j)).map(target_key).unwrap_or_default();
                    ("◌", "not started".into(), dim, j.clone(), p.clone(), target, String::new())
                }
            };
            let base = if picked { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new() };
            lines.push(Line::from(vec![
                Span::styled(format!(" {dot} "), st.patch(base)),
                Span::styled(format!("{state:<14}"), st.patch(base)),
                Span::styled(format!("{:<16}", clip(&job, 16)), base),
                Span::styled(format!("{:<18}", clip(&proj, 18)), dim.patch(base)),
                Span::styled(format!("{:<14}", clip(&target, 14)), dim.patch(base)),
                Span::styled(format!("{age:>6}"), dim.patch(base)),
            ]));
        }
        for (k, e) in &self.errors {
            lines.push(Line::styled(format!(" ! {k}: {e}"), Style::new().fg(t.warning)));
        }
        if let Some(Row::Session(k)) = rows.get(self.sel) {
            let s = &self.sessions[*k];
            lines.push(Line::raw(""));
            lines.push(Line::styled(format!("── {} on {} ──", s.job, s.target), dim));
            let room = (area.height as usize).saturating_sub(lines.len());
            let skip = s.output.len().saturating_sub(room);
            for l in &s.output[skip..] {
                lines.push(Line::raw(l.clone()));
            }
        }
        Paragraph::new(lines).style(Style::new().fg(t.fg)).render(area, buf);
    }
}

fn bar(p: u8) -> String {
    let full = (p as usize * 6).div_ceil(100).min(6);
    format!("{}{}", "▰".repeat(full), "▱".repeat(6 - full))
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n - 1).chain(['…']).collect()
    }
}

fn age(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}
