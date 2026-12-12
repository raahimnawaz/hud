#!/usr/bin/env bash
# A made-up machine for README screenshots and the demo GIF, so nothing from
# the real one shows: its projects, apps, hosts, hostname or Tailscale peers.
#
#   docs/demo/demo.sh shots     # regenerate docs/*.svg
#   docs/demo/demo.sh gif       # record docs/demo.gif with vhs
#   docs/demo/demo.sh shell     # a shell in the demo home, to look around
#
# The home is rebuilt in a temp folder each run. Three stand-in processes
# (an idle program named like CAD, EDA and Docker processes) make some apps show as
# running; they are stopped on exit.
set -euo pipefail

repo="$(cd "$(dirname "$0")/../.." && pwd)"
hud="$repo/target/release/hud"
demo="$(mktemp -d)/home"
pids=()
cleanup() { for p in "${pids[@]:-}"; do [ -n "$p" ] && kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT

g() { git -C "$1" -c user.name=demo -c user.email=demo@example.com -c init.defaultBranch=main "${@:2}"; }
commit() { # dir, message, minutes ago
  local when; when=$(( $(date +%s) - $3 * 60 ))
  printf -- '- %s\n' "$2" >> "$1/CHANGELOG.md"
  g "$1" add -A && GIT_AUTHOR_DATE="@$when" GIT_COMMITTER_DATE="@$when" g "$1" commit -qm "$2"
}
put() { mkdir -p "$(dirname "$1")"; printf '%s\n' "${2:-}" > "$1"; }

sch='(kicad_sch (version 20231120)
  (symbol (lib_id "Device:R") (property "Reference" "R1") (property "Value" "10k") (property "Footprint" "R_0603"))
  (symbol (lib_id "Device:R") (property "Reference" "R2") (property "Value" "10k") (property "Footprint" "R_0603"))
  (symbol (lib_id "Device:C") (property "Reference" "C1") (property "Value" "100n") (property "Footprint" "C_0402"))
  (symbol (lib_id "MCU:STM32G431") (property "Reference" "U1") (property "Value" "STM32G431") (property "Footprint" "LQFP-48"))
)'

build() {
  mkdir -p "$demo/.config/hud" "$demo/.ssh" "$demo/.demo-bin"
  cat > "$demo/.config/hud/config.toml" <<'EOF'
[general]
theme = "lattice"
name = "workbench"
catalogs = []
[projects]
roots = ["~"]
[machines]
tailscale = false
[vitals]
processes = "apps"
EOF
  cat > "$demo/.config/hud/apps.yaml" <<'EOF'
- id: kicad
  name: KICAD
  files: [kicad_pro, kicad_sch, kicad_pcb]
  detect: {always: true, process: kicad}
  inspect:
    - {label: VERSION, exec: [echo, "9.0.3"]}
- id: freecad
  name: FREECAD
  files: [FCStd, step, stl]
  detect: {always: true, process: freecad}
- id: webots
  name: WEBOTS
  files: [wbt, proto]
  detect: {always: true, process: webots}
- id: docker
  name: DOCKER
  detect: {always: true, process: com.docker.backend}
  inspect:
    - {label: CONTAINERS, exec: [printf, "rover-nav-ros   Up 2 hours\ntelemetry-db    Up 2 hours\n"], parse: lines}
    - {label: IMAGES, exec: [printf, "a\nb\nc\nd\n"], parse: count}
- id: openfoam
  name: OPENFOAM
  files: [msh, foam]
  detect: {always: true, process: simplefoam}
- id: platformio
  name: PLATFORMIO
  detect: {always: true, process: platformio}
EOF
  cat > "$demo/.ssh/config" <<'EOF'
Host rover-pi
  HostName 192.0.2.20
  User pi
Host lab-gpu
  HostName 192.0.2.41
  User demo
EOF
  # Stand-ins for running apps: the process name is all hud reads. macOS
  # kills a renamed copy of a system binary, so build a tiny one.
  printf '#include <unistd.h>\nint main(void) { sleep(3600); return 0; }\n' > "$demo/.demo-bin/idle.c"
  cc -o "$demo/.demo-bin/idle" "$demo/.demo-bin/idle.c"
  for n in kicad freecad com.docker.backend; do
    cp "$demo/.demo-bin/idle" "$demo/.demo-bin/$n"
    "$demo/.demo-bin/$n" & pids+=($!)
  done

  local r="$demo/rover-nav"
  put "$r/Cargo.toml" '[package]
name = "rover-nav"'
  put "$r/README.md" "# rover-nav"
  put "$r/src/main.rs" "fn main() {}"
  put "$r/src/planner.rs"; put "$r/src/lidar.rs"; put "$r/tests/sim.rs"
  put "$r/docs/arch.md" "# Architecture"
  put "$r/hw/main.kicad_sch" "$sch"; put "$r/hw/power.kicad_sch" "$sch"; put "$r/hw/chassis.FCStd"
  put "$r/worlds/field.wbt"; put "$r/worlds/yard.wbt"
  put "$r/docker-compose.yml" 'services:
  ros:
    image: ros:jazzy'
  g "$r" init -q; commit "$r" "Rover chassis and power board" 2900; commit "$r" "Field world for the planner" 300
  put "$r/src/planner.rs" "// A* with lidar cost"; put "$r/notes.md" "tuning notes"
  g "$r" worktree add -q -b slam-tuning "$demo/rover-nav-field"
  put "$demo/rover-nav-field/src/lidar.rs" "// scan matching"; commit "$demo/rover-nav-field" "Tune scan matching" 90

  local m="$demo/motor-driver"
  put "$m/main.kicad_sch" "$sch"; put "$m/power.kicad_sch" "$sch"; put "$m/README.md" "# motor-driver"
  put "$m/firmware/main.c" "int main(void) { return 0; }"; put "$m/firmware/foc.c"
  g "$m" init -q; commit "$m" "FOC loop at 20 kHz" 4300; commit "$m" "Current sense on the low side" 1500

  local w="$demo/wing-cfd"
  put "$w/pyproject.toml" '[project]
name = "wing-cfd"'
  put "$w/README.md" "# wing-cfd"; put "$w/.gitignore" ".venv"
  put "$w/cases/naca0012.yaml"; put "$w/cases/wing.FCStd"; put "$w/cases/wing.msh"
  put "$w/solver/run.py"; put "$w/solver/mesh.py"; put "$w/data/polar.csv" "alpha,cl"
  put "$w/notebooks/polar.ipynb" '{"cells": [], "metadata": {}, "nbformat": 4, "nbformat_minor": 5}'
  put "$w/.venv/pyvenv.cfg" "home = /usr/bin"
  g "$w" init -q; commit "$w" "NACA 0012 case" 9000; commit "$w" "Mesh refinement study" 2000; commit "$w" "Lift polar to 14 degrees" 600
  put "$w/data/polar.csv" "alpha,cl,cd"

  local t="$demo/telemetry-bridge"
  put "$t/package.json" '{"name": "telemetry-bridge"}'; put "$t/README.md" "# telemetry-bridge"
  put "$t/src/index.ts"; put "$t/src/can.ts"
  g "$t" init -q; commit "$t" "CAN frames to MQTT" 7000

  local f="$demo/flight-log"
  put "$f/pyproject.toml" '[project]
name = "flight-log"'
  put "$f/README.md" "# flight-log"; put "$f/.gitignore" ".venv"
  put "$f/flightlog/parse.py"; put "$f/flightlog/plot.py"; put "$f/.venv/pyvenv.cfg" "home = /usr/bin"
  g "$f" init -q; commit "$f" "ULog parser" 12000; commit "$f" "Attitude plots" 8000

  printf 'git log --oneline -3\n' > "$demo/.zsh_history"
  # zsh's default prompt shows the real hostname.
  printf "PROMPT='%%1~ %%# '\n" > "$demo/.zshrc"
}

run_hud() { env -i PATH="$demo/.demo-bin:/usr/bin:/bin:/usr/sbin:/sbin" HOME="$demo" TERM=xterm-256color USER=demo SHELL=/bin/zsh "$hud" "$@"; }

[ -x "$hud" ] || (cd "$repo" && cargo build --release -q)
build

case "${1:-shots}" in
  shots)
    run_hud --snapshot 160x48 --wait 4 --keys "u" --svg "$repo/docs/main.svg"
    run_hud --snapshot 160x48 --wait 4 --keys "u2" --svg "$repo/docs/files.svg"
    run_hud --snapshot 160x48 --wait 4 --keys "u\\F3git log --oneline -3\\n" --svg "$repo/docs/terminal.svg"
    echo "wrote docs/main.svg, docs/files.svg, docs/terminal.svg"
    ;;
  gif)
    cd "$repo" && DEMO_HOME="$demo" DEMO_HUD="$hud" vhs docs/demo/demo.tape
    ;;
  shell)
    echo "demo home: $demo (removed when this shell exits)"
    (cd "$demo" && env -i PATH="$demo/.demo-bin:$(dirname "$hud"):/usr/bin:/bin" HOME="$demo" TERM="$TERM" USER=demo zsh -f) || true
    ;;
  *) echo "usage: $0 shots|gif|shell" >&2; exit 2 ;;
esac
