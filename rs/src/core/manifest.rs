//! The stick's file manifest: a SHA-256 for every file under `bin/`, checked
//! before hud starts from a stick.
//!
//! This catches corruption and casual edits, not an attacker who can also
//! rewrite the manifest; that needs a signature with a key kept off the stick.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

pub const NAME: &str = "manifest.json";

fn digest(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            // Symlinks are hashed through, never followed as folders, so a
            // link cannot pull files from outside the stick into the check.
            match e.file_type() {
                Ok(t) if t.is_dir() => walk(&p, out),
                Ok(_) if p.is_file() => out.push(p),
                _ => {}
            }
        }
    }
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

pub fn build(root: &Path) -> std::io::Result<usize> {
    let mut files = Vec::new();
    walk(&root.join("bin"), &mut files);
    let mut map = BTreeMap::new();
    for f in &files {
        map.insert(rel(root, f), digest(f)?);
    }
    let doc = serde_json::json!({ "version": 1, "files": map });
    std::fs::write(root.join(NAME), serde_json::to_string_pretty(&doc)?)?;
    Ok(map.len())
}

/// None if every listed file matches; otherwise what is wrong. `only` limits
/// the check to one platform's folder under `bin/`.
pub fn verify(root: &Path, only: Option<&str>) -> Option<String> {
    let text = match std::fs::read_to_string(root.join(NAME)) {
        Ok(t) => t,
        Err(_) => return Some(format!("{NAME} is missing")),
    };
    let doc: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Some(format!("{NAME} is unreadable")),
    };
    let files = doc.get("files").and_then(|f| f.as_object()).cloned().unwrap_or_default();
    let selected: Vec<_> = match only {
        Some(p) => files.iter().filter(|(k, _)| k.starts_with(&format!("bin/{p}/"))).collect(),
        None => files.iter().collect(),
    };
    if let Some(p) = only {
        if selected.is_empty() {
            return Some(format!("no files for {p} in {NAME}"));
        }
    }
    for (relpath, expected) in selected {
        let path = root.join(relpath);
        if !path.is_file() {
            return Some(format!("{relpath} is missing"));
        }
        match digest(&path) {
            Ok(d) if Some(d.as_str()) == expected.as_str() => {}
            _ => return Some(format!("{relpath} does not match {NAME}")),
        }
    }
    None
}

/// Check the running program, when it lives on the stick. A development
/// build run with --portable is outside `bin/` and is not checked.
pub fn verify_running(root: &Path) -> Option<String> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let bin = root.join("bin").canonicalize().ok()?;
    let platform_dir = exe.strip_prefix(&bin).ok()?.components().next()?.as_os_str().to_string_lossy().into_owned();
    verify(root, Some(&platform_dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let exe = root.join("bin/macos-arm64/hud");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"real program").unwrap();
        std::fs::create_dir_all(root.join("bin/linux-x86_64")).unwrap();
        std::fs::write(root.join("bin/linux-x86_64/hud"), b"other").unwrap();
        build(root).unwrap();

        assert_eq!(verify(root, None), None);
        assert_eq!(verify(root, Some("macos-arm64")), None);
        assert!(verify(root, Some("windows-AMD64")).unwrap().contains("no files"));

        std::fs::write(&exe, b"changed program").unwrap();
        assert!(verify(root, Some("macos-arm64")).unwrap().contains("does not match"));
        assert_eq!(verify(root, Some("linux-x86_64")), None);

        std::fs::remove_file(&exe).unwrap();
        assert!(verify(root, None).unwrap().contains("missing"));
    }
}
