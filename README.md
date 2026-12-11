# HUD

A systems console for engineering work. Not an app launcher — a single surface
that holds the state of your projects, the processes running on your machine,
and the hardware designs in your repos, and lets you act on all three without
leaving the keyboard.

![HUD](docs/main-lattice.svg)

```bash
git clone https://github.com/raahimnawaz/hud && cd hud
./run                    # start hud (needs uv; the script says how to get it)
./run install            # optional: a `hud` command you can run from anywhere
```

`./run help` lists the rest: `stick` builds a portable hud, `test` runs the
tests, `update` pulls the latest and refreshes packages. To try it without
cloning: `uvx --from git+https://github.com/raahimnawaz/hud hud`.

### The Rust build

hud is being rewritten in Rust in [`rs/`](rs/), and the Rust build will replace
the Python one. It already does everything below, and it adds:

- **Live vitals** in the left column: a bar for each CPU core, CPU history,
  memory, network in and out, and the top processes, sampled once a second.
- **Your machines on the sphere.** hud's own hosts, the hosts in
  `~/.ssh/config` and running Tailscale peers become points linked to this
  one. Reachability is a plain TCP connect to the SSH port: nothing logs in.
- **A file browser** (F2): an icon grid of the selected project's folder, with
  the disks it lives on underneath. Opening a file goes through the same gate
  as every other action.
- **A terminal** (F3): a real shell in the selected project. In observe mode
  it waits for the unlock. From a stick it skips the host's startup files and
  keeps its history on the stick, and every shell is in the audit log.

```bash
./run rs             # build and start the Rust hud (needs cargo)
./run rs-stick DIR   # a portable Rust hud: 2.6 MB, against 25 MB for Python
./run rs-test        # its tests
```

It reads the same config, catalogue and stick files as the Python build, so
one stick works with either. Measured on an M-series Mac, with the sphere
animating at 20 fps, the Rust process uses **4.8%** of one core (0.58 s of
CPU in 12 s) and about 11 MB of memory. This counts hud's own process only,
not the git and tool probes it starts.

The terminal profile in `config/ghostty-hud` uses **Fira Mono**, the open
font eDEX-UI used for its terminal (`brew install --cask
font-fira-mono-nerd-font`).

---

## What it actually solves

### Non-blocking async execution

The rendering loop is never allowed to stall. Every data source — `git status`
across ten repos, a process table scan, a `docker ps`, a schematic parse — runs
in a Textual Worker on its own interval, over `asyncio.create_subprocess_exec`,
under a bounded semaphore. The UI thread only ever composites.

This is enforced structurally, not by convention: plugins return `Action`
objects and never touch a subprocess themselves, so there is no path by which a
slow provider can reach the render path.

Measured on an M-series Mac:

| State | CPU (one core) |
|---|---|
| Visible, sphere animating at 20fps | **15–19%** |
| Visible, sphere disabled | **1.7%** |
| Hidden behind the hotkey | **0.6%** |

Both the animation and every plugin timer stop on `AppBlur` and resume with an
immediate refresh on `AppFocus` — the console spends most of its life hidden,
and polling for data nobody is reading is the one genuinely wasteful thing it
could do. Finding that number is also what surfaced a feedback loop where
redrawing a table re-emitted its own selection event: **27 polls in 5 seconds
against a 5-second interval.**

### Hardware automation — direct schematic parsing

`.kicad_sch` and `.kicad_pcb` are read **directly**, via a purpose-built
S-expression reader (`hud/plugins/hardware/sexpr.py`). No `kicad-cli`, no
subprocess, no GUI toolkit load — and critically, **no KiCad installation
required**. The machine reviewing a design is often not the machine that
authored it.

Selecting a project with a schematic in it gives you an orderable BOM inline:

```
BOM  1 unfootprinted   7 parts · 5 unique · 2 sheet(s)
    2× 100nF              C1, C2
    2× 10k                R1, R2
    1× 4k7 "precision"    R10
    1× AMS1117-3.3        U2
    1× STM32F405RGTx      U1
  missing footprints: U1
```

The parser handles the cases that make the difference between a BOM you can
order from and one an assembler bounces:

- **Hierarchical sheets are followed** — a BOM covering only the root sheet is
  worse than no BOM.
- **The root sheet is resolved structurally** — it is the sheet no other sheet
  references. Filesystem order is not a guide, and picking wrong silently
  produces a BOM for a fragment of the board.
- **Power symbols (`#PWR`, `#FLG`) are excluded** — annotations, not parts.
- **`lib_symbols` definitions are excluded** — library entries are not instances.
- **Manufacturing readiness is one flag**: every part has a footprint, or it
  names the ones that don't.

### Project workspaces

A project bundles repos, apps, containers, and sim/PCB files, so "start working
on the gesture bot" is one action instead of six windows. Every git repo becomes
a project automatically, with capabilities read off disk — `install/setup.bash`
means ROS 2, `docker-compose.yml` means containers, `worlds/*.wbt` means Webots.
`projects.yaml` exists to override or combine, never to get started.

Extra checkouts of the same repo don't get rows of their own: `git worktree`
folders (found through their shared `.git`) and second clones (same `origin`)
fold into the main repo's row, shown as `qss-mpcc +6`. Selecting a project
lists those checkouts with their branch and state, and the repo's local
branches newest first, with ● marking any branch that is checked out
somewhere. On the reference machine, 29 repo folders become 20 projects.

`Engage` composes the launch, including the thing that trips people up: a ROS 2
overlay can only be sourced *by the shell that will use it*, so it goes on the
launched shell's command line, not into a background step.

### Process telemetry

Per-process CPU, RSS, thread count, and uptime for every tracked application,
sampled from cached `psutil.Process` handles so `cpu_percent()` reports a real
delta rather than `0.0` forever. Plus declarative per-app probes in YAML:

```yaml
inspect:
  - { label: CONTAINERS, exec: [docker, ps, --format, "{{.Names}} {{.Status}}"],
      parse: lines, max: 6, empty: "none running" }
  - { label: IMAGES, exec: [docker, images, -q], parse: count }
```

Probes run for the **selected** app only. A dead daemon renders
`daemon not running`, never a traceback — degradation is a first-class state.

---

## Architecture

The design rests on one decision: **`Host` (where a command runs) and
`Platform` (how it is expressed) are orthogonal.**

```
Host        LocalHost | SSHHost         — the transport
Platform    MacOS | Linux | Windows     — the command vocabulary
Target      = (Host, Platform)
```

The same three platform backends serve "run it here" and "run it on the
workstation over SSH", so portability and remote control are not two projects.

Every side effect is an `Action` carrying a `Danger` level, and confirmation
scales with it — with the target host always named:

| Danger | Examples | Gate |
|---|---|---|
| `SAFE` | launch, open editor | runs immediately |
| `CAUTION` | graceful quit, sleep, compose up | single `y` |
| `DESTRUCTIVE` | force-kill, compose down, shut down | type `CONFIRM` |
| `DESTRUCTIVE` + remote | shut down another host | **type the host alias** |

> Terminals report key *press*, never key *release*. A hold-to-confirm gesture
> would depend on the user's key-repeat settings — fragility you do not want
> guarding a shutdown. Typing cannot be triggered by a stuck key.

Graceful quit is always a separate action from force-kill and never silently
escalates. On macOS, power verbs route through System Events rather than `sudo
shutdown`, so apps are asked to quit, save dialogs still appear, and **the
console never handles a password.**

### SSH

The security property is what it refuses to do: it never prompts for, parses,
stores, or transmits a credential. It shells out to the system `ssh` with a
`~/.ssh/config` alias and lets OpenSSH authenticate against your agent.
`hosts.toml` holds an alias string and nothing else. `ControlMaster`
multiplexing is mandatory, not an optimization — a polling TUI would otherwise
pay a full handshake per refresh. `allow_power` defaults to **false** per host.

### The catalogue

~90 engineering tools across CAD, EDA, robotics, embedded, networking, CAE, ML,
numerical, vision, fabrication, and dev. Absent tools are hidden but stay
loaded, so installing something later makes it appear on the next refresh.
Adding one is a few lines of YAML and no Python:

```yaml
- id: kicad
  platforms:
    macos:  { detect: { bundle: /Applications/KiCad/KiCad.app },
              launch: { open: /Applications/KiCad/KiCad.app } }
    linux:  { detect: { which: kicad }, launch: { exec: [kicad] } }
```

---

## Status

**Verified on macOS:** 17/17 end-to-end checks, including that a cancelled
shutdown confirm executes nothing at all, and 9/9 schematic-parser checks
against a hierarchical fixture.

```bash
./run test           # 27 tests, no KiCad or network required
```

**Portable mode (built, macOS only so far).** Build a stick, or any folder,
with `./run stick /Volumes/HUD`, then start hud with
that folder's `hud.command`. From source, use `uv run hud --portable /Volumes/HUD`.
What is verified:

- **Nothing is written to the host.** Config, caches, state, the audit log and
  SSH sockets all go under `hud-data/` on the stick. Two end-to-end tests run
  hud headless with `HOME` set to an empty folder, run an action, and check
  that the folder is still empty afterwards. The built binary was also launched
  by hand the same way and left the folder empty.
- **Observe mode.** On a machine this stick has not been unlocked on, hud shows
  everything but runs nothing until you type the machine's name. That covers
  other programs' tools too: the Systems panel's app probes (`code
  --version` and the like) pause, because those tools write their own logs to
  the host. VS Code's `--version` alone leaves 14 files under `~/Library` and
  `~/.vscode`, which the end-to-end test caught. `git` keeps running so the
  Projects panel still works, with `--no-optional-locks` so it never rewrites
  a repo's index. Refusing
  runs nothing and is logged. Unlocking is remembered (as a hashed machine ID)
  for later sessions.
- **The audit log.** `hud-data/audit.log` gets one JSON line per action: time,
  machine, user, target, the exact argv, danger level and outcome (done,
  failed, cancelled, denied, blocked). Each line is fsynced before the result
  is shown.
- **The tamper check.** `manifest.json` holds a SHA-256 for every bundled
  file. A stick with one changed byte refuses to start. This catches
  corruption and casual edits, not an attacker who can also rewrite the
  manifest. That needs a signature (still to do).
- **The size.** The macOS arm64 bundle is 25 MB.

**Not implemented — do not read the sections above as claiming these:**

- **GPU / VRAM telemetry.** There is no `nvidia-smi` on Apple Silicon, so this
  is inherently remote. A catalogue entry shells `nvidia-smi --query-gpu` but
  has never been run.
- **Docker socket streaming.** Container data comes from the `docker` CLI, not
  the socket. Fine at a 5-second interval; not "streaming".
- **`SSHHost`** is implemented but untested against a live remote.
- **Linux and Windows platform backends** are written against documented
  behaviour and have not been run on real hosts.
- **Gerber export / manufacturing packaging.**
- **In-console project creation** — projects are auto-derived or declared in
  YAML; there is no creation form.
- **The rest of portable mode:** Windows and Linux builds, code signing and
  a signed manifest, change with rollback, a measured cold start, and a run
  on a clean VM. See step 1.
- **The sidecar VM, Nix environments, tmux sessions, drive and board
  management, background jobs.** Planned; see Next steps.
- **The demo GIF.** `demo.tape` is ready; `brew install vhs && vhs demo.tape`.

---

## Where it is going

Today hud is a console you install on your own machine. The plan makes it a
console you carry: it lives on a USB stick, runs on whatever computer you plug
into, starts read-only there, makes every change reviewable and reversible,
and leaves nothing behind. About a third of it exists (the console, plugins,
Danger gates, the Host × Platform split, projects, the KiCad parser);
everything from the stick onward is planned, and the steps below say what
"done" means for each.

**On the stick:**

```
STICK/
├── hud.command  hud.sh  hud.bat     one launcher per OS
├── bin/         hud for each OS     self-contained, signed, no Python needed
├── vm/          NixOS image         + a VM runner per OS (the sidecar)
├── nix-cache/   package cache       the projects' pinned toolchains, for offline use
├── hud-data/    (encrypted)         config, projects, hosts, drive rules
│   ├── audit.log                    every action: time, host, command, outcome
│   └── snapshots/                   every file as it was before hud changed it
└── manifest.sig                     signed file hashes, checked at launch
```

**When it is plugged in:**

1. The launcher checks `manifest.sig`; a modified stick refuses to start.
2. Every write is pointed at the stick: config, caches, logs, the SSH
   `ControlPath`.
3. An unknown host gets **observe mode**: everything visible, nothing runs
   until you type a confirmation that names the host.
4. Plugins survey the host on their own intervals: which catalogue tools
   are installed, what is running, which projects exist, which drives and
   boards are attached.

**While it runs**, three kinds of machine appear as targets, all through the
same `Host` × `Platform` seam: the **host** you plugged into (local), the
**sidecar VM** started from the stick (SSH to a VM, for builds, flashing,
CAN and anything risky), and **your own workstation** (SSH, the fallback
when a host allows nothing to run).

**Three existing tools do the heavy lifting, each for one job; hud composes
them rather than reimplementing any:**

- **Nix** says exactly what a project needs. A project's `flake.nix` lists
  its toolchain and `flake.lock` pins every version, so the environment is
  identical on any machine. Nix runs in the sidecar VM and on your own
  machines, never on the host you plugged into (installing it needs admin);
  the VM image is itself built by Nix, and the stick carries a package cache
  so environments load offline.
- **SSH** reaches everything that is not the host: the sidecar and your
  workstation, one multiplexed connection each, authenticated by a hardware
  key.
- **tmux** keeps work alive and lays it out. It runs on the target, and
  every job hud starts there is a named session that survives hud closing
  or crashing (and, on your workstation, the stick being pulled).

**A session, end to end:** plug into a team laptop to change a strategy
parameter. hud opens in observe mode; you type the host's name to unlock it;
you edit the parameter file, and hud snapshots it to the stick, shows the
diff, applies it as a confirmed action and logs it. The model misbehaves;
one key restores the file byte for byte, also logged. A tool needs
rebuilding, so hud starts the sidecar, enters the project's Nix environment
there from the stick's cache, and runs the build in its own tmux session;
hud shows its progress, and you can attach to it, detach, or close hud
without stopping it. You eject; hud waits for jobs, flushes the log, and reports
the stick safe to pull, with nothing left on the laptop. If the laptop
blocks USB or virtualization, which a real team machine probably does, the
same session runs from an IT-approved network share, or the stick only
carries the SSH route home.

## Next steps

Ordered by what unblocks the most, not by what is easiest. Step 1 is partly
built (marked below); the rest is not built yet.

### 1. Portable mode: hud on a USB stick

The goal: plug a stick into any machine (a team laptop in a garage, a
borrowed workstation, a lab PC) and get your own console within seconds, with
your projects, hosts, tools and safety gates, without installing anything and
without leaving anything behind when you pull it out.

**A constraint first.** On machines that really matter, an unknown USB
drive is the threat model, not the convenience. Race teams, labs and
factories commonly block USB storage, run endpoint protection that stops
unsigned binaries, and route every change to a car or machine through their
own tools and change control. Portable hud has to work *inside* that, not
around it. It is a signed, read-mostly console that IT can approve once. It
never touches a car or a controller directly, and it makes every change it
does make reviewable and reversible. Where USB is blocked, the same bundle
runs from a network share, or the stick is only used to reach your own
workstation over SSH (step 2).

**Built so far** (see Status): the stick layout and launchers, redirecting
every write to the stick, observe mode, the audit log, and the hash manifest,
all on macOS. **Still to do:** Windows and Linux bundles, code signing and a
*signed* manifest, no secrets at rest, change with rollback, the trackside
profile, and a measured cold start.

What it takes:

- **A self-contained bundle per OS.** One folder at the stick root:
  `hud.command` (macOS), `hud.sh` (Linux), `hud.bat` (Windows), each
  starting a standalone binary for that OS and CPU. The binaries are built
  in CI with PyInstaller or Nuitka over a standalone Python, so the host
  needs no Python, no `uv` and no network. Windows comes first in practice:
  most team and lab machines run it, and that backend is still unexercised
  (step 8).
- **Everything lives on the stick.** `HUD_CONFIG_DIR` already exists; portable
  mode sets it to `<stick>/hud-data/` and also redirects every other write:
  Textual's cache, Python bytecode (`PYTHONDONTWRITEBYTECODE`), logs, and the
  SSH `ControlPath`, which today goes to `~/.ssh/` on the host. Done when a
  session on a clean VM leaves no new files outside the stick, checked by
  diffing the filesystem before and after.
- **Signed and verified.** Code-sign the binaries (Apple Developer ID plus
  notarization, Authenticode on Windows) so endpoint protection and
  Gatekeeper accept them, and ship a signed manifest of file hashes that hud
  checks at launch. A stick that has been tampered with refuses to start
  rather than running modified code.
- **No secrets at rest on the stick.** A lost stick must be a non-event.
  SSH uses a hardware key (YubiKey, `ed25519-sk`), so the private key never
  exists as a file. Anything else sensitive sits in an encrypted volume (APFS
  encrypted on macOS, BitLocker To Go on Windows) that the host OS unlocks,
  and hud never asks for or sees the password, the same rule it already
  follows for shutdown and SSH.
- **Observe mode on an unknown host.** The first launch on a machine hud has
  not seen starts read-only: telemetry, processes, files, projects. Actions
  unlock with one typed confirmation that names the host. The Danger gates
  then apply as usual, with the host's name in every prompt.
- **Change with rollback.** This is the feature that makes it worth carrying
  into a high-stakes room. Every file hud changes, whether a setup sheet, a
  parameter file or a strategy config, is snapshotted to the stick first and
  shown as a diff before it is applied. One key reverts it. Every action
  goes into an audit log on the stick, with time, host, user, the exact
  command and the outcome, so "what did we change before the session?" has
  an answer.
- **The catalogue adapts to the host.** Absent tools are already hidden, so
  on a team machine hud shows what that machine has (their telemetry
  viewer, their editor, their Python). A `trackside` profile can pin a short
  list of the ones that matter.
- **Fast and safe to pull out.** Cold start from a USB 3 stick under 2 s,
  measured. Eject is refused while a copy or flash is still running, and logs
  are flushed before hud reports it safe.

Done when: on a clean Windows VM and a clean macOS VM with no Python, the
stick launches hud in under 2 s, runs a project action and a reverted file
change with both in the audit log, and leaves nothing on the host.

### 2. SSH against a live host

Everything remote is gated behind this, and it is the single biggest gap
between what the architecture supports and what has actually been run.
`SSHHost` and the `Host` × `Platform` seam exist; what is missing is a real
target. On the reference setup that means `sshd` inside WSL 2 plus Tailscale —
Tailscale specifically, because WSL 2 sits behind NAT and the alternative is a
`netsh interface portproxy` rule and a forwarded router port, which is worse
security for more work. For portable mode this is the fallback when a
machine allows nothing to run locally: the stick only carries the way home.

Done when: `ssh workstation true` returns in <20ms warm under `ControlMaster`,
a remote host appears in the console, and shutting it down marks it `OFFLINE`
cleanly instead of raising.

### 3. The sidecar VM

A small Linux VM shipped on the stick: a NixOS image built in CI from its
own repo, so every stick carries the same system (about 300 MB before any
project toolchains) that hud starts and then talks to as an
`SSHHost`, so it appears in the console as a second machine next to the
host. It gives every host the same Linux toolchain, including SocketCAN for
USB CAN adapters, serial tools and flashing, without a reboot. It starts
from a clean snapshot each session, and it sees the host's files only
through a folder shared on purpose.

| Host | Runner | Needs |
|---|---|---|
| macOS (Apple Silicon included) | Virtualization.framework via a signed `vfkit` | nothing beyond the signature |
| Linux | QEMU + KVM | access to `/dev/kvm` |
| Windows | QEMU + WHPX, or `wsl --import` of the same image | the hypervisor enabled (usually admin, once) |

hud itself stays on the host, because a VM cannot see the host's processes,
apps or files, and those are what hud is for. Considered and dropped:
booting the stick as its own OS. It needs a reboot, which rules out a live
machine; Secure Boot rejects unsigned images; and Apple Silicon Macs cannot
boot Linux from USB at all. A pentest distro such as BlackArch as the base
was dropped too: tens of gigabytes, almost none of it engineering tooling,
and offensive tools on a team machine break most IT policies.

Project toolchains come from a package cache on the stick (a Nix binary
cache holding the closures of each project's `flake.lock`), so nothing needs
the network. That is what drives the stick's size: a ROS toolchain alone can
run to several GB, so a stick holding a few projects wants 64 GB or more.

Done when: on this Mac and on a Linux box, hud starts the sidecar in under
5 s, lists it as a target, runs a build there as a job, and passes a USB
serial device through to it; rebuilding the image from the same commit gives
the same store paths.

### 4. Project environments and persistent sessions

**Environments.** The projects plugin already reads capabilities off disk;
`flake.nix` becomes one. Such a project gets **Enter environment**, which
runs `nix develop` on the chosen target (sidecar or workstation), pinned by
its `flake.lock`. Projects without a flake keep working as today.

**Sessions.** Every job hud starts on a target is a tmux session named
`hud·<project>·<job>`. hud lists them in a panel from `tmux ls -F`, shows
each one's last lines from `tmux capture-pane` without attaching, and offers
**Attach** (a real terminal running `ssh -t <target> tmux attach -t …`),
**Detach** and **Stop** (`CAUTION`). Restarting hud finds the sessions still
running and picks them up again.

**Layouts.** **Engage** on a project with a flake builds one tmux window inside
that environment, split into editor, build, serial monitor and logs, from a
per-project layout in `projects.yaml` with a sensible default.

Done when: a build started from hud keeps running after hud quits, hud
reattaches to it on restart and shows its output, and Engage produces the
same layout on the sidecar and on the workstation.

### 5. Commit the safety tests

The schematic parser has real tests because it is pure and machine-independent.
The async layer, the confirmation gates and the catalogue rely on end-to-end
scripts run by hand, and the "17/17 checks" above are not in the repo. The
confirmation gates come first: "a cancelled shutdown executes nothing" is the
one property where a regression is unacceptable, and portable mode adds two
more of the same kind. "Observe mode runs nothing" is now tested
(`tests/test_portable.py`). "A revert restores the file byte for byte" is not
tested yet.

### 6. Other drives and boards

A plugin for the drives and devices plugged in *alongside* the stick:

- **Drives:** list mounted removable volumes (name, size, free space, file
  system) by polling `psutil.disk_partitions()`, which is cheap and keeps the
  render path clear. Per-drive rules in YAML, matched by label or UUID: mirror
  a project to a `BACKUP` drive when it appears, offer the newest G-code for a
  printer SD card. Open and list are `SAFE`, copy and eject `CAUTION`, erase
  and mirror-with-delete `DESTRUCTIVE` with the volume name typed. Rules only
  copy *to* a drive from folders you named; hud never opens or runs anything
  from a drive on its own.
- **Flashing:** boards that mount as a drive in bootloader mode (RP2040
  `RPI-RP2`, ESP32-S3, micro:bit) are recognised, with "flash the latest
  build" as one action.
- **Serial:** list `/dev/tty.usbmodem*` and COM ports with the board named
  (Arduino, ESP32, STM32 by USB vendor ID), open a serial monitor, and flash
  through PlatformIO when it is installed.

### 7. Background jobs and notifications

On the sidecar and remote targets, jobs are the tmux sessions from step 4,
which already persist; this step adds what tmux does not: progress where it
can be read (copy sizes, flash stages), a system notification when a job
finishes or fails, and cancelling from the palette. Work that runs on the
host itself, such as copying to a drive, needs its own small runner,
because nothing is installed there to keep it alive. Steps 1 and 6 both need
this: eject waits on running jobs, and a flash should not tie up the
console.

### 8. Verify Linux and Windows

The platform backends are written and unexercised. Each needs one session on a
real host confirming power verbs, process enumeration, and app detection. Until
then they should be treated as untested code that happens to compile. Portable
mode makes Windows the priority.

### 9. Remote GPU telemetry

Directly unblocked by (2), and what makes the "unified compute telemetry" claim
honest rather than aspirational. `nvidia-smi --query-gpu=utilization.gpu,
memory.used,memory.total --format=csv,noheader` over a multiplexed connection,
sampled on its own interval, plotted as a braille sparkline. The point is
watching VRAM when a sim workload launches — which is exactly the case that
cannot be measured locally on Apple Silicon.

### 10. Gerber export and manufacturing preflight

The BOM half of the hardware pipeline is done; this is the other half. Export
via `kicad-cli pcb export gerbers` when KiCad is present, zip the output, and
run a preflight against the board summary already parsed from `.kicad_pcb` —
copper layer count, unfootprinted parts, missing drill file. Unlike BOM
extraction this genuinely needs KiCad installed, because Gerber generation is
not something to reimplement. The zip can then go out through step 6.

### 11. Docker via the socket

Replace CLI polling with the Unix socket, so container state streams rather
than being sampled every five seconds. Also removes a process spawn per probe.
Worth doing after (2) so the same code path serves a remote Docker host.

### 12. In-console project creation

Projects are auto-derived or hand-written in YAML today. A creation form —
name, root, pick repos, pick apps, pick containers — closes the loop so the
console can define work as well as display it.

### 13. The demo GIF

`demo.tape` is ready (`brew install vhs && vhs demo.tape`);; a moving demo is
what a terminal tool needs most.

## Keys

| Key | Action |
|---|---|
| `ctrl+p` | command palette — everything lives here |
| `r` | refresh all |
| `t` | cycle theme (`lattice`, `gotham`, `arc-reactor`, `matrix`) |
| `ctrl+q` | quit |

Global hotkey `Ctrl+F+U` via Hammerspoon (`scripts/install-macos.sh`). `Ctrl`
is a modifier but `F` and `U` are both ordinary keys, so a three-key chord needs
a raw event tap; the tap holds `Ctrl+F` for 400ms and replays it if `U` never
arrives, so readline's forward-char and kill-line both still work.
