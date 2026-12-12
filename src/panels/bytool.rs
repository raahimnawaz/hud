//! A project's files grouped by the tool that uses them, from the list git
//! already keeps (tracked plus new, never ignored).

use crate::core::filetypes::FileTypes;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const MAX_FILES: usize = 5000;

#[derive(Clone, Debug, Default)]
pub struct ProjectFiles {
    pub groups: Vec<Group>,
    pub other: usize,
    pub truncated: bool,
    pub note: String,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub tool_id: String,
    pub tool_name: String,
    pub files: Vec<FileEntry>,
}

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub rel: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

pub fn scan_files(root: &Path, types: &FileTypes) -> ProjectFiles {
    let mut out = ProjectFiles::default();
    // --no-optional-locks: reading a repo must never rewrite its index.
    let listed = std::process::Command::new("git")
        .args(["--no-optional-locks", "-C"])
        .arg(root)
        .args(["ls-files", "-co", "--exclude-standard", "-z"])
        .output();
    let stdout = match listed {
        Ok(o) if o.status.success() => o.stdout,
        _ => {
            out.note = "not a git repo".into();
            return out;
        }
    };
    let mut paths: Vec<&[u8]> = stdout.split(|&b| b == 0).filter(|p| !p.is_empty()).collect();
    if paths.len() > MAX_FILES {
        out.truncated = true;
        paths.truncate(MAX_FILES);
    }
    for raw in paths {
        let rel = PathBuf::from(String::from_utf8_lossy(raw).into_owned());
        let Ok(meta) = std::fs::metadata(root.join(&rel)) else { continue };
        let Some(owner) = types.owner(&rel) else {
            out.other += 1;
            continue;
        };
        let entry = FileEntry { rel, size: meta.len(), modified: meta.modified().ok() };
        match out.groups.iter_mut().find(|g| g.tool_id == owner.tool_id && g.tool_name == owner.tool_name) {
            Some(g) => g.files.push(entry),
            None => out.groups.push(Group { tool_id: owner.tool_id, tool_name: owner.tool_name, files: vec![entry] }),
        }
    }
    for g in &mut out.groups {
        g.files.sort_by(|a, b| b.modified.cmp(&a.modified));
    }
    out.groups.sort_by(|a, b| b.files[0].modified.cmp(&a.files[0].modified));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::process::Command;
    use std::time::Duration;

    fn types() -> FileTypes {
        let apps = crate::core::catalog::CATALOGS.iter().flat_map(|(_, t)| crate::core::config::yaml_list(t)).collect::<Vec<_>>();
        FileTypes::from_apps(&apps)
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]).args(args).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    }

    fn put(dir: &Path, rel: &str, age_s: u64) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let f = File::create(&p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(age_s)).unwrap();
    }

    fn repo(files: &[(&str, u64)], commit: bool) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        git(d.path(), &["init", "-q"]);
        for (f, age) in files {
            put(d.path(), f, *age);
        }
        if commit {
            git(d.path(), &["add", "-A"]);
            git(d.path(), &["commit", "-qm", "x"]);
        }
        d
    }

    fn all(f: &ProjectFiles) -> Vec<PathBuf> {
        f.groups.iter().flat_map(|g| g.files.iter().map(|e| e.rel.clone())).collect()
    }

    #[test]
    fn groups_by_tool_newest_first() {
        let r = repo(&[("board.kicad_sch", 10), ("worlds/yard.wbt", 20), ("src/main.rs", 30), ("notes.zzz", 5)], true);
        let f = scan_files(r.path(), &types());
        let ids: Vec<_> = f.groups.iter().map(|g| g.tool_id.as_str()).collect();
        assert_eq!(ids, ["kicad", "webots", "code"]);
        assert_eq!(f.other, 1);
    }

    #[test]
    fn ignored_files_are_absent() {
        let r = repo(&[(".gitignore", 1), (".venv/a.py", 1), ("b.py", 1)], false);
        std::fs::write(r.path().join(".gitignore"), ".venv/\n").unwrap();
        let f = scan_files(r.path(), &types());
        assert!(!all(&f).iter().any(|p| p.starts_with(".venv")));
        assert!(all(&f).contains(&PathBuf::from("b.py")));
    }

    #[test]
    fn untracked_files_are_included() {
        let r = repo(&[("a.rs", 100)], true);
        put(r.path(), "new.ipynb", 1);
        let f = scan_files(r.path(), &types());
        assert_eq!(f.groups[0].tool_id, "jupyter");
    }

    #[test]
    fn awkward_names_survive() {
        let r = repo(&[("my board ü \"x\".kicad_pcb", 1)], true);
        let f = scan_files(r.path(), &types());
        assert_eq!(f.groups[0].files[0].rel, PathBuf::from("my board ü \"x\".kicad_pcb"));
    }

    #[test]
    fn not_a_repo_is_a_note() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), "a.rs", 1);
        let f = scan_files(d.path(), &types());
        assert!(f.groups.is_empty());
        assert_eq!(f.note, "not a git repo");
    }

    #[test]
    fn big_repos_are_capped() {
        let r = repo(&[], false);
        for i in 0..=MAX_FILES {
            File::create(r.path().join(format!("f{i}.rs"))).unwrap();
        }
        let f = scan_files(r.path(), &types());
        assert!(f.truncated);
        assert_eq!(f.groups.iter().map(|g| g.files.len()).sum::<usize>() + f.other, MAX_FILES);
    }
}
