# Drives and Boards Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Drives pane and `drives.yaml` rules that offer mirror / copy-newest / flash / eject / erase for drives plugged in beside hud, and serial ports named by board, with ESP32-S3 flashing through esptool.

**Architecture:** File work runs as hud itself (`hud drive copy|mirror|eject|erase …`), so every `Action` stays an argv and the same code is testable from a temp dir. Rules turn the drives hud sees into ordinary palette `Command`s; long ones start as jobs, so progress shows in the Jobs pane. Erase gets a typed phrase (the volume's name) and an `owner-only` tag that agents can't resolve.

**Tech Stack:** Rust; sysinfo (disks, already a dependency), serialport 4 (new, `default-features = false`), libc flock (already a dependency), diskutil / udisksctl, esptool.

**Spec:** `docs/superpowers/specs/2026-12-13-drives-and-boards-design.md`

## Global Constraints

- Danger: eject `CAUTION`, copy/mirror/flash `CAUTION`, erase `DESTRUCTIVE`.
- Erase: the phrase typed is the volume's name, not CONFIRM. It is refused for the boot volume (`/`) and for the stick hud runs from (`portable::active()`), both in the UI and again inside `hud drive erase`. It is never offered to an agent.
- Mirror never deletes anything at the destination.
- A file a copy would overwrite goes to `portable::state_dir()/snapshots/<YYYYmmdd-HHMMSS>/<path relative to the drive>` first.
- Nothing builds a shell string. Nothing runs when a drive is plugged in; rules only offer.
- Observe mode lists drives and ports and runs nothing (existing gate).
- Windows: list only, no eject/erase commands.
- No `Co-Authored-By` trailers in commits.

## Review Focus

1. **Volume names with spaces or odd case** (`My Backup`, `backup`): matching is case-insensitive, and argv keeps a name with spaces as one argument. Test in Task 4.
2. **Drive unplugged between offer and run:** `hud drive *` checks the mount still exists, then exits 1 with "DRIVE is no longer mounted". Test in Task 2.
3. **Destination file newer than the source:** a copy still snapshots it before overwriting. Mirror skips a file only when size and mtime both match. Test in Task 2.
4. **Two newest candidates with the same mtime:** no command is offered, and the pane says "2 files tie". Test in Task 4.
5. **Eject while a copy to that drive is running:** eject waits on the drive lock, then ejects, and never cuts the copy off. Test in Task 3.

---

### Task 1: Typed phrase and owner-only actions

**Files:**
- Modify: `src/core/action.rs`, `src/core/target.rs`, `src/app.rs` (`fn gate`), `src/agent.rs`, `src/headless.rs` (`fn actions`), every `Action { … }` literal (`grep -rn "Action {" src`)
- Test: unit tests in `src/core/target.rs` and `src/agent.rs`

**Interfaces:**
- Produces: `Action.phrase: Option<String>`. When it is set and the danger is DESTRUCTIVE, the gate is `Gate::Type(phrase)` in place of CONFIRM or the host alias.
- Produces: `pub fn gate_for_action(a: &Action, target: &Target) -> Gate` in `target.rs`. `app.rs::gate` calls this in place of `gate_for`.
- Produces: `pub const OWNER_ONLY: &str = "owner-only";` in `agent.rs`. `resolve` returns `Err("… is the owner's to run; agents can't ask for it")` for a command carrying that tag, and `actions()` leaves such commands out.

- [ ] **Step 1: Write failing tests.** `a_phrase_replaces_confirm_for_destructive`: an action with phrase `Some("BACKUP")` → `Gate::Type("BACKUP")`. The same with CAUTION → `Gate::Keypress`. `owner_only_commands_cannot_be_resolved`: `resolve` on a command tagged `owner-only` → Err containing "owner's".
- [ ] **Step 2: Run `cargo test gate_ owner_only`.** Expect both to fail to compile.
- [ ] **Step 3: Implement.** Add the field (`phrase: None` in `new`, `from_vec` and the literals), `gate_for_action`, `OWNER_ONLY` and the resolve check. Filter in `headless::actions`.
- [ ] **Step 4: Run `cargo test`.** Expect all to pass (193 + 2).
- [ ] **Step 5: Commit** `Actions can name their own typed phrase; owner-only actions are kept from agents`.

### Task 2: The copy engine (`hud drive copy|mirror`)

**Files:**
- Create: `src/core/drivecopy.rs`
- Modify: `src/main.rs` (dispatch `args[1] == "drive"` before the TUI, like `__runner`), `src/core/mod.rs`
- Test: `tests/drives.rs` (the real binary in a temp HOME, like `tests/json_commands.rs`)

**Interfaces:**
- Produces: `pub fn main(args: &[String]) -> i32`, where `args` is `copy SRC DEST_DIR` or `mirror SRC_DIR DEST_DIR` (later `eject MOUNT` and `erase MOUNT`, Task 3).
- Produces: `pub fn drive_lock(mount: &Path) -> PathBuf`, which returns `state_dir()/drive-locks/<sha256(mount) first 16 hex>`. Copy and mirror hold an exclusive `flock` on it for their whole run.
- The mount is the first path ancestor of DEST that is a mount point. "Relative to the drive" for snapshots means relative to it.
- Mirror skips, by directory name: `.venv venv target node_modules __pycache__ .pio`. It copies `.git`. It skips a file whose size and mtime both match. It sets mtime on each copy. It never removes anything.
- Progress: one line per file, `copied N/TOTAL (P%) path`, which the existing `session::progress` reads. The last line is `done: N copied, S skipped, K snapshotted`.

- [ ] **Step 1: Write failing tests.**
  - `copy_snapshots_what_it_overwrites`: DEST holds `a.gcode` "old", SRC "new". After the copy, DEST is "new" and exactly one `snapshots/*/a.gcode` holds "old".
  - `mirror_never_deletes_and_skips_unchanged`: an extra file in DEST survives. A second run prints `0 copied`. `target/` and `.venv/` aren't copied; `.git/HEAD` is.
  - `a_missing_destination_is_no_longer_mounted`: exit 1, and stderr contains "no longer mounted".
  - `a_newer_destination_file_is_still_snapshotted`.
- [ ] **Step 2: Run `cargo test --test drives`.** Expect FAIL (no `drive` command).
- [ ] **Step 3: Implement `drivecopy.rs`.** Use std::fs and walkdir-free recursion (the project has no walkdir; `std::fs::read_dir` recursion is enough). For mtime, use `File::set_modified`.
- [ ] **Step 4: Run `cargo test --test drives`.** Expect PASS.
- [ ] **Step 5: Commit** `hud drive copy/mirror: never deletes, snapshots what it overwrites`.

### Task 3: Drives seen, eject and erase

**Files:**
- Create: `src/core/drives.rs`
- Modify: `src/core/drivecopy.rs` (add `eject` and `erase` to `main`), `src/panels/files.rs` (`list_disks` stays; drives reuse its sysinfo call)
- Test: unit tests in `drives.rs`, plus `tests/drives.rs`

**Interfaces:**
- Produces: `pub struct Drive { pub name: String, pub mount: PathBuf, pub used: u64, pub total: u64, pub fs: String, pub removable: bool, pub boot: bool, pub stick: bool }`.
- Produces: `pub fn list() -> Vec<Drive>`, which returns every mounted volume except `/` and the APFS system ones, with `boot` and `stick` marked. It uses `list_disks` plus `sysinfo` `file_system()`.
- Produces: `pub fn eject_argv(d: &Drive) -> Option<Vec<String>>` and `pub fn erase_argv(d: &Drive) -> Option<Vec<String>>`:
  - macOS: `diskutil eject MOUNT` and `diskutil eraseVolume <FS> <NAME> MOUNT`. FS maps `msdos→FAT32`, `exfat→ExFAT`, `apfs→APFS`, `hfs→JHFS+`, else None.
  - Linux: `udisksctl unmount -b DEV` + `power-off` for eject. Erase is None.
  - Windows: None.
  - Both return None for `boot || stick`.
- `hud drive eject MOUNT` takes the drive lock (blocking, printing `waiting for a copy to DRIVE to finish` once), then runs `eject_argv`.
- `hud drive erase MOUNT` re-runs `list()` and refuses `boot`/`stick` with exit 2 before running `erase_argv`.

- [ ] **Step 1: Write failing tests.**
  - `erase_and_eject_refuse_boot_and_stick`.
  - `erase_keeps_the_format_and_name`: `msdos` + "My Backup" → `["diskutil","eraseVolume","FAT32","My Backup","/Volumes/My Backup"]`.
  - `eject_waits_for_a_running_copy`: hold the lock from a thread, start eject with a fake `eject_argv` via env `HUD_TEST_EJECT=true`, release after 300 ms, and assert eject finished after the release.
- [ ] **Step 2: Run `cargo test drives`.** Expect FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run `cargo test`.** Expect PASS.
- [ ] **Step 5: Commit** `Drives: list, eject waits on copies, erase keeps its format and refuses boot and stick`.

### Task 4: Rules → commands

**Files:**
- Create: `catalog/drives.yaml` (shipped defaults), and in `src/core/drives.rs` add rules and commands
- Modify: `src/core/config.rs` (load `drives.yaml` from `config_dir()`; a user entry with the same `match` replaces the catalogue one, like apps.yaml)
- Test: unit tests in `drives.rs`

Schema (exact):

```yaml
- match: BACKUP            # volume name, case-insensitive; a trailing * matches a prefix
  mirror: projects         # or a list of paths; each → "Mirror <name> to BACKUP", dest MOUNT/<name>
- match: RPI-RP2
  newest: { ext: [uf2], from: projects, verb: Flash }   # from: projects | list of paths
# - match: PRINTER*
#   newest: { ext: [gcode, bgcode], from: [~/cad/prints] }
```

**Interfaces:**
- Produces: `pub struct Rule { pub pattern: String, pub mirror: Option<Sources>, pub newest: Option<Newest> }`, `pub enum Sources { Projects, Paths(Vec<PathBuf>) }`, `pub struct Newest { pub ext: Vec<String>, pub from: Sources, pub verb: String /* default "Copy" */ }`.
- Produces: `pub fn rule_for<'a>(name: &str, rules: &'a [Rule]) -> Option<&'a Rule>`. An exact match beats a prefix match.
- Produces: `pub fn newest(files: &[(PathBuf, SystemTime)], ext: &[String]) -> Result<PathBuf, Pick>` with `enum Pick { None, Tie(usize) }`. Extensions match case-insensitively.
- Produces: `pub fn commands(drives: &[Drive], rules: &[Rule], projects: &[Project], exe: &Path) -> Vec<Command>`, giving:
  - `drives.mirror.<project>.<vol>`: a job, CAUTION.
  - `drives.copy.<project>.<vol>`: CAUTION, a plain action, `[exe, drive, copy, FILE, MOUNT]`. The title shows the file: `Flash blink.uf2 (pico-fw, 2h ago) to RPI-RP2`.
  - `drives.eject.<vol>`: a job, CAUTION.
  - `drives.erase.<vol>`: DESTRUCTIVE, `phrase = Some(vol name)`, tagged `owner-only`.
  - Jobs use `jobs::start`-style argv (`session::start_argv` or `runner::start_argv`) with project `drives`.
  - Project files come from `Project.files` (groups + other).
- Produces: `pub fn notes(...) -> Vec<(String, String)>`: a (drive, reason) pair for every rule that matched and offered nothing, e.g. `("RPI-RP2", "2 files tie for newest .uf2 in pico-fw")`.

- [ ] **Step 1: Write failing tests.**
  - `names_match_ignoring_case_and_prefix`: "My Backup" vs `MY BACKUP`, and `PRINTER*` vs "PRINTER_SD".
  - `exact_beats_prefix`.
  - `a_tie_offers_nothing_and_says_so`.
  - `erase_is_owner_only_and_typed_by_name`.
  - `a_name_with_spaces_stays_one_argument`.
  - `newest_offers_one_command_per_project_with_a_match`.
- [ ] **Step 2: Run `cargo test drives`.** Expect FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run `cargo test`.** Expect PASS.
- [ ] **Step 5: Commit** `drives.yaml rules: mirror, copy or flash the newest file, by volume name`.

### Task 5: Serial ports, boards and ESP32-S3 flashing

**Files:**
- Create: `src/core/serial.rs`, `catalog/boards.yaml`
- Modify: `Cargo.toml` (`serialport = { version = "4", default-features = false }`), `src/core/session.rs` (read `flash_image:` from projects.yaml into `Project`, or a field next to `jobs`)
- Test: unit tests in `serial.rs`

`boards.yaml` entries (vid/pid hex; no pid = any): `2E8A 0003 RP2040 (bootloader)`, `2E8A RP2040`, `303A 1001 ESP32-S3`, `303A 0002 ESP32-S3 (bootloader)`, `1A86 7523 CH340 adapter`, `10C4 EA60 CP210x adapter`, `0403 FTDI adapter`, `2341 Arduino`. ESP32-S3 entries carry `family: esp32s3`.

**Interfaces:**
- Produces: `pub struct Port { pub path: String, pub vid: Option<u16>, pub pid: Option<u16>, pub product: Option<String>, pub board: Option<String>, pub family: Option<String> }`.
- Produces: `pub fn ports() -> Vec<Port>` (on macOS only `/dev/cu.*`; Bluetooth and debug-console are skipped) and `pub fn name(vid: u16, pid: u16, table: &[BoardEntry]) -> Option<&BoardEntry>`. An exact pid beats a vid-only entry.
- Produces: `pub fn esptool() -> Option<Vec<String>>`, the first of: `esptool` on PATH, `esptool.py` on PATH, `~/.platformio/penv/bin/python -m esptool` if `python -c "import esptool"` succeeds.
- Produces: `pub fn flash_commands(ports: &[Port], projects: &[Project], esptool: Option<&[String]>) -> Vec<Command>`. For an `esp32s3` port and a project with an image (its `flash_image`, else the newest `*.merged.bin` / `firmware.factory.bin`), it gives `serial.flash.<project>.<port basename>` as a job, CAUTION: `[esptool…, --chip, esp32s3, --port, PORT, write_flash, 0x0, FILE]`. With no esptool there is no command, and a note says "esptool not found".

- [ ] **Step 1: Write failing tests.**
  - `pid_beats_vid_only`.
  - `unknown_ids_have_no_board`.
  - `esp32_flash_argv_is_exact`.
  - `no_esptool_no_command_but_a_note`.
- [ ] **Step 2: Run `cargo test serial`.** Expect FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run `cargo test`.** Expect PASS. Also run `cargo build` with the new crate.
- [ ] **Step 5: Commit** `Serial ports named by board; ESP32-S3 flashing through esptool`.

### Task 6: The Drives tab

**Files:**
- Create: `src/panels/drives.rs`
- Modify: `src/app.rs` (`Tab::Drives`; key `5`, `F5`, `alt+5`; refresh drives and ports every 3 s in the existing tick; add `drives::commands` and `serial::flash_commands` in `all_commands`), `README.md` keys table
- Test: `tests/ux.rs`-style snapshot (`--snapshot 160x48 --keys 5`)

The layout:

```
DRIVES  2                                            5 to browse
  BACKUP        /Volumes/BACKUP     12.1/64 GB  exfat   mirror · 3 projects
  RPI-RP2       /Volumes/RPI-RP2     0.0/128 MB msdos   flash · blink.uf2 (pico-fw, 2h)
SERIAL  1
  /dev/cu.usbmodem1101   ESP32-S3            303a:1001
NOTES
  esptool not found
```

`enter` on a row opens the palette narrowed to that drive or port (the same mechanism as projects).

- [ ] **Step 1: Write a failing snapshot test** `drives_tab_shows_drives_and_ports`. It runs with `HUD_TEST_DRIVES` pointing at a fixture JSON of `Drive`s and `Port`s, which `drives::list` and `serial::ports` read in place of the system when set, and asserts the text has "DRIVES", "BACKUP" and "mirror".
- [ ] **Step 2: Run it.** Expect FAIL.
- [ ] **Step 3: Implement the panel and the wiring.**
- [ ] **Step 4: Run `cargo test`.** Expect PASS.
- [ ] **Step 5: Commit** `Drives tab (5): drives with their rule, serial ports with their board`.

### Task 7: JSON, MCP, docs

**Files:**
- Modify: `src/headless.rs` (`drives` command: `{ drives: [...], ports: [...], notes: [...] }`), `src/mcp.rs` (`list_drives`, read-only, no network), `src/main.rs` help, `README.md` (step 9 moves to Done; a short Drives section with the `drives.yaml` example), `tests/mcp.rs` (`TOOLS` gets `list_drives`)
- Test: `tests/json_commands.rs`, `tests/mcp.rs`

- [ ] **Step 1: Write failing tests.**
  - `drives_json_lists_fixture_drives_and_hides_erase_from_actions`: `hud actions --json` has no id starting `drives.erase.`, while `drives.eject.BACKUP` is present.
  - `list_drives_matches_the_command`.
- [ ] **Step 2: Run them.** Expect FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run `cargo test`.** Expect PASS. Update the test count in README.
- [ ] **Step 5: Commit** `hud drives --json and list_drives; README`.

### Task 8: Check on a real volume

- [ ] **Step 1:** `hdiutil create -size 40m -fs ExFAT -volname BACKUP /tmp/hudtest.dmg && hdiutil attach /tmp/hudtest.dmg`.
- [ ] **Step 2:** In the release build, run `--snapshot 160x48 --keys 5` and expect a BACKUP row with "mirror". Run `hud actions --json | grep drives.` and expect mirror and eject but not erase.
- [ ] **Step 3:** Run `hud drive mirror ~/hud /Volumes/BACKUP/hud` twice. Expect the second run to print `0 copied`.
- [ ] **Step 4:** Start a mirror and then `hud drive eject /Volumes/BACKUP` at once. Expect eject to wait, then the volume to leave `/Volumes`.
- [ ] **Step 5:** Re-attach and run `hud drive erase /Volumes/BACKUP`. Expect it empty and still named BACKUP, ExFAT. Detach and delete the image.
- [ ] **Step 6:** `cargo build --release`, push, and update memory.
