"""Portable mode: hud run from a stick must leave the host as it found it.

The end-to-end tests start hud in a child process with HOME pointed at an
empty folder, drive it headless, and then check that folder is still empty
while the stick holds the audit log and the list of known machines.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

from hud.core import manifest, portable
from hud.core.action import Action, Danger
from hud.core.audit import AuditLog

REPO = Path(__file__).resolve().parent.parent


# ------------------------------------------------------------------ units


def test_find_root_flag_beats_env(tmp_path, monkeypatch):
    monkeypatch.setenv("HUD_PORTABLE_ROOT", str(tmp_path / "env"))
    assert portable.find_root(["--portable", str(tmp_path / "flag")]) == tmp_path / "flag"
    assert portable.find_root([]) == tmp_path / "env"
    monkeypatch.delenv("HUD_PORTABLE_ROOT")
    assert portable.find_root([]) is None


def test_ssh_sockets_live_on_the_stick(tmp_path):
    stick = tmp_path / "Volumes" / "HUD"
    portable.activate(stick)
    try:
        path = portable.control_path()
        assert path.startswith(str(stick / "hud-data" / "ssh"))
        # %C (a 40-character hash) rather than %r@%h:%p keeps the length fixed:
        # macOS caps socket paths near 104 bytes.
        assert path.endswith("cm-%C")
    finally:
        portable._active = None


def test_known_machines_round_trip(tmp_path):
    known = portable.KnownMachines(tmp_path / "known.json")
    assert not known.is_known("abc")
    known.remember("abc", "garage-pc")
    again = portable.KnownMachines(tmp_path / "known.json")
    assert again.is_known("abc")
    assert again.data["abc"]["name"] == "garage-pc"


def test_machine_id_is_hashed():
    mid = portable.machine_id()
    assert len(mid) == 16 and all(c in "0123456789abcdef" for c in mid)
    assert mid == portable.machine_id()


def test_audit_records_every_field(tmp_path):
    log = AuditLog(tmp_path / "audit.log")
    action = Action(title="Restart", argv=["shutdown", "-r", "now"], danger=Danger.DESTRUCTIVE)
    log.record(action, "rig-01 (linux)", "failed", returncode=1, detail="permission denied")
    (entry,) = log.tail()
    assert entry["action"] == "Restart"
    assert entry["argv"] == ["shutdown", "-r", "now"]
    assert entry["danger"] == "DESTRUCTIVE"
    assert entry["target"] == "rig-01 (linux)"
    assert entry["outcome"] == "failed" and entry["returncode"] == 1
    assert entry["machine_id"] == portable.machine_id()


def test_manifest_catches_changes(tmp_path):
    exe = tmp_path / "bin" / "macos-arm64" / "hud" / "hud"
    exe.parent.mkdir(parents=True)
    exe.write_bytes(b"real program")
    (tmp_path / "bin" / "linux-x86_64").mkdir()
    (tmp_path / "bin" / "linux-x86_64" / "hud").write_bytes(b"other platform")
    manifest.build(tmp_path)

    assert manifest.verify(tmp_path) is None
    assert manifest.verify(tmp_path, only="macos-arm64") is None
    assert "no files" in manifest.verify(tmp_path, only="windows-AMD64")

    exe.write_bytes(b"changed program")
    assert "does not match" in manifest.verify(tmp_path, only="macos-arm64")
    # The other platform's build is untouched, so its check still passes.
    assert manifest.verify(tmp_path, only="linux-x86_64") is None

    exe.unlink()
    assert "missing" in manifest.verify(tmp_path)
    (tmp_path / manifest.NAME).unlink()
    assert "missing" in manifest.verify(tmp_path)


# ------------------------------------------------------------- end to end

DRIVER = textwrap.dedent(
    """
    import asyncio, sys
    from pathlib import Path
    from hud.core import portable
    portable.activate(Path(sys.argv[1]))
    from hud.app import HudApp
    from hud.core.action import Action, Command
    from hud.core.config import Config

    mode = sys.argv[2]

    async def main():
        cfg = Config.load()
        cfg.skip_boot = True
        if mode == "unlock":
            # Once unlocked, app probes run again, and the tools they call
            # (VS Code, for one) write their own files to HOME. That is
            # allowed after unlock; this run checks hud's own writes only.
            cfg.apps = []
        app = HudApp(cfg)
        async with app.run_test(size=(140, 45)) as pilot:
            await pilot.pause(0.5)
            print("OBSERVE", app.observe)
            marker = Path(sys.argv[3])
            cmd = Command(id="t", title="touch",
                          action=Action(title="touch marker", argv=["touch", str(marker)]))
            app.dispatch_command(cmd)
            await pilot.pause(0.5)
            if mode == "refuse":
                await pilot.press("escape")
            else:
                keys = {"-": "minus", ".": "full_stop", "_": "underscore", " ": "space"}
                await pilot.press(*[keys.get(c, c) for c in app.machine], "enter")
            await pilot.pause(1.0)
            print("RAN", marker.exists())
            print("OBSERVE", app.observe)

    asyncio.run(main())
    """
)


def _drive(stick: Path, home: Path, marker: Path, mode: str) -> str:
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "PYTHONPATH": str(REPO),
        "TERM": "xterm-256color",
    }
    proc = subprocess.run(
        [sys.executable, "-B", "-c", DRIVER, str(stick), mode, str(marker)],
        env=env, capture_output=True, text=True, timeout=60, cwd=str(stick),
    )
    assert proc.returncode == 0, proc.stderr[-2000:]
    return proc.stdout


def _files(root: Path) -> list[str]:
    return sorted(str(p.relative_to(root)) for p in root.rglob("*"))


@pytest.fixture
def stick_and_home(tmp_path):
    stick, home = tmp_path / "stick", tmp_path / "home"
    stick.mkdir()
    home.mkdir()
    (stick / portable.MARKER).write_text("version = 1\n")
    return stick, home


def test_unknown_machine_runs_nothing_and_writes_nothing(stick_and_home, tmp_path):
    # Full app catalogue: observe mode must also keep app probes (which make
    # tools like VS Code write logs to HOME) from running.
    stick, home = stick_and_home
    marker = tmp_path / "marker"
    out = _drive(stick, home, marker, "refuse")

    assert "OBSERVE True" in out and "RAN False" in out
    assert not marker.exists()
    assert _files(home) == [], f"hud wrote to the host: {_files(home)}"

    entries = [json.loads(l) for l in (stick / "hud-data" / "audit.log").read_text().splitlines()]
    assert [e["outcome"] for e in entries] == ["blocked: observe mode"]
    assert not (stick / "hud-data" / "known-machines.json").exists()


def test_unlock_runs_the_action_and_is_remembered(stick_and_home, tmp_path):
    stick, home = stick_and_home
    marker = tmp_path / "marker"
    out = _drive(stick, home, marker, "unlock")

    assert "RAN True" in out and out.strip().endswith("OBSERVE False")
    assert _files(home) == [], f"hud wrote to the host: {_files(home)}"

    entries = [json.loads(l) for l in (stick / "hud-data" / "audit.log").read_text().splitlines()]
    assert [e["outcome"] for e in entries] == ["unlocked", "done"]
    assert entries[1]["argv"] == ["touch", str(marker)]

    # Second session on the same machine: no observe mode.
    marker.unlink()
    out = _drive(stick, home, marker, "refuse")
    assert out.splitlines()[0] == "OBSERVE False"
