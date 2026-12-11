//! KiCad schematic and board reading, directly from the S-expression files,
//! so a design can be inspected on a machine with no KiCad installed.
//! Hierarchical sheets are followed: a BOM that silently covers only the root
//! sheet is worse than no BOM.

pub mod sexpr;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::panels::detect::Caps;
use crate::ui::theme::Theme;
use sexpr::{children, find_all, head, loads, unquote, Node};

const MAX_SHEET_DEPTH: usize = 8;

#[derive(Clone, Debug)]
pub struct Component {
    pub reference: String,
    pub value: String,
    pub footprint: String,
}

#[derive(Clone, Debug)]
pub struct BomLine {
    pub value: String,
    pub footprint: String,
    pub references: Vec<String>,
}

impl BomLine {
    pub fn quantity(&self) -> usize {
        self.references.len()
    }
    pub fn refs_display(&self) -> String {
        let mut r = self.references.clone();
        r.sort_by_key(|x| ref_key(x));
        r.join(", ")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Bom {
    pub lines: Vec<BomLine>,
    pub total: usize,
    pub unfootprinted: Vec<String>,
    pub sheets: usize,
    pub error: String,
}

impl Bom {
    pub fn ready(&self) -> bool {
        self.unfootprinted.is_empty() && self.error.is_empty()
    }
}

/// R10 sorts after R9, not between R1 and R2.
fn ref_key(r: &str) -> (String, u64) {
    let prefix = r.trim_end_matches(|c: char| c.is_ascii_digit());
    (prefix.to_string(), r[prefix.len()..].parse().unwrap_or(0))
}

fn props(node: &Node) -> Vec<(String, String)> {
    children(node, "property")
        .filter_map(|p| match p {
            Node::List(v) if v.len() >= 3 => Some((unquote(&v[1]), unquote(&v[2]))),
            _ => None,
        })
        .collect()
}

fn prop<'a>(p: &'a [(String, String)], k: &str) -> Option<&'a str> {
    p.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

fn sheet_file(p: &[(String, String)]) -> Option<&str> {
    prop(p, "Sheetfile").or_else(|| prop(p, "Sheet file"))
}

fn read_tree(path: &Path) -> Option<Node> {
    let bytes = std::fs::read(path).ok()?;
    loads(&String::from_utf8_lossy(&bytes)).ok()
}

pub fn read_schematic(path: &Path, depth: usize, seen: &mut HashSet<PathBuf>) -> (Vec<Component>, usize) {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if depth > MAX_SHEET_DEPTH || !seen.insert(resolved) {
        return (vec![], 0);
    }
    let Some(tree) = read_tree(path) else { return (vec![], 0) };
    let mut comps = vec![];
    let mut sheets = 1;
    // Top-level placed symbols only; lib_symbols holds definitions.
    if let Node::List(items) = &tree {
        for n in items {
            if head(n) != "symbol" {
                continue;
            }
            let p = props(n);
            let Some(r) = prop(&p, "Reference").filter(|r| !r.is_empty()) else { continue };
            comps.push(Component {
                reference: r.into(),
                value: prop(&p, "Value").unwrap_or("").into(),
                footprint: prop(&p, "Footprint").unwrap_or("").into(),
            });
        }
    }
    for sheet in find_all(&tree, "sheet") {
        let p = props(sheet);
        if let Some(f) = sheet_file(&p) {
            let child = path.parent().unwrap_or(Path::new(".")).join(f);
            if child.is_file() {
                let (sub, n) = read_schematic(&child, depth + 1, seen);
                comps.extend(sub);
                sheets += n;
            }
        }
    }
    (comps, sheets)
}

pub fn build_bom(path: &Path) -> Bom {
    let mut bom = Bom::default();
    let (comps, sheets) = read_schematic(path, 0, &mut HashSet::new());
    if comps.is_empty() && sheets == 0 {
        bom.error = "unreadable or not a schematic".into();
        return bom;
    }
    bom.sheets = sheets.max(1);
    // Power symbols (#PWR, #FLG) are annotations, not purchasable parts.
    let real: Vec<&Component> = comps.iter().filter(|c| !c.reference.starts_with('#')).collect();
    bom.total = real.len();
    for c in real {
        match bom.lines.iter_mut().find(|l| l.value == c.value && l.footprint == c.footprint) {
            Some(l) => l.references.push(c.reference.clone()),
            None => bom.lines.push(BomLine { value: c.value.clone(), footprint: c.footprint.clone(), references: vec![c.reference.clone()] }),
        }
        if c.footprint.trim().is_empty() {
            bom.unfootprinted.push(c.reference.clone());
        }
    }
    bom.lines.sort_by(|a, b| b.quantity().cmp(&a.quantity()).then(a.value.to_lowercase().cmp(&b.value.to_lowercase())));
    bom.unfootprinted.sort_by_key(|r| ref_key(r));
    bom
}

/// The root is the sheet no other sheet references: filesystem order must
/// not decide it.
pub fn pick_root(paths: &[PathBuf]) -> Option<PathBuf> {
    let mut ordered = paths.to_vec();
    ordered.sort();
    if ordered.len() <= 1 {
        return ordered.into_iter().next();
    }
    let mut referenced = HashSet::new();
    for p in &ordered {
        let Some(tree) = read_tree(p) else { continue };
        for sheet in find_all(&tree, "sheet") {
            if let Some(f) = sheet_file(&props(sheet)) {
                let c = p.parent().unwrap_or(Path::new(".")).join(f);
                referenced.insert(c.canonicalize().unwrap_or(c));
            }
        }
    }
    ordered.iter().find(|p| !referenced.contains(&p.canonicalize().unwrap_or_else(|_| (*p).clone()))).cloned().or_else(|| ordered.first().cloned())
}

#[derive(Default, Debug)]
pub struct BoardInfo {
    pub layers: usize,
    pub footprints: usize,
    pub vias: usize,
    pub nets: usize,
    pub error: String,
}

pub fn read_board(path: &Path) -> BoardInfo {
    let mut info = BoardInfo::default();
    let Some(tree) = read_tree(path) else {
        info.error = "unreadable or not a board".into();
        return info;
    };
    if let Some(Node::List(layers)) = find_all(&tree, "layers").next() {
        info.layers = layers[1..]
            .iter()
            .filter(|e| matches!(e, Node::List(v) if v.len() >= 2 && unquote(&v[1]).ends_with(".Cu")))
            .count();
    }
    info.footprints = find_all(&tree, "footprint").count();
    info.vias = find_all(&tree, "via").count();
    info.nets = find_all(&tree, "net").count().saturating_sub(1);
    info
}

pub fn detail_lines(caps: &Caps, t: &Theme) -> Vec<Line<'static>> {
    let mut l = vec![];
    let dim = Style::new().fg(t.dim);
    let bold = Style::new().add_modifier(Modifier::BOLD);
    if let Some(root) = pick_root(&caps.schematics) {
        let bom = build_bom(&root);
        l.push(Line::raw(""));
        if !bom.error.is_empty() {
            l.push(Line::from(vec![Span::styled("BOM  ", bold), Span::styled(bom.error, dim)]));
        } else {
            let state = if bom.ready() {
                Span::styled("ready", Style::new().fg(t.success))
            } else {
                Span::styled(format!("{} unfootprinted", bom.unfootprinted.len()), Style::new().fg(t.warning))
            };
            l.push(Line::from(vec![
                Span::styled("BOM  ", bold),
                state,
                Span::styled(format!("   {} parts · {} unique · {} sheet(s)", bom.total, bom.lines.len(), bom.sheets), dim),
            ]));
            for line in bom.lines.iter().take(6) {
                l.push(Line::from(vec![
                    Span::raw(format!("  {:>3}× {:<18} ", line.quantity(), line.value.chars().take(18).collect::<String>())),
                    Span::styled(line.refs_display().chars().take(22).collect::<String>(), dim),
                ]));
            }
            if bom.lines.len() > 6 {
                l.push(Line::styled(format!("      +{} more lines", bom.lines.len() - 6), dim));
            }
            if !bom.unfootprinted.is_empty() {
                let shown: Vec<_> = bom.unfootprinted.iter().take(6).cloned().collect();
                l.push(Line::styled(format!("  missing footprints: {}", shown.join(", ")), Style::new().fg(t.warning)));
            }
        }
    }
    if let Some(b) = caps.boards.first() {
        let info = read_board(b);
        l.push(Line::raw(""));
        l.push(Line::styled("BOARD", bold));
        if info.error.is_empty() {
            l.push(Line::raw(format!("  {} copper layers · {} footprints · {} vias", info.layers, info.footprints, info.vias)));
        } else {
            l.push(Line::styled(format!("  {}", info.error), dim));
        }
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(n: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures").join(n)
    }

    fn refs(b: &Bom) -> HashSet<String> {
        b.lines.iter().flat_map(|l| l.references.clone()).collect()
    }

    #[test]
    fn root_sheet_is_structural() {
        assert_eq!(pick_root(&[fixture("power.kicad_sch"), fixture("main.kicad_sch")]), Some(fixture("main.kicad_sch")));
        assert_eq!(pick_root(&[fixture("main.kicad_sch"), fixture("power.kicad_sch")]), Some(fixture("main.kicad_sch")));
    }

    #[test]
    fn bom_follows_sheets_and_drops_power_and_definitions() {
        let b = build_bom(&fixture("main.kicad_sch"));
        assert_eq!(b.sheets, 2);
        let r = refs(&b);
        assert!(r.contains("C2") && r.contains("U2"));
        assert!(!r.iter().any(|x| x.starts_with('#')));
        assert!(!r.contains("R"));
        assert_eq!(b.total, 7);
    }

    #[test]
    fn grouping_sorting_and_readiness() {
        let b = build_bom(&fixture("main.kicad_sch"));
        let c = b.lines.iter().find(|l| l.value == "100nF").unwrap();
        assert_eq!(c.quantity(), 2);
        assert_eq!(b.lines.iter().find(|l| l.value == "10k").unwrap().refs_display(), "R1, R2");
        assert_eq!(b.unfootprinted, vec!["U1".to_string()]);
        assert!(!b.ready());
    }

    #[test]
    fn unreadable_files_degrade() {
        let dir = tempfile::tempdir().unwrap();
        let junk = dir.path().join("broken.kicad_sch");
        std::fs::write(&junk, "this is not an s-expression").unwrap();
        assert!(!build_bom(&junk).error.is_empty());
        assert!(!build_bom(&dir.path().join("nope.kicad_sch")).error.is_empty());
    }
}
