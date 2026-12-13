//! drives.yaml: what hud offers for a drive, by its volume name. Rules only
//! offer; the owner chooses, under the usual gates.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_yaml::Value as Yaml;

use crate::core::action::{Action, Command, Danger};
use crate::core::drives::{eject_argv, erase_argv, Drive};
use crate::core::platform::Platform;
use crate::core::session::{self, Job};
use crate::core::{config::expand_path, runner};
use crate::panels::projects::format_age;

#[derive(Clone, Debug, PartialEq)]
pub enum Sources {
    /// Every project hud knows.
    Projects,
    Paths(Vec<PathBuf>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Newest {
    pub ext: Vec<String>,
    pub from: Sources,
    /// The title's verb: Copy, or Flash for a board.
    pub verb: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub pattern: String,
    pub mirror: Option<Sources>,
    pub newest: Option<Newest>,
}

#[derive(Debug, PartialEq)]
pub enum Pick {
    None,
    Tie(usize),
}

fn sources(v: Option<&Yaml>) -> Option<Sources> {
    match v? {
        Yaml::String(s) if s == "projects" => Some(Sources::Projects),
        Yaml::Sequence(items) => Some(Sources::Paths(items.iter().filter_map(Yaml::as_str).map(expand_path).collect())),
        _ => None,
    }
}

/// Rules from drives.yaml entries; an entry without `match` is skipped.
pub fn parse(items: &[Yaml]) -> Vec<Rule> {
    items
        .iter()
        .filter_map(|i| {
            let pattern = i.get("match")?.as_str()?.to_string();
            let newest = i.get("newest").and_then(|n| {
                Some(Newest {
                    ext: n.get("ext")?.as_sequence()?.iter().filter_map(Yaml::as_str).map(|e| e.trim_start_matches('.').to_lowercase()).collect(),
                    from: sources(n.get("from"))?,
                    verb: n.get("verb").and_then(Yaml::as_str).unwrap_or("Copy").to_string(),
                })
            });
            Some(Rule { pattern, mirror: sources(i.get("mirror")), newest })
        })
        .collect()
}

/// The rules hud ships with.
const DEFAULTS: &str = include_str!("../../catalog/drives.yaml");

/// The owner's drives.yaml entries first, then each shipped rule whose
/// `match` the owner has not given (case ignored).
pub fn merged(user: &[Yaml]) -> Vec<Rule> {
    let mut out = parse(user);
    let theirs: Vec<String> = out.iter().map(|r| r.pattern.to_lowercase()).collect();
    out.extend(parse(&crate::core::config::yaml_list(DEFAULTS)).into_iter().filter(|r| !theirs.contains(&r.pattern.to_lowercase())));
    out
}

/// The rules in effect: config_dir()/drives.yaml over the shipped ones.
pub fn load() -> Vec<Rule> {
    let text = std::fs::read_to_string(crate::core::config::config_dir().join("drives.yaml")).unwrap_or_default();
    merged(&crate::core::config::yaml_list(&text))
}

/// The rule for a volume name: an exact match (case ignored) before a
/// trailing-* prefix match.
pub fn rule_for<'a>(name: &str, rules: &'a [Rule]) -> Option<&'a Rule> {
    let n = name.to_lowercase();
    rules.iter().find(|r| r.pattern.to_lowercase() == n).or_else(|| {
        rules.iter().find(|r| r.pattern.strip_suffix('*').is_some_and(|p| n.starts_with(&p.to_lowercase())))
    })
}

/// The newest of `files` with one of `ext`; a tie for newest is not guessed.
pub fn newest(files: &[(PathBuf, SystemTime)], ext: &[String]) -> Result<PathBuf, Pick> {
    let hits: Vec<&(PathBuf, SystemTime)> = files
        .iter()
        .filter(|(p, _)| p.extension().is_some_and(|e| ext.iter().any(|x| e.to_string_lossy().eq_ignore_ascii_case(x))))
        .collect();
    let Some(top) = hits.iter().map(|(_, t)| *t).max() else { return Err(Pick::None) };
    let at_top: Vec<_> = hits.iter().filter(|(_, t)| *t == top).collect();
    match at_top.as_slice() {
        [one] => Ok(one.0.clone()),
        many => Err(Pick::Tie(many.len())),
    }
}

/// Folders never searched: history and environments, never build output.
const SKIP: [&str; 5] = [".git", "node_modules", ".venv", "venv", "__pycache__"];
/// A search stops after this many entries, so a huge tree can't stall hud.
const MAX_SEEN: usize = 20_000;

/// Files under `root` with their modified time. Git-ignored files count:
/// that is where builds put their .uf2 and .bin.
pub fn files_under(root: &Path) -> Vec<(PathBuf, SystemTime)> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MAX_SEEN {
                return out;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !SKIP.iter().any(|s| e.file_name() == *s) {
                    stack.push(e.path());
                }
            } else if ft.is_file() {
                if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                    out.push((e.path(), t));
                }
            }
        }
    }
    out
}

/// A palette entry that runs `run` as a hud job named `job`.
pub fn job_command(id: String, title: String, subtitle: String, job: &str, run: Vec<String>, tags: Vec<String>) -> Command {
    let name = session::session_name("drives", job);
    let argv = if runner::in_use() {
        runner::start_argv(&name, "drives", job, ".", &run)
    } else {
        session::start_argv("drives", &Job { name: job.into(), run, target: None, dir: None }, None)
    };
    Command { id, title: title.clone(), subtitle, action: Action::from_vec(title, argv, Danger::Caution), tags }
}

fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Everything hud offers for `drives`: each rule's mirror and newest-file
/// commands, then eject and erase; and a note for each rule that matched
/// and could not offer, such as a tie. `projects` are (id, root); `exe`
/// is this hud. The boot volume and the stick get nothing.
pub fn offers(drives: &[Drive], rules: &[Rule], projects: &[(String, PathBuf)], exe: &Path) -> (Vec<Command>, Vec<(String, String)>) {
    let (mut cmds, mut notes) = (vec![], vec![]);
    let hud = path(exe);
    let platform = Platform::local();
    for d in drives.iter().filter(|d| !d.boot && !d.stick) {
        let vol = &d.name;
        let tags = |extra: &[&str]| -> Vec<String> { ["drive", vol.as_str()].iter().chain(extra).map(|s| s.to_string()).collect() };
        let named = |from: &Sources| -> Vec<(String, PathBuf)> {
            match from {
                Sources::Projects => projects.to_vec(),
                Sources::Paths(ps) => ps.iter().map(|p| (p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), p.clone())).collect(),
            }
        };
        if let Some(rule) = rule_for(vol, rules) {
            if let Some(from) = &rule.mirror {
                for (name, root) in named(from) {
                    let dest = d.mount.join(&name);
                    cmds.push(job_command(
                        format!("drives.mirror.{name}.{vol}"),
                        format!("Mirror {name} to {vol}"),
                        format!("{} → {} · never deletes on {vol}", path(&root), path(&dest)),
                        &format!("mirror-{name}-{vol}"),
                        vec![hud.clone(), "drive".into(), "mirror".into(), path(&root), path(&dest)],
                        tags(&["mirror", &name]),
                    ));
                }
            }
            if let Some(n) = &rule.newest {
                for (name, root) in named(&n.from) {
                    let dot_ext = n.ext.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join("/");
                    match newest(&files_under(&root), &n.ext) {
                        Ok(file) => {
                            let fname = file.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                            let age = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).map(|d| d.as_secs());
                            let title = format!("{} {fname} ({name}, {} ago) to {vol}", n.verb, format_age(age));
                            // A job: a slow card must never be cut off mid-file.
                            cmds.push(job_command(
                                format!("drives.copy.{name}.{vol}"),
                                title,
                                format!("{} → {}", path(&file), path(&d.mount)),
                                &format!("copy-{name}-{vol}"),
                                vec![hud.clone(), "drive".into(), "copy".into(), path(&file), path(&d.mount)],
                                tags(&["copy", &name]),
                            ));
                        }
                        Err(Pick::Tie(k)) => notes.push((vol.clone(), format!("{k} files tie for newest {dot_ext} in {name}"))),
                        Err(Pick::None) => {}
                    }
                }
            }
        }
        if eject_argv(platform, d).is_some() {
            cmds.push(job_command(
                format!("drives.eject.{vol}"),
                format!("Eject {vol}"),
                format!("{} · waits for copies to it to finish", path(&d.mount)),
                &format!("eject-{vol}"),
                vec![hud.clone(), "drive".into(), "eject".into(), path(&d.mount)],
                tags(&["eject"]),
            ));
        }
        if erase_argv(platform, d).is_some() {
            // A job too: erase may wait for a copy, then must run to the end.
            let mut c = job_command(
                format!("drives.erase.{vol}"),
                format!("Erase {vol}"),
                format!("{} · {} · everything on it is lost · type {vol} to confirm", path(&d.mount), d.fs),
                &format!("erase-{vol}"),
                vec![hud.clone(), "drive".into(), "erase".into(), path(&d.mount)],
                tags(&["erase", crate::agent::OWNER_ONLY]),
            );
            c.action.danger = Danger::Destructive;
            c.action.phrase = Some(vol.clone());
            cmds.push(c);
        }
    }
    (cmds, notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn rules(y: &str) -> Vec<Rule> {
        parse(&crate::core::config::yaml_list(y))
    }

    fn drive(name: &str) -> Drive {
        Drive {
            name: name.into(),
            mount: PathBuf::from(format!("/Volumes/{name}")),
            device: String::new(),
            used: 0,
            total: 1,
            fs: "exfat".into(),
            removable: true,
            boot: false,
            stick: false,
        }
    }

    fn touch(p: &Path, age_s: u64) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
        let t = SystemTime::now() - Duration::from_secs(age_s);
        std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn names_match_ignoring_case_and_prefix() {
        let r = rules("- {match: MY BACKUP, mirror: projects}\n- {match: PRINTER*, newest: {ext: [gcode], from: projects}}\n");
        assert_eq!(rule_for("My Backup", &r).unwrap().pattern, "MY BACKUP");
        assert_eq!(rule_for("printer_sd", &r).unwrap().pattern, "PRINTER*");
        assert!(rule_for("PRINT", &r).is_none());
    }

    #[test]
    fn exact_beats_prefix() {
        let r = rules("- {match: RPI*, mirror: projects}\n- {match: RPI-RP2, newest: {ext: [uf2], from: projects, verb: Flash}}\n");
        assert_eq!(rule_for("RPI-RP2", &r).unwrap().pattern, "RPI-RP2");
    }

    #[test]
    fn newest_picks_one_or_says_why_not() {
        let t = SystemTime::now();
        let older = t - Duration::from_secs(60);
        let files = vec![(PathBuf::from("a.UF2"), older), (PathBuf::from("b.uf2"), t), (PathBuf::from("c.bin"), t)];
        assert_eq!(newest(&files, &["uf2".into()]), Ok(PathBuf::from("b.uf2")));
        let tie = vec![(PathBuf::from("a.uf2"), t), (PathBuf::from("b.uf2"), t)];
        assert_eq!(newest(&tie, &["uf2".into()]), Err(Pick::Tie(2)));
        assert_eq!(newest(&files, &["gcode".into()]), Err(Pick::None));
    }

    #[test]
    fn a_tie_offers_nothing_and_says_so() {
        let h = tempfile::tempdir().unwrap();
        let root = h.path().join("pico-fw");
        std::fs::create_dir_all(root.join("build")).unwrap();
        let t = SystemTime::now();
        for f in ["build/a.uf2", "build/b.uf2"] {
            std::fs::write(root.join(f), "x").unwrap();
            std::fs::File::options().write(true).open(root.join(f)).unwrap().set_modified(t).unwrap();
        }
        let r = rules("- {match: RPI-RP2, newest: {ext: [uf2], from: projects, verb: Flash}}\n");
        let (cmds, notes) = offers(&[drive("RPI-RP2")], &r, &[("pico-fw".into(), root)], Path::new("/bin/hud"));
        assert!(!cmds.iter().any(|c| c.id.starts_with("drives.copy.")), "{:?}", cmds.iter().map(|c| &c.id).collect::<Vec<_>>());
        assert_eq!(notes, [("RPI-RP2".to_string(), "2 files tie for newest .uf2 in pico-fw".to_string())]);
    }

    #[test]
    fn newest_offers_one_command_per_project_with_a_match() {
        let h = tempfile::tempdir().unwrap();
        let (a, b) = (h.path().join("blink"), h.path().join("notes"));
        touch(&a.join("build/old.uf2"), 7200);
        touch(&a.join("build/blink.uf2"), 60);
        touch(&b.join("README.md"), 60);
        let r = rules("- {match: RPI-RP2, newest: {ext: [uf2], from: projects, verb: Flash}}\n");
        let (cmds, notes) = offers(&[drive("RPI-RP2")], &r, &[("blink".into(), a.clone()), ("notes".into(), b)], Path::new("/bin/hud"));
        let flash: Vec<_> = cmds.iter().filter(|c| c.id.starts_with("drives.copy.")).collect();
        assert_eq!(flash.len(), 1);
        assert_eq!(flash[0].id, "drives.copy.blink.RPI-RP2");
        assert!(flash[0].title.starts_with("Flash blink.uf2 (blink, "), "{}", flash[0].title);
        let argv = flash[0].action.argv.join(" ");
        assert!(argv.contains(&format!("/bin/hud drive copy {} /Volumes/RPI-RP2", a.join("build/blink.uf2").display())), "{argv}");
        assert!(is_job(&flash[0].action.argv), "a copy runs as a job, never under the 20 s inline limit: {argv}");
        assert_eq!(flash[0].action.danger, Danger::Caution);
        assert!(notes.is_empty(), "a project with no match is not a note: {notes:?}");
    }

    #[test]
    fn mirror_is_a_job_per_project_into_its_own_folder() {
        let r = rules("- {match: BACKUP, mirror: projects}\n");
        let (cmds, _) = offers(&[drive("BACKUP")], &r, &[("rover".into(), PathBuf::from("/p/rover"))], Path::new("/bin/hud"));
        let m = cmds.iter().find(|c| c.id == "drives.mirror.rover.BACKUP").unwrap();
        assert_eq!(m.title, "Mirror rover to BACKUP");
        assert_eq!(m.action.danger, Danger::Caution);
        let argv = m.action.argv.join(" ");
        assert!(argv.contains("/bin/hud drive mirror /p/rover /Volumes/BACKUP/rover"), "{argv}");
    }

    fn is_job(argv: &[String]) -> bool {
        argv.first().is_some_and(|a| a == "tmux") || argv.iter().any(|a| a == "__runner")
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn erase_is_owner_only_and_typed_by_name() {
        let (cmds, _) = offers(&[drive("BACKUP")], &[], &[], Path::new("/bin/hud"));
        let e = cmds.iter().find(|c| c.id == "drives.erase.BACKUP").unwrap();
        assert_eq!(e.action.danger, Danger::Destructive);
        assert_eq!(e.action.phrase.as_deref(), Some("BACKUP"));
        assert!(e.tags.iter().any(|t| t == crate::agent::OWNER_ONLY));
        assert!(is_job(&e.action.argv), "erase runs as a job: {:?}", e.action.argv);
        assert!(e.action.argv.join(" ").contains("/bin/hud drive erase /Volumes/BACKUP"));
        assert!(cmds.iter().any(|c| c.id == "drives.eject.BACKUP"), "eject needs no rule");
    }

    #[test]
    fn a_name_with_spaces_stays_one_argument() {
        let r = rules("- {match: MY BACKUP, mirror: projects}\n");
        let (cmds, _) = offers(&[drive("My Backup")], &r, &[("rover".into(), PathBuf::from("/p/rover"))], Path::new("/bin/hud"));
        let m = cmds.iter().find(|c| c.id == "drives.mirror.rover.My Backup").unwrap();
        assert!(m.action.argv.iter().any(|a| a == "/Volumes/My Backup/rover"), "{:?}", m.action.argv);
        let e = cmds.iter().find(|c| c.id == "drives.eject.My Backup").unwrap();
        assert!(e.action.argv.iter().any(|a| a == "/Volumes/My Backup"));
    }

    #[test]
    fn user_rules_replace_defaults_by_match() {
        let r = merged(&crate::core::config::yaml_list("- {match: backup, mirror: [~/cad]}\n- {match: CARD, newest: {ext: [gcode], from: projects}}\n"));
        let backup: Vec<_> = r.iter().filter(|r| r.pattern.eq_ignore_ascii_case("backup")).collect();
        assert_eq!(backup.len(), 1, "{r:?}");
        assert!(matches!(&backup[0].mirror, Some(Sources::Paths(p)) if p[0].ends_with("cad")));
        assert!(r.iter().any(|r| r.pattern == "RPI-RP2"), "defaults not overridden stay");
        assert_eq!(r[0].pattern, "backup", "the owner's come first");
    }

    #[test]
    fn boot_and_stick_get_nothing() {
        let stick = Drive { stick: true, ..drive("HUD") };
        let r = rules("- {match: HUD, mirror: projects}\n");
        let (cmds, _) = offers(&[stick], &r, &[("rover".into(), PathBuf::from("/p/rover"))], Path::new("/bin/hud"));
        assert!(cmds.is_empty(), "{:?}", cmds.iter().map(|c| &c.id).collect::<Vec<_>>());
    }
}
