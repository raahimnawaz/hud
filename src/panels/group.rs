//! Fold extra checkouts of one repo into a single project: worktrees share
//! the main repo's `.git` folder, second clones share the `origin` URL. Only
//! files are read, no git subprocess, so discovery stays fast.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct Group {
    pub main: PathBuf,
    pub others: Vec<PathBuf>,
}

pub fn common_dir(repo: &Path) -> Option<PathBuf> {
    let dot = repo.join(".git");
    if dot.is_dir() {
        return dot.canonicalize().ok();
    }
    let line = std::fs::read_to_string(&dot).ok()?;
    let gitdir = line.trim().strip_prefix("gitdir:")?.trim();
    let gitdir = if Path::new(gitdir).is_absolute() { PathBuf::from(gitdir) } else { repo.join(gitdir) };
    match std::fs::read_to_string(gitdir.join("commondir")) {
        Ok(rel) => {
            let rel = rel.trim();
            let c = if Path::new(rel).is_absolute() { PathBuf::from(rel) } else { gitdir.join(rel) };
            c.canonicalize().ok()
        }
        Err(_) => gitdir.canonicalize().ok(),
    }
}

pub fn origin_url(git_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(git_dir.join("config")).ok()?;
    let mut in_origin = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_origin = t.replace(' ', "") == "[remote\"origin\"]";
            continue;
        }
        if in_origin {
            if let Some(v) = t.strip_prefix("url") {
                if let Some(v) = v.trim_start().strip_prefix('=') {
                    return Some(normalise_url(v.trim()));
                }
            }
        }
    }
    None
}

/// https, ssh and scp-style forms of one repo compare equal.
pub fn normalise_url(url: &str) -> String {
    let mut u = url.trim().to_lowercase();
    if let Some(i) = u.find("://") {
        u = u[i + 3..].to_string();
    }
    if let Some(at) = u.find('@') {
        if !u[..at].contains('/') {
            u = u[at + 1..].to_string();
        }
    }
    if let Some(colon) = u.find(':') {
        if !u[..colon].contains('/') {
            u.replace_range(colon..colon + 1, "/");
        }
    }
    let u = u.trim_end_matches('/');
    u.strip_suffix(".git").unwrap_or(u).to_string()
}

fn name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn group_checkouts(repos: &[PathBuf]) -> Vec<Group> {
    let mut by_common: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    let mut order: Vec<PathBuf> = vec![];
    for r in repos {
        let key = common_dir(r).unwrap_or_else(|| r.clone());
        if !by_common.contains_key(&key) {
            order.push(key.clone());
        }
        by_common.entry(key).or_default().push(r.clone());
    }

    // The main checkout owns the .git folder; otherwise the shortest name.
    let mut units: Vec<(Option<String>, PathBuf, Vec<PathBuf>)> = vec![];
    for key in order {
        let members = by_common.remove(&key).unwrap_or_default();
        let main = members
            .iter()
            .find(|m| m.join(".git").is_dir())
            .cloned()
            .unwrap_or_else(|| {
                let mut m = members.clone();
                m.sort_by_key(|p| (name(p).len(), name(p)));
                m[0].clone()
            });
        let others = members.into_iter().filter(|m| *m != main).collect();
        units.push((origin_url(&key), main, others));
    }

    // Then merge separate clones of one remote; the main is the clone whose
    // folder name matches the repo name, then the shortest.
    let mut groups = vec![];
    let mut by_url: Vec<(String, Vec<(PathBuf, Vec<PathBuf>)>)> = vec![];
    for (url, main, others) in units {
        match url {
            None => groups.push(Group { main, others }),
            Some(u) => match by_url.iter_mut().find(|(k, _)| *k == u) {
                Some((_, v)) => v.push((main, others)),
                None => by_url.push((u, vec![(main, others)])),
            },
        }
    }
    for (url, mut clones) in by_url {
        let repo_name = url.rsplit('/').next().unwrap_or("").to_string();
        clones.sort_by_key(|(m, _)| (name(m).to_lowercase() != repo_name, name(m).len(), name(m)));
        let mut it = clones.into_iter();
        let (main, mut others) = it.next().unwrap();
        for (m, o) in it {
            others.push(m);
            others.extend(o);
        }
        groups.push(Group { main, others });
    }

    let pos = |p: &PathBuf| repos.iter().position(|r| r == p).unwrap_or(usize::MAX);
    for g in &mut groups {
        g.others.sort_by_key(|p| name(p));
    }
    groups.sort_by_key(|g| pos(&g.main));
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env("HOME", dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn checkouts_fold_into_the_main_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path();
        let main = t.join("rig");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["remote", "add", "origin", "git@github.com:someone/rig.git"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&main, &["worktree", "add", "-q", "-b", "aero", t.join("rig-aero").to_str().unwrap()]);
        git(&main, &["worktree", "add", "-q", "-b", "fixes", t.join("rig-fixes").to_str().unwrap()]);
        git(t, &["clone", "-q", main.to_str().unwrap(), t.join("rig-old").to_str().unwrap()]);
        git(&t.join("rig-old"), &["remote", "set-url", "origin", "https://github.com/someone/rig"]);
        let other = t.join("other");
        std::fs::create_dir(&other).unwrap();
        git(&other, &["init", "-q"]);

        let mut repos: Vec<PathBuf> =
            std::fs::read_dir(t).unwrap().flatten().map(|e| e.path()).filter(|p| p.join(".git").exists()).collect();
        repos.sort();
        let groups = group_checkouts(&repos);
        let mut got: Vec<(String, Vec<String>)> =
            groups.iter().map(|g| (name(&g.main), g.others.iter().map(|o| name(o)).collect())).collect();
        got.sort();
        assert_eq!(
            got,
            vec![("other".into(), vec![]), ("rig".into(), vec!["rig-aero".into(), "rig-fixes".into(), "rig-old".into()])]
        );
    }

    #[test]
    fn url_forms_compare_equal() {
        let forms = [
            "git@github.com:Someone/rig.git",
            "https://github.com/someone/rig",
            "https://github.com/someone/rig.git/",
            "ssh://git@github.com/someone/rig.git",
        ];
        let set: std::collections::HashSet<_> = forms.iter().map(|u| normalise_url(u)).collect();
        assert_eq!(set.len(), 1, "{set:?}");
    }
}
