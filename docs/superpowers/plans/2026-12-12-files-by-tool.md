# Files by Tool Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The Files tab shows each project's files grouped by the program that uses them, and Enter opens a file in that program.

**Architecture:** Catalogue entries gain a `files:` extension list; a `FileTypes` table built from the config maps extension → tool. The projects scanner thread lists each project's files with `git ls-files` and groups them into `ProjectFiles`, stored on `Project`. The Files tab gets a by-tool mode (default) beside today's folder grid, toggled with `v`.

**Tech Stack:** Rust 2024, ratatui 0.30, serde_yaml; tests with tempfile and the real `git`.

**Spec:** `docs/superpowers/specs/2026-12-11-agent-access-design.md`, section "Stage 1: files by tool".

## Global Constraints

- Scan: `git ls-files -co --exclude-standard -z` in the project root; at most 5,000 paths per project.
- Runs on the projects scanner thread; the frame loop never waits on it.
- Extra checkouts of the same repo are not scanned again (main root only).
- Groups sort by most recently modified file; files within a group the same.
- Whether a tool is installed is read at render time from the Systems panel, not stored in `ProjectFiles` (the spec's `installed` field moves there).
- Unknown extensions are counted in an `other` group, not listed one by one unless opened.
- A tool that is not installed falls back to the system opener.
- Opening goes through `App::dispatch` (gate + audit log), never a direct spawn.
- No Co-Authored-By trailers in commits. Build with no warnings.
- `export PATH="$HOME/.cargo/bin:$PATH"` before cargo commands.

## Review Focus

1. An extension owned by two tools (`.step`: fusion and freecad; `.ipynb`: jupyter and vscode) — the owner is deterministic: a user `apps.yaml` entry beats the catalogue, then catalogue order. (Task 1 test)
2. Extension case (`part.FCStd`, `PART.fcstd`) — matched case-insensitively. (Task 1 test)
3. A project root that is not a git repo (a `projects.yaml` root) — empty `ProjectFiles` with `note = "not a git repo"`, no panic. (Task 2 test)
4. Paths with spaces, quotes or non-ASCII — `-z` parsing keeps them whole. (Task 2 test)
5. A repo over 5,000 paths — first 5,000 grouped, `truncated = true`, the view says "first 5000 files". (Task 2 test, Task 4 render)

---

### Task 1: File types in the catalogue

**Files:**
- Create: `src/core/filetypes.rs`
- Modify: `src/core/mod.rs` (`pub mod filetypes;`), `src/core/config.rs` (user apps ordered first for ownership), `catalog/*.yaml` (add `files:`)

**Interfaces:**
- Produces: `pub struct FileTypes` with
  - `pub fn from_apps(apps: &[serde_yaml::Value]) -> FileTypes`
  - `pub fn owner(&self, path: &std::path::Path) -> Option<Owner>`
  - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct Owner { pub tool_id: String, pub tool_name: String }`
  - Code languages use `tool_id = "code"` and `tool_name = "CODE · <lang>"`, e.g. `CODE · rust`.
- `Config` keeps `apps: Vec<Value>`; change the merge so user entries come **first** (they already replace same-id catalogue entries; ordering now also decides shared extensions).

- [ ] **Step 1: Write the failing tests** in `src/core/filetypes.rs`:

```rust
#[test] fn kicad_owns_its_files() {
    let ft = FileTypes::from_apps(&shipped());
    assert_eq!(ft.owner(Path::new("hw/board.kicad_sch")).unwrap().tool_id, "kicad");
    assert_eq!(ft.owner(Path::new("worlds/yard.wbt")).unwrap().tool_id, "webots");
    assert_eq!(ft.owner(Path::new("n.ipynb")).unwrap().tool_id, "jupyter");
}
#[test] fn case_is_ignored() {
    let ft = FileTypes::from_apps(&shipped());
    assert_eq!(ft.owner(Path::new("a.FCStd")).unwrap().tool_id, "freecad");
    assert_eq!(ft.owner(Path::new("A.FCSTD")).unwrap().tool_id, "freecad");
}
#[test] fn first_entry_wins_a_shared_extension() {
    let apps = yaml_list("- {id: mine, files: [step]}\n- {id: freecad, files: [step]}");
    assert_eq!(FileTypes::from_apps(&apps).owner(Path::new("x.step")).unwrap().tool_id, "mine");
}
#[test] fn code_is_grouped_by_language() {
    let o = FileTypes::from_apps(&[]).owner(Path::new("src/main.rs")).unwrap();
    assert_eq!((o.tool_id.as_str(), o.tool_name.as_str()), ("code", "CODE · rust"));
}
#[test] fn unknown_is_none() { assert!(FileTypes::from_apps(&[]).owner(Path::new("x.zzz")).is_none()); }
```

`shipped()` = every `CATALOGS` entry through `yaml_list`. Config test in `config.rs`: a user `apps.yaml` with `{id: mine, files: [step]}` makes `cfg.apps[0]["id"] == "mine"`.

- [ ] **Step 2: Run** `cargo test filetypes` — expected FAIL (module missing).

- [ ] **Step 3: Implement.** Catalogue entries take precedence over the built-in code table. Code table (extension → language): `rs rust, py python, c c, h c, cpp cpp, hpp cpp, cc cpp, ts typescript, tsx typescript, js javascript, go go, java java, kt kotlin, swift swift, m matlab, jl julia, r r, sh shell, lua lua, cs csharp`. Add `files:` to the catalogue, at least:
  `kicad [kicad_pro, kicad_sch, kicad_pcb, kicad_sym, kicad_mod]`, `altium [SchDoc, PcbDoc, PrjPcb]`, `ltspice [asc]`, `ngspice [cir, spice]`, `saleae [sal]`, `fusion [f3d, f3z]`, `solidworks [sldprt, sldasm, slddrw]`, `inventor [ipt, iam]`, `autocad [dwg, dxf]`, `freecad [FCStd, step, stp, iges, igs]`, `rhino [3dm]`, `blender [blend]`, `shapr3d [shapr]`, `arduino [ino]`, `stm32cubeide [ioc]`, `prusaslicer [3mf, stl]`, `cura [gcode]`, `lightburn [lbrn, lbrn2]`, `matlab [mlx, slx, mat]`, `mathematica [nb, wl]`, `labview [vi, lvproj]`, `jupyter [ipynb]`, `webots [wbt, proto]`, `gazebo [sdf, world]`, `mujoco` (none: `.xml` is too generic), `coppeliasim [ttt]`, `isaacsim [usd, usda]`, `paraview [vtk, vtu, pvsm]`, `gmsh [geo, msh]`, `comsol [mph]`, `ansys [wbpj]`, `abaqus [cae, inp]`, `starccm [sim]`, `foxglove [mcap]`, `ros2 [bag]` (`.db3` too generic — skip), `rviz2 [rviz]`, `wireshark [pcap, pcapng]`, `netron [onnx, tflite]`, `octave` none (`.m` goes to code·matlab).

- [ ] **Step 4: Run** `cargo test` — all pass, no warnings.

- [ ] **Step 5: Commit** `git add src/core/filetypes.rs src/core/mod.rs src/core/config.rs catalog && git commit -m "Catalogue entries list the file types they own"`

---

### Task 2: Group a project's files

**Files:**
- Create: `src/panels/bytool.rs` (model + scan + view state; `pub mod bytool;` in `src/panels/mod.rs`)
- Modify: `src/panels/projects.rs` (`Project.files`, filled in `scan` for the main root only)

**Interfaces:**
- Consumes: `FileTypes::owner` (Task 1).
- Produces:
  - `#[derive(Clone, Debug, Default)] pub struct ProjectFiles { pub groups: Vec<Group>, pub other: usize, pub truncated: bool, pub note: String }`
  - `#[derive(Clone, Debug)] pub struct Group { pub tool_id: String, pub tool_name: String, pub files: Vec<FileEntry> }`
  - `#[derive(Clone, Debug)] pub struct FileEntry { pub rel: PathBuf, pub size: u64, pub modified: Option<SystemTime> }`
  - `pub const MAX_FILES: usize = 5000;`
  - `pub fn scan_files(root: &Path, types: &FileTypes) -> ProjectFiles`
  - `Project { …, pub files: ProjectFiles }`; `projects::scan` builds one `FileTypes::from_apps(&cfg.apps)` per scan.

- [ ] **Step 1: Write the failing tests** in `bytool.rs`, each building a temp repo (`git init -q`, files, `.gitignore`, one commit; set mtimes with `File::set_modified`):

```rust
#[test] fn groups_by_tool_newest_first() {
    // board.kicad_sch (mtime t+30), worlds/yard.wbt (t+20), src/main.rs (t+10), notes.zzz
    let f = scan_files(repo.path(), &types());
    let ids: Vec<_> = f.groups.iter().map(|g| g.tool_id.as_str()).collect();
    assert_eq!(ids, ["kicad", "webots", "code"]);
    assert_eq!(f.other, 1);
}
#[test] fn ignored_files_are_absent() { /* .venv/ in .gitignore holding a.py */ assert!(!all(&f).iter().any(|p| p.starts_with(".venv"))); }
#[test] fn untracked_files_are_included() { /* new.ipynb never committed */ assert_eq!(f.groups[0].tool_id, "jupyter"); }
#[test] fn awkward_names_survive() { /* "my board ü \"x\".kicad_pcb" */ assert_eq!(f.groups[0].files[0].rel, PathBuf::from("my board ü \"x\".kicad_pcb")); }
#[test] fn not_a_repo_is_a_note() { let f = scan_files(plain_dir.path(), &types()); assert!(f.groups.is_empty()); assert_eq!(f.note, "not a git repo"); }
#[test] fn big_repos_are_capped() { /* 5001 empty .rs files, untracked */ assert!(f.truncated); assert_eq!(f.groups[0].files.len() + f.other, MAX_FILES); }
```

- [ ] **Step 2: Run** `cargo test bytool` — expected FAIL.

- [ ] **Step 3: Implement `scan_files`.** Run git through `std::process::Command` with `-C root` and `--no-optional-locks` (as the rest of hud does), split stdout on `\0`, take the first `MAX_FILES`, `metadata` each path (skip ones that vanished), group by `owner`, sort. A non-zero git exit means `note = "not a git repo"`. Call it in `projects::scan` next to the existing `detect(&g.main)` / `detect(&root)` calls.

- [ ] **Step 4: Run** `cargo test` — all pass, no warnings.

- [ ] **Step 5: Commit** `git commit -m "Group each project's files by the tool that uses them"` (files above).

---

### Task 3: Open a file with its tool

**Files:**
- Modify: `src/core/platform.rs`

**Interfaces:**
- Produces: `pub fn open_with(self, launch: &serde_yaml::Value, path: &str) -> Action` on `Platform`. `launch` is the catalogue `App.launch` block (`App` in `src/panels/systems.rs`, field `launch: Yaml`).

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn bundle_apps_open_the_file() {
    let l: Value = serde_yaml::from_str("{open: /Applications/KiCad/KiCad.app}").unwrap();
    assert_eq!(Platform::MacOS.open_with(&l, "/p/b.kicad_sch").argv, ["open", "-a", "/Applications/KiCad/KiCad.app", "/p/b.kicad_sch"]);
}
#[test] fn exec_apps_get_the_file_appended() {
    let l: Value = serde_yaml::from_str("{exec: [kicad]}").unwrap();
    assert_eq!(Platform::Linux.open_with(&l, "/p/b.kicad_sch").argv, ["kicad", "/p/b.kicad_sch"]);
}
#[test] fn no_launch_falls_back_to_the_system_opener() {
    assert_eq!(Platform::MacOS.open_with(&Value::Null, "/p/x").argv, Platform::MacOS.open_path("/p/x").argv);
}
```

Each result is `Danger::Safe`, detached, and titled `Open <path>`.

- [ ] **Step 2: Run** `cargo test open_with` — FAIL. **Step 3: Implement.** **Step 4: Run** `cargo test` — PASS.

- [ ] **Step 5: Commit** `git commit -m "Open a file with a specific tool"`

---

### Task 4: The by-tool view in the Files tab

**Files:**
- Modify: `src/panels/bytool.rs` (view state + render), `src/app.rs` (mode, keys, footer hint), `tests/safety.rs` is untouched; Create: `tests/files_by_tool.rs`

**Interfaces:**
- Consumes: `Project.files` (Task 2), `Platform::open_with` (Task 3), `SystemsPanel.apps: Vec<App>` with `App.status` (`Status::Absent` = not installed).
- Produces:
  - `pub struct ByToolView { pub cursor: usize, pub open: Option<usize> }` (`open` = index of the expanded group) with `pub fn rows(&self, f: &ProjectFiles) -> Vec<Row>`, `pub fn move_by(&mut self, f: &ProjectFiles, d: i32)`, `pub fn activate(&mut self, f: &ProjectFiles) -> Option<(String, PathBuf)>` (returns `(tool_id, rel)` when the cursor is on a file; toggles the group when on a group header), `pub fn render(&self, f: &ProjectFiles, area: Rect, buf: &mut Buffer, t: &Theme, installed: &dyn Fn(&str) -> bool)`.
  - `pub enum Row { Group(usize), File(usize, usize), Other }`.
  - In `App`: `files_by_tool: bool` (default `true`), `bytool: ByToolView` (reset when the selected project changes, as `files.follow` is).

- [ ] **Step 1: Write the failing tests.** Unit, in `bytool.rs`:

```rust
#[test] fn enter_expands_then_opens() {
    let f = sample(); // kicad: 2 files, code: 1 file
    let mut v = ByToolView { cursor: 0, open: None };
    assert_eq!(v.activate(&f), None);            // expands kicad
    v.move_by(&f, 1);
    assert_eq!(v.activate(&f), Some(("kicad".into(), PathBuf::from("a.kicad_sch"))));
}
#[test] fn rows_end_with_other_when_present() { assert!(matches!(ByToolView::default().rows(&sample()).last(), Some(Row::Other))); }
```

Integration, `tests/files_by_tool.rs`, in the style of `tests/safety.rs` (env_clear, temp HOME, `config.toml` with `roots = ["~"]`, one git repo holding `board.kicad_sch` and `src/main.rs`):
  - `hud --snapshot 120x40 --keys 2` output contains `by tool`, `KICAD` and `CODE · rust`.
  - `--keys 2v` output does not contain `by tool` and contains `board.kicad_sch` (the folder grid).
  - With 5,001 untracked `.rs` files: `--keys 2` contains `first 5000 files`.

- [ ] **Step 2: Run** `cargo test --test files_by_tool` — FAIL.

- [ ] **Step 3: Implement.** Header line: `by tool` left, `v folders` right (folder mode shows `v by tool`). Group rows: glyph (from the catalogue `App.glyph`, `❯` for code), name, file count, newest file and its age (`5m`, `2h`, `1d`, as the Detail tab formats ages). Tools not installed render in `t.dim`. Expanded group lists files indented with age. `other N` last. `note` or truncation (`first 5000 files`) shows in the header. Keys while the Files tab has focus and `files_by_tool`: Up/Down/j/k move, Enter activates, `v` toggles mode; `.` and Backspace keep their folder-mode meaning only in folder mode. Enter on a file: if `installed(tool_id)`, `open_with(&app.launch, root.join(rel))`, else `open_path`; then `self.dispatch(action)`. Footer hint in by-tool mode: `enter open, v folders`.

- [ ] **Step 4: Run** `cargo test` — all pass, no warnings. Also `cargo build --release` and snapshot the demo home from the README (`--keys jj2`) and read it.

- [ ] **Step 5: Commit** `git commit -m "Files tab: by-tool view, v for folders"`

---

### Task 5: README and screenshots

**Files:**
- Modify: `README.md` ("Files and the terminal" section, Keys table `v`, Next steps step 1 marked done), `docs/files.svg`

- [ ] **Step 1:** Rebuild the made-up demo home (five projects: rover-nav with `.kicad_sch`, `worlds/*.wbt`, Rust code; wing-cfd with a notebook and `.FCStd`; motor-driver with the KiCad fixture). Never the real `~`: the repo is public.
- [ ] **Step 2:** `HOME=<demo> ./target/release/hud --snapshot 150x42 --wait 25 --keys jj2 --svg docs/files.svg` (default lattice theme) and look at it in the browser pane.
- [ ] **Step 3:** Update the README text to what was built; measured numbers only.
- [ ] **Step 4:** `cargo test` passes; commit `git commit -m "README: files by tool"` and push.
