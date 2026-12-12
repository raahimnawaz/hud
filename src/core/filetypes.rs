//! Which tool owns a file, by extension: catalogue entries list theirs under
//! `files:`, and source code falls back to a built-in table of languages.

use serde_yaml::Value as Yaml;
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub tool_id: String,
    pub tool_name: String,
}

#[derive(Clone, Debug, Default)]
pub struct FileTypes {
    by_ext: HashMap<String, Owner>,
}

const CODE: &[(&str, &str)] = &[
    ("rs", "rust"), ("py", "python"), ("c", "c"), ("h", "c"), ("cpp", "cpp"), ("hpp", "cpp"),
    ("cc", "cpp"), ("ts", "typescript"), ("tsx", "typescript"), ("js", "javascript"), ("go", "go"),
    ("java", "java"), ("kt", "kotlin"), ("swift", "swift"), ("m", "matlab"), ("jl", "julia"),
    ("r", "r"), ("sh", "shell"), ("lua", "lua"), ("cs", "csharp"),
];

impl FileTypes {
    pub fn from_apps(apps: &[Yaml]) -> FileTypes {
        let mut by_ext = HashMap::new();
        for a in apps {
            let Some(id) = a.get("id").and_then(|v| v.as_str()) else { continue };
            let name = a.get("name").and_then(|v| v.as_str()).map_or_else(|| id.to_uppercase(), String::from);
            for ext in a.get("files").and_then(|v| v.as_sequence()).into_iter().flatten().filter_map(|e| e.as_str()) {
                by_ext.entry(ext.to_lowercase()).or_insert_with(|| Owner { tool_id: id.into(), tool_name: name.clone() });
            }
        }
        for (ext, lang) in CODE {
            by_ext.entry(ext.to_string()).or_insert_with(|| Owner { tool_id: "code".into(), tool_name: format!("CODE · {lang}") });
        }
        FileTypes { by_ext }
    }

    pub fn owner(&self, path: &Path) -> Option<Owner> {
        let ext = path.extension()?.to_str()?.to_lowercase();
        self.by_ext.get(&ext).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::catalog::CATALOGS;
    use crate::core::config::yaml_list;

    fn shipped() -> Vec<Yaml> {
        CATALOGS.iter().flat_map(|(_, t)| yaml_list(t)).collect()
    }

    #[test]
    fn kicad_owns_its_files() {
        let ft = FileTypes::from_apps(&shipped());
        assert_eq!(ft.owner(Path::new("hw/board.kicad_sch")).unwrap().tool_id, "kicad");
        assert_eq!(ft.owner(Path::new("worlds/yard.wbt")).unwrap().tool_id, "webots");
        assert_eq!(ft.owner(Path::new("n.ipynb")).unwrap().tool_id, "jupyter");
    }

    #[test]
    fn case_is_ignored() {
        let ft = FileTypes::from_apps(&shipped());
        assert_eq!(ft.owner(Path::new("a.FCStd")).unwrap().tool_id, "freecad");
        assert_eq!(ft.owner(Path::new("A.FCSTD")).unwrap().tool_id, "freecad");
    }

    #[test]
    fn first_entry_wins_a_shared_extension() {
        let apps = yaml_list("- {id: mine, files: [step]}\n- {id: freecad, files: [step]}");
        assert_eq!(FileTypes::from_apps(&apps).owner(Path::new("x.step")).unwrap().tool_id, "mine");
    }

    #[test]
    fn code_is_grouped_by_language() {
        let o = FileTypes::from_apps(&[]).owner(Path::new("src/main.rs")).unwrap();
        assert_eq!((o.tool_id.as_str(), o.tool_name.as_str()), ("code", "CODE · rust"));
    }

    #[test]
    fn unknown_is_none() {
        assert!(FileTypes::from_apps(&[]).owner(Path::new("x.zzz")).is_none());
    }
}
