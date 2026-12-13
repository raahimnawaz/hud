//! The headless commands an agent calls from a shell: the real binary, a
//! fake HOME with two git repos, JSON on stdout.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]).args(args).output().unwrap().status.success();
    assert!(ok);
}

const SCH: &str = r#"(kicad_sch (version 20231120)
  (lib_symbols (symbol "Device:R"))
  (symbol (lib_id "Device:R") (property "Reference" "R1") (property "Value" "10k") (property "Footprint" "Resistor_SMD:R_0603"))
  (symbol (lib_id "Device:R") (property "Reference" "R2") (property "Value" "10k") (property "Footprint" "Resistor_SMD:R_0603"))
  (symbol (lib_id "Device:C") (property "Reference" "C1") (property "Value" "100n") (property "Footprint" ""))
)"#;

/// `rover` (KiCad + Rust, one uncommitted file) and `rover-nav` (a prefix
/// clash with `rover`), plus `wing` with nothing special.
fn home() -> tempfile::TempDir {
    let h = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(h.path().join(".config/hud")).unwrap();
    std::fs::write(h.path().join(".config/hud/config.toml"), "[projects]\nroots = [\"~\"]\n").unwrap();
    for name in ["rover", "rover-nav", "wing"] {
        let repo = h.path().join(name);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/main.rs"), "").unwrap();
        if name == "rover" {
            std::fs::write(repo.join("board.kicad_sch"), SCH).unwrap();
        }
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "x"]);
    }
    std::fs::write(h.path().join("rover/notes.txt"), "dirty").unwrap();
    h
}

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home)
        .output()
        .unwrap()
}

fn json(home: &Path, args: &[&str]) -> Value {
    let out = run(home, args);
    assert!(out.status.success(), "{:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)));
    assert_eq!(v["schema"], 1, "{v}");
    assert_eq!(v["hud"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["mode"], "normal");
    v
}

fn project<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["projects"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap_or_else(|| panic!("no {id} in {v}"))
}

#[test]
fn status_lists_projects_with_state() {
    let h = home();
    let v = json(h.path(), &["status", "--json"]);
    let rover = project(&v, "rover");
    assert_eq!(rover["root"], h.path().join("rover").display().to_string());
    assert_eq!(rover["state"], "dirty");
    assert_eq!(rover["dirty"], 1);
    assert_eq!(rover["branch"], "main");
    assert!(rover["tags"].as_array().unwrap().iter().any(|t| t == "pcb×1"), "{rover}");
    assert_eq!(rover["repos"][0]["branch"], "main");
    assert_eq!(rover["repos"][0]["changes"], serde_json::json!([{ "path": "notes.txt", "state": "untracked", "staged": false }]));
    assert_eq!(project(&v, "wing")["state"], "clean");
    assert_eq!(project(&v, "wing")["repos"][0]["changes"], serde_json::json!([]));
}

#[test]
fn status_dirty_keeps_only_projects_with_uncommitted_files() {
    let h = home();
    let v = json(h.path(), &["status", "dirty", "--json"]);
    let ids: Vec<&str> = v["projects"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["rover"]);
    let out = run(h.path(), &["status", "clean", "--json"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn status_dirty_counts_a_dirty_checkout_of_a_clean_project() {
    let h = home();
    git(&h.path().join("wing"), &["worktree", "add", "-q", "-b", "side", "../wing-side"]);
    std::fs::write(h.path().join("wing-side/draft.txt"), "x").unwrap();
    let v = json(h.path(), &["status", "dirty", "--json"]);
    let wing = project(&v, "wing");
    assert_eq!(wing["dirty"], 0, "the main repo stays clean: {wing}");
    assert_eq!(wing["checkouts"][0]["changes"][0]["path"], "draft.txt");
}

#[test]
fn files_are_grouped_by_tool_with_relative_paths() {
    let h = home();
    let v = json(h.path(), &["files", "rover", "--json"]);
    assert_eq!(v["project"]["id"], "rover");
    let groups = v["groups"].as_array().unwrap();
    let kicad = groups.iter().find(|g| g["tool_id"] == "kicad").expect("kicad group");
    assert_eq!(kicad["files"][0]["path"], "board.kicad_sch");
    assert!(kicad["files"][0]["size"].as_u64().unwrap() > 0);
    assert!(kicad["files"][0]["modified"].as_u64().is_some());
    assert!(kicad["files"][0]["modified_age_s"].as_u64().unwrap() < 3600, "{kicad}");
    assert_eq!(kicad["count"], 1);
    assert!(kicad["installed"].is_boolean());
    let code = groups.iter().find(|g| g["tool_id"] == "code").expect("code group");
    assert_eq!(code["files"][0]["path"], "src/main.rs");
    assert_eq!(v["other"][0]["path"], "notes.txt");
    assert_eq!(v["other_count"], v["other"].as_array().unwrap().len());
    assert_eq!(v["truncated"], false);
}

#[test]
fn bom_is_read_from_the_schematic() {
    let h = home();
    let v = json(h.path(), &["bom", "rover", "--json"]);
    assert_eq!(v["schematic"], "board.kicad_sch");
    assert_eq!(v["total"], 3);
    assert_eq!(v["lines"][0]["value"], "10k");
    assert_eq!(v["lines"][0]["quantity"], 2);
    assert_eq!(v["lines"][0]["references"], serde_json::json!(["R1", "R2"]));
    assert_eq!(v["unfootprinted"], serde_json::json!(["C1"]));
    assert_eq!(v["ready"], false);
}

#[test]
fn a_project_without_a_schematic_has_no_bom() {
    let h = home();
    let v = json(h.path(), &["bom", "wing", "--json"]);
    assert_eq!(v["schematic"], Value::Null);
    assert_eq!(v["lines"], serde_json::json!([]));
}

#[test]
fn names_match_exactly_then_by_unique_prefix() {
    let h = home();
    // "rover" is exact even though "rover-nav" shares the prefix.
    assert_eq!(json(h.path(), &["files", "rover", "--json"])["project"]["id"], "rover");
    assert_eq!(json(h.path(), &["files", "rover-n", "--json"])["project"]["id"], "rover-nav");
    assert_eq!(json(h.path(), &["files", "WI", "--json"])["project"]["id"], "wing");
}

#[test]
fn ambiguous_and_unknown_names_exit_2_with_candidates() {
    let h = home();
    let out = run(h.path(), &["files", "ro", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("rover") && err.contains("rover-nav"), "{err}");
    assert!(out.stdout.is_empty());
    let out = run(h.path(), &["bom", "nope", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("wing"));
    let out = run(h.path(), &["files", "--json"]);
    assert_eq!(out.status.code(), Some(2), "a missing name is a usage error");
}

#[test]
fn apps_lists_known_tools() {
    let h = home();
    let v = json(h.path(), &["apps", "--json"]);
    let apps = v["apps"].as_array().unwrap();
    assert!(!apps.is_empty());
    for a in apps {
        assert!(["running", "installed"].contains(&a["status"].as_str().unwrap()), "{a}");
        assert!(a["id"].is_string() && a["name"].is_string());
    }
    assert!(v["known"].as_u64().unwrap() >= apps.len() as u64);
}

#[test]
fn machines_reads_ssh_config() {
    let h = home();
    std::fs::create_dir_all(h.path().join(".ssh")).unwrap();
    std::fs::write(h.path().join(".ssh/config"), "Host rig\n  HostName 127.0.0.1\n  Port 1\n").unwrap();
    let v = json(h.path(), &["machines", "--json"]);
    let rig = v["machines"].as_array().unwrap().iter().find(|m| m["name"] == "rig").expect("rig");
    assert_eq!(rig["host"], "127.0.0.1");
    assert_eq!(rig["port"], 1);
    assert_eq!(rig["source"], "ssh");
    assert_eq!(rig["online"], false);
}

#[test]
fn actions_carry_id_danger_and_target() {
    let h = home();
    let v = json(h.path(), &["actions", "--json"]);
    let all = v["actions"].as_array().unwrap();
    let ids: Vec<&str> = all.iter().map(|a| a["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"projects.engage.wing"), "{ids:?}");
    assert!(ids.iter().any(|i| i.starts_with("power.")), "{ids:?}");
    let shut = all.iter().find(|a| a["id"].as_str().unwrap().starts_with("power.Shut down")).unwrap();
    assert_eq!(shut["danger"], "DESTRUCTIVE");
    assert!(shut.get("argv").is_none(), "argv names paths outside the projects");
    assert_eq!(shut["target"], "local");

    let v = json(h.path(), &["actions", "rover", "--json"]);
    let ids: Vec<&str> = v["actions"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"projects.engage.rover"), "{ids:?}");
    assert!(!ids.iter().any(|i| i.contains("wing") || i.contains("rover-nav") || i.starts_with("power.")), "{ids:?}");
}

#[test]
fn unknown_commands_are_refused_and_help_lists_them() {
    let h = home();
    let out = run(h.path(), &["frobnicate", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let help = String::from_utf8(run(h.path(), &["--help"]).stdout).unwrap();
    for c in ["status", "files", "bom", "apps", "machines", "actions"] {
        assert!(help.contains(&format!("hud {c}")), "{help}");
    }
}

/// A stick on a machine it has never been unlocked on: the commands report
/// observe mode, run no probes, write nothing to the host and log nothing.
#[test]
fn observe_mode_is_reported_and_writes_nothing() {
    let h = home();
    let stick = tempfile::tempdir().unwrap();
    std::fs::write(stick.path().join("hud-portable.toml"), "version = 1\n").unwrap();
    std::fs::create_dir_all(stick.path().join("hud-data/config")).unwrap();
    std::fs::write(stick.path().join("hud-data/config/config.toml"), format!("[projects]\nroots = [\"{}\"]\n", h.path().display())).unwrap();
    std::fs::write(
        stick.path().join("hud-data/config/apps.yaml"),
        "- id: probe\n  name: PROBE\n  detect: {always: true}\n  inspect:\n    - {label: echo, exec: [echo, hi]}\n",
    )
    .unwrap();
    let before = listing(h.path());
    let s = stick.path().to_str().unwrap();
    for cmd in [&["status"][..], &["files", "rover"], &["bom", "rover"], &["apps", "probe"], &["machines"], &["actions"]] {
        let mut args = vec!["--portable", s];
        args.extend(cmd);
        args.push("--json");
        let out = run(h.path(), &args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["mode"], "observe", "{args:?}");
        if cmd[0] == "apps" {
            let probe = &v["apps"][0];
            assert_eq!(probe["id"], "probe");
            assert_eq!(probe["probes"][0]["note"], "paused in observe mode", "{v}");
        }
    }
    assert_eq!(listing(h.path()), before, "a headless command wrote to the host");
    assert!(!stick.path().join("hud-data/audit.log").exists());
    assert!(!stick.path().join("hud-data/known-machines.json").exists());
}

#[test]
fn an_apps_probe_runs_when_named() {
    let h = home();
    std::fs::write(
        h.path().join(".config/hud/apps.yaml"),
        "- id: probe\n  name: PROBE\n  detect: {always: true}\n  inspect:\n    - {label: echo, exec: [echo, hi]}\n",
    )
    .unwrap();
    let v = json(h.path(), &["apps", "probe", "--json"]);
    assert_eq!(v["apps"].as_array().unwrap().len(), 1);
    assert_eq!(v["apps"][0]["probes"][0]["rows"], serde_json::json!(["hi"]));
    // Without a name no probe runs: a burst of CLIs is too slow for one call.
    let v = json(h.path(), &["apps", "--json"]);
    let probe = v["apps"].as_array().unwrap().iter().find(|a| a["id"] == "probe").unwrap();
    assert!(probe.get("probes").is_none(), "{probe}");
}

/// Every path under `root` with its size and mtime, sorted.
fn listing(root: &Path) -> String {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let m = e.metadata().unwrap();
            out.push(format!("{} {} {:?}", e.path().display(), m.len(), m.modified().ok()));
            if m.is_dir() && e.file_name() != ".git" {
                stack.push(e.path());
            }
        }
    }
    out.sort();
    out.join("\n")
}

/// Every absolute path in the output is inside a project root: app install
/// paths and system binaries stay out of what an agent reads.
#[test]
fn no_path_outside_the_project_roots_is_printed() {
    let h = home();
    let root = h.path().display().to_string();
    for cmd in [&["status"][..], &["files", "rover"], &["bom", "rover"], &["apps"], &["actions"], &["actions", "rover"]] {
        let mut args = cmd.to_vec();
        args.push("--json");
        let v = json(h.path(), &args);
        let mut bad = vec![];
        walk(&v, &mut |s| {
            if s.starts_with('/') && !s.starts_with(&root) {
                bad.push(s.to_string());
            }
        });
        assert!(bad.is_empty(), "{args:?} printed {bad:?}");
    }
}

fn walk(v: &Value, f: &mut dyn FnMut(&str)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter().for_each(|x| walk(x, f)),
        Value::Object(o) => o.values().for_each(|x| walk(x, f)),
        _ => {}
    }
}

#[test]
fn documents_start_with_the_schema() {
    let h = home();
    let out = run(h.path(), &["machines", "--json"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.trim_start().trim_start_matches('{').trim_start().starts_with("\"schema\": 1"), "{text}");
}

#[test]
fn paths_inside_a_project_are_relative() {
    let h = home();
    let v = json(h.path(), &["status", "--json"]);
    assert_eq!(project(&v, "rover")["repos"][0]["path"], ".");
}

#[test]
fn json_without_a_command_is_a_usage_error_not_the_tui() {
    let h = home();
    let out = run(h.path(), &["--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("hud status"));
}

#[test]
fn a_valued_flag_missing_its_value_does_not_eat_the_next_flag() {
    let h = home();
    // As on main: --snapshot takes its default size and --keys still applies.
    let out = run(h.path(), &["--snapshot", "--keys", "2"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn project_names_match_case_insensitively_before_prefixes() {
    let h = home();
    assert_eq!(json(h.path(), &["files", "ROVER", "--json"])["project"]["id"], "rover");
    let out = run(h.path(), &["files", "", "--json"]);
    assert_eq!(out.status.code(), Some(2), "an empty name must not match by prefix");
}

#[test]
fn apps_are_named_like_projects_and_unknown_ones_exit_2() {
    let h = home();
    std::fs::write(
        h.path().join(".config/hud/apps.yaml"),
        "- id: probe\n  name: PROBE TOOL\n  detect: {always: true}\n  inspect:\n    - {label: echo, exec: [echo, hi]}\n",
    )
    .unwrap();
    assert_eq!(json(h.path(), &["apps", "PRO", "--json"])["apps"][0]["id"], "probe");
    assert_eq!(json(h.path(), &["apps", "PROBE TOOL", "--json"])["apps"][0]["id"], "probe");
    let out = run(h.path(), &["apps", "zzz", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("probe"));
}

#[test]
fn no_value_is_null_not_an_empty_string() {
    let h = home();
    let v = json(h.path(), &["status", "--json"]);
    assert_eq!(project(&v, "rover")["branches"][0]["upstream"], Value::Null);
}

#[test]
fn status_of_one_project_scans_only_it() {
    let h = home();
    let v = json(h.path(), &["status", "ROVER", "--json"]);
    let ids: Vec<&str> = v["projects"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["rover"]);
    let out = run(h.path(), &["status", "zzz", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no project matches"));
}

#[test]
fn ahead_and_behind_are_null_without_an_upstream() {
    let h = home();
    let r = &json(h.path(), &["status", "wing", "--json"])["projects"][0]["repos"][0];
    assert_eq!(r["upstream"], Value::Null, "{r}");
    assert_eq!(r["ahead"], Value::Null, "0 would read as in step: {r}");
    assert_eq!(r["behind"], Value::Null);
    assert_eq!(r["last_fetch_at"], Value::Null, "never fetched: {r}");
}

#[test]
fn a_tracking_branch_reports_its_upstream_counts_and_last_fetch() {
    let h = home();
    let wing = h.path().join("wing");
    let remote = h.path().join("remote.git");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare"]);
    git(&wing, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&wing, &["push", "-q", "-u", "origin", "main"]);
    git(&wing, &["commit", "-q", "--allow-empty", "-m", "local only"]);
    git(&wing, &["fetch", "-q"]);
    let p = &json(h.path(), &["status", "wing", "--json"])["projects"][0];
    let r = &p["repos"][0];
    assert_eq!(r["upstream"], "origin/main", "{r}");
    assert_eq!(r["ahead"], 1);
    assert_eq!(r["behind"], 0);
    assert!(r["last_fetch_age_s"].as_u64().unwrap() < 3600, "{r}");
    assert_eq!(p["branches"][0]["upstream"], "origin/main", "the name, not the track status: {p}");
    assert_eq!(p["branches"][0]["track"], "[ahead 1]");
    assert_eq!(p["recent_commits"][0]["subject"], "local only", "{p}");
    assert_eq!(p["recent_commits"][1]["subject"], "x");
}

#[test]
fn times_come_as_iso_too() {
    let h = home();
    let iso = |v: &Value| {
        let s = v.as_str().unwrap_or_else(|| panic!("not a string: {v}"));
        chrono::DateTime::parse_from_rfc3339(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    };
    let p = &json(h.path(), &["status", "rover", "--json"])["projects"][0];
    let commit = iso(&p["repos"][0]["last_commit_at"]);
    assert!((chrono::Local::now().fixed_offset() - commit).num_seconds().abs() < 3600, "{commit}");
    iso(&p["branches"][0]["last_commit_at"]);
    iso(&p["recent_commits"][0]["at"]);
    let f = json(h.path(), &["files", "rover", "--json"]);
    let file = &f["groups"][0]["files"][0];
    assert_eq!(iso(&file["modified_at"]).timestamp(), file["modified"].as_i64().unwrap(), "{file}");
}

fn with_drives(home: &Path, args: &[&str]) -> Value {
    let fixture = home.join("drives.json");
    std::fs::write(
        &fixture,
        r#"{"drives":[{"name":"BACKUP","mount":"/Volumes/BACKUP","device":"/dev/disk4s1","used":1,"total":2,"fs":"exfat","removable":true,"boot":false,"stick":false}],"ports":[{"path":"/dev/cu.usbmodem1101","vid":12346,"pid":4097,"product":null,"board":"ESP32-S3","family":"esp32s3"}]}"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home)
        .env("HUD_TEST_DRIVES", &fixture)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn drives_json_lists_fixture_drives_and_hides_erase_from_actions() {
    let h = home();
    let v = with_drives(h.path(), &["drives", "--json"]);
    assert_eq!(v["schema"], 1);
    assert_eq!(v["drives"][0]["name"], "BACKUP", "{v}");
    assert_eq!(v["ports"][0]["board"], "ESP32-S3");
    let offers: Vec<&str> = v["offers"].as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap()).collect();
    assert!(offers.contains(&"drives.mirror.rover.BACKUP"), "{offers:?}");
    assert!(!offers.iter().any(|i| i.starts_with("drives.erase.")), "{offers:?}");
    let a = with_drives(h.path(), &["actions", "--json"]);
    let ids: Vec<&str> = a["actions"].as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"drives.eject.BACKUP"), "{ids:?}");
    assert!(!ids.iter().any(|i| i.starts_with("drives.erase.")), "{ids:?}");
}
