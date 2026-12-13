# Step 9: Drives and boards

Approved by the owner 2026-12-13.

## Why

hud is a console carried on a stick to a bench. What gets plugged in beside
it (a backup drive, a printer's card, a board) should arrive already known:
hud says what it is and offers the one or two things it is for, under the same
danger gates and audit log as everything else.

## Goals

- A **Drives** pane: each removable drive with name, mount, fullness and the
  rule it matched; below it, serial ports, each named from its USB ids.
- Rules in `drives.yaml` (next to `projects.yaml`), matched by volume name.
  Examples it ships with: `BACKUP` → "Mirror ‹project›"; a printer card →
  "Copy newest G-code"; `RPI-RP2` → "Flash newest .uf2 from ‹project›".
- Each match names the exact file(s) it would copy before the owner confirms.
- Eject `CAUTION`, waiting on any hud job that writes to that drive.
- Copy `CAUTION`; a file it would overwrite is saved first to
  `snapshots/` in hud's data folder (`hud-data/` on a stick), so it can be
  put back.
- Erase `DESTRUCTIVE`: the owner types the drive's name (not CONFIRM);
  refused for the boot disk and for the stick hud runs from; never offered to
  an agent.
- ESP32-S3 flashing through `esptool` (PlatformIO's copy when it is the only
  one) as a tracked job with progress, `CAUTION`.
- `hud drives --json` and an MCP `list_drives` tool; every action audited.

## Non-goals

- Windows eject/erase (step 11 verifies Windows); the pane still lists drives
  there.
- Debug probes (step 17), firmware analysis (step 18).
- Any automatic action on plug-in. A rule offers; the owner chooses.

## Anti-goals

- Erasing or overwriting the wrong thing. Mirror never deletes on the
  destination. No action targets the boot volume or the stick.
- A copy that cannot be undone.

## Approaches considered

1. **Drive rules, with the RP2040 as one of them (chosen).** A Pico in
   bootloader mode *is* a drive (`RPI-RP2`) and flashing it is copying a
   `.uf2`, the same shape as the printer card. One mechanism covers backup,
   printer and Pico; only the ESP32-S3 needs a serial tool.
2. **Separate boards subsystem** with per-family flashers (picotool,
   esptool). More tools to find and install; the Pico gains nothing from
   picotool for a plain flash.
3. **Shell out to rsync/cp for copies.** Not on Windows, no snapshot before
   overwrite, harder to test.

## Decided with the owner

The pane, the `drives.yaml` rules matched by volume name, the danger levels
above, the snapshot-before-overwrite, erase typed by drive name and kept from
agents, esptool for the ESP32-S3, JSON + MCP access.

## Builder's calls (mine, open to change)

- **Copies run as hud itself**: argv `[hud, drive, copy|mirror, SRC, DEST]`,
  so `Action` stays an argv (nothing builds a shell string), the copy works on
  every OS, snapshots happen in Rust, and it is testable. Copy and mirror run
  as tracked jobs so progress shows in the Jobs pane.
- **Eject/erase commands**: macOS `diskutil eject` / `diskutil eraseVolume
  <current format> <name> <mount>`; Linux `udisksctl unmount` + `power-off`,
  erase not offered on Linux yet.
- **Typed erase phrase** is a new `Gate::Type(<volume name>)` for erase
  actions, not CONFIRM.
- **Not for agents**: a flag on `Command` that `offered()` filters out, so
  `run_action` cannot even resolve the id.
- **Serial ports**: the `serialport` crate (USB vid/pid/product per port);
  names from a small `catalog/boards.yaml` table (2E8A Raspberry Pi, 303A
  Espressif, 1A86 CH340, 10C4 CP210x, 0403 FTDI, 2341 Arduino); unmatched →
  `unknown` with its ids.
- **"Newest" file** = newest by modified time under the project, using the
  existing file scan; ties and none are shown, never guessed.
- **ESP32 image**: newest `*.merged.bin` / `firmware.factory.bin` at 0x0; a
  project can override with a `flash:` entry in projects.yaml.
- **Testing**: rules, matching, snapshots and copy/mirror against temp dirs;
  eject on the real `DATA` volume only by hand; board flashing against fakes
  until a board is plugged in.

## Left to the plan

Pane placement and key, the exact `drives.yaml` schema, job progress lines
for copies.
