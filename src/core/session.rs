//! Jobs run as tmux sessions on their target, so they outlive hud. hud keeps
//! no record of its own: tmux is the record, which is how a restarted hud
//! finds the jobs it started. Every call here is an argv for Host::run.

use std::time::Duration;

use serde_yaml::Value as Yaml;

use crate::core::host::Host;

/// A job from projects.yaml:
/// `jobs: [{name: build, run: [colcon, build], target: workstation, dir: ~/ws}]`.
/// No target means this machine; no dir means the project's root here, or
/// the login directory on a remote host.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub name: String,
    pub run: Vec<String>,
    pub target: Option<String>,
    pub dir: Option<String>,
}

pub fn jobs_from_yaml(raw: &Yaml) -> Vec<Job> {
    let Some(list) = raw.get("jobs").and_then(Yaml::as_sequence) else { return vec![] };
    list.iter()
        .filter_map(|j| {
            let name = j.get("name")?.as_str()?.to_string();
            let run: Vec<String> = j.get("run")?.as_sequence()?.iter().filter_map(|a| a.as_str().map(String::from)).collect();
            if run.is_empty() || name.is_empty() {
                return None;
            }
            let s = |k: &str| j.get(k).and_then(Yaml::as_str).map(String::from);
            Some(Job { name, run, target: s("target"), dir: s("dir") })
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    /// "local" or the host alias.
    pub target: String,
    pub name: String,
    pub project: String,
    pub job: String,
    /// Unix seconds.
    pub created: u64,
    pub attached: bool,
    pub running: bool,
    pub exit: Option<i32>,
    /// The last lines on its screen.
    pub output: Vec<String>,
    pub kind: Kind,
}

/// What keeps the job alive: tmux, or hud's own runner where there is no
/// tmux (core::runner).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tmux,
    Runner,
}

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::Tmux => "tmux",
            Kind::Runner => "runner",
        }
    }
}

/// Jobs that ended since the last look: seen running before, or started by
/// this hud (`launched`, target and name), however fast they ended. One that
/// vanished was stopped, which is not news.
pub fn finished(before: &[Session], now: &[Session], launched: &[(String, String)]) -> Vec<Session> {
    now.iter()
        .filter(|s| !s.running)
        .filter(|s| before.iter().any(|b| b.target == s.target && b.name == s.name && b.created == s.created && b.running) || launched.iter().any(|(t, n)| *t == s.target && *n == s.name))
        .cloned()
        .collect()
}

/// How far along a job says it is, from the last of its lines that says:
/// "45%", "(100 %)", "3/10". None when no line does.
pub fn progress(lines: &[String]) -> Option<u8> {
    lines.iter().rev().take(4).find_map(|l| percent(l).or_else(|| fraction(l)))
}

fn percent(l: &str) -> Option<u8> {
    let b = l.as_bytes();
    let mut found = None;
    for (i, _) in l.match_indices('%') {
        let mut j = i;
        while j > 0 && b[j - 1] == b' ' {
            j -= 1;
        }
        let end = j;
        while j > 0 && (b[j - 1].is_ascii_digit() || b[j - 1] == b'.') {
            j -= 1;
        }
        if let Ok(v) = l[j..end].parse::<f64>() {
            if (0.0..=100.0).contains(&v) {
                found = Some(v as u8);
            }
        }
    }
    found
}

fn fraction(l: &str) -> Option<u8> {
    let b = l.as_bytes();
    let mut found = None;
    for (i, _) in l.match_indices('/') {
        let (mut a, mut z) = (i, i + 1);
        while a > 0 && b[a - 1].is_ascii_digit() {
            a -= 1;
        }
        while z < b.len() && b[z].is_ascii_digit() {
            z += 1;
        }
        // A date or a path ("2026/12/12", "src/1/2") is not progress.
        let wrapped = (a > 0 && b[a - 1] == b'/') || (z < b.len() && b[z] == b'/');
        if let (Ok(n), Ok(m)) = (l[a..i].parse::<u64>(), l[i + 1..z].parse::<u64>()) {
            if !wrapped && m > 0 && n <= m {
                found = Some((n * 100 / m) as u8);
            }
        }
    }
    found
}

pub const PREFIX: &str = "hud-";
const LINES: usize = 12;

/// tmux turns '.', ':' and anything outside ASCII into '_' in session names,
/// so hud does it first and knows the name it will get back.
/// A short hash of the raw names keeps two jobs that sanitize alike apart
/// ("a-b"/"c" and "a"/"b-c"). FNV-1a: stable across builds and machines.
pub fn session_name(project: &str, job: &str) -> String {
    let clean = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect::<String>();
    let mut h: u32 = 0x811c9dc5;
    for b in project.bytes().chain([0]).chain(job.bytes()) {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    format!("{PREFIX}{}-{}-{:04x}", clean(project), clean(job), h & 0xffff)
}

/// `=name:`: exactly this session (no prefix match), its active pane.
fn pane(name: &str) -> String {
    format!("={name}:")
}

/// tmux reads an argument ending in ';' as the end of a command.
fn literal(a: &str) -> String {
    match a.strip_suffix(';') {
        Some(head) => format!("{head}\\;"),
        None => a.to_string(),
    }
}

/// One tmux call: a detached session in `dir` that keeps its pane, and so
/// its output and exit status, after the job ends; labelled with its project
/// and job; then the job itself, run directly rather than through a shell
/// (tmux does that when given more than one argument). A session already
/// running under the name makes new-session fail, and tmux stops there.
pub fn start_argv(project: &str, job: &Job, dir: Option<&str>) -> Vec<String> {
    let name = session_name(project, &job.name);
    let p = pane(&name);
    let mut v: Vec<String> = vec!["tmux".into(), "new-session".into(), "-d".into(), "-s".into(), name.clone()];
    if let Some(d) = dir {
        // -c is expanded as a tmux format: '#' must be doubled.
        v.extend(["-c".into(), d.replace('#', "##")]);
    }
    v.extend(["-x", "200", "-y", "50"].map(String::from));
    for (k, val) in [("remain-on-exit", "on"), ("@hud_project", project), ("@hud_job", job.name.as_str())] {
        v.extend([";".into(), "set-option".into(), "-t".into(), p.clone(), k.into(), literal(val)]);
    }
    v.extend([";".into(), "respawn-pane".into(), "-k".into(), "-t".into(), p, "--".into()]);
    // tmux falls back to $HOME when -c names a missing folder, and would
    // run the job there: the job's shell changes folder itself, or fails.
    if let Some(d) = dir {
        v.extend(["sh", "-c", r#"cd -- "$1" || exit 1; shift; exec "$@""#, "hud-job"].map(String::from));
        v.push(literal(d));
    }
    v.extend(job.run.iter().map(|a| literal(a)));
    v
}

/// Start again over a finished job's session, which still holds its name.
/// If the session is gone, kill-session fails and tmux runs nothing more.
/// Start again over a finished job. The list it was offered from can be
/// stale, so the session is cleared only if its job is still over: a
/// running one makes new-session fail ("duplicate session") and is left
/// alone.
pub fn restart_of(start: &[String], name: &str) -> Vec<String> {
    let mut v: Vec<String> = vec!["tmux".into(), "if-shell".into(), "-F".into(), "-t".into(), pane(name), "#{pane_dead}".into(), format!("kill-session -t ={name}"), ";".into()];
    v.extend(start.iter().skip(1).cloned());
    v
}

/// Where a job runs: its dir, or the project root here. On a remote host
/// `~/x` is taken from the login directory, where ssh starts.
pub fn job_dir(job: &Job, root: &std::path::Path) -> Option<String> {
    match (&job.target, job.dir.as_deref()) {
        (None, Some(d)) => Some(crate::core::config::expand_path(d).to_string_lossy().into_owned()),
        (None, None) => Some(root.to_string_lossy().into_owned()),
        (Some(_), None | Some("~") | Some("~/")) => None,
        (Some(_), Some(d)) => Some(d.strip_prefix("~/").unwrap_or(d).to_string()),
    }
}

/// tmux 3.8 prints a tab in a format as '_', so the fields are split by a
/// printable separator that no session name can hold.
const SEP: &str = "|~|";
const FORMAT: &str = "#{session_name}|~|#{@hud_project}|~|#{@hud_job}|~|#{session_created}|~|#{session_attached}|~|#{pane_dead}|~|#{pane_dead_status}";

/// Sessions hud started: the name and the project label both say so.
pub fn parse_list(target: &str, stdout: &str) -> Vec<Session> {
    stdout
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(SEP).collect();
            if f.len() < 7 || !f[0].starts_with(PREFIX) || f[1].is_empty() {
                return None;
            }
            let dead = f[5] == "1";
            Some(Session {
                target: target.into(),
                name: f[0].into(),
                project: f[1].into(),
                job: f[2].into(),
                created: f[3].parse().unwrap_or(0),
                attached: f[4] != "0" && !f[4].is_empty(),
                running: !dead,
                exit: if dead { f[6].parse().ok() } else { None },
                output: vec![],
                kind: Kind::Tmux,
            })
        })
        .collect()
}

/// The screen's last lines, without tmux's own "Pane is dead" footer.
pub fn parse_capture(stdout: &str) -> Vec<String> {
    let mut lines: Vec<String> = stdout.lines().map(|l| l.trim_end().to_string()).filter(|l| !l.starts_with("Pane is dead")).collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let skip = lines.len().saturating_sub(LINES);
    lines.split_off(skip)
}

/// Every hud session on one host. No tmux server is no sessions, not an
/// error; listing never starts a server.
/// `capture` reads each session's last lines too: one more tmux call each.
pub fn list(host: &Host, target: &str, capture: bool) -> Result<Vec<Session>, String> {
    let argv: Vec<String> = ["tmux", "list-sessions", "-F", FORMAT].map(String::from).to_vec();
    let r = host.run(&argv, Duration::from_secs(8));
    if r.code != 0 {
        let e = r.stderr.trim();
        if e.contains("no server running") || e.contains("error connecting") {
            return Ok(vec![]);
        }
        if r.code == 127 {
            return Err("tmux is not on the PATH that ssh gives (on a Mac, Homebrew's /opt/homebrew/bin is not on it)".into());
        }
        return Err(e.lines().last().unwrap_or("tmux failed").to_string());
    }
    let mut out = parse_list(target, &r.stdout);
    for s in out.iter_mut().take(if capture { 16 } else { 0 }) {
        let c = host.run(&["tmux".into(), "capture-pane".into(), "-p".into(), "-J".into(), "-t".into(), pane(&s.name), "-S".into(), format!("-{LINES}")], Duration::from_secs(5));
        if c.code == 0 {
            s.output = parse_capture(&c.stdout);
        }
    }
    Ok(out)
}

pub fn stop_argv(name: &str) -> Vec<String> {
    vec!["tmux".into(), "kill-session".into(), "-t".into(), format!("={name}")]
}

pub fn detach_argv(name: &str) -> Vec<String> {
    vec!["tmux".into(), "detach-client".into(), "-s".into(), format!("={name}")]
}

/// `here`: attaching on this machine, where hud may itself run inside tmux.
/// tmux refuses to nest, and the server hud listed is the one $TMUX or
/// $TMUX_TMPDIR names, which a fresh terminal may not inherit.
pub fn attach_argv(name: &str, here: bool) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    if here {
        v.extend(["env", "-u", "TMUX"].map(String::from));
    }
    v.push("tmux".into());
    if here {
        if let Some(sock) = local_socket() {
            v.extend(["-S".into(), sock]);
        }
    }
    v.extend(["attach-session".into(), "-t".into(), format!("={name}")]);
    v
}

/// The tmux server a local `tmux` call reaches when not the default.
pub fn local_socket() -> Option<String> {
    if let Some(t) = std::env::var_os("TMUX") {
        return t.to_string_lossy().split(',').next().filter(|s| !s.is_empty()).map(String::from);
    }
    let dir = std::env::var_os("TMUX_TMPDIR")?;
    #[cfg(unix)]
    let uid = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let uid = 0;
    Some(std::path::Path::new(&dir).join(format!("tmux-{uid}")).join("default").to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(run: &[&str]) -> Job {
        Job { name: "build".into(), run: run.iter().map(|s| s.to_string()).collect(), target: None, dir: None }
    }

    fn sess(name: &str, created: u64, running: bool, exit: Option<i32>) -> Session {
        Session { target: "local".into(), name: name.into(), project: "demo".into(), job: name.into(), created, attached: false, running, exit, output: vec![], kind: Kind::Tmux }
    }

    #[test]
    fn a_job_seen_running_then_ended_is_finished_once() {
        let before = vec![sess("a", 1, true, None), sess("b", 1, true, None), sess("c", 1, false, Some(0))];
        let after = vec![sess("a", 1, false, Some(0)), sess("c", 1, false, Some(0)), sess("d", 5, false, Some(1))];
        let done = finished(&before, &after, &[]);
        // a ended; b vanished (stopped) is not news; c was already over; d
        // was never seen running.
        assert_eq!(done.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["a"]);
        // A job this hud started counts as seen running, however fast it ended.
        let done = finished(&[], &after, &[("local".into(), "d".into())]);
        assert_eq!(done.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["d"]);
    }

    #[test]
    fn progress_comes_from_the_last_line_that_shows_it() {
        let p = |l: &[&str]| progress(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&["copied 3/10 files"]), Some(30));
        assert_eq!(p(&["[#####     ]  45%"]), Some(45));
        assert_eq!(p(&["12.5% done", "writing"]), Some(12));
        assert_eq!(p(&["stage 1/4", "stage 2/4"]), Some(50));
        assert_eq!(p(&["Writing at 0x00010000... (100 %)"]), Some(100));
        assert_eq!(p(&["no numbers here"]), None);
        assert_eq!(p(&["built 2026/12/12"]), None, "not a fraction of a whole");
        assert_eq!(p(&["250% faster"]), None);
    }

    /// Real tmux on a private socket, killed on drop; None where tmux is
    /// missing.
    struct Tmux {
        bin: String,
        dir: tempfile::TempDir,
    }

    impl Tmux {
        fn new() -> Option<Tmux> {
            Some(Tmux { bin: crate::panels::systems::which("tmux")?, dir: tempfile::Builder::new().prefix("hu").tempdir_in("/tmp").unwrap() })
        }
        fn run(&self, argv: &[String]) -> std::process::Output {
            std::process::Command::new(&self.bin).args(&argv[1..]).env_remove("TMUX").env("TMUX_TMPDIR", self.dir.path()).output().unwrap()
        }
    }

    impl Drop for Tmux {
        fn drop(&mut self) {
            self.run(&["tmux".into(), "kill-server".into()]);
        }
    }

    fn pane_pid(t: &Tmux, name: &str) -> String {
        let o = t.run(&["tmux", "display-message", "-p", "-t", &pane(name), "#{pane_pid}"].map(String::from));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    #[test]
    fn a_restart_never_kills_a_running_job() {
        let Some(t) = Tmux::new() else { return };
        let run = |a: &[String]| t.run(a);
        let job = Job { name: "j".into(), run: vec!["sleep".into(), "30".into()], target: None, dir: None };
        let start = start_argv("p", &job, None);
        let name = session_name("p", "j");
        assert!(run(&start).status.success());
        let pid = pane_pid(&t, &name);
        // A Restart offered from a list made while the job was finished.
        run(&restart_of(&start, &name));
        assert_eq!(pane_pid(&t, &name), pid, "the running job was replaced");
    }

    #[test]
    fn a_restart_replaces_a_finished_job() {
        let Some(t) = Tmux::new() else { return };
        let run = |a: &[String]| t.run(a);
        let job = Job { name: "j".into(), run: vec!["true".into()], target: None, dir: None };
        let start = start_argv("p", &job, None);
        let name = session_name("p", "j");
        assert!(run(&start).status.success());
        std::thread::sleep(std::time::Duration::from_millis(300));
        let old = String::from_utf8_lossy(&run(&["tmux", "display-message", "-p", "-t", &pane(&name), "#{pane_dead}"].map(String::from)).stdout).trim().to_string();
        assert_eq!(old, "1");
        let job2 = Job { run: vec!["sleep".into(), "30".into()], ..job };
        let o = run(&restart_of(&start_argv("p", &job2, None), &name));
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let dead = String::from_utf8_lossy(&run(&["tmux", "display-message", "-p", "-t", &pane(&name), "#{pane_dead}"].map(String::from)).stdout).trim().to_string();
        assert_eq!(dead, "0");
    }

    #[test]
    fn names_are_what_tmux_keeps_and_never_collide() {
        let n = session_name("rover-nav", "build");
        assert!(n.starts_with("hud-rover-nav-build-") && n.is_ascii(), "{n}");
        assert_eq!(n, session_name("rover-nav", "build"), "stable");
        assert!(session_name("wing.cfd", "mesh: fine").chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        // Sanitized alike, still apart.
        assert_ne!(session_name("a-b", "c"), session_name("a", "b-c"));
        assert_ne!(session_name("a.b", "c"), session_name("a_b", "c"));
    }

    #[test]
    fn a_job_argument_that_looks_like_a_flag_reaches_the_job() {
        let v = start_argv("demo", &job(&["-x", "y"]), None);
        let at = v.iter().position(|a| a == "respawn-pane").unwrap();
        assert_eq!(&v[at + 4..], &["--", "-x", "y"]);
    }

    #[test]
    fn a_hash_in_the_folder_name_is_not_a_tmux_format() {
        let v = start_argv("demo", &job(&["make"]), Some("/w/#{x}##"));
        let at = v.iter().position(|a| a == "-c").unwrap();
        assert_eq!(v[at + 1], "/w/##{x}####");
    }

    #[test]
    fn restarting_clears_the_session_only_if_its_job_is_over() {
        let n = session_name("demo", "build");
        let v = restart_of(&start_argv("demo", &job(&["make"]), None), &n);
        assert_eq!(&v[..8], &["tmux".to_string(), "if-shell".into(), "-F".into(), "-t".into(), format!("={n}:"), "#{pane_dead}".into(), format!("kill-session -t ={n}"), ";".into()]);
        assert_eq!(v[8], "new-session");
    }

    #[test]
    fn attaching_here_ignores_the_tmux_hud_runs_in() {
        let v = attach_argv("hud-x", true);
        assert_eq!(&v[..3], &["env", "-u", "TMUX"]);
        assert_eq!(attach_argv("hud-x", false)[0], "tmux");
    }

    #[test]
    fn the_job_runs_after_the_labels_and_semicolons_stay_its_own() {
        let v = start_argv("demo", &job(&["sh", "-c", "make;"]), Some("/w"));
        let at = v.iter().position(|a| a == "respawn-pane").unwrap();
        let n = session_name("demo", "build");
        // The folder is changed into by the job's own shell, which fails
        // rather than run elsewhere; tmux's -c is only a start.
        assert_eq!(&v[at..at + 5], &["respawn-pane".to_string(), "-k".into(), "-t".into(), format!("={n}:"), "--".into()]);
        assert_eq!(&v[at + 5..at + 9], &["sh", "-c", r#"cd -- "$1" || exit 1; shift; exec "$@""#, "hud-job"]);
        assert_eq!(&v[at + 9..], &["/w".to_string(), "sh".into(), "-c".into(), "make\\;".into()]);
        assert_eq!(&v[..7], &["tmux".to_string(), "new-session".into(), "-d".into(), "-s".into(), n.clone(), "-c".into(), "/w".into()]);
        assert!(v.windows(2).any(|w| w == ["remain-on-exit", "on"]));
        assert!(v.windows(2).any(|w| w == ["@hud_project", "demo"]));
    }

    #[test]
    fn remote_dirs_start_from_the_login_directory() {
        let mut j = job(&["make"]);
        j.target = Some("ws".into());
        assert_eq!(job_dir(&j, "/local".as_ref()), None);
        j.dir = Some("~/ros2_ws".into());
        assert_eq!(job_dir(&j, "/local".as_ref()).as_deref(), Some("ros2_ws"));
        j.dir = Some("/srv/x".into());
        assert_eq!(job_dir(&j, "/local".as_ref()).as_deref(), Some("/srv/x"));
        j.target = None;
        j.dir = None;
        assert_eq!(job_dir(&j, "/local".as_ref()).as_deref(), Some("/local"));
    }

    #[test]
    fn only_sessions_hud_started_are_listed() {
        let out = ["hud-demo-build|~|demo|~|build|~|1700000000|~|0|~|0|~|", "mine|~||~||~|1700000001|~|1|~|0|~|", "hud-x|~||~||~|1|~|0|~|0|~|", "hud-demo-quick|~|demo|~|quick|~|1700000002|~|1|~|1|~|3"].join("\n");
        let s = parse_list("local", &out);
        assert_eq!(s.len(), 2);
        assert!(s[0].running && s[0].exit.is_none() && !s[0].attached);
        assert!(!s[1].running && s[1].attached);
        assert_eq!(s[1].exit, Some(3));
    }

    #[test]
    fn a_capture_drops_the_dead_footer_and_trailing_blanks() {
        assert_eq!(parse_capture("a\nb\n\nPane is dead (status 3, now)\n\n\n"), vec!["a", "b"]);
    }

    #[test]
    fn jobs_need_a_name_and_something_to_run() {
        let y: Yaml = serde_yaml::from_str("jobs:\n  - {name: build, run: [make], target: ws, dir: ~/w}\n  - {name: empty, run: []}\n  - {run: [x]}\n").unwrap();
        assert_eq!(jobs_from_yaml(&y), vec![Job { name: "build".into(), run: vec!["make".into()], target: Some("ws".into()), dir: Some("~/w".into()) }]);
    }
}
