//! What a project root can do, read off disk, so every git repo is a usable
//! project with no configuration. Scans are bounded.

use std::path::{Path, PathBuf};

const MAX_HITS: usize = 12;

#[derive(Clone, Debug, Default)]
pub struct Caps {
    pub compose: Option<PathBuf>,
    pub ros_overlay: Option<PathBuf>,
    pub venv: Option<PathBuf>,
    pub cmake: bool,
    pub sim_worlds: Vec<PathBuf>,
    pub kicad_projects: Vec<PathBuf>,
    pub schematics: Vec<PathBuf>,
    pub boards: Vec<PathBuf>,
    pub notebooks: usize,
}

impl Caps {
    pub fn tags(&self) -> Vec<String> {
        let mut out = vec![];
        if self.ros_overlay.is_some() {
            out.push("ros2".into());
        }
        if self.compose.is_some() {
            out.push("compose".into());
        }
        if self.venv.is_some() {
            out.push("venv".into());
        }
        if self.cmake {
            out.push("cmake".into());
        }
        if !self.sim_worlds.is_empty() {
            out.push(format!("sim×{}", self.sim_worlds.len()));
        }
        let pcb = self.schematics.len().max(self.kicad_projects.len());
        if pcb > 0 {
            out.push(format!("pcb×{pcb}"));
        }
        if self.notebooks > 0 {
            out.push(format!("nb×{}", self.notebooks));
        }
        out
    }
}

/// Files directly in `dir` with extension `ext`, sorted, at most MAX_HITS.
fn with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut hits: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == ext) && p.is_file())
        .take(MAX_HITS)
        .collect();
    hits.sort();
    hits
}

/// `*.ext` at the root, else `*/*.ext` one level down.
fn shallow(root: &Path, ext: &str) -> Vec<PathBuf> {
    let top = with_ext(root, ext);
    if !top.is_empty() {
        return top;
    }
    let mut out = vec![];
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .collect();
    dirs.sort();
    for d in dirs {
        out.extend(with_ext(&d, ext));
        if out.len() >= MAX_HITS {
            out.truncate(MAX_HITS);
            break;
        }
    }
    out.sort();
    out
}

pub fn detect(root: &Path) -> Caps {
    let mut c = Caps::default();
    if !root.is_dir() {
        return c;
    }
    c.compose = ["docker-compose.yml", "docker-compose.yaml", "compose.yml", "compose.yaml"]
        .iter()
        .map(|n| root.join(n))
        .find(|p| p.is_file());
    let overlay = root.join("install").join("setup.bash");
    if overlay.is_file() {
        c.ros_overlay = Some(overlay);
    }
    c.venv = [".venv", "venv", "env"].iter().map(|n| root.join(n)).find(|p| p.join("bin").join("activate").is_file());
    c.cmake = root.join("CMakeLists.txt").is_file();
    c.sim_worlds = {
        let w = with_ext(&root.join("worlds"), "wbt");
        if w.is_empty() { with_ext(root, "wbt") } else { w }
    };
    c.kicad_projects = shallow(root, "kicad_pro");
    c.schematics = shallow(root, "kicad_sch");
    c.boards = shallow(root, "kicad_pcb");
    c.notebooks = with_ext(root, "ipynb").len() + with_ext(&root.join("notebooks"), "ipynb").len();
    c
}
