"""Portable mode: hud running from a USB stick.

A stick is a folder holding a `hud-portable.toml` marker. Everything hud would
write goes under `<stick>/hud-data/` instead of the host's home directory:
config, caches, the audit log, the list of machines it has seen, and SSH
multiplexing sockets. The host is read, never written to.

`activate()` must run before the rest of hud is imported, because config paths
are resolved at import time. `hud.__main__` calls it first.
"""

from __future__ import annotations

import hashlib
import json
import os
import platform
import socket
import subprocess
import sys
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

MARKER = "hud-portable.toml"


@dataclass(frozen=True)
class Stick:
    root: Path

    @property
    def data(self) -> Path:
        return self.root / "hud-data"

    @property
    def config(self) -> Path:
        return self.data / "config"

    @property
    def ssh(self) -> Path:
        return self.data / "ssh"


_active: Stick | None = None
_observing = False


def set_observing(value: bool) -> None:
    """Set by the app. While true, hud starts no other program's tools on the
    host: they write their own logs and caches there (`code --version`
    creates files under ~/Library), which a look-only session must not do."""
    global _observing
    _observing = value


def observing() -> bool:
    return _observing


def find_root(argv: list[str] | None = None) -> Path | None:
    """Where the stick is, or None when hud is running normally.

    In order: `--portable PATH`, `HUD_PORTABLE_ROOT`, then the folders above
    the running program, so a bundled binary finds the stick it sits on.
    """
    argv = sys.argv[1:] if argv is None else argv
    if "--portable" in argv:
        i = argv.index("--portable")
        if i + 1 < len(argv):
            return Path(argv[i + 1]).resolve()
    env = os.environ.get("HUD_PORTABLE_ROOT")
    if env:
        return Path(env).resolve()
    if getattr(sys, "frozen", False):
        for parent in Path(sys.executable).resolve().parents:
            if (parent / MARKER).is_file():
                return parent
    return None


def activate(root: Path) -> Stick:
    """Point every write at the stick. Idempotent."""
    global _active
    stick = Stick(root)
    for d in (stick.config, stick.data / "cache", stick.data / "state", stick.ssh):
        d.mkdir(parents=True, exist_ok=True)
    os.environ["HUD_CONFIG_DIR"] = str(stick.config)
    os.environ["XDG_CACHE_HOME"] = str(stick.data / "cache")
    os.environ["XDG_STATE_HOME"] = str(stick.data / "state")
    os.environ["XDG_DATA_HOME"] = str(stick.data / "state")
    os.environ["PYTHONDONTWRITEBYTECODE"] = "1"
    sys.dont_write_bytecode = True
    _active = stick
    return stick


def active() -> Stick | None:
    return _active


def state_dir() -> Path:
    """Where the audit log and the list of known machines live."""
    if _active is not None:
        return _active.data
    base = os.environ.get("XDG_STATE_HOME") or str(Path.home() / ".local" / "state")
    return Path(base) / "hud"


def control_path() -> str:
    """The SSH ControlPath. On a stick the sockets live there too.

    `%C` is a hash of the connection, which keeps the path short: Unix
    sockets are limited to about 104 characters on macOS.
    """
    if _active is not None:
        return str(_active.ssh / "cm-%C")
    return "~/.ssh/cm-%r@%h:%p"


# ---------------------------------------------------------------- machines


def machine_id() -> str:
    """A stable, anonymised id for this computer.

    The hardware UUID (macOS), /etc/machine-id (Linux) or MachineGuid
    (Windows), hashed so the stick never stores the raw identifier. Falls back
    to the hostname when none can be read.
    """
    raw = ""
    try:
        system = platform.system()
        if system == "Darwin":
            out = subprocess.run(["ioreg", "-rd1", "-c", "IOPlatformExpertDevice"],
                                 capture_output=True, text=True, timeout=5).stdout
            for line in out.splitlines():
                if "IOPlatformUUID" in line:
                    raw = line.split("=")[-1].strip().strip('"')
        elif system == "Linux":
            for p in ("/etc/machine-id", "/var/lib/dbus/machine-id"):
                if Path(p).is_file():
                    raw = Path(p).read_text().strip()
                    break
        elif system == "Windows":
            out = subprocess.run(
                ["reg", "query", r"HKLM\SOFTWARE\Microsoft\Cryptography", "/v", "MachineGuid"],
                capture_output=True, text=True, timeout=5).stdout
            raw = out.split()[-1] if out.split() else ""
    except (OSError, subprocess.SubprocessError):
        raw = ""
    raw = raw or socket.gethostname()
    return hashlib.sha256(raw.encode()).hexdigest()[:16]


def machine_name() -> str:
    """The short host name: what you type to unlock an unknown machine."""
    return socket.gethostname().split(".")[0]


class KnownMachines:
    """Machines this stick has been unlocked on. Stored on the stick."""

    def __init__(self, path: Path | None = None) -> None:
        self.path = path or state_dir() / "known-machines.json"
        try:
            self.data: dict[str, dict] = json.loads(self.path.read_text())
        except (OSError, ValueError):
            self.data = {}

    def is_known(self, mid: str) -> bool:
        return mid in self.data

    def remember(self, mid: str, name: str) -> None:
        self.data[mid] = {"name": name, "first_unlocked": _now()}
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps(self.data, indent=2))
        os.replace(tmp, self.path)


def _now() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds")
