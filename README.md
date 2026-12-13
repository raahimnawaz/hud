# HUD

A systems console for engineering work: one keyboard-driven screen that holds
your projects, the processes on your machine and the hardware designs in your
repos, and lets you act on all three. One Rust binary, about 3 MB, that also
runs from a USB stick on a machine that has never seen it.

![HUD demo](docs/demo.gif)

```bash
git clone https://github.com/raahimnawaz/hud && cd hud
./run                    # build and start hud (needs Rust; the script says how to get it)
./run install            # optional: a `hud` command you can run from anywhere
```

`./run help` lists the rest (`stick`, `test`, `update`). Without cloning:
`cargo install --git https://github.com/raahimnawaz/hud`. The screenshots are
of made-up demo projects, rendered by hud itself (`hud --snapshot 150x42 --svg FILE`).

---

## What it does

![HUD](docs/main.svg)

- **Left:** the sphere with this machine and the ones you work with; CPU per
  core, memory, network and the busiest processes, sampled once a second.
- **Middle:** your projects, and a pane with the selected project's
  **detail**, **files**, **terminal** and **jobs**.
- **Right:** the tools you have installed, what they are doing, and what their
  own CLIs report.

### Projects

Every git repo under your project roots becomes a project, with capabilities
read off disk: `install/setup.bash` means ROS 2, `docker-compose.yml`
containers, `worlds/*.wbt` Webots, `.kicad_sch` a board. `projects.yaml` only
overrides or combines. Worktrees and second clones fold into one row (`main
+1`), and the detail lists each checkout and the branches, newest first. Git
runs with `--no-optional-locks`, so looking never rewrites an index. `Engage`
opens a shell in the project with its ROS 2 overlay sourced on that shell's own
command line, the only place sourcing works.

### Files and the terminal

![Files](docs/files.svg)

`2` lists the project's files grouped by the program that uses them (KiCad,
FreeCAD, Webots, notebooks, code by language), from git, so ignored files never
show (17 ms on a 182-file repo). Each catalogue entry names the file types it
owns, so adding a tool to `apps.yaml` teaches hud its files. Enter opens a file
in its own program, through the usual confirmation and audit log. `v` switches
to an icon grid of the folder and its disks.

![Terminal](docs/terminal.svg)

`3` is a real shell in the project on its own pseudo-terminal: colours,
full-screen programs and scrollback work, and `ctrl+]` leaves.

### Jobs that outlive hud

```yaml
- id: rover
  root: ~/rover
  jobs:
    - {name: build, run: [cargo, build, --release]}
    - {name: sim, run: [./sim.sh], target: workstation, dir: ~/rover}
```

**Start build · rover** runs the job in a tmux session on its target (this
machine or a host from `config.toml`), so it keeps running after hud quits. `4`
shows every job hud started, here and on your hosts, with its state and last
lines of output; Enter attaches, `d` detaches, `x` stops (it asks first). A
restarted hud finds them again, and a finished job keeps its output and exit
status. When a job ends hud says so and posts a desktop notification
(`[jobs] notify = false` turns that off); printed progress (`45%`, `3/10`)
shows as a bar.

`run` is a list of arguments, not a shell line: use `[sh, -c, "..."]` for
pipes, or `[bash, -lc, "..."]` when a remote job needs a login environment. A
`dir` that does not exist fails the job rather than running it elsewhere. On a
Unix machine without tmux, hud runs local jobs under its own small runner,
listed and stopped the same way.

### Your machines

Hosts from `config.toml`, `~/.ssh/config` and Tailscale become points on the
sphere. The last two are checked with a plain TCP connect, so nothing logs in.
Hosts in `config.toml` are reached over SSH, so the list shows what each runs
(`linux`, `macos`, `windows`) or `OFFLINE` with ssh's reason, and offers their
power actions. A machine found under several names is listed once.

### Hardware: KiCad without KiCad

`.kicad_sch` and `.kicad_pcb` are read directly by a small S-expression reader,
with no KiCad installed: the machine reviewing a design is often not the one
that drew it. A project with a schematic shows an orderable BOM:

```
BOM  1 unfootprinted   7 parts · 5 unique · 2 sheet(s)
    2× 100nF              C1, C2
    2× 10k                R1, R2
    1× 4k7 "precision"    R10
    1× AMS1117-3.3        U2
    1× STM32F405RGTx      U1
  missing footprints: U1
```

Hierarchical sheets are followed from the root (the sheet nothing references),
power symbols and library definitions are left out, and parts without a
footprint are named.

### Drives and boards

The Drives tab (`5`) lists what is plugged in beside hud, and serial ports
named by the board behind them (`ESP32-S3`, `CH340 adapter`, or `unknown` with
its USB ids). `~/.config/hud/drives.yaml` says what a drive is for, matched by
its volume name; these ship as defaults:

```yaml
- match: BACKUP                  # case ignored; PRINTER* matches a prefix
  mirror: projects               # or a list of folders
- match: RPI-RP2                 # a Pico in bootloader mode is a drive
  newest: { ext: [uf2], from: projects, verb: Flash }
```

Rules only offer; nothing runs on plug-in. Mirror never deletes on the drive,
and any file a copy would overwrite is first saved under `snapshots/` in hud's
data folder. Copy and eject are `CAUTION`, and eject waits for a copy to that
drive to finish. Erase is `DESTRUCTIVE`: you type the drive's name, it keeps
the drive's format and name, it is refused for the boot disk and the stick,
and no agent can list or ask for it. An ESP32-S3 flashes through `esptool` as
a job; a project can name its image with `flash_image:` in projects.yaml.
Eject is macOS and Linux, erase macOS only.

### Tools and probes

About 90 engineering tools are in the catalogue (CAD, EDA, robotics, embedded,
CAE, ML and more); absent ones stay hidden until installed. Each can carry
probes that run for the selected app only, and a dead daemon reads `daemon not
running`, never a traceback. Your own entries go in `apps.yaml`:

```yaml
- id: docker
  platforms:
    macos:
      detect: { bundle: /Applications/Docker.app }
      launch: { open: /Applications/Docker.app }
      inspect:
        - { label: CONTAINERS, exec: [docker, ps, --format, "{{.Names}} {{.Status}}"],
            parse: lines, max: 6, empty: "none running" }
```

### Never stalls

The screen is drawn on one thread that never waits; git, processes, probes,
machines and actions each run on their own. In the background everything rests.

| State | CPU (one core, M-series Mac) | Memory |
|---|---|---|
| Visible, sphere at 20 fps | 3.6–5.6% | 12–15 MB |
| Window in the background | 0.5% | |

### For scripts and agents

Each command scans once, prints one JSON document and exits:

```bash
hud status --json              # projects: branch, uncommitted files, checkouts
hud status dirty --json        # only projects with uncommitted work
hud status rover --json        # one project, and only it is scanned
hud files rover --json         # rover's files by the tool that opens them
hud bom motor --json           # the KiCad BOM
hud apps docker --json         # one tool, with its probes
hud machines --json            # your machines and whether they answer
hud drives --json              # drives and ports beside hud, and their offers
hud sessions --json            # jobs, here and on your hosts
hud actions rover --json       # what hud can do for rover: id, danger, target
```

They only read. No path outside your project roots is printed, and names match
by id, name or a unique prefix. `status` takes 0.9 s across 20 projects, the
rest under 0.05 s.

`hud mcp` offers the same reads as MCP tools, so an agent finds them unasked:

```bash
claude mcp add hud -- ~/hud/target/release/hud mcp
```

Its `run_action` tool runs an action hud already offers, by id: never a
free-form command, never the terminal. Safe actions run; everything else waits
in the open hud window, marked magenta with the exact command, for a capital
`Y` (or typed `CONFIRM`). With no window open, or in observe mode, it is
refused, and every request lands in the audit log as `"actor": "agent"`.
`[agent] approval = "all"` makes safe actions wait too. Don't give an agent
write access to `~/.config/hud`: what is there decides what hud offers.

---

## Architecture

**`Host` (where a command runs) and `Platform` (how it is expressed) are
separate**, so the same backends serve "here" and "on the workstation over
SSH".

```
Host        Local | Ssh                 — the transport
Platform    MacOS | Linux | Windows     — the command vocabulary
```

Every side effect is an `Action` with a danger level, and the target host is
always named:

| Danger | Examples | Gate |
|---|---|---|
| `SAFE` | launch, open editor | runs |
| `CAUTION` | quit, sleep, compose up | `y` |
| `DESTRUCTIVE` | force-kill, compose down, shut down | type `CONFIRM` |
| `DESTRUCTIVE`, remote | shut down another host | type the host alias |

Typing is used because terminals report key presses, never releases, so a
hold-to-confirm would depend on key repeat. Quit never escalates to force-kill
on its own. On macOS, power goes through System Events, so apps are asked to
quit and hud never handles a password.

**SSH** goes through the system `ssh` with a `~/.ssh/config` alias: hud never
sees a credential. Connections are shared (`ControlMaster`), so a warm probe
takes 5.5 ms locally and 23 ms to the reference workstation over Tailscale.
`allow_power` is off per host until you turn it on.

---

## Status

```bash
./run test           # 225 tests, no KiCad or network required
```

**Portable mode** (macOS so far): `./run stick /Volumes/HUD`, then start the
stick's `hud.command`. What is verified, end to end against an empty `HOME`:

- **Nothing is written to the host.** Config, state, logs, shell history and
  SSH sockets all live in `hud-data/` on the stick.
- **Observe mode.** On a machine the stick hasn't been unlocked on, hud shows
  everything and runs nothing, not even other tools' probes, until you type the
  machine's name.
- **The audit log.** One fsynced JSON line per action: time, machine, target,
  the exact argv, danger and outcome.
- **The tamper check.** A stick with one changed byte refuses to start (a
  hash manifest; a signature is still to do).

**Not built or not verified yet:** the Linux and Windows backends (written, not
run on real machines); jobs on the reference workstation; GPU telemetry; the
Docker socket; Gerber export; Nix environments and the sidecar VM; drives and
boards; the rest of portable mode (signing, rollback, other OSes).

---

## Where it is going

A console you carry: it lives on a stick, runs on whatever computer you plug
into, starts read-only there, makes every change reviewable and reversible,
and leaves nothing behind.

```
STICK/
├── hud.command  hud.sh  hud.bat     one launcher per OS
├── bin/         hud for each OS     signed, self-contained
├── vm/          NixOS image         the sidecar, + a VM runner per OS
├── nix-cache/   package cache       projects' pinned toolchains, offline
├── hud-data/    (encrypted)         config, hosts, audit.log, snapshots/
└── manifest.sig                     signed file hashes, checked at launch
```

Three kinds of machine appear as targets: the **host** you plugged into, a
**sidecar VM** from the stick (for builds, flashing, CAN and anything risky),
and **your own workstation** over SSH. hud composes existing tools rather than
rebuilding them: **Nix** pins each project's toolchain, **SSH** reaches
everything that isn't the host, and **tmux** keeps jobs alive.

## Next steps

Done: 1 files by tool, 2 JSON commands, 3 MCP server, 4 agent actions with
approval ([design](docs/superpowers/specs/2026-12-11-agent-access-design.md)),
5 demo GIF, 6 SSH against a live host, 7 persistent sessions, 8 background
jobs and notifications, 9 drives and boards
([design](docs/superpowers/specs/2026-12-13-drives-and-boards-design.md);
board flashing still to be tried on a real board). What needs only software comes before what needs
hardware, a second machine or money.

**7. Environments and layouts.** A project with `flake.nix` gets **Enter
environment** (`nix develop` on the sidecar or workstation), and Engage builds
a tmux window split into editor, build, serial monitor and logs. Waits on Nix.

**10. Portable mode, finished.** On machines that matter an unknown USB drive
is the threat, so hud must be something IT can approve: signed binaries and a
signed manifest, Windows and Linux bundles, no secrets at rest (SSH on a
hardware key), every changed file snapshotted and revertible with one key, a
cold start under 2 s, and eject that waits on jobs. Where USB is blocked it
runs from a network share or only carries the SSH route home. Done when a clean
Windows and macOS VM run an action and a reverted change, both logged, and
nothing is left behind.

**11. Verify Linux and Windows** on real machines: power, processes, app
detection.

**12. The sidecar VM.** A NixOS image built in CI (about 300 MB), started per
session from a clean snapshot with Virtualization.framework, QEMU+KVM or
QEMU+WHPX, seeing host files only through a shared folder. It gives every host
the same Linux tools, SocketCAN included, without a reboot. hud itself stays on
the host, because the host's processes and files are what it is for.

**13. Remote GPU telemetry.** `nvidia-smi` over the shared SSH connection, to
watch VRAM when a sim starts.

**14. Gerber export and preflight** through `kicad-cli`, checked against the
parsed board.

**15. Docker via the socket**, streaming instead of polling.

**16. Project creation** from inside the console.

**17. Debug probes** (ST-Link, J-Link, CMSIS-DAP) through `probe-rs`: chip
info `SAFE`, reading flash `CAUTION`, erase and flash `DESTRUCTIVE` with the
chip typed.

**18. Firmware analysis** of `.bin`/`.elf`/`.uf2`/`.hex` with binwalk v3,
extracting only into hud's own folder.

**19. Host posture checks** in Rust: writable service files, `docker.sock`
permissions, programs listening on all interfaces.

**20. Secret scanning** of your repos with gitleaks or trufflehog
(`--no-verification`, so nothing is sent anywhere), showing only the first and
last few characters of each find.

## Keys

| Key | Action |
|---|---|
| `ctrl+p` or `:` | command palette: everything lives here |
| `enter` | the palette, narrowed to the selected project or app |
| `tab` | move between projects, the pane and systems |
| `1` `2` `3` `4` `5` | detail, files, terminal, jobs, drives (also alt+1–5) |
| `x` `d` | in jobs: stop, detach |
| `v` | in files: by tool, or the folder grid |
| `e` `c` `f` | engage, open in VS Code, reveal in Finder |
| `u` | next project with uncommitted work |
| `i` | show installed apps that aren't running |
| `ctrl+]` | leave the terminal |
| `r` `t` | refresh all, cycle theme |
| `ctrl+q` | quit, from anywhere |

`config/` has a Ghostty profile (Fira Mono, Option as Alt) and
`scripts/install-macos.sh` sets a global `Ctrl+F+U` hotkey through
Hammerspoon.
