# HUD

A systems console for engineering work. Not an app launcher: a single surface
that holds the state of your projects, the processes running on your machine,
and the hardware designs in your repos, and lets you act on all three without
leaving the keyboard. One Rust binary, about 3 MB, that also runs from a USB
stick on a machine that has never seen it.

![HUD demo](docs/demo.gif)

```bash
git clone https://github.com/raahimnawaz/hud && cd hud
./run                    # build and start hud (needs Rust; the script says how to get it)
./run install            # optional: a `hud` command you can run from anywhere
```

`./run help` lists the rest: `stick` builds a portable hud, `test` runs the
tests, `update` pulls the latest and rebuilds. To install without cloning:
`cargo install --git https://github.com/raahimnawaz/hud`.

The screenshots come from a folder of made-up demo projects, rendered by hud
itself (`hud --snapshot 150x42 --svg FILE`).

---

## What it does

### One screen

![HUD](docs/main.svg)

- **Left column:** the sphere, with this machine and the machines you work
  with; a clock; a bar for each CPU core and CPU history; memory; network in
  and out; the busiest processes. Sampled once a second.
- **Middle:** your projects, and under them a pane with three tabs: the
  selected project's **detail**, its **files**, and a **terminal** in it.
- **Right:** the tools you have installed, what they are doing, and what
  their own CLIs report.

### Projects

Every git repo under your project roots becomes a project, with
capabilities read off disk: `install/setup.bash` means ROS 2,
`docker-compose.yml` means containers, `worlds/*.wbt` means Webots,
`.kicad_sch` means a board. `projects.yaml` exists to override or combine,
never to get started.

Extra checkouts of the same repo don't get rows of their own: `git worktree`
folders (found through their shared `.git`) and second clones (same `origin`)
fold into the main repo's row, shown as `main +1`. The detail lists those
checkouts with their branch and state, and the repo's branches newest first,
with ● marking any branch checked out somewhere. On the reference machine, 29
repo folders become 20 projects. Git runs with `--no-optional-locks`, so
looking at a repo never rewrites its index.

`Engage` composes the launch, including the thing that trips people up: a ROS 2
overlay can only be sourced *by the shell that will use it*, so it goes on the
launched shell's command line, not into a background step.

### Files and the terminal

![Files](docs/files.svg)

Press `2` for the selected project's files grouped by the program that uses
them: KiCad boards, FreeCAD parts, Webots worlds, notebooks, source code by
language, then a count of everything else. Each catalogue entry lists the
file types it owns (`files: [kicad_sch, kicad_pcb, ...]`), so adding a tool
to `apps.yaml` teaches hud its files too; your entries win over the
catalogue's. The list comes from git (committed and new files, never ignored
ones; 17 ms on a 182-file repo), newest first, capped at 5,000 files. Enter
opens a group, and Enter on a file opens it in its own program (`open -a
KiCad.app` on a Mac), or with the system opener if that program is not
installed. A program started by a command line rather than an app bundle
needs to say how it takes a file, e.g. `open_file: [rviz2, -d, "{}"]`;
without that, the system opener is used. Opening a file goes through the same confirmation and audit path
as every other action.

`v` switches to an icon grid of the folder, with the disks it lives on
underneath: Enter opens a folder or a file, ⌫ goes up, `.` shows hidden
files, `o` reveals the file in Finder.

![Terminal](docs/terminal.svg)

Press `3` for a real shell in the selected project, on its own
pseudo-terminal: colours, full-screen programs and scrollback
(shift+PageUp) work. Inside it every key belongs to the shell; `ctrl+]`
leaves. On a stick in observe mode it waits for the unlock, it skips the
host's shell startup files, and it keeps its history on the stick.

### Jobs that outlive hud

Projects in `projects.yaml` can name jobs:

```yaml
- id: rover
  root: ~/rover
  jobs:
    - {name: build, run: [cargo, build, --release]}
    - {name: sim, run: [./sim.sh], target: workstation, dir: ~/rover}
```

`run` is a list of arguments, not a shell line: for pipes or `&&`, write
`[sh, -c, "..."]`, or `[bash, -lc, "source ... && colcon build"]` for a
remote job that needs a login environment (remote jobs get the tmux
server's environment, not your login shell's). A `dir` that does not exist
fails the job instead of running it somewhere else.

**Start build · rover** in the palette runs the job in a tmux session on its
target (this machine, or a host from `config.toml`), so it keeps running
after hud quits. Press `4` for the JOBS tab: every job hud started, here and
on your hosts, with its state, age and its last lines of output, read with
`tmux capture-pane` without attaching. Enter attaches in a real terminal
(`ssh -t` for a remote job), `d` detaches whoever is attached, `x` stops it
(`CAUTION`, so it asks). A restarted hud finds the jobs again. A finished
job keeps its output and exit status until you start it again or clear it.

When a job ends while hud is open, hud says so (`build · rover failed ·
exit 3`) and posts a desktop notification; `[jobs] notify = false` keeps the
notification off. Progress that a job prints (`45%`, `3/10`) shows as a bar
in its row. **Cancel** is a word for Stop on a running job, so `:cancel
build` finds it.

On a machine without tmux (a borrowed one, a stick), local jobs run under
hud's own small runner instead: a detached watcher that keeps the output in
a log and the exit status in a file under hud's state folder, and is listed,
followed (`tail -f`) and stopped the same way. Unix only; on Windows, local
jobs need tmux.

With three jobs running, `hud sessions --json` takes a median 22 ms (debug
build) and one `tmux list-sessions` 4.2 ms. hud reaches a host for its jobs
only while it is online and a job targets it, it has sessions, or the JOBS
tab is open.

### Your machines on the sphere

hud's own hosts, the hosts in `~/.ssh/config` and running Tailscale peers
become points on the sphere, linked to this one, with a list underneath.
Hosts from `~/.ssh/config` and Tailscale are checked with a plain TCP
connect to the SSH port: nothing logs in. Hosts you add to `config.toml`
are reached over SSH itself, through the shared connection, so the list
shows what each one runs (`linux`, `macos`, `windows`) or `OFFLINE` with
ssh's reason, and hud offers their power actions while they answer. Each
machine keeps the same spot between scans.

### Hardware: direct schematic parsing

`.kicad_sch` and `.kicad_pcb` are read **directly**, with a purpose-built
S-expression reader (`src/kicad/sexpr.rs`). No `kicad-cli`, no subprocess,
and **no KiCad installation required**. The machine reviewing a design is
often not the machine that authored it.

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

- **Hierarchical sheets are followed.** A BOM covering only the root sheet is
  worse than no BOM.
- **The root sheet is resolved structurally.** It is the sheet no other sheet
  references. Filesystem order is not a guide, and picking wrong silently
  produces a BOM for a fragment of the board.
- **Power symbols (`#PWR`, `#FLG`) are excluded.** Annotations, not parts.
- **`lib_symbols` definitions are excluded.** Library entries are not instances.
- **Manufacturing readiness is one flag**: every part has a footprint, or it
  names the ones that don't.

### Process telemetry and app probes

CPU, memory and uptime for every tracked application, plus declarative
per-app probes in YAML:

```yaml
inspect:
  - { label: CONTAINERS, exec: [docker, ps, --format, "{{.Names}} {{.Status}}"],
      parse: lines, max: 6, empty: "none running" }
  - { label: IMAGES, exec: [docker, images, -q], parse: count }
```

Probes run for the **selected** app only. A dead daemon renders
`daemon not running`, never a traceback: degradation is a first-class state.

### Never stalls, and rests when hidden

The screen is drawn on one thread and never waits on anything. Git across
every repo, the process table, app probes, machine checks and the vitals each
run on their own thread and post finished snapshots; actions run on threads
of their own and report back. When the terminal window goes to the
background, the sphere stops and every sampler and scanner rests; focus
coming back refreshes everything at once.

Measured on an M-series Mac (hud's own process; the git and tool commands it
starts are not counted):

| State | CPU (one core) | Memory |
|---|---|---|
| Visible, sphere animating at 20 fps | **3.6–5.6%** over four runs | 12–15 MB |
| Window in the background | **0.5%** | |

The Python version this replaced used 15–21% visible, and 56 MB.

### For scripts and agents: JSON commands

The same reads, without the screen: each command scans once, prints one JSON
document and exits, so a script or an AI agent can use hud from a shell.

```bash
hud status --json              # projects: branch, uncommitted files, checkouts, tags
hud status dirty --json        # only projects with uncommitted files, in any checkout
hud files rover --json         # rover's files grouped by the tool that opens them
hud bom motor --json           # the KiCad BOM: lines, quantities, missing footprints
hud apps --json                # installed and running tools
hud apps docker --json         # one tool, with its probes (containers, images, ...)
hud machines --json            # your machines and whether they answer
hud sessions --json            # jobs running in tmux, here and on your hosts
hud actions rover --json       # what hud can do for rover: id, danger, target
```

Every document starts with `"schema": 1`, the hud version and `"mode"`.
Project roots are absolute and paths inside a project are relative. A
project or app is named by its id or name, in any case, or a unique prefix;
an unknown or ambiguous name exits 2 and lists the candidates on stderr. No
path outside the project roots is printed: actions carry no argv, and app
install paths are left out. These commands only read: they run no actions
and write nothing. On a stick, observe mode applies: tools' probes stay
paused and `"mode"` says `"observe"`.

Each repo and checkout in `status` lists its uncommitted files under
`changes` (path, `state` such as `modified` or `untracked`, and `staged`),
up to 50; `dirty` is always the full count. In `files`, each group carries a
`count`, unassigned files an `other_count`, and every file `modified_age_s`
(seconds ago) next to its `modified` time.

On this Mac, across 20 real projects, `status` takes 0.9 s and the others
under 0.05 s.

### For agents: an MCP server

`hud mcp` offers the same reads as tools over stdio, so an agent such as
Claude Code finds them without being told the commands. To add it to
Claude Code:

```bash
claude mcp add hud -- ~/hud/target/release/hud mcp
```

The tools are `list_projects`, `project_files`, `project_bom`, `list_apps`,
`list_machines`, `list_actions` and `audit_tail` (the last lines of the
audit log, without the error text, which can quote any path). Each returns
the same document as the matching JSON command, and any path outside the
project roots is cut to its file name wherever it appears. A burst of
calls reuses one scan for 5 s. Requests are answered one at a time, so a
`list_machines` waiting on a slow host, or a `run_action` waiting for
your answer, holds up the next call. The protocol is written by hand, so
the binary stays small enough for a stick and needs no async runtime.

### Agent actions, with your approval

One more tool, `run_action`, runs an action hud offers, by its id from
`list_actions`; never a free-form command, never the built-in terminal.

- **Unasked:** revealing a project in the file manager, launching an app,
  and `apps.yaml` actions you marked `danger: safe`.
- **Asked, in the open hud window:** everything else, including engage
  (it opens a terminal and sources the project's own scripts) and VS Code
  (it can run tasks on open). The request appears in magenta with the
  exact command. Approve with a capital `Y`, or by typing `CONFIRM` for a
  DESTRUCTIVE action; `esc` denies. Keys in the dialog's first second are
  ignored, and it never opens while you are typing in the shell. With no
  hud window open, the request is refused.
- **Refused:** everything, in observe mode.

Every request is in the audit log with `"actor": "agent"`, refusals and
unknown ids included, and the sphere pulses magenta while an agent's
action runs. The window listens on an owner-only socket and runs its own
copy of the action it looks up, so nothing sent to it can name a command.

```toml
[agent]
approval = "all"   # SAFE actions wait for you too
timeout = 120      # seconds a request waits before it lapses
```

hud's config folder is trusted: an agent that can write `~/.config/hud`
can change what hud offers, so don't give it write access there.

---

## Architecture

The design rests on one decision: **`Host` (where a command runs) and
`Platform` (how it is expressed) are orthogonal.**

```
Host        Local | Ssh                 — the transport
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
A host in `config.toml` (`[hosts.workstation]`) holds an alias and nothing
else. `ControlMaster`
multiplexing is mandatory, not an optimization — a polling TUI would otherwise
pay a full handshake per refresh. `allow_power` defaults to **false** per host.

Measured against an sshd on this machine (127.0.0.1, so real hosts add
their network round trip): the first probe, with the handshake, takes
162 ms; a warm `ssh workstation true` through the shared connection
averages 5.5 ms over 100 runs. When hud runs with a home that is not the
account's (a stick, a test), ssh is pointed at that home's `.ssh/config`,
`known_hosts` and control sockets; its default key files still come from
the account's `~/.ssh` unless that config names others, and
`/etc/ssh/ssh_config` is skipped. With the account's own home, your ssh
settings are used as they are. An agent's local action never waits on a
probe: hud reaches a host only for that host's own power actions.

### The catalogue

~90 engineering tools across CAD, EDA, robotics, embedded, networking, CAE, ML,
numerical, vision, fabrication, and dev. Absent tools are hidden but stay
loaded, so installing something later makes it appear on the next refresh.
Adding one is a few lines of YAML and no code. Put your own in `apps.yaml`
in the config folder; an entry with the same `id` replaces the shipped one.

```yaml
- id: kicad
  platforms:
    macos:  { detect: { bundle: /Applications/KiCad/KiCad.app },
              launch: { open: /Applications/KiCad/KiCad.app } }
    linux:  { detect: { which: kicad }, launch: { exec: [kicad] } }
```

---

## Status

```bash
./run test           # 182 tests, no KiCad or network required
```

Three of them run the real binary end to end against a fresh stick and an
empty `HOME`: an unknown machine runs nothing and writes nothing; unlocking
runs the action, logs both and is remembered; a stick with one changed byte
refuses to start. The rest cover the parser, the gates, git parsing, the
shell and the file browser.

**Portable mode (built, macOS only so far).** Build a stick, or any folder,
with `./run stick /Volumes/HUD`, then start hud with that folder's
`hud.command`. A built hud can also copy itself: `hud --make-stick DIR`.
What is verified:

- **Nothing is written to the host.** Config, caches, state, the audit log,
  shell history and SSH sockets all go under `hud-data/` on the stick. The
  end-to-end tests check that the fake `HOME` is still empty afterwards.
- **Observe mode.** On a machine this stick has not been unlocked on, hud shows
  everything but runs nothing until you type the machine's name. That covers
  other programs' tools too: the app probes (`code --version` and the like)
  pause, because those tools write their own logs to the host. VS Code's
  `--version` alone leaves 14 files under `~/Library` and `~/.vscode`. The
  terminal waits for the unlock too. Refusing runs nothing and is logged.
  Unlocking is remembered (as a hashed machine ID) for later sessions.
- **The audit log.** `hud-data/audit.log` gets one JSON line per action: time,
  machine, user, target, the exact argv, danger level and outcome (done,
  failed, cancelled, denied, blocked, unlocked). Each line is fsynced before
  the result is shown. Every shell opened is logged too; what is typed in it
  is not.
- **The tamper check.** `manifest.json` holds a SHA-256 for every bundled
  file. A stick with one changed byte refuses to start. This catches
  corruption and casual edits, not an attacker who can also rewrite the
  manifest. That needs a signature (still to do).
- **The size.** The macOS arm64 binary is 2.8 MB.

**Not implemented. Do not read the sections above as claiming these:**

- **GPU / VRAM telemetry.** There is no `nvidia-smi` on Apple Silicon, so this
  is inherently remote. A catalogue entry shells `nvidia-smi --query-gpu` but
  has never been run.
- **Docker socket streaming.** Container data comes from the `docker` CLI, not
  the socket. Fine at a 5-second interval; not "streaming".
- **SSH hosts** run against a live sshd in the tests (a throwaway one on
  127.0.0.1 with its own keys) and against the reference workstation:
  WSL 2 on a Windows PC, reached over Tailscale.
- **Linux and Windows platform backends** are written against documented
  behaviour and have not been run on real hosts.
- **Gerber export / manufacturing packaging.**
- **In-console project creation.** Projects are auto-derived or declared in
  YAML; there is no creation form.
- **The rest of portable mode:** Windows and Linux builds, code signing and
  a signed manifest, change with rollback, a measured cold start, and a run
  on a clean VM. See step 10.
- **Agent access:** files by tool (step 1), the JSON commands (step 2) and
  the MCP server (step 3) are built; agent actions behind the owner's
  approval (step 4) are built.
- **Jobs** (steps 7 and 8) run against tmux 3.8 on this Mac and a throwaway
  sshd in the tests. They have not yet run on the reference workstation
  (tmux 3.4 in WSL), which shut itself down each time it was tried.
- **The sidecar VM, Nix environments, tmux layouts, drive and board
  management.** Planned; see Next steps.

---

## Where it is going

Today hud is a console you install on your own machine. The plan makes it a
console you carry: it lives on a USB stick, runs on whatever computer you plug
into, starts read-only there, makes every change reviewable and reversible,
and leaves nothing behind. The console, the Danger gates, the Host × Platform split, projects, the
KiCad parser and the first slice of the stick exist; the rest is planned, and the steps below say what
"done" means for each.

**On the stick:**

```
STICK/
├── hud.command  hud.sh  hud.bat     one launcher per OS
├── bin/         hud for each OS     one self-contained binary each, signed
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
4. Scanners survey the host on their own intervals: which catalogue tools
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

Steps 1–4 make hud usable by an AI agent, under the same gates as its
owner; they need nothing beyond this Mac. Step 1 is built. Steps 17–20 (debug
probes, firmware analysis, host posture, secret scanning) came later and sit
at the end for now; 18–20 need only software and could move ahead of the
hardware steps. After them, the order puts what needs only
software before what needs hardware, a second machine or money (step 10's
signing needs an Apple Developer ID). Step 10 is partly built (marked
below); the rest is not built yet. The design for steps 1–4 is in
[docs/superpowers/specs](docs/superpowers/specs/2026-12-11-agent-access-design.md).

### 1. Project files by tool (done)

One view per project of its files, grouped by the program that uses them:
KiCad boards, FreeCAD parts, Webots worlds, notebooks, and source code by
language. Each catalogue entry lists the file types it owns (`files:`), so
adding a tool teaches hud its files too. The scan is `git ls-files` (tracked
plus new, never ignored files; 17 ms on a 182-file repo), on the scanner
thread. The Files tab opens on this view; `v` switches to the folder grid.
Enter opens a file in its own program, through the usual gate and audit log.
Cloud-only files (Onshape) are out of scope: a disk scan cannot see them.

Done when: the demo projects show their KiCad, Webots, notebook and code
files grouped and newest first, ignored files are absent, and Enter on a
schematic opens KiCad.

### 2. hud for agents: JSON commands (done)

hud should be usable by an AI agent, not only by a person. One-shot
commands that scan once, print JSON and exit: `hud status`, `files`, `bom`,
`apps`, `machines` and `actions`, each with `--json`. Every document carries
`"schema": 1`. Portable mode and observe mode apply as everywhere else.

Done when: an agent can answer "which projects have uncommitted work, and
what does motor-driver's BOM need" from these commands alone.

### 3. An MCP server (done)

`hud mcp` serves the same reads as MCP tools over stdio, so an agent finds
them without being told the commands (`claude mcp add hud -- hud mcp`).
Hand-written rather than an SDK, to keep the binary small enough for a
stick and free of an async runtime.

Done when: Claude Code lists hud's tools and gets the same JSON as step 2.

### 4. Agent actions, with the owner's approval (done)

What hud adds over an agent's own shell is the gate. An agent may run only
the actions hud already offers, by id; never a free-form command, never the
built-in terminal. SAFE actions run. CAUTION and DESTRUCTIVE ones appear in
the open hud window, marked in magenta as coming from an agent, with the
exact command, and need the same `y` or typed `CONFIRM` as the owner's; with
no hud open they are refused. Observe mode refuses everything. Every call is
in the audit log with `"actor": "agent"`, refusals included. An agent can
never approve its own action.

This step also takes the rest of the safety tests: "a cancelled confirm
runs nothing", driven through the real binary like `tests/safety.rs`, for
the owner and the agent alike ("a revert restores the file byte for byte"
waits on change-with-rollback in step 10). And the sphere pulses magenta
when an action runs, so an agent's action is visible at a glance.

Done when: those tests pass, and a denied or timed-out request runs nothing.

### 5. The demo GIF (done)

`docs/demo.gif` and the screenshots come from a made-up machine, never the
real one: `docs/demo/demo.sh shots` regenerates the screenshots and
`docs/demo/demo.sh gif` records the GIF with vhs. The script builds a
throwaway home with invented projects, apps and SSH hosts, and turns on
three settings that keep a shared screen clean anywhere:

```toml
[general]
name = "workbench"     # the machine name the top bar shows
[machines]
tailscale = false      # leave Tailscale peers off the list
[vitals]
processes = "apps"     # list only the processes of apps hud knows
```

### 6. SSH against a live host (done)

Hosts in `config.toml` are reached over SSH, show what they run, take
power actions behind the typed alias and `allow_power`, and read
`OFFLINE` with ssh's reason when they go down. The tests run all of it
against a throwaway sshd on 127.0.0.1: the platform read, the control
master reused (a warm `ssh workstation true` averages 5.5 ms), and a host
taken down marked offline without an error.

On the reference workstation, `sshd` inside WSL 2 reached over Tailscale
from a Mac, hud reads the host as `linux`, a warm `ssh workstation true`
takes a median 23 ms (19–28 ms over 30 runs; the 20 ms target assumed a
LAN, and this goes over Tailscale), and shutting WSL down turns the row
`OFFLINE` with ssh's reason. One machine found under several names (hud's
config, `~/.ssh/config`, Tailscale) is listed once. Tailscale specifically, because WSL 2 sits behind NAT and the
alternative is a `netsh interface portproxy` rule and a forwarded router
port, which is worse security for more work. For portable mode this is the
fallback when a machine allows nothing to run locally: the stick only
carries the way home.

### 7. Project environments and persistent sessions (sessions done)

**Environments** and **Layouts** wait on Nix, which needs installing on the
workstation (it asks for the owner's password) or the sidecar (step 12).
**Sessions** are built, as described below and under
[Jobs that outlive hud](#jobs-that-outlive-hud).

**Environments.** The projects panel already reads capabilities off disk;
`flake.nix` becomes one. Such a project gets **Enter environment**, which
runs `nix develop` on the chosen target (sidecar or workstation), pinned by
its `flake.lock`. Projects without a flake keep working as today.

**Sessions.** Every job hud starts on a target is a tmux session named
`hud-<project>-<job>-<hash>`: tmux turns `·`, `.` and `:` in a name into
`_`, so the names are plain ASCII, and the four hex digits of a hash keep
`a-b`/`c` and `a`/`b-c` apart. hud lists them in the JOBS tab from `tmux ls
-F` (fields split by `|~|`, because tmux 3.8 prints a tab as `_`), shows
each one's last lines from `tmux capture-pane` without attaching, and offers
**Attach** (a real terminal running `ssh -t <target> tmux attach -t …`),
**Detach** and **Stop** (`CAUTION`). Restarting hud finds the sessions still
running and picks them up again. `remain-on-exit` keeps a finished job's
pane, so its output and exit status stay readable. Starting a job that is
already running leaves it alone.

Built and tested: a job keeps running after hud exits and a new hud picks it
up with its output; a finished job keeps its exit status; Stop asks first;
the same works on a remote host over the test sshd; agents see the job
actions but cannot run them unapproved. One thing found on the way: on a Mac
used as a remote host, `ssh host tmux` does not find Homebrew's tmux,
because `/opt/homebrew/bin` is not on the PATH a non-login ssh command gets.
hud says so instead of reporting no jobs. Not yet done: a run on the
reference workstation.

**Layouts.** **Engage** on a project with a flake builds one tmux window inside
that environment, split into editor, build, serial monitor and logs, from a
per-project layout in `projects.yaml` with a sensible default.

Done when: a build started from hud keeps running after hud quits, hud
reattaches to it on restart and shows its output (done, on this Mac and the
test sshd), and Engage produces the same layout on the sidecar and on the
workstation (with step 12).

### 8. Background jobs and notifications (done)

Built: the announcement and desktop notification when a job ends
(`osascript` on a Mac, `notify-send` on Linux), progress read from the
output, cancel from the palette, and the runner for machines without tmux.
The runner's watcher holds a lock on the job's folder for as long as it
lives, and a job counts as running only while that lock is held: a pid on
its own can outlive its process and name someone else's program later, and
hud must never signal that. Stop ends the job's whole process group, with
KILL after 3 s for a job that ignores TERM. Two starts at once leave one
job. The tests cover each of these, including a stale job folder whose pid
now belongs to an unrelated process (left untouched) and a run with no tmux
on the PATH. Drive copies and flashing (steps 9 and 10) are not built yet;
they will run as jobs. What this step was planned as:

On the sidecar and remote targets, jobs are the tmux sessions from step 7,
which already persist; this step adds what tmux does not: progress where it
can be read (copy sizes, flash stages), a system notification when a job
finishes or fails, and cancelling from the palette. Work that runs on the
host itself, such as copying to a drive, needs its own small runner,
because nothing is installed there to keep it alive. Steps 9 and 10 both need
this: eject waits on running jobs, and a flash should not tie up the
console.

### 9. Other drives and boards

A panel for the drives and devices plugged in *alongside* the stick:

- **Drives:** the file view already lists mounted volumes with their free
  space; this adds file system and removable flags, polled off the render
  thread. Per-drive rules in YAML, matched by label or UUID: mirror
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

### 10. Portable mode: hud on a USB stick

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
workstation over SSH (step 6).

**Built so far** (see Status): the stick layout and launchers, redirecting
every write to the stick, observe mode, the audit log, the hash manifest and
a terminal that keeps its history on the stick, all on macOS. **Still to do:** Windows and Linux bundles, code signing and a
*signed* manifest, no secrets at rest, change with rollback, the trackside
profile, and a measured cold start.

What it takes:

- **A self-contained bundle per OS.** One folder at the stick root:
  `hud.command` (macOS), `hud.sh` (Linux), `hud.bat` (Windows), each
  starting the hud binary for that OS and CPU. Rust makes this one
  self-contained file per target (about 3 MB), built in CI, so the host
  needs nothing installed and no network. Windows comes first in practice:
  most team and lab machines run it, and that backend is still unexercised
  (step 11).
- **Everything lives on the stick.** Done for config, state, logs, shell
  history and the SSH `ControlPath`, and tested against an empty `HOME`.
  Still to do: a session on a clean VM that leaves no new files outside the
  stick, checked by diffing the filesystem before and after.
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

Done when: on a clean Windows VM and a clean macOS VM, the
stick launches hud in under 2 s, runs a project action and a reverted file
change with both in the audit log, and leaves nothing on the host.

### 11. Verify Linux and Windows

The platform backends are written and unexercised. Each needs one session on a
real host confirming power verbs, process enumeration, and app detection. Until
then they should be treated as untested code that happens to compile. Portable
mode makes Windows the priority.

### 12. The sidecar VM

A small Linux VM shipped on the stick: a NixOS image built in CI from its
own repo, so every stick carries the same system (about 300 MB before any
project toolchains) that hud starts and then talks to as an
SSH host, so it appears in the console as a second machine next to the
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
the same store paths. Step 7's environments and layouts are checked here
too: Enter environment and Engage on a flake project give the same result
on the sidecar and on the workstation.

### 13. Remote GPU telemetry

Directly unblocked by step 6, and what makes the "unified compute telemetry" claim
honest rather than aspirational. `nvidia-smi --query-gpu=utilization.gpu,
memory.used,memory.total --format=csv,noheader` over a multiplexed connection,
sampled on its own interval, plotted as a braille sparkline. The point is
watching VRAM when a sim workload launches — which is exactly the case that
cannot be measured locally on Apple Silicon.

### 14. Gerber export and manufacturing preflight

The BOM half of the hardware pipeline is done; this is the other half. Export
via `kicad-cli pcb export gerbers` when KiCad is present, zip the output, and
run a preflight against the board summary already parsed from `.kicad_pcb` —
copper layer count, unfootprinted parts, missing drill file. Unlike BOM
extraction this genuinely needs KiCad installed, because Gerber generation is
not something to reimplement. The zip can then go out through step 9.

### 15. Docker via the socket

Replace CLI polling with the Unix socket, so container state streams rather
than being sampled every five seconds. Also removes a process spawn per probe.
Worth doing after step 6 so the same code path serves a remote Docker host.

### 16. In-console project creation

Projects are auto-derived or hand-written in YAML today. A creation form —
name, root, pick repos, pick apps, pick containers — closes the loop so the
console can define work as well as display it.

### 17. Debug probes with probe-rs

A panel for attached debug probes (ST-Link, J-Link, CMSIS-DAP) and the
microcontroller behind each, through `probe-rs` (`probe-rs list`, `probe-rs
info`). Each probe becomes a target in the existing host → target → action
flow, and probe-rs's operations map onto hud's gates:

| Operation | Gate |
|---|---|
| list probes, chip info, readout-protection check where probe-rs supports it | `SAFE` |
| read or dump flash | `CAUTION` (it copies the firmware off the board) |
| erase, flash a build | `DESTRUCTIVE`, with the chip name typed |

`probe-rs info` attaches to the target, which can halt a running core on
some chips; whether "info" is truly harmless on a running board needs
checking on real hardware before it is marked `SAFE`. This overlaps step 9's
flashing and should share its "flash the latest build" action. Through steps
2–4 an agent can list probes and read chip info; erase and flash always need
the owner's typed confirmation. Needs: a probe and a board to test with.

### 18. Firmware images in the Files tab: binwalk

For `.bin`, `.elf`, `.uf2` and `.hex` files, an **Analyse** action runs
binwalk v3 (the Rust rewrite; 3.1.0 in Homebrew) and shows what it finds:
headers, embedded file systems, compressed blocks, and an entropy strip that
marks high-entropy regions (likely encrypted or compressed). Extraction
writes only to a folder hud makes under its own state directory, never next
to the image and never on a stick's host. Read-only for the image itself, so
`SAFE`. `.hex` and `.uf2` are converted to raw binary first, since binwalk
reads raw images.

### 19. Host posture checks, in Rust

Checks done in hud itself, with no external programs, shown as a list of
findings with the PID or path behind each:

- service files that anyone can write (`/Library/LaunchDaemons`,
  `/Library/LaunchAgents`, `~/Library/LaunchAgents`, `/etc/systemd/system`):
  `std::fs` metadata;
- `docker.sock` and its permissions and owner;
- programs listening on `0.0.0.0` or `::`, mapped to their PIDs and names.
  `sysinfo` has no socket list, so this needs libproc on macOS and
  `/proc/net` on Linux, or a crate that wraps both (to check before writing
  one: the state of the art moves).

All read-only. In observe mode on a borrowed machine these checks still run,
since they read metadata only, but their results stay on the screen and in
the stick's log, never sent anywhere.

### 20. Secret scanning of your own repos

Run `gitleaks` or `trufflehog` over a project (its working tree and its git
history) and list what they find, by file, line and rule. Read-only. Two
rules:

- **trufflehog runs with `--no-verification`.** Its verification step tests
  each found credential against the live service, which sends your secrets
  over the network; that is never read-only. gitleaks does not verify.
- **Secrets are never shown or stored in full.** The screen, the audit log,
  and the JSON and MCP output (steps 2–3) show the rule, file, line and the
  first and last few characters only, so an agent can say where a leak is
  without the leak passing through it.

## Keys

| Key | Action |
|---|---|
| `ctrl+p` or `:` | command palette: everything lives here |
| `enter` | the palette, narrowed to the selected project or app |
| `tab` | move between projects, the pane and systems |
| `1` `2` `3` `4` | the pane: detail, files, terminal, jobs (also alt+1–4; F1–F3) |
| `x` `d` | in jobs: stop (asks first), detach |
| `v` | in files: by tool, or the folder grid |
| `e` `c` `f` | the selected project: engage, open in VS Code, reveal in Finder |
| `u` | jump to the next project with uncommitted work |
| `i` | list the installed apps that are not running (folded by default) |
| `ctrl+]` | leave the terminal |
| `r` | refresh all |
| `t` | cycle theme (`lattice`, `gotham`, `arc-reactor`, `matrix`, `electric`) |
| `ctrl+q` | quit, from anywhere, including the terminal |

On a Mac laptop the F-keys are brightness and volume unless `fn` is held,
which is why the digits come first. The Ghostty profile in `config/` lets
Option act as Alt.

Global hotkey `Ctrl+F+U` via Hammerspoon (`scripts/install-macos.sh`). `Ctrl`
is a modifier but `F` and `U` are both ordinary keys, so a three-key chord needs
a raw event tap; the tap holds `Ctrl+F` for 400ms and replays it if `U` never
arrives, so readline's forward-char and kill-line both still work.

The terminal profile in `config/ghostty-hud` uses **Fira Mono**, the open font
eDEX-UI used for its terminal (`brew install --cask font-fira-mono-nerd-font`).
