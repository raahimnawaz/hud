//! The shell: layout, keys, the boot sequence, confirm and unlock dialogs,
//! the command palette, and the background scanners.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};
use ratatui::Frame;

use serde_json::{json, Value};

use crate::agent;
use crate::core::action::{Action, Command, Completed, Danger, PowerOp};
use crate::core::audit::AuditLog;
use crate::core::config::Config;
use crate::core::host::Host;
use crate::core::portable::{self, KnownMachines, Stick};
use crate::core::target::{gate_for_action, power_action, run_action, Gate, RunError, Target};
use crate::panels::bytool::{ByToolView, ProjectFiles};
use crate::panels::files::FilesView;
use crate::panels::machines::{self, Machine};
use crate::panels::projects::{scan as scan_projects, Project, ProjectsPanel};
use crate::panels::term::Term;
use crate::panels::vitals::{self, Vitals};
use crate::panels::systems::{App as SysApp, Status, SystemsPanel};
use crate::ui::sphere::{Sphere, State as SphereState};
use crate::ui::theme::{parse_hex, Theme, THEMES};
use crate::ui::widgets::{frame, segment_clock};

/// False while the terminal window is in the background. Every sampler and
/// scanner rests then: nobody is reading the data.
static VISIBLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn visible() -> bool {
    VISIBLE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Sleep for one interval, or until woken. Asleep in the background, the
/// interval is skipped until a wake: focus coming back sends one.
fn wait_for_turn(rx: &std::sync::mpsc::Receiver<()>, interval: Duration) -> bool {
    loop {
        match rx.recv_timeout(interval) {
            Ok(()) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if visible() => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    }
    while rx.try_recv().is_ok() {}
    true
}

pub enum Msg {
    Projects(Vec<Project>),
    Drives(crate::panels::drives::Scan),
    Systems(Vec<SysApp>),
    /// `reply` is set when an agent asked: it hears the outcome.
    Done { action: Action, target: String, result: Result<Completed, String>, reply: Option<Sender<Value>> },
    Agent(agent::Request),
    Vitals(Vitals),
    Machines(Vec<Machine>),
    Sessions(Vec<crate::core::session::Session>, Vec<(String, String)>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Projects,
    Pane,
    Systems,
}

/// The pane under the projects table.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Detail,
    Files,
    Terminal,
    Jobs,
    Drives,
}

/// What an unlock leads to once the machine name is typed.
enum After {
    Run(Action),
    Shell,
}

enum Modal {
    /// `agent` is set when the request came from an agent.
    Confirm { action: Action, gate: Gate, input: String, agent: Option<Waiting> },
    Unlock { action: Action, then: After, input: String },
    Palette { query: String, sel: usize },
}

/// An agent waiting on the owner's answer.
struct Waiting {
    reply: Sender<Value>,
    /// When the request reached the window; it lapses `agent_timeout` later.
    since: Instant,
    /// When the dialog appeared. Keys in its first second are ignored, so a
    /// key meant for something else cannot answer it.
    shown: Instant,
}

/// Agent requests waiting at once beyond this are refused.
const AGENT_QUEUE: usize = 8;
/// How long a new agent dialog ignores keys.
const AGENT_ARMING: Duration = Duration::from_secs(1);

struct Notice {
    text: String,
    error: bool,
    /// The rare moments that get the theme's highlight colour.
    special: bool,
    at: Instant,
}

struct Boot {
    lines: Vec<(String, String, String, bool)>,
    shown: usize,
    next: Instant,
    done_at: Option<Instant>,
}

pub struct App {
    pub cfg: Config,
    theme: usize,
    pub targets: BTreeMap<String, Target>,
    audit: AuditLog,
    pub stick: Option<Stick>,
    pub machine: String,
    machine_id: String,
    known: KnownMachines,
    pub observe: bool,
    pub projects: ProjectsPanel,
    pub systems: SystemsPanel,
    pub focus: Focus,
    pub tab: Tab,
    pub files: FilesView,
    /// The Files tab shows files by tool (default) or the folder grid.
    pub files_by_tool: bool,
    pub bytool: ByToolView,
    term: Option<Term>,
    pub vitals: Vitals,
    pub machines: Vec<Machine>,
    /// The terminal window has focus; the sphere rests when it does not.
    pub window_focused: bool,
    sphere: Sphere,
    modal: Option<Modal>,
    notices: VecDeque<Notice>,
    boot: Option<Boot>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    wake_projects: Sender<()>,
    /// The latest project list, for the drive thread.
    drive_projects: Sender<(Vec<crate::panels::drives::ProjectRef>, bool)>,
    wake_systems: Sender<()>,
    wake_sessions: Sender<()>,
    /// Hosts that answered the last machine probe.
    online_hosts: Vec<String>,
    /// What the sessions scanner reaches: the online hosts a job runs on,
    /// or all online hosts while the JOBS tab is open; and whether it reads
    /// each session's output (only while the tab is open).
    scan_hosts: Arc<Mutex<(Vec<String>, bool)>>,
    machines_seen: bool,
    /// The scanner was woken and has not reported since.
    pub sessions_due: bool,
    /// Jobs this hud started (target, session) not yet seen in a scan.
    launched: Vec<(String, String, Instant)>,
    pub jobs: crate::panels::jobs::JobsPanel,
    pub drives: crate::panels::drives::DrivesPanel,
    drives_seen: bool,
    inspect_id: Arc<Mutex<Option<String>>>,
    pending: usize,
    /// Actions started and not yet reported back.
    pub running: usize,
    pub quit: bool,
    started: Instant,
    areas: Areas,
    /// Agent requests waiting for the screen to be free.
    agent_queue: VecDeque<agent::Request>,
    /// Holds the agent socket open; dropping it removes the socket.
    _agent_socket: Option<agent::Listening>,
    /// The owner was told an agent is waiting while the shell had the keys.
    agent_nagged: bool,
}

#[derive(Default, Clone, Copy)]
struct Areas {
    projects_table: Rect,
    systems_table: Rect,
    pane: Rect,
}

/// Power commands for every target that can take them: this machine, and
/// remote hosts once they have answered a probe.
pub fn power_commands(targets: &BTreeMap<String, Target>) -> Vec<Command> {
    let ops = [
        (PowerOp::Lock, "Lock screen", "reversible"),
        (PowerOp::Sleep, "Sleep", "reversible"),
        (PowerOp::Logout, "Log out", "closes your session"),
        (PowerOp::Restart, "Restart", "unsaved work may be lost"),
        (PowerOp::Shutdown, "Shut down", "unsaved work may be lost"),
    ];
    let mut out = vec![];
    for (key, target) in targets {
        if !target.online && !target.host.is_local() {
            continue;
        }
        for (op, label, note) in ops {
            out.push(Command {
                id: format!("power.{label}.{key}"),
                title: format!("{label} — {}", target.label()),
                subtitle: note.into(),
                action: power_action(op, key, target),
                tags: vec!["power".into(), key.clone()],
            });
        }
    }
    out
}

impl App {
    pub fn new(cfg: Config) -> App {
        let (tx, rx) = channel();
        let agent_socket = agent::listen(tx.clone(), Msg::Agent);
        let stick = portable::active().cloned();
        let machine = portable::machine_name();
        let machine_id = portable::machine_id();
        let known = KnownMachines::load(None);
        // On a stick, a machine hud has not been unlocked on starts
        // read-only. Installed hud trusts the machine it is on.
        let observe = stick.is_some() && !known.is_known(&machine_id);
        portable::set_observing(observe);

        let mut targets = BTreeMap::new();
        targets.insert("local".to_string(), Target::local());
        for h in &cfg.hosts {
            targets.insert(
                h.alias.clone(),
                Target {
                    host: Host::Ssh { alias: h.alias.clone(), allow_power: h.allow_power },
                    platform: crate::core::platform::Platform::Linux,
                    online: false,
                    detail: "not probed".into(),
                },
            );
        }

        let accent = Self::sphere_colour(&cfg, 0);
        let mut sphere = Sphere::new(accent);
        sphere.set_state(SphereState::Polling);

        let inspect_id = Arc::new(Mutex::new(None));
        let (wake_projects, wake_systems) = Self::start_scanners(&cfg, tx.clone(), inspect_id.clone());
        let (drive_projects, drive_rx) = channel();
        crate::panels::drives::spawn(drive_rx, tx.clone(), Msg::Drives);
        let app_words = cfg.processes_apps_only.then(|| {
            // The words hud matches running apps by, from each app's detect.
            let systems = SystemsPanel::new(&cfg);
            systems.apps.iter().map(|a| a.process_word()).collect::<Vec<String>>()
        });
        vitals::spawn_sampler(tx.clone(), Msg::Vitals, app_words);
        machines::spawn_watcher(cfg.clone(), tx.clone(), Msg::Machines);
        let scan_hosts = Arc::new(Mutex::new((Vec::new(), false)));
        let wake_sessions = Self::start_session_scanner(tx.clone(), scan_hosts.clone());

        let theme = crate::ui::theme::by_name(&cfg.theme);
        let mut app = App {
            systems: SystemsPanel::new(&cfg),
            projects: ProjectsPanel::default(),
            theme,
            targets,
            audit: AuditLog::new(None),
            stick,
            machine,
            machine_id,
            known,
            observe,
            focus: Focus::Projects,
            tab: Tab::Detail,
            files: FilesView::new(),
            files_by_tool: true,
            bytool: ByToolView::default(),
            term: None,
            vitals: Vitals::default(),
            machines: vec![],
            window_focused: true,
            sphere,
            modal: None,
            notices: VecDeque::new(),
            boot: None,
            tx,
            rx,
            wake_projects,
            drive_projects,
            wake_systems,
            wake_sessions,
            online_hosts: vec![],
            scan_hosts,
            machines_seen: false,
            sessions_due: false,
            launched: vec![],
            jobs: Default::default(),
            drives: Default::default(),
            drives_seen: false,
            inspect_id,
            // Projects, systems and sessions; and the first machine probe
            // when there are hosts, so a job for one can start at once.
            pending: 4 + usize::from(!cfg.hosts.is_empty()),
            running: 0,
            quit: false,
            started: Instant::now(),
            agent_queue: VecDeque::new(),
            _agent_socket: agent_socket,
            agent_nagged: false,
            areas: Areas::default(),
            cfg,
        };
        app.sphere.accent = Self::sphere_colour(&app.cfg, app.theme);
        if app._agent_socket.is_none() {
            app.notify("Agent requests are off here: another hud window takes them, or hud could not make its socket", true);
        }
        if !app.cfg.skip_boot {
            app.boot = Some(Boot { lines: app.boot_lines(), shown: 0, next: Instant::now() + Duration::from_millis(250), done_at: None });
        }
        app
    }

    fn sphere_colour(cfg: &Config, theme: usize) -> ratatui::style::Color {
        if cfg.sphere_color == "theme" {
            return THEMES[theme].accent;
        }
        parse_hex(&cfg.sphere_color).unwrap_or(crate::ui::theme::rgb(0x1f8fff))
    }

    pub fn theme(&self) -> Theme {
        self.t()
    }

    fn t(&self) -> Theme {
        THEMES[self.theme]
    }

    /// A job ended: say so here, and on the desktop unless switched off.
    fn announce(&mut self, s: &crate::core::session::Session) {
        let how = match s.exit {
            Some(0) => "finished".to_string(),
            Some(c) => format!("failed · exit {c}"),
            None => "ended".to_string(),
        };
        let failed = s.exit != Some(0);
        let where_ = if s.target == "local" { String::new() } else { format!(" on {}", s.target) };
        self.notify(format!("{} · {} {how}{where_}", s.job, s.project), failed);
        if self.cfg.jobs_notify {
            if let Some(argv) = crate::core::platform::Platform::local().notify(&format!("{} · {} {how}", s.job, s.project), &if s.target == "local" { "this machine".into() } else { s.target.clone() }) {
                Host::Local.spawn(&argv);
            }
        }
    }

    /// Tell the sessions scanner what to reach, and wake it when that changes
    /// (a host came up, the JOBS tab opened).
    fn sync_session_scan(&mut self) {
        let open = self.tab == Tab::Jobs;
        let wanted: Vec<String> = self
            .online_hosts
            .iter()
            .filter(|h| open || self.projects.projects.iter().any(|p| p.jobs.iter().any(|j| j.target.as_deref() == Some(h.as_str()))) || self.jobs.sessions.iter().any(|s| &s.target == *h))
            .cloned()
            .collect();
        let next = (wanted, open);
        let changed = self.scan_hosts.lock().map(|mut g| {
            let c = *g != next;
            *g = next;
            c
        });
        if changed.unwrap_or(false) {
            self.sessions_due = true;
            let _ = self.wake_sessions.send(());
        }
    }

    /// tmux sessions here and on the hosts that answer, every 3 s or when
    /// woken (after an action, which may have started or stopped one).
    fn start_session_scanner(tx: Sender<Msg>, want: Arc<Mutex<(Vec<String>, bool)>>) -> Sender<()> {
        let (w, r) = channel::<()>();
        std::thread::spawn(move || loop {
            let (up, capture) = want.lock().map(|g| g.clone()).unwrap_or_default();
            let mut hosts = vec![("local".to_string(), Host::Local)];
            if !portable::observing() {
                hosts.extend(up.into_iter().map(|a| (a.clone(), Host::Ssh { alias: a, allow_power: false })));
            }
            let (found, errors) = crate::panels::jobs::scan(hosts, capture);
            if tx.send(Msg::Sessions(found, errors)).is_err() {
                return;
            }
            if !wait_for_turn(&r, Duration::from_secs(3)) {
                return;
            }
            // Wakes that piled up while listing need only one more pass.
            while r.try_recv().is_ok() {}
        });
        w
    }

    /// Two scanner threads. Each scans on its interval, or at once when
    /// woken, and posts a snapshot; the UI thread never waits on git or a
    /// CLI probe.
    fn start_scanners(cfg: &Config, tx: Sender<Msg>, inspect: Arc<Mutex<Option<String>>>) -> (Sender<()>, Sender<()>) {
        let (wp, rp) = channel::<()>();
        let (ws, rs) = channel::<()>();
        let c = cfg.clone();
        let t1 = tx.clone();
        std::thread::spawn(move || {
            let target = Target::local();
            loop {
                if t1.send(Msg::Projects(scan_projects(&c, &target))).is_err() {
                    return;
                }
                if !wait_for_turn(&rp, Duration::from_secs(10)) {
                    return;
                }
            }
        });
        let c = cfg.clone();
        std::thread::spawn(move || {
            let target = Target::local();
            let mut scanner = SystemsPanel::new(&c);
            loop {
                let id = inspect.lock().unwrap().clone();
                scanner.scan(&target, id.as_deref());
                if tx.send(Msg::Systems(scanner.apps.clone())).is_err() {
                    return;
                }
                if !wait_for_turn(&rs, Duration::from_secs(5)) {
                    return;
                }
            }
        });
        (wp, ws)
    }

    fn boot_lines(&self) -> Vec<(String, String, String, bool)> {
        let mut l = vec![
            ("INITIALIZING PANEL REGISTRY".into(), "OK".into(), "2 loaded".into(), true),
            ("PROBING LOCAL TARGET".into(), "OK".into(), self.targets["local"].platform.id().into(), true),
            (
                "LOADING APPLICATION CATALOGUE".into(),
                if self.systems.apps.is_empty() { "EMPTY" } else { "OK" }.into(),
                format!("{} entries", self.systems.apps.len()),
                !self.systems.apps.is_empty(),
            ),
            ("MAPPING PROJECT ROOTS".into(), "OK".into(), format!("{} root(s)", self.cfg.project_roots.len()), true),
        ];
        if let Some(s) = &self.stick {
            l.push(("RUNNING FROM STICK".into(), "OK".into(), s.root.display().to_string(), true));
            l.push((
                "IDENTIFYING HOST".into(),
                if self.observe { "OBSERVE" } else { "KNOWN" }.into(),
                self.machine.clone(),
                !self.observe,
            ));
        }
        l.push(("CORE ONLINE".into(), "██".into(), String::new(), true));
        l
    }

    pub fn notify(&mut self, text: impl Into<String>, error: bool) {
        self.notices.push_back(Notice { text: text.into(), error, special: false, at: Instant::now() });
        while self.notices.len() > 4 {
            self.notices.pop_front();
        }
    }

    // ----- ticking ----------------------------------------------------------

    pub fn tick(&mut self, dt: f32) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Projects(p) => {
                    self.projects.absorb(p);
                    let _ = self.drive_projects.send((crate::panels::drives::project_refs(&self.projects.projects, &self.cfg), false));
                    self.pending = self.pending.saturating_sub(1);
                }
                Msg::Drives(d) => {
                    if !self.drives_seen {
                        self.drives_seen = true;
                        self.pending = self.pending.saturating_sub(1);
                    }
                    self.drives.absorb(d);
                }
                Msg::Systems(a) => {
                    self.systems.absorb(a);
                    self.pending = self.pending.saturating_sub(1);
                }
                Msg::Done { action, target, result, reply } => self.finish(action, &target, result, reply),
                Msg::Agent(r) if self.agent_queue.len() >= AGENT_QUEUE => {
                    let _ = r.reply.send(json!({ "outcome": "refused", "message": "too many agent requests are already waiting" }));
                }
                Msg::Agent(r) => self.agent_queue.push_back(r),
                Msg::Vitals(v) => self.vitals = v,
                Msg::Sessions(found, errors) => {
                    self.sessions_due = false;
                    let launched: Vec<(String, String)> = self.launched.iter().map(|(t, n, _)| (t.clone(), n.clone())).collect();
                    for s in crate::core::session::finished(&self.jobs.sessions, &found, &launched) {
                        self.announce(&s);
                    }
                    // Kept until a scan sees it ended (and it is announced).
                    // Dropped once seen in any state (a later end is caught by
                    // comparing scans), or after 10 s unseen: the start failed,
                    // or it was stopped before a scan saw it.
                    self.launched.retain(|(t, n, at)| !found.iter().any(|s| &s.target == t && &s.name == n) && at.elapsed() < Duration::from_secs(10));
                    if !self.jobs.loaded {
                        self.jobs.loaded = true;
                        self.pending = self.pending.saturating_sub(1);
                    }
                    self.jobs.sessions = found;
                    self.jobs.errors = errors;
                    let project = self.projects.selected().cloned();
                    self.jobs.move_by(0, project.as_ref());
                }
                Msg::Machines(m) => {
                    if !self.machines_seen {
                        self.machines_seen = true;
                        if !self.cfg.hosts.is_empty() {
                            self.pending = self.pending.saturating_sub(1);
                        }
                    }
                    self.online_hosts = m.iter().filter(|x| x.online == Some(true)).filter_map(|x| x.alias.clone()).collect();
                    self.sphere.markers = m
                        .iter()
                        .map(|m| {
                            let (lat, lon) = machines::place(&m.name);
                            let online = m.online.unwrap_or(false);
                            crate::ui::sphere::Marker { lat, lon, online, linked: true }
                        })
                        .collect();
                    // What the SSH probe found is what the runner and the
                    // power commands go by.
                    for mc in &m {
                        if let Some(t) = mc.alias.as_ref().and_then(|a| self.targets.get_mut(a)) {
                            t.online = mc.online.unwrap_or(false);
                            if let Some(p) = mc.platform {
                                t.platform = p;
                            }
                            t.detail = mc.detail.clone().unwrap_or_default();
                        }
                    }
                    self.machines = m;
                }
            }
        }
        self.sync_session_scan();
        if self.pending == 0 && self.sphere.state() == SphereState::Polling {
            self.sphere.set_state(SphereState::Idle);
        }
        self.serve_agents();
        *self.inspect_id.lock().unwrap() = self.systems.selected_id();
        if self.window_focused {
            self.sphere.tick(dt);
        }
        if let Some(p) = self.projects.selected().map(|p| p.root.clone()) {
            self.files.follow(&p);
            self.bytool.follow(&p);
        }
        self.notices.retain(|n| n.at.elapsed() < Duration::from_secs(if n.error { 10 } else { 4 }));
        if let Some(b) = &mut self.boot {
            let now = Instant::now();
            if b.shown < b.lines.len() && now >= b.next {
                b.shown += 1;
                b.next = now + Duration::from_millis(110);
            }
            if b.shown == b.lines.len() && b.done_at.is_none() {
                b.done_at = Some(now + Duration::from_millis(450));
            }
            if b.done_at.is_some_and(|d| now >= d) {
                self.boot = None;
            }
        }
    }

    /// Both scanners have reported at least once since the last refresh.
    pub fn scans_done(&self) -> bool {
        self.pending == 0
    }

    pub fn refresh_all(&mut self) {
        self.pending = 2;
        self.sphere.set_state(SphereState::Polling);
        let _ = self.wake_projects.send(());
        let _ = self.wake_systems.send(());
    }

    // ----- commands and dispatch -----------------------------------------

    /// Select the next project with uncommitted work, wrapping around.
    fn next_uncommitted(&mut self) {
        let n = self.projects.projects.len();
        let at = self.projects.table.selected().unwrap_or(0);
        if let Some(i) = (1..=n).map(|k| (at + k) % n.max(1)).find(|&i| self.projects.projects[i].dirty() > 0) {
            self.projects.table.select(Some(i));
            self.focus = Focus::Projects;
        }
    }

    pub fn all_commands(&self) -> Vec<Command> {
        let mut out = self.projects.commands();
        out.extend(self.systems.commands());
        out.extend(power_commands(&self.targets));
        out.extend(crate::panels::jobs::session_commands(&self.jobs.sessions, &self.targets));
        crate::panels::jobs::restart_finished(&mut out, &self.jobs.sessions);
        out.extend(self.drives.commands.iter().cloned());
        out
    }

    fn unique_commands(&self) -> Vec<Command> {
        Self::unique(self.all_commands())
    }

    fn target_key(action: &Action) -> String {
        action.target.clone().unwrap_or_else(|| "local".into())
    }

    pub fn dispatch(&mut self, action: Action) {
        if self.observe {
            self.modal = Some(Modal::Unlock { action: action.clone(), then: After::Run(action), input: String::new() });
            return;
        }
        self.gate(action);
    }

    fn gate(&mut self, action: Action) {
        let key = Self::target_key(&action);
        let Some(target) = self.targets.get(&key) else {
            self.notify(format!("unknown target {key}"), true);
            return;
        };
        match gate_for_action(&action, target) {
            Gate::None => self.run(action),
            gate => {
                if action.danger == Danger::Destructive {
                    self.sphere.set_state(SphereState::PowerArmed);
                }
                self.modal = Some(Modal::Confirm { action, gate, input: String::new(), agent: None });
            }
        }
    }

    fn target_label(&self, action: &Action) -> String {
        self.targets.get(&Self::target_key(action)).map(|t| t.label()).unwrap_or_default()
    }

    /// Take the next agent request once the screen is free: look its id up
    /// in this window's own list, then run it or put it to the owner. Also
    /// lapses a request the owner left unanswered.
    fn serve_agents(&mut self) {
        let limit = Duration::from_secs(self.cfg.agent_timeout);
        if matches!(&self.modal, Some(Modal::Confirm { agent: Some(w), .. }) if w.since.elapsed() >= limit) {
            if let Some(Modal::Confirm { action, agent: Some(w), .. }) = self.modal.take() {
                self.lapse(&action, w.reply);
            }
        }
        // Requests that aged out while queued lapse unseen.
        while self.agent_queue.front().is_some_and(|r| r.at.elapsed() >= limit) {
            let r = self.agent_queue.pop_front().unwrap();
            let action = agent::resolve(self.all_commands(), &r.id).unwrap_or_else(|_| agent::unknown(&r.id));
            self.lapse(&action, r.reply);
        }
        // Wait for the first scans so the list holds the apps, but not for ever.
        if self.modal.is_some() || (!self.scans_done() && self.started.elapsed() < Duration::from_secs(10)) {
            return;
        }
        if self.agent_queue.is_empty() {
            return;
        }
        // Never pop a dialog up under the owner's typing in the shell.
        let in_shell = self.focus == Focus::Pane && self.tab == Tab::Terminal && self.term.as_ref().is_some_and(|t| !t.exited());
        if in_shell {
            if !self.agent_nagged {
                self.agent_nagged = true;
                self.notify("An agent is waiting for an answer · ctrl+] to see it", true);
            }
            return;
        }
        self.agent_nagged = false;
        let req = self.agent_queue.pop_front().unwrap();
        let action = match agent::resolve(self.all_commands(), &req.id) {
            Ok(a) => a,
            Err(msg) => {
                self.audit.record(&agent::unknown(&req.id), &self.target_label(&agent::unknown(&req.id)), "refused: unknown action id", None, "");
                let _ = req.reply.send(json!({ "outcome": "refused", "message": msg }));
                return;
            }
        };
        let target = self.target_label(&action);
        if self.observe {
            self.audit.record(&action, &target, "blocked: observe mode", None, "");
            let _ = req.reply.send(json!({ "outcome": "blocked", "message": "hud is in observe mode on this machine; nothing runs until the owner unlocks it" }));
            return;
        }
        if !agent::needs_owner(&action, &self.cfg) {
            self.notify(format!("Agent ran {}", action.title), false);
            self.run_with(action, Some(req.reply));
            return;
        }
        // The owner's own gate, and at least a keypress even for SAFE.
        let gate = match self.targets.get(&Self::target_key(&action)).map(|t| gate_for_action(&action, t)) {
            Some(Gate::None) | None => Gate::Keypress,
            Some(g) => g,
        };
        if action.danger == Danger::Destructive {
            self.sphere.set_state(SphereState::PowerArmed);
        }
        self.modal = Some(Modal::Confirm { action, gate, input: String::new(), agent: Some(Waiting { reply: req.reply, since: req.at, shown: Instant::now() }) });
    }

    fn lapse(&mut self, action: &Action, reply: Sender<Value>) {
        self.audit.record(action, &self.target_label(action), "timed out", None, "");
        let _ = reply.send(json!({ "outcome": "timed out", "message": format!("the owner did not answer within {} s; nothing ran", self.cfg.agent_timeout) }));
        self.sphere.set_state(SphereState::Idle);
        self.notify(format!("Agent request lapsed: {}", action.title), true);
    }

    fn run(&mut self, action: Action) {
        self.run_with(action, None);
    }

    fn run_with(&mut self, action: Action, reply: Option<Sender<Value>>) {
        self.running += 1;
        self.sphere.set_state(if action.agent { SphereState::Agent } else { SphereState::Action });
        let key = Self::target_key(&action);
        let mut target = self.targets.get(&key).cloned().unwrap_or_else(Target::local);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let label = target.label();
            let result = run_action(&action, &mut target).map_err(|RunError::PowerDenied(m)| m);
            let _ = tx.send(Msg::Done { action, target: label, result, reply });
        });
    }

    fn finish(&mut self, action: Action, target: &str, result: Result<Completed, String>, reply: Option<Sender<Value>>) {
        self.running = self.running.saturating_sub(1);
        if matches!(&result, Ok(c) if c.ok()) {
            // `target` is the label shown to people; sessions go by the key.
            if let Some(name) = crate::panels::jobs::launched_name(&action) {
                self.launched.push((Self::target_key(&action), name, Instant::now()));
            }
        }
        self.sessions_due = true;
        let _ = self.wake_sessions.send(());
        if let Some(r) = reply {
            let _ = r.send(match &result {
                Err(denied) => json!({ "outcome": "refused", "message": denied }),
                Ok(c) => json!({ "outcome": if c.ok() { "done" } else { "failed" }, "returncode": c.code }),
            });
        }
        match result {
            Err(denied) => {
                self.audit.record(&action, target, "denied", None, &denied);
                self.sphere.set_state(SphereState::Error);
                self.notify(denied, true);
            }
            Ok(r) => {
                let detail = if r.ok() { String::new() } else { (if r.stderr.trim().is_empty() { &r.stdout } else { &r.stderr }).trim().to_string() };
                self.audit.record(&action, target, if r.ok() { "done" } else { "failed" }, Some(r.code), &detail);
                if r.ok() {
                    self.sphere.set_state(SphereState::Idle);
                    self.notify(format!("{} — done", action.title), false);
                } else {
                    self.sphere.set_state(SphereState::Error);
                    self.notify(format!("{} failed: {}", action.title, detail.chars().take(200).collect::<String>()), true);
                }
            }
        }
        self.refresh_all();
    }

    fn unlock(&mut self) {
        self.observe = false;
        portable::set_observing(false);
        if let Err(e) = self.known.remember(&self.machine_id, &self.machine) {
            self.notify(format!("could not save the unlock to the stick: {e}"), true);
        }
        let label = self.targets["local"].label();
        self.audit.record(&Action::from_vec(format!("unlock {}", self.machine), vec![], Danger::Safe), &label, "unlocked", None, "");
        self.notices.push_back(Notice { text: format!("{} unlocked · actions run here now, each one logged", self.machine), error: false, special: true, at: Instant::now() });
    }

    fn shell_action(&self) -> Action {
        let cwd = self.files.root.display().to_string();
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "sh".into());
        Action::from_vec(format!("Open a shell in {cwd}"), vec![shell], Danger::Safe)
    }

    /// Start the embedded shell in the selected project. In observe mode it
    /// asks for the unlock first: a shell can do anything.
    fn start_shell(&mut self) {
        if self.observe {
            self.modal = Some(Modal::Unlock { action: self.shell_action(), then: After::Shell, input: String::new() });
            return;
        }
        let cwd = if self.files.root.as_os_str().is_empty() { portable::home() } else { self.files.root.clone() };
        let state = self.stick.as_ref().map(|_| portable::state_dir());
        let (rows, cols) = (self.areas.pane.height.max(5), self.areas.pane.width.max(20));
        let label = self.targets["local"].label();
        let action = self.shell_action();
        match Term::spawn(&cwd, state.as_deref(), rows, cols) {
            Ok(t) => {
                self.audit.record(&action, &label, "done", None, "");
                self.term = Some(t);
                self.focus = Focus::Pane;
            }
            Err(e) => {
                self.audit.record(&action, &label, "failed", None, &e.to_string());
                self.notify(format!("could not start a shell: {e}"), true);
            }
        }
    }

    fn select_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.focus = Focus::Pane;
        if tab == Tab::Terminal && self.term.is_none() {
            self.start_shell();
        }
    }

    // ----- input ------------------------------------------------------------

    pub fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != crossterm::event::KeyEventKind::Release => self.on_key(k),
            Event::Mouse(m) => self.on_mouse(m),
            Event::Paste(text) => {
                if let (Focus::Pane, Tab::Terminal, Some(t)) = (self.focus, self.tab, self.term.as_mut()) {
                    t.paste(&text);
                }
            }
            Event::FocusGained => {
                self.window_focused = true;
                VISIBLE.store(true, std::sync::atomic::Ordering::Relaxed);
                // Whatever changed while hidden shows at once, not next interval.
                self.refresh_all();
            }
            Event::FocusLost => {
                self.window_focused = false;
                VISIBLE.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        if self.modal.is_some() || self.boot.is_some() {
            return;
        }
        let hit = |r: Rect| m.column >= r.x && m.column < r.x + r.width && m.row > r.y && m.row < r.y + r.height;
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if hit(self.areas.projects_table) {
                    self.focus = Focus::Projects;
                    let row = (m.row - self.areas.projects_table.y - 1) as usize + self.projects.table.offset();
                    if row < self.projects.projects.len() {
                        self.projects.table.select(Some(row));
                    }
                } else if hit(self.areas.pane) {
                    self.focus = Focus::Pane;
                } else if hit(self.areas.systems_table) {
                    self.focus = Focus::Systems;
                    let row = (m.row - self.areas.systems_table.y - 1) as usize + self.systems.table.offset();
                    if row < self.systems.visible().len() {
                        self.systems.table.select(Some(row));
                        let _ = self.wake_systems.send(());
                    }
                }
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let d = if m.kind == MouseEventKind::ScrollDown { 1 } else { -1 };
                if hit(self.areas.pane) {
                    match (self.tab, self.term.as_mut()) {
                        (Tab::Terminal, Some(t)) => t.scroll_by(-3 * d),
                        (Tab::Files, _) => self.files_move(d),
                        _ => {}
                    }
                } else {
                    self.move_sel(d);
                }
            }
            _ => {}
        }
    }

    /// Open a file in the tool that owns it, or with the system opener when
    /// that tool is not installed. Goes through dispatch like every action.
    fn open_with_tool(&mut self, tool: &str, path: &std::path::Path) {
        let platform = self.targets["local"].platform;
        let app = self.systems.apps.iter().find(|a| a.id == tool && a.status != Status::Absent);
        let p = path.to_string_lossy();
        let a = match app {
            Some(app) => platform.open_with(&app.launch, app.open_file.as_ref(), &p),
            None => platform.open_path(&p),
        };
        self.dispatch(a);
    }

    /// Up/down in the Files tab, for keys and the mouse wheel alike.
    fn files_move(&mut self, d: i32) {
        if self.files_by_tool {
            let files = self.projects.selected().map(|p| p.files.clone()).unwrap_or_default();
            self.bytool.move_by(&files, d)
        } else {
            self.files.move_by(0, d)
        }
    }

    fn move_sel(&mut self, d: i32) {
        match self.focus {
            Focus::Projects => self.projects.move_by(d),
            Focus::Pane => match self.tab {
                Tab::Files => self.files_move(d),
                _ => self.projects.move_by(d),
            },
            Focus::Systems => {
                self.systems.move_by(d);
                let _ = self.wake_systems.send(());
            }
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        if self.boot.is_some() {
            self.boot = None;
            return;
        }
        if let Some(modal) = self.modal.take() {
            self.on_modal_key(modal, k);
            return;
        }
        let in_shell = self.focus == Focus::Pane && self.tab == Tab::Terminal && self.term.as_ref().is_some_and(|t| !t.exited());
        // Ctrl+] leaves the shell, the way it leaves telnet. Terminals send it
        // as byte 0x1d, which some report as ctrl+5.
        if in_shell && ctrl && matches!(k.code, KeyCode::Char(']') | KeyCode::Char('5')) {
            self.focus = Focus::Projects;
            return;
        }
        // Pane tabs: 1 2 3 outside the shell, F1–F3 or alt+1–3 anywhere.
        // Mac laptops send the F-keys as brightness and volume unless fn is
        // held, so the digits are the ones that always work.
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let digit = !in_shell && !ctrl && !alt;
        match k.code {
            KeyCode::F(1) => return self.select_tab(Tab::Detail),
            KeyCode::F(2) => return self.select_tab(Tab::Files),
            KeyCode::F(3) => return self.select_tab(Tab::Terminal),
            KeyCode::F(4) => {
                self.focus = Focus::Projects;
                return;
            }
            KeyCode::F(5) => return self.select_tab(Tab::Drives),
            KeyCode::Char(c @ '1'..='5') if digit || alt => {
                return self.select_tab([Tab::Detail, Tab::Files, Tab::Terminal, Tab::Jobs, Tab::Drives][(c as u8 - b'1') as usize]);
            }
            _ => {}
        }
        if self.focus == Focus::Pane && self.tab == Tab::Drives {
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => return self.drives.move_by(-1),
                KeyCode::Down | KeyCode::Char('j') => return self.drives.move_by(1),
                KeyCode::Enter => {
                    self.modal = Some(Modal::Palette { query: self.drives.selected_query().unwrap_or_default(), sel: 0 });
                    return;
                }
                _ => {}
            }
        }
        if self.focus == Focus::Pane && self.tab == Tab::Jobs {
            let project = self.projects.selected().cloned();
            let id = match k.code {
                KeyCode::Up | KeyCode::Char('k') => return self.jobs.move_by(-1, project.as_ref()),
                KeyCode::Down | KeyCode::Char('j') => return self.jobs.move_by(1, project.as_ref()),
                KeyCode::Enter => self.jobs.enter_id(project.as_ref()),
                KeyCode::Char('x') => self.jobs.session_id("stop", project.as_ref()),
                KeyCode::Char('d') => self.jobs.session_id("detach", project.as_ref()),
                _ => None,
            };
            if let Some(id) = id {
                match self.all_commands().into_iter().find(|c| c.id == id) {
                    Some(c) => self.dispatch(c.action),
                    None if k.code == KeyCode::Char('d') => self.notify("nothing is attached to that job", false),
                    None => {}
                }
                return;
            }
        }
        if self.focus == Focus::Pane && self.tab == Tab::Terminal {
            match self.term.as_mut() {
                Some(t) if !t.exited() => t.on_key(k),
                _ if k.code == KeyCode::Enter => self.start_shell(),
                _ => {}
            }
            return;
        }
        if self.focus == Focus::Pane && self.tab == Tab::Files && self.files_by_tool {
            let files = self.projects.selected().map(|p| p.files.clone()).unwrap_or_default();
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => return self.bytool.move_by(&files, -1),
                KeyCode::Down | KeyCode::Char('j') => return self.bytool.move_by(&files, 1),
                KeyCode::Char('v') => {
                    self.files_by_tool = false;
                    return;
                }
                KeyCode::Enter => {
                    if let (Some((tool, rel)), Some(root)) = (self.bytool.activate(&files), self.projects.selected().map(|p| p.root.clone())) {
                        self.open_with_tool(&tool, &root.join(rel));
                    }
                    return;
                }
                _ => {}
            }
        }
        if self.focus == Focus::Pane && self.tab == Tab::Files && !self.files_by_tool {
            match k.code {
                KeyCode::Char('v') => {
                    self.files_by_tool = true;
                    return;
                }
                KeyCode::Left => return self.files.move_by(-1, 0),
                KeyCode::Right => return self.files.move_by(1, 0),
                KeyCode::Up => return self.files.move_by(0, -1),
                KeyCode::Down => return self.files.move_by(0, 1),
                KeyCode::Backspace => return self.files.up(),
                KeyCode::Char('.') => return self.files.toggle_hidden(),
                KeyCode::Enter => {
                    if let Some(p) = self.files.activate() {
                        let a = self.targets["local"].platform.open_path(&p.to_string_lossy());
                        self.dispatch(a);
                    }
                    return;
                }
                KeyCode::Char('o') => {
                    if let Some(p) = self.files.selected_path() {
                        let a = self.targets["local"].platform.reveal(&p.to_string_lossy());
                        self.dispatch(a);
                    }
                    return;
                }
                _ => {}
            }
        }
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('p') if ctrl => self.modal = Some(Modal::Palette { query: String::new(), sel: 0 }),
            KeyCode::Char(':') => self.modal = Some(Modal::Palette { query: String::new(), sel: 0 }),
            KeyCode::Char('r') => {
                // r also looks again for a rebuilt firmware (a walk of the projects).
                if !self.projects.projects.is_empty() {
                    let _ = self.drive_projects.send((crate::panels::drives::project_refs(&self.projects.projects, &self.cfg), true));
                }
                self.refresh_all()
            }
            KeyCode::Char('u') => self.next_uncommitted(),
            KeyCode::Char('i') => {
                self.systems.show_installed = !self.systems.show_installed;
                let apps = std::mem::take(&mut self.systems.apps);
                self.systems.absorb(apps);
            }
            KeyCode::Char(c @ ('e' | 'c' | 'f')) if self.focus != Focus::Systems => {
                let kind = match c {
                    'e' => "engage",
                    'c' => "code",
                    _ => "reveal",
                };
                if let Some(cmd) = self.projects.selected().and_then(|p| crate::panels::projects::commands_for(p).into_iter().find(|x| x.id == format!("projects.{kind}.{}", p.id))) {
                    self.dispatch(cmd.action);
                }
            }
            KeyCode::Char('t') => {
                self.theme = (self.theme + 1) % THEMES.len();
                self.sphere.accent = Self::sphere_colour(&self.cfg, self.theme);
            }
            KeyCode::Tab | KeyCode::Right => {
                self.focus = match self.focus {
                    Focus::Projects => Focus::Pane,
                    Focus::Pane => Focus::Systems,
                    Focus::Systems => Focus::Projects,
                };
            }
            KeyCode::BackTab | KeyCode::Left => {
                self.focus = match self.focus {
                    Focus::Projects => Focus::Systems,
                    Focus::Pane => Focus::Projects,
                    Focus::Systems => Focus::Pane,
                };
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_sel(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_sel(-1),
            KeyCode::PageDown => self.move_sel(10),
            KeyCode::PageUp => self.move_sel(-10),
            KeyCode::Enter => {
                // Enter opens the palette narrowed to the selected item.
                let query = match self.focus {
                    Focus::Systems => self.systems.selected_id(),
                    _ => self.projects.selected().map(|p| p.id.clone()),
                };
                self.modal = Some(Modal::Palette { query: query.unwrap_or_default(), sel: 0 });
            }
            _ => {}
        }
    }

    fn on_modal_key(&mut self, modal: Modal, k: KeyEvent) {
        match modal {
            Modal::Palette { mut query, mut sel } => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    if let Some(c) = self.filter(&query).into_iter().nth(sel) {
                        self.dispatch(c.action);
                    }
                }
                KeyCode::Down => {
                    sel += 1;
                    self.modal = Some(Modal::Palette { query, sel });
                }
                KeyCode::Up => {
                    sel = sel.saturating_sub(1);
                    self.modal = Some(Modal::Palette { query, sel });
                }
                KeyCode::Backspace => {
                    query.pop();
                    self.modal = Some(Modal::Palette { query, sel: 0 });
                }
                KeyCode::Char(c) => {
                    query.push(c);
                    self.modal = Some(Modal::Palette { query, sel: 0 });
                }
                _ => self.modal = Some(Modal::Palette { query, sel }),
            },
            Modal::Confirm { action, gate, mut input, agent } => {
                let target = self.target_label(&action);
                if agent.as_ref().is_some_and(|w| w.shown.elapsed() < AGENT_ARMING) {
                    self.modal = Some(Modal::Confirm { action, gate, input, agent });
                    return;
                }
                // The owner answers an agent with a capital Y: a stray y
                // typed for something else must not approve it.
                let yes = if agent.is_some() { 'Y' } else { 'y' };
                match (&gate, k.code) {
                    (_, KeyCode::Esc) => {
                        self.audit.record(&action, &target, "cancelled", None, "");
                        self.sphere.set_state(SphereState::Idle);
                        if let Some(w) = agent {
                            let _ = w.reply.send(json!({ "outcome": "denied", "message": "the owner said no; nothing ran" }));
                        }
                        self.notify("Cancelled", false);
                    }
                    (Gate::Keypress, KeyCode::Char(c)) if c == yes => {
                        self.sphere.set_state(SphereState::Idle);
                        self.run_with(action, agent.map(|w| w.reply));
                    }
                    (Gate::Type(phrase), KeyCode::Enter) if input.trim() == phrase => {
                        self.sphere.set_state(SphereState::Idle);
                        self.run_with(action, agent.map(|w| w.reply));
                    }
                    (Gate::Type(_), KeyCode::Backspace) => {
                        input.pop();
                        self.modal = Some(Modal::Confirm { action, gate, input, agent });
                    }
                    (Gate::Type(_), KeyCode::Char(c)) => {
                        input.push(c);
                        self.modal = Some(Modal::Confirm { action, gate, input, agent });
                    }
                    _ => self.modal = Some(Modal::Confirm { action, gate, input, agent }),
                }
            }
            Modal::Unlock { action, then, mut input } => match k.code {
                KeyCode::Esc => {
                    let target = self.targets["local"].label();
                    self.audit.record(&action, &target, "blocked: observe mode", None, "");
                    self.notify("Observe mode: nothing was run", false);
                }
                KeyCode::Enter if input.trim() == self.machine => {
                    self.unlock();
                    match then {
                        After::Run(a) => self.gate(a),
                        After::Shell => self.start_shell(),
                    }
                }
                KeyCode::Backspace => {
                    input.pop();
                    self.modal = Some(Modal::Unlock { action, then, input });
                }
                KeyCode::Char(c) => {
                    input.push(c);
                    self.modal = Some(Modal::Unlock { action, then, input });
                }
                _ => self.modal = Some(Modal::Unlock { action, then, input }),
            },
        }
    }

    /// One palette entry per command id: a user app that shares an id with
    /// a catalogue entry must not show twice.
    pub(crate) fn unique(mut cmds: Vec<Command>) -> Vec<Command> {
        let mut seen = std::collections::HashSet::new();
        cmds.retain(|c| seen.insert(c.id.clone()));
        cmds
    }

    /// Subsequence match over title, subtitle and tags; tighter and earlier
    /// matches rank first.
    fn filter(&self, query: &str) -> Vec<Command> {
        let q: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
        let mut scored: Vec<(i64, Command)> = self
            .unique_commands()
            .into_iter()
            .filter_map(|c| {
                if q.is_empty() {
                    return Some((0, c));
                }
                let hay: Vec<char> = format!("{} {} {}", c.title, c.subtitle, c.tags.join(" ")).to_lowercase().chars().collect();
                // From each place the first letter appears, take the letters
                // in order; keep the best. Starting only at the first one can
                // stretch a good match ("cancel build") past the limit.
                let mut best: Option<i64> = None;
                for start in (0..hay.len()).filter(|&i| hay[i] == q[0]) {
                    let mut score = -(start as i64) / 4;
                    let (mut last, mut j, mut ok) = (start, start + 1, true);
                    for qc in &q[1..] {
                        // Spans past 3× the query are rejected below anyway.
                        match (j..hay.len().min(start + q.len() * 3)).find(|&k| hay[k] == *qc) {
                            Some(k) => {
                                score -= (k - last - 1) as i64;
                                last = k;
                                j = k + 1;
                            }
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    // Letters scattered across the whole line are not a match.
                    if ok && last - start < q.len() * 3 && best.is_none_or(|b| score > b) {
                        best = Some(score);
                    }
                }
                let mut score = best?;
                if c.title.to_lowercase().contains(&query.to_lowercase()) {
                    score += 50;
                }
                Some((score, c))
            })
            .collect();
        // The selected project's actions break ties, so an empty query
        // opens on what is in front of you.
        let here = self.projects.selected().map(|p| p.id.clone()).unwrap_or_default();
        scored.sort_by_key(|(score, c)| (std::cmp::Reverse(*score), !c.tags.contains(&here)));
        scored.into_iter().map(|(_, c)| c).collect()
    }

    // ----- drawing ----------------------------------------------------------

    pub fn draw(&mut self, f: &mut Frame) {
        let t = self.t();
        let area = f.area();
        f.buffer_mut().set_style(area, Style::new().bg(t.bg).fg(t.fg));
        if self.boot.is_some() {
            self.draw_boot(f, area, &t);
            return;
        }
        let [top, body, foot] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1), Constraint::Length(1)]).areas(area);
        self.draw_top(f.buffer_mut(), top, &t);
        let [core, centre, sys] = Layout::horizontal([Constraint::Length(34), Constraint::Fill(2), Constraint::Fill(1)]).areas(body);
        self.draw_core(f, core, &t);

        // Projects table on top, the tabbed pane under it.
        let rows = self.projects.projects.len() as u16 + 3;
        let [proj, pane] = Layout::vertical([Constraint::Max(rows.min(centre.height * 2 / 5).max(6)), Constraint::Fill(1)]).areas(centre);
        let block = frame("projects", &self.projects.status(), &t, self.focus == Focus::Projects);
        let inner = block.inner(proj);
        f.render_widget(block, proj);
        self.areas.projects_table = inner;
        self.projects.render_table(inner, f.buffer_mut(), &t, self.focus == Focus::Projects);
        self.draw_pane(f, pane, &t);

        let block = frame("systems", &self.systems.status(), &t, self.focus == Focus::Systems);
        let inner = block.inner(sys);
        f.render_widget(block, sys);
        // The list takes the rows it needs, up to two fifths; the detail
        // follows straight after rather than below a gap.
        let rows = self.systems.table_rows() as u16 + 1;
        let [st, sd] = Layout::vertical([Constraint::Max(rows.min(inner.height * 2 / 5)), Constraint::Fill(1)]).spacing(1).areas(inner);
        self.areas.systems_table = st;
        self.systems.render_table(st, f.buffer_mut(), &t, self.focus == Focus::Systems);
        self.systems.render_detail(sd, f.buffer_mut(), &t);

        self.draw_footer(f.buffer_mut(), foot, &t);
        self.draw_notices(f, area, &t);
        if self.modal.is_some() {
            self.draw_modal(f, area, &t);
        }
    }

    fn draw_pane(&mut self, f: &mut Frame, area: Rect, t: &Theme) {
        let focused = self.focus == Focus::Pane;
        let status = match self.tab {
            Tab::Detail => String::new(),
            Tab::Files if self.files_by_tool => String::new(),
            Tab::Files => self.files.status(),
            Tab::Terminal => self.term.as_ref().map(|x| x.status()).unwrap_or_default(),
            Tab::Jobs => self.jobs.status(),
            Tab::Drives => self.drives.status(),
        };
        let mut title = vec![Span::raw(" ")];
        for (i, (tab, name)) in [(Tab::Detail, "DETAIL"), (Tab::Files, "FILES"), (Tab::Terminal, "TERMINAL"), (Tab::Jobs, "JOBS"), (Tab::Drives, "DRIVES")].into_iter().enumerate() {
            let style = if tab == self.tab {
                Style::new().fg(if focused { t.accent } else { t.fg }).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(t.dim)
            };
            title.push(Span::styled(format!("{} ", i + 1), Style::new().fg(t.faint)));
            title.push(Span::styled(name, style));
            title.push(Span::raw("   "));
        }
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::new().fg(if focused { t.primary } else { t.faint }))
            .title(Line::from(title))
            .title_bottom(Line::from(Span::styled(if status.is_empty() { String::new() } else { format!(" {status} ") }, Style::new().fg(t.dim))).alignment(Alignment::Right));
        let inner = block.inner(area);
        f.render_widget(block, area);
        let inner = if self.tab == Tab::Terminal { inner } else { inner.inner(ratatui::layout::Margin::new(1, 0)) };
        self.areas.pane = inner;
        match self.tab {
            Tab::Detail => self.projects.render_detail(inner, f.buffer_mut(), t),
            Tab::Files if self.files_by_tool => {
                let empty = ProjectFiles::default();
                let files = self.projects.selected().map(|p| &p.files).unwrap_or(&empty);
                let apps = &self.systems.apps;
                let tool = |id: &str| match apps.iter().find(|a| a.id == id) {
                    Some(a) => (a.glyph.clone(), a.status != Status::Absent),
                    None if id == "code" => ("❯".into(), true),
                    None => ("·".into(), false),
                };
                let name = self.projects.selected().map(|p| p.name.clone()).unwrap_or_default();
                self.bytool.render(&name, files, inner, f.buffer_mut(), t, focused, &tool)
            }
            Tab::Files => self.files.render(inner, f.buffer_mut(), t, focused),
            Tab::Jobs => {
                let project = self.projects.selected().cloned();
                self.jobs.render(inner, f.buffer_mut(), t, focused, project.as_ref())
            }
            Tab::Drives => self.drives.render(inner, f.buffer_mut(), t, focused),
            Tab::Terminal => match self.term.as_mut() {
                Some(term) => term.render(inner, f.buffer_mut(), t, focused),
                None => {
                    let dim = Style::new().fg(t.dim);
                    let mut l = vec![Line::raw(""), Line::styled("  No shell running.", Style::new().fg(t.fg))];
                    if self.observe {
                        l.push(Line::styled("  Observe mode: a shell needs this machine unlocked first. Press enter to unlock.", Style::new().fg(t.warning)));
                    } else {
                        l.push(Line::styled("  Press enter for a shell in the selected project.", dim));
                    }
                    if self.stick.is_some() {
                        l.push(Line::styled("  From the stick it skips this machine's startup files and keeps its history on the stick.", dim));
                    }
                    l.push(Line::styled("  Inside the shell every key goes to it; ctrl+] leaves.", dim));
                    Paragraph::new(l).wrap(Wrap { trim: false }).render(inner, f.buffer_mut());
                }
            },
        }
    }

    fn mode_label(&self) -> Option<(&'static str, bool)> {
        self.stick.as_ref().map(|_| if self.observe { ("OBSERVE", true) } else { ("UNLOCKED", false) })
    }

    fn draw_top(&self, buf: &mut Buffer, area: Rect, t: &Theme) {
        let dim = Style::new().fg(t.dim);
        let mut spans = vec![
            Span::styled(" HUD ", Style::new().fg(t.accent).add_modifier(Modifier::BOLD)),
            Span::styled("── ", Style::new().fg(t.faint)),
            Span::styled(format!("{} · {}", self.cfg.display_name.as_ref().unwrap_or(&self.machine), self.targets["local"].platform.id()), dim),
        ];
        if let Some((mode, warn)) = self.mode_label() {
            spans.push(Span::styled(" ── ", Style::new().fg(t.faint)));
            let style = if warn { Style::new().fg(t.bg).bg(t.warning).add_modifier(Modifier::BOLD) } else { Style::new().fg(t.success) };
            spans.push(Span::styled(format!(" PORTABLE · {mode} "), style));
        }
        let dirty = self.projects.projects.iter().filter(|p| p.dirty() > 0).count();
        let right = if dirty > 0 {
            Line::from(vec![
                Span::styled(format!("{}  ", chrono::Local::now().format("%H:%M")), dim),
                Span::styled(format!("{dirty} uncommitted"), Style::new().fg(t.warning)),
                Span::styled(" · ", dim),
                Span::styled("u", Style::new().fg(t.accent)),
                Span::styled(" next ", dim),
            ])
        } else {
            Line::styled(format!("{}  all committed ", chrono::Local::now().format("%H:%M")), dim)
        };
        Paragraph::new(Line::from(spans)).render(area, buf);
        Paragraph::new(right).alignment(Alignment::Right).render(area, buf);
    }

    fn draw_core(&mut self, f: &mut Frame, area: Rect, t: &Theme) {
        let up = self.started.elapsed().as_secs();
        let block = frame("core", &format!("up {:02}:{:02}:{:02}", up / 3600, up % 3600 / 60, up % 60), t, false);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let shown = self.machines.len().min(3) as u16;
        let sphere_h = (inner.width / 2).min(inner.height.saturating_sub(24)).max(6);
        let [sp, net, _, clock, _, vit] = Layout::vertical([
            Constraint::Length(sphere_h),
            Constraint::Length(shown.max(1)),
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(inner);
        self.sphere.render(sp, f.buffer_mut());
        let dim = Style::new().fg(t.dim);
        let mut lines = vec![];
        if self.machines.is_empty() {
            lines.push(Line::styled(" ◉ this machine only", dim));
        }
        for m in self.machines.iter().take(3) {
            let (dot, st) = match m.online {
                Some(true) => ("●", Style::new().fg(t.success)),
                Some(false) => ("○", dim),
                None => ("◌", dim),
            };
            let name: String = m.name.chars().take(16).collect();
            // A host hud reaches over SSH says what it runs, or OFFLINE.
            let note = match (&m.alias, m.online, m.platform) {
                (Some(_), Some(true), Some(p)) => p.id().to_string(),
                (Some(_), Some(false), _) => "OFFLINE".into(),
                _ => m.source.to_string(),
            };
            lines.push(Line::from(vec![Span::styled(format!(" {dot} "), st), Span::raw(format!("{name:<16}")), Span::styled(format!(" {note}"), dim)]));
        }
        if self.machines.len() > 3 {
            if let Some(last) = lines.last_mut() {
                last.push_span(Span::styled(format!(" +{}", self.machines.len() - 3), dim));
            }
        }
        Paragraph::new(lines).render(net, f.buffer_mut());
        let digits = segment_clock(&chrono::Local::now().format("%H:%M:%S").to_string());
        Paragraph::new(digits.iter().map(|r| Line::raw(r.clone())).collect::<Vec<_>>())
            .style(Style::new().fg(t.fg))
            .alignment(Alignment::Center)
            .render(clock, f.buffer_mut());
        self.vitals.render(vit, f.buffer_mut(), t);
    }

    fn draw_footer(&self, buf: &mut Buffer, area: Rect, t: &Theme) {
        let key = Style::new().fg(t.accent);
        let dim = Style::new().fg(t.dim);
        let mut spans = vec![];
        let keys: &[(&str, &str)] = match (self.focus, self.tab) {
            (Focus::Pane, Tab::Terminal) if self.term.is_some() => &[("^]", "leave shell"), ("⇧pgup", "scroll back"), ("^q", "quit hud")],
            (Focus::Pane, Tab::Drives) => &[("↑↓", "move"), ("enter", "actions"), ("1-5", "detail/files/term/jobs/drives"), ("^q", "quit")],
            (Focus::Pane, Tab::Jobs) => &[("↑↓", "move"), ("enter", "attach/start"), ("d", "detach"), ("x", "stop"), ("1-5", "detail/files/term/jobs/drives"), ("^q", "quit")],
            (Focus::Pane, Tab::Files) if self.files_by_tool => &[("↑↓", "move"), ("enter", "open"), ("v", "folders"), ("1-5", "detail/files/term/jobs/drives"), ("^q", "quit")],
            (Focus::Pane, Tab::Files) => &[("arrows", "move"), ("enter", "open"), ("⌫", "up"), (".", "hidden"), ("o", "reveal"), ("v", "by tool"), ("1-5", "detail/files/term/jobs/drives"), ("^q", "quit")],
            (Focus::Systems, _) => &[("^q", "quit"), ("tab", "focus"), ("enter", "actions"), ("i", "installed"), ("r", "refresh"), ("^p", "commands")],
            _ => &[("^q", "quit"), ("r", "refresh"), ("t", "theme"), ("tab", "focus"), ("1-5", "detail/files/term/jobs/drives"), ("enter", "actions"), ("u", "uncommitted"), ("^p", "commands")],
        };
        for (k, d) in keys {
            spans.push(Span::styled(format!(" {k} "), key));
            spans.push(Span::styled(format!("{d} "), dim));
        }
        Paragraph::new(Line::from(spans)).render(area, buf);
        Paragraph::new(Line::styled(format!("{} ", THEMES[self.theme].name), dim)).alignment(Alignment::Right).render(area, buf);
    }

    fn draw_notices(&self, f: &mut Frame, area: Rect, t: &Theme) {
        let mut y = area.y + 1;
        for n in &self.notices {
            let w = (n.text.chars().count() as u16 + 4).min(area.width / 2).max(20);
            let lines = (n.text.chars().count() as u16 / (w - 4)) + 1;
            let r = Rect::new(area.x + area.width - w - 1, y, w, lines + 2);
            if r.y + r.height > area.y + area.height {
                break;
            }
            f.render_widget(Clear, r);
            let colour = if n.error { t.error } else if n.special { t.highlight } else { t.primary };
            Paragraph::new(n.text.clone())
                .wrap(Wrap { trim: true })
                .style(Style::new().fg(t.fg).bg(t.surface))
                .block(Block::default().borders(Borders::LEFT).border_style(Style::new().fg(colour)).style(Style::new().bg(t.surface)))
                .render(r.inner(ratatui::layout::Margin::new(0, 1)), f.buffer_mut());
            f.buffer_mut().set_style(r, Style::new().bg(t.surface));
            y += r.height + 1;
        }
    }

    fn centred(area: Rect, w: u16, h: u16) -> Rect {
        let w = w.min(area.width);
        let h = h.min(area.height);
        Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
    }

    fn draw_modal(&mut self, f: &mut Frame, area: Rect, t: &Theme) {
        let dim = Style::new().fg(t.dim);
        let bold = Style::new().add_modifier(Modifier::BOLD);
        match self.modal.as_ref().unwrap() {
            Modal::Palette { query, sel } => {
                let cmds = self.filter(query);
                let r = Self::centred(area, 80, 22);
                f.render_widget(Clear, r);
                let block = Block::default().borders(Borders::ALL).border_style(Style::new().fg(t.primary)).style(Style::new().bg(t.surface));
                let inner = block.inner(r);
                f.render_widget(block, r);
                let mut lines = vec![Line::from(vec![Span::styled("› ", Style::new().fg(t.accent)), Span::raw(query.clone()), Span::styled("▏", Style::new().fg(t.accent))]), Line::raw("")];
                let sel = (*sel).min(cmds.len().saturating_sub(1));
                let room = inner.height.saturating_sub(2) as usize;
                let start = sel.saturating_sub(room.saturating_sub(1));
                for (i, c) in cmds.iter().enumerate().skip(start).take(room) {
                    let st = if i == sel { Style::new().bg(t.primary).fg(t.fg) } else { Style::new() };
                    let mark = match c.action.danger {
                        Danger::Destructive => Span::styled("⚠ ", Style::new().fg(t.error)),
                        Danger::Caution => Span::styled("! ", Style::new().fg(t.warning)),
                        Danger::Safe => Span::raw("  "),
                    };
                    let sub = c.subtitle.split(' ').map(|w| if w.starts_with('/') { crate::panels::files::tilde(std::path::Path::new(w)) } else { w.to_string() }).collect::<Vec<_>>().join(" ");
                    lines.push(Line::from(vec![mark, Span::styled(c.title.clone(), st.add_modifier(Modifier::BOLD)), Span::styled(format!("  {sub}"), dim)]));
                }
                if cmds.is_empty() {
                    lines.push(Line::styled("  no matching commands", dim));
                }
                Paragraph::new(lines).render(inner, f.buffer_mut());
            }
            Modal::Confirm { action, gate, input, agent } => {
                let target = self.target_label(action);
                let caution = action.danger != Danger::Destructive;
                // An agent's request is magenta in every theme, so it cannot
                // pass for the owner's own confirm.
                let colour = if agent.is_some() { crate::ui::theme::rgb(0xff5fd2) } else if caution { t.warning } else { t.error };
                let r = Self::centred(area, 72, if agent.is_some() { 16 } else { 11 });
                f.render_widget(Clear, r);
                let block = Block::default().borders(Borders::ALL).border_type(ratatui::widgets::BorderType::Thick).border_style(Style::new().fg(colour)).style(Style::new().bg(t.surface));
                let inner = block.inner(r).inner(ratatui::layout::Margin::new(2, 1));
                f.render_widget(block, r);
                let heading = match (agent, caution) {
                    (Some(_), _) => format!("AGENT REQUEST · {}", action.danger.name()),
                    (None, true) => "CONFIRM".into(),
                    (None, false) => "⚠  DESTRUCTIVE ACTION".into(),
                };
                let mut lines = vec![
                    Line::styled(heading, Style::new().fg(colour).add_modifier(Modifier::BOLD)),
                    Line::raw(""),
                    Line::styled(action.title.clone(), bold),
                    Line::styled(format!("Target: {target}"), bold),
                ];
                if let Some(w) = agent {
                    lines.push(Line::from(vec![Span::styled("$ ", Style::new().fg(colour)), Span::raw(action.argv.join(" "))]));
                    let left = self.cfg.agent_timeout.saturating_sub(w.since.elapsed().as_secs());
                    lines.push(Line::styled(format!("An agent asked for this through hud mcp. It lapses in {left} s."), dim));
                }
                lines.push(Line::raw(""));
                match gate {
                    Gate::Type(phrase) => {
                        lines.push(Line::from(vec![Span::styled("Type ", dim), Span::styled(phrase.clone(), bold), Span::styled(" and press enter. This cannot be undone.", dim)]));
                        lines.push(Line::from(vec![Span::styled("› ", Style::new().fg(colour)), Span::raw(input.clone()), Span::styled("▏", Style::new().fg(colour))]));
                    }
                    _ if agent.is_some() => lines.push(Line::from(vec![Span::styled("Press ", dim), Span::styled("Y", bold), Span::styled(" (shift+y) to approve, ", dim), Span::styled("esc", bold), Span::styled(" to deny", dim)])),
                    _ => lines.push(Line::from(vec![Span::styled("Press ", dim), Span::styled("y", bold), Span::styled(" to confirm, ", dim), Span::styled("esc", bold), Span::styled(" to cancel", dim)])),
                }
                Paragraph::new(lines).wrap(Wrap { trim: false }).render(inner, f.buffer_mut());
            }
            Modal::Unlock { action, input, .. } => {
                let r = Self::centred(area, 66, 16);
                f.render_widget(Clear, r);
                let block = Block::default().borders(Borders::ALL).border_type(ratatui::widgets::BorderType::Thick).border_style(Style::new().fg(t.warning)).style(Style::new().bg(t.surface));
                let inner = block.inner(r).inner(ratatui::layout::Margin::new(2, 1));
                f.render_widget(block, r);
                let lines = vec![
                    Line::styled("OBSERVE MODE · UNKNOWN MACHINE", Style::new().fg(t.warning).add_modifier(Modifier::BOLD)),
                    Line::raw(""),
                    Line::styled("hud has not been unlocked on this computer, so it has run nothing here. Unlocking lets actions run, each behind its usual confirmation, and every one is logged to the stick.", dim),
                    Line::raw(""),
                    Line::styled(format!("Requested: {}", action.title), bold),
                    Line::from(vec![Span::styled("Type this machine's name, ", dim), Span::styled(self.machine.clone(), bold), Span::styled(", to unlock it. esc stays in observe mode.", dim)]),
                    Line::from(vec![Span::styled("› ", Style::new().fg(t.warning)), Span::raw(input.clone()), Span::styled("▏", Style::new().fg(t.warning))]),
                ];
                Paragraph::new(lines).wrap(Wrap { trim: false }).render(inner, f.buffer_mut());
            }
        }
    }

    fn draw_boot(&mut self, f: &mut Frame, area: Rect, t: &Theme) {
        let r = Self::centred(area, 64, 26);
        let n = self.boot.as_ref().map_or(0, |b| b.lines.len()) as u16;
        let [sp, _, title, _, log] = Layout::vertical([Constraint::Length(12), Constraint::Length(1), Constraint::Length(1), Constraint::Length(1), Constraint::Length(n)]).areas(r);
        let sw = Self::centred(sp, 28, 12);
        self.sphere.render(sw, f.buffer_mut());
        Paragraph::new(Line::styled("H U D  ·  CONTROL", Style::new().fg(t.accent).add_modifier(Modifier::BOLD))).alignment(Alignment::Center).render(title, f.buffer_mut());
        let b = self.boot.as_ref().unwrap();
        let lines: Vec<Line> = b
            .lines
            .iter()
            .take(b.shown)
            .map(|(label, resolve, detail, ok)| {
                let dots = ".".repeat(34usize.saturating_sub(label.len()));
                Line::from(vec![
                    Span::styled(format!("{label} {dots} "), Style::new().fg(t.dim)),
                    Span::styled(resolve.clone(), Style::new().fg(if *ok { t.success } else { t.warning }).add_modifier(Modifier::BOLD)),
                    Span::styled(format!("  {detail}"), Style::new().fg(t.dim)),
                ])
            })
            .collect();
        Paragraph::new(lines).render(log, f.buffer_mut());
    }
}
