//! The screen as a person meets it: the real binary, a fake HOME with three
//! repos (alpha clean, rover dirty, wing clean), one frame as text.

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]).args(args).output().unwrap().status.success();
    assert!(ok, "git {args:?}");
}

fn home() -> tempfile::TempDir {
    let h = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(h.path().join(".config/hud")).unwrap();
    std::fs::write(h.path().join(".config/hud/config.toml"), "[projects]\nroots = [\"~\"]\n").unwrap();
    std::fs::write(h.path().join(".config/hud/apps.yaml"), "- id: probe\n  name: PROBE\n  detect: {always: true}\n").unwrap();
    for name in ["alpha", "rover", "wing"] {
        let repo = h.path().join(name);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git(&repo, &["init", "-q"]);
        for (i, msg) in ["first change", "second change", "third change"].iter().enumerate() {
            std::fs::write(repo.join(format!("src/f{i}.rs")), "").unwrap();
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-qm", msg]);
        }
    }
    std::fs::write(h.path().join("rover/notes.txt"), "dirty").unwrap();
    h
}

fn hud(home: &Path, keys: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(["--snapshot", "160x46", "--keys", keys])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home)
        .env("TERM", "xterm-256color")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn detail_shows_files_commits_and_actions_without_repeating_the_name() {
    let h = home();
    let s = hud(h.path(), "");
    assert!(s.contains("third change"), "latest commit missing:\n{s}");
    assert!(s.contains("FILES"), "{s}");
    assert!(s.contains("CODE · rust"), "{s}");
    for k in ["e engage", "c VS Code", "f Finder", "enter all"] {
        assert!(s.contains(k), "missing {k:?}:\n{s}");
    }
    // The table, the heading, the path: not a fourth time as a repo row.
    assert_eq!(s.matches("alpha").count(), 3, "{s}");
}

#[test]
fn top_bar_says_what_needs_you_and_u_jumps_there() {
    let h = home();
    let s = hud(h.path(), "");
    assert!(s.contains("1 uncommitted"), "{s}");
    assert!(!s.contains("need you"), "{s}");
    let s = hud(h.path(), "u");
    assert!(s.contains("~/rover"), "u did not select rover:\n{s}");
}

#[test]
fn apps_list_running_ones_and_one_installed_line() {
    let h = home();
    let s = hud(h.path(), "");
    assert!(s.lines().any(|l| l.contains(" installed") && l.contains("i list")), "{s}");
    assert!(!s.contains("ready"), "{s}");
    assert!(!s.contains("PROBE"), "installed apps should be folded:\n{s}");
    let s = hud(h.path(), "i");
    assert!(s.contains("PROBE"), "{s}");
    assert!(s.contains("installed"), "{s}");
}

#[test]
fn palette_puts_the_selected_project_first_and_shortens_paths() {
    let h = home();
    let s = hud(h.path(), "jj:");
    let wing = s.find("Engage wing").expect("wing in palette");
    let alpha = s.find("Engage alpha").unwrap_or(usize::MAX);
    assert!(wing < alpha, "{s}");
    assert!(s.contains("~/wing"), "{s}");
    assert!(!s.contains(&h.path().display().to_string()), "full home path shown:\n{s}");
}

#[test]
fn files_header_names_the_project() {
    let h = home();
    assert!(hud(h.path(), "2").contains("alpha · by tool"));
}

#[test]
fn only_the_focused_panel_marks_its_selection() {
    let h = home();
    let s = hud(h.path(), "i");
    let marked: Vec<&str> = s.lines().filter(|l| l.contains('▌')).collect();
    assert_eq!(marked.len(), 1, "{marked:?}");
    assert!(marked[0].contains("▌alpha") || marked[0].contains("▌ alpha"), "{marked:?}");
    // Focus the apps list: now its row is the marked one.
    let s = hud(h.path(), "i\t\t");
    let marked: Vec<&str> = s.lines().filter(|l| l.contains('▌')).collect();
    assert_eq!(marked.len(), 1, "{marked:?}");
    assert!(!marked[0].contains("▌alpha") && !marked[0].contains("▌ alpha"), "{marked:?}");
}

/// On a stick in observe mode an action is blocked and logged, so pressing
/// `f` can be checked without opening Finder.
#[test]
fn f_reveals_the_selected_project() {
    let h = home();
    let stick = tempfile::tempdir().unwrap();
    std::fs::write(stick.path().join("hud-portable.toml"), "version = 1\n").unwrap();
    std::fs::create_dir_all(stick.path().join("hud-data/config")).unwrap();
    std::fs::write(stick.path().join("hud-data/config/config.toml"), format!("[projects]\nroots = [\"{}\"]\n", h.path().display())).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(["--portable", stick.path().to_str().unwrap(), "--snapshot", "160x46", "--keys", "f\\e"])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", h.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let log = std::fs::read_to_string(stick.path().join("hud-data/audit.log")).unwrap_or_default();
    let entry: serde_json::Value = serde_json::from_str(log.lines().next().expect("f logged nothing")).unwrap();
    assert_eq!(entry["outcome"], "blocked: observe mode");
    let argv: Vec<String> = serde_json::from_value(entry["argv"].clone()).unwrap();
    assert_eq!(argv.last().unwrap(), &h.path().join("alpha").display().to_string(), "{argv:?}");
}

#[test]
fn the_top_bar_shows_a_chosen_machine_name() {
    let h = home();
    let cfg = h.path().join(".config/hud/config.toml");
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, format!("[general]\nname = \"workbench\"\n{text}")).unwrap();
    let s = hud(h.path(), "");
    let host = hostname::get().unwrap().to_string_lossy().split('.').next().unwrap().to_string();
    assert!(s.contains("workbench ·"), "{s}");
    assert!(!s.contains(&host), "the real hostname still shows:\n{s}");
}

/// hud with drives and serial ports read from a fixture rather than this
/// machine (debug builds only).
fn hud_with_drives(home: &Path, keys: &str) -> String {
    let fixture = home.join("drives.json");
    std::fs::write(
        &fixture,
        r#"{"drives":[{"name":"BACKUP","mount":"/Volumes/BACKUP","device":"/dev/disk4s1","used":12000000000,"total":64000000000,"fs":"exfat","removable":true,"boot":false,"stick":false}],
            "ports":[{"path":"/dev/cu.usbmodem1101","vid":12346,"pid":4097,"product":null,"board":"ESP32-S3","family":"esp32s3"}]}"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hud"))
        .args(["--snapshot", "160x46", "--keys", keys])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", home)
        .env("TERM", "xterm-256color")
        .env("HUD_TEST_DRIVES", &fixture)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn drives_tab_shows_drives_and_ports() {
    let h = home();
    let s = hud_with_drives(h.path(), "5");
    assert!(s.contains("5 DRIVES"), "tab title:\n{s}");
    assert!(s.contains("BACKUP"), "{s}");
    assert!(s.contains("mirror · 3 projects"), "{s}");
    assert!(s.contains("SERIAL"), "{s}");
    assert!(s.contains("ESP32-S3") && s.contains("303a:1001"), "{s}");
}

#[test]
fn drive_actions_are_in_the_palette() {
    let h = home();
    let s = hud_with_drives(h.path(), ":Mirror rover");
    assert!(s.contains("Mirror rover to BACKUP"), "{s}");
}
