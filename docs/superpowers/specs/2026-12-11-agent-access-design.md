# Project files by tool, and agent access to hud

Status: design, awaiting the owner's approval (2026-12-11).

## Why

hud should be usable by an AI agent, not only by a person at the keyboard.
Reading is a convenience for an agent (it could run `git status` itself);
what hud adds that a raw shell does not is the gated, audited action path
and portable mode's observe lock. So the agent gets hud's state *and* hud's
actions, under the same rules as the owner, with one more: an agent never
approves its own risky action.

The file view comes first because it is the most useful thing for both the
owner and an agent to read: "what does this project consist of, and which
program opens each part".

## Goals

1. One view per project of its files grouped by the program that uses them
   (KiCad, FreeCAD, Webots, Jupyter, ...), each openable in that program.
2. `hud <command> --json` one-shot commands an agent can call from a shell.
3. `hud mcp`: an MCP server over stdio with the same reads as tools.
4. Agent actions through MCP: harmless ones run, riskier ones wait for the
   owner's approval in the open hud window, all of them audited as "agent".

## Non-goals

- Cloud-only files (Onshape documents, Google Drive). A disk scan cannot see
  them; a project may later list links in `projects.yaml`.
- Arbitrary shell commands through hud. The agent has its own shell; hud
  only exposes the actions it already offers (catalogue and project
  actions), identified by id. The built-in terminal is not exposed.
- A network listener. Everything is local: stdio for MCP, a Unix socket
  between the MCP server and the running hud.
- Windows named pipes (the Windows backend is untested anyway; step 8).

## Anti-goals (a failure even if it works)

- An agent able to confirm its own CAUTION or DESTRUCTIVE action.
- Anything an agent does in observe mode that writes to the host.
- The MCP server or file scan slowing the TUI's frame loop.
- Headless output that leaks paths outside the project roots it was given.

## Approaches considered

| | What | Trade-off |
|---|---|---|
| A | JSON commands only, read-only | Smallest; any agent via its shell; no actions |
| B | A + read-only MCP server | Agents discover the tools; still no actions |
| **C** | **B + gated actions** | **Chosen by the owner.** Needs an approval channel to the running hud |

Built in stages: file view, then A, then B, then C's actions.

## Stage 1: files by tool

**Catalogue.** Each catalogue entry gains an optional `files:` list of
extensions it owns, e.g. `kicad: files: [kicad_pro, kicad_sch, kicad_pcb]`,
`freecad: [FCStd]`, `webots: [wbt, proto]`, `jupyter: [ipynb]`. User
`apps.yaml` entries can add their own, as with every other catalogue field.
A small built-in table covers source code by language (`rs`, `py`, `c`,
`cpp`, `ts`, ...) so code is grouped too, under "code".

**Scan.** `git ls-files -co --exclude-standard -z` in the project root
(tracked plus untracked-but-not-ignored; measured 17 ms on a 182-file repo).
Each path's extension is looked up in the table built from the catalogue.
Bounded: at most 5,000 paths per project; a project over the limit says so.
Runs on the projects scanner thread, so the TUI never waits on it. Extra
checkouts of the same repo are not scanned again.

**Model.** `ProjectFiles { groups: Vec<Group> }`, `Group { tool_id,
tool_name, installed: bool, files: Vec<FileEntry> }`, `FileEntry { rel_path,
size, modified }`. Groups sort by most recently modified file; files the
same. Unknown extensions are counted in an "other" group, not listed one by
one unless opened.

**Screen.** The FILES tab (`2`) gets two modes, toggled with `v`:
*by tool* (the new default) and *folders* (today's icon grid).

```
 FILES · rover-nav · by tool                       v folders
 ⏦ KICAD          3   motor-driver.kicad_sch  2h
 ◈ WEBOTS         2   worlds/yard.wbt         1d
 ◐ JUPYTER        1   notebooks/tuning.ipynb  3d
 ❯ CODE · rust   14   src/planner.rs          5m
   other          6
```

Enter on a group expands it; Enter on a file opens it with its tool
(through the normal Action gate and audit log; a tool that is not installed
falls back to the system opener). The Detail tab's tag column (`pcb×2`)
stays as it is.

## Stage 2: JSON commands (A)

One-shot: run the scans once, print JSON, exit. No TUI, no animation.

```
hud status --json              projects, their state, checkouts, tags
hud files <project> --json     stage 1's groups
hud bom <project> --json       the KiCad BOM
hud apps --json                installed tools, running state, probes
hud machines --json            machines and reachability
hud actions [<project>] --json the actions available, with id and danger
```

Every document starts with `"schema": 1` and `"hud": "<version>"`. Paths
are absolute for the project root and relative inside it. `--portable DIR`
works as everywhere else, and observe mode applies: app probes stay paused,
and the output says `"mode": "observe"`. Project names are matched exactly,
then by unique prefix; an ambiguous or unknown name exits 2 with the
candidates on stderr.

## Stage 3: MCP server, reads (B)

`hud mcp` speaks MCP (JSON-RPC 2.0, newline-delimited) on stdio:
`initialize`, `tools/list`, `tools/call`, `ping`. Hand-written rather than
the `rmcp` SDK, to keep the binary small and free of an async runtime (it
is ~3 MB and has to fit on a stick); revisit if the protocol surface grows.

Tools mirror stage 2 exactly (same JSON in the result): `list_projects`,
`project_files`, `project_bom`, `list_apps`, `list_machines`,
`list_actions`, plus `audit_tail` (the last N audit lines). Scans are cached
for 5 s inside the server so a burst of calls does not re-run git.

Setup for Claude Code is one line in the README:
`claude mcp add hud -- hud mcp` (or the stick's binary path).

## Stage 4: MCP actions (C)

New tool `run_action { id, target? }`. Ids come from `list_actions`; an
unknown id is refused. Nothing else can be run.

| Danger | What happens |
|---|---|
| SAFE | runs, result returned |
| CAUTION / DESTRUCTIVE | sent to the open hud window for approval; refused if no hud is open |
| power ops | as today: only where the target's `allow_power` is true, and then DESTRUCTIVE |
| observe mode | refused and logged as `blocked`, as for the owner |

**Approval channel.** The running hud listens on a Unix socket in its state
directory (`hud-data/hud.sock` on a stick, the config dir otherwise; mode
0600, removed on exit). If a second hud starts while one is listening, only the first takes the
socket (builder's call: first wins, the second shows no agent requests). The MCP server connects, sends the action id, and
waits. hud shows its existing confirm dialog, marked as coming from an
agent (magenta, the electric theme's rare highlight), with the target host
and exact argv. The owner answers with the same `y` or typed `CONFIRM` as
for their own actions. The answer (approved, denied, or timed out after
120 s) goes back to the agent. hud runs the action itself, so the result is
the same as if the owner had chosen it.

**Audit.** Every agent call that reaches an action writes a line with
`"actor": "agent"` (the owner's are `"owner"`), including refusals.

## Tests

- File grouping: a fixture repo with KiCad, Webots, notebook, code and
  ignored files; ignored files absent, groups and order as specified.
- JSON commands: the demo-home style fixture; schema fields present;
  observe mode reported and probes paused.
- MCP: drive `hud mcp` over pipes in an integration test: initialize,
  list tools, call each read tool.
- Actions: SAFE runs and is audited as agent; CAUTION with no hud open is
  refused; CAUTION with a test approver on the socket runs on `approved`
  and not on `denied`; observe mode refuses everything; an unknown id is
  refused. The fake-HOME check from `tests/safety.rs` runs for all of them.

## Left to the builder

The exact extension lists per catalogue entry; the code-language table;
how the expanded group scrolls; JSON field names beyond those above.
