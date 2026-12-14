# HUD

A keyboard-driven console for engineering work: your projects, the processes
on your machines and the hardware in your repos on one screen, with every
action gated and logged. One Rust binary, about 3 MB, that also runs from a
USB stick on a machine that has never seen it.

![HUD demo](docs/demo.gif)

```bash
git clone https://github.com/raahimnawaz/hud && cd hud
./run                    # build and start (needs Rust; the script says how to get it)
./run install            # optional: a `hud` command on your PATH
```

`./run help` lists the rest (`stick`, `test`, `update`). Screenshots show
made-up demo projects, rendered by hud itself.

## What it does

![HUD](docs/main.svg)

- **Projects.** Every git repo under your project roots, with capabilities
  read off disk (ROS 2, Docker, Webots, KiCad). Worktrees fold into one row.
  Git runs with `--no-optional-locks`, so looking never rewrites an index.
- **Files** (`2`), grouped by the program that opens them, from git, so
  ignored files never show. `v` switches to a folder grid.
- **Terminal** (`3`), a real shell in the project; `ctrl+]` leaves.
- **Jobs** (`4`) run in tmux on this machine or a host, survive hud quitting,
  and notify when they end. Define them in `projects.yaml`:
  ```yaml
  - id: rover
    jobs:
      - {name: build, run: [cargo, build, --release]}
      - {name: sim, run: [./sim.sh], target: workstation, dir: ~/rover}
  ```
- **Drives and boards** (`5`). Drives beside hud get rules from
  `drives.yaml`: mirror projects to `BACKUP`, flash the newest `.uf2` to a Pico
  in bootloader mode. Rules only offer; nothing runs on plug-in. Mirror never
  deletes, and overwritten files are snapshotted first. Serial ports show the
  board behind them, and an ESP32-S3 flashes through `esptool`.
- **Machines** from `config.toml`, `~/.ssh/config` and Tailscale, with what
  each runs and its power actions.
- **KiCad without KiCad.** Schematics and boards are parsed directly into an
  orderable BOM, with parts missing footprints named.
- **About 90 tools** in the catalogue (CAD, EDA, robotics, embedded, ML), with
  probes for their state. Add your own in `apps.yaml`.

The screen runs on a thread that never waits: about 4% of one core while
visible, 0.5% in the background, 12–15 MB.

## For scripts and agents

Each command scans once, prints JSON and exits. None of them change anything:

```bash
hud status [dirty|PROJECT] --json   hud files PROJECT --json
hud bom PROJECT --json              hud apps [APP] --json
hud machines --json                 hud drives --json
hud sessions --json                 hud actions [PROJECT] --json
```

`hud mcp` serves the same as MCP tools
(`claude mcp add hud -- ~/hud/target/release/hud mcp`). Its `run_action` runs
an action hud already offers, by id, never a free-form command. Safe actions
run; anything else waits in the open hud window, in magenta with the exact
command, for a capital `Y`. Erase is never offered to agents. Every request
goes in the audit log as `"actor": "agent"`.

## Safety

Every side effect is an argv list, never a shell line, with a named target and
a danger level:

| Danger | Examples | Gate |
|---|---|---|
| `SAFE` | launch, open editor | runs |
| `CAUTION` | quit, sleep, copy to a drive | `y` |
| `DESTRUCTIVE` | force-kill, shut down | type `CONFIRM` |
| `DESTRUCTIVE`, remote | shut down another host | type the host alias |
| `DESTRUCTIVE`, drive | erase a drive | type the drive's name |

SSH goes through the system `ssh` and your config, so hud never sees a
credential; connections are shared (23 ms to a workstation over Tailscale).
Power on a remote host is off until you set `allow_power`.

**Portable mode** (`./run stick /Volumes/HUD`, macOS so far) writes nothing to
the host, starts in observe mode on a machine it hasn't been unlocked on, logs
each action as one fsynced JSON line, and refuses to start if one byte of the
stick changed.

## Status

`./run test` runs 234 tests with no KiCad or network. Drives were checked on
real exFAT volumes. **Not verified yet:** Linux and Windows on real machines,
flashing a real board, signing, and the rest of the roadmap.

## Next steps

Done: files by tool, JSON commands, MCP server, agent actions with approval,
SSH, persistent jobs, notifications, drives and boards
([designs](docs/superpowers/specs/)).

- **7.** Nix environments and tmux layouts (waits on Nix).
- **10.** Portable mode finished: signed binaries, Windows and Linux bundles,
  one-key revert, no secrets at rest.
- **11.** Verify Linux and Windows on real machines.
- **12.** A NixOS sidecar VM per session, for builds, flashing and CAN.
- **Later:** remote GPU telemetry, Gerber export, Docker via its socket,
  debug probes through `probe-rs`, firmware analysis, host posture checks,
  secret scanning.

## Keys

| Key | Action |
|---|---|
| `ctrl+p` or `:` | command palette |
| `enter` | palette, narrowed to the selection |
| `tab` | move between projects, the pane and systems |
| `1`–`5` | detail, files, terminal, jobs, drives (also alt+1–5) |
| `x` `d` | in jobs: stop, detach |
| `v` | in files: by tool, or the folder grid |
| `e` `c` `f` | engage, open in VS Code, reveal in Finder |
| `u` | next project with uncommitted work |
| `i` | installed apps that aren't running |
| `r` `t` | refresh, cycle theme |
| `ctrl+q` | quit |
