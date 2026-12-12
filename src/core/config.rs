//! Settings: `config.toml`, `apps.yaml` and `projects.yaml` in the config
//! folder (`HUD_CONFIG_DIR`, else ~/.config/hud). Same files and keys as the
//! Python hud.

use std::path::PathBuf;

use serde_yaml::Value as Yaml;

use crate::core::catalog::CATALOGS;
use crate::core::portable;

#[derive(Clone, Debug)]
pub struct HostConfig {
    pub alias: String,
    pub allow_power: bool,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub project_roots: Vec<PathBuf>,
    pub theme: String,
    pub sphere_fps: u32,
    /// Electric blue in every theme; "theme" follows the theme's accent.
    pub sphere_color: String,
    pub skip_boot: bool,
    /// Absent apps are hidden by default so the ~100-entry catalogue does
    /// not bury the tools you have.
    pub show_absent: bool,
    pub catalogs: Vec<String>,
    pub hosts: Vec<HostConfig>,
    pub apps: Vec<Yaml>,
    pub projects: Vec<Yaml>,
    /// `[agent] approval = "all"`: every agent action waits for the owner,
    /// SAFE ones too. The default asks only for CAUTION and DESTRUCTIVE.
    pub agent_approve_all: bool,
    /// Seconds an agent request waits in the hud window before it lapses.
    pub agent_timeout: u64,
    /// `[general] name`: the machine name the top bar shows, when the
    /// hostname is not one to put on screen. Observe mode's unlock still
    /// asks for the real one.
    pub display_name: Option<String>,
    /// `[machines] tailscale = false` leaves Tailscale peers off the list.
    pub tailscale: bool,
    /// `[jobs] notify = false`: no desktop notification when a job ends
    /// (hud still says so on screen).
    pub jobs_notify: bool,
    /// `[vitals] processes = "apps"`: list only the processes of apps hud
    /// knows, so a shared screen shows nothing else that is running.
    pub processes_apps_only: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            project_roots: vec![portable::home()],
            theme: "lattice".into(),
            sphere_fps: 20,
            sphere_color: "#1f8fff".into(),
            skip_boot: false,
            show_absent: false,
            catalogs: vec!["*".into()],
            agent_approve_all: false,
            agent_timeout: 120,
            display_name: None,
            tailscale: true,
            jobs_notify: true,
            processes_apps_only: false,
            hosts: vec![],
            apps: vec![],
            projects: vec![],
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Some(stick) = portable::active() {
        return stick.config();
    }
    match std::env::var_os("HUD_CONFIG_DIR") {
        Some(d) => PathBuf::from(d),
        None => portable::home().join(".config").join("hud"),
    }
}

fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~") {
        Some(rest) => portable::home().join(rest.trim_start_matches('/')),
        None => PathBuf::from(p),
    }
}

pub(crate) fn yaml_list(text: &str) -> Vec<Yaml> {
    match serde_yaml::from_str::<Yaml>(text) {
        Ok(Yaml::Sequence(items)) => items,
        _ => vec![],
    }
}

impl Config {
    pub fn load() -> Config {
        let mut cfg = Config::default();
        let dir = config_dir();

        if let Ok(text) = std::fs::read_to_string(dir.join("config.toml")) {
            if let Ok(doc) = text.parse::<toml::Table>() {
                if let Some(g) = doc.get("general").and_then(|v| v.as_table()) {
                    if let Some(v) = g.get("name").and_then(|v| v.as_str()).filter(|v| !v.trim().is_empty()) {
                        cfg.display_name = Some(v.trim().to_string());
                    }
                    if let Some(v) = g.get("theme").and_then(|v| v.as_str()) {
                        cfg.theme = v.into();
                    }
                    if let Some(v) = g.get("sphere_fps").and_then(|v| v.as_integer()) {
                        cfg.sphere_fps = v.clamp(1, 60) as u32;
                    }
                    if let Some(v) = g.get("sphere_color").and_then(|v| v.as_str()) {
                        cfg.sphere_color = v.into();
                    }
                    if let Some(v) = g.get("skip_boot").and_then(|v| v.as_bool()) {
                        cfg.skip_boot = v;
                    }
                    if let Some(v) = g.get("show_absent").and_then(|v| v.as_bool()) {
                        cfg.show_absent = v;
                    }
                    if let Some(v) = g.get("catalogs").and_then(|v| v.as_array()) {
                        cfg.catalogs = v.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                    }
                }
                if let Some(roots) = doc.get("projects").and_then(|p| p.get("roots")).and_then(|v| v.as_array()) {
                    cfg.project_roots = roots.iter().filter_map(|r| r.as_str()).map(expand).collect();
                }
                if let Some(v) = doc.get("vitals").and_then(|v| v.as_table()) {
                    cfg.processes_apps_only = v.get("processes").and_then(|v| v.as_str()) == Some("apps");
                }
                if let Some(m) = doc.get("machines").and_then(|v| v.as_table()) {
                    cfg.tailscale = m.get("tailscale").and_then(|v| v.as_bool()).unwrap_or(true);
                }
                if let Some(j) = doc.get("jobs").and_then(|v| v.as_table()) {
                    cfg.jobs_notify = j.get("notify").and_then(|v| v.as_bool()).unwrap_or(true);
                }
                if let Some(a) = doc.get("agent").and_then(|v| v.as_table()) {
                    cfg.agent_approve_all = a.get("approval").and_then(|v| v.as_str()) == Some("all");
                    if let Some(t) = a.get("timeout").and_then(|v| v.as_integer()).filter(|t| *t > 0) {
                        cfg.agent_timeout = t as u64;
                    }
                }
                if let Some(hosts) = doc.get("hosts").and_then(|v| v.as_table()) {
                    for (alias, h) in hosts {
                        cfg.hosts.push(HostConfig {
                            alias: alias.clone(),
                            allow_power: h.get("allow_power").and_then(|v| v.as_bool()).unwrap_or(false),
                            label: h.get("label").and_then(|v| v.as_str()).unwrap_or("").into(),
                        });
                    }
                }
            }
        }

        for (name, text) in CATALOGS {
            if cfg.catalogs.iter().any(|c| c == "*" || c == name) {
                cfg.apps.extend(yaml_list(text));
            }
        }
        let user_apps = yaml_list(&std::fs::read_to_string(dir.join("apps.yaml")).unwrap_or_default());
        cfg.apps = merge_apps(std::mem::take(&mut cfg.apps), user_apps);
        cfg.projects = yaml_list(&std::fs::read_to_string(dir.join("projects.yaml")).unwrap_or_default());
        cfg
    }
}

/// User entries come first, and replace catalogue entries with the same id.
/// Order matters: the first entry to list a file type owns it.
fn merge_apps(catalogue: Vec<Yaml>, user: Vec<Yaml>) -> Vec<Yaml> {
    let id = |a: &Yaml| a.get("id").and_then(|v| v.as_str()).map(String::from);
    let user_ids: Vec<String> = user.iter().filter_map(id).collect();
    let mut out = user;
    out.extend(catalogue.into_iter().filter(|a| id(a).is_none_or(|i| !user_ids.contains(&i))));
    out
}

pub fn expand_path(p: &str) -> PathBuf {
    expand(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_apps_come_first_and_replace_same_ids() {
        let merged = merge_apps(yaml_list("- {id: kicad}\n- {id: freecad}"), yaml_list("- {id: mine}\n- {id: kicad, name: MY}"));
        let ids: Vec<&str> = merged.iter().map(|a| a["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["mine", "kicad", "freecad"]);
        assert_eq!(merged[1]["name"].as_str(), Some("MY"));
    }

    #[test]
    fn shipped_catalogue_parses() {
        let n: usize = CATALOGS.iter().map(|(_, t)| yaml_list(t).len()).sum();
        assert!(n > 80, "catalogue has {n} entries");
    }
}
