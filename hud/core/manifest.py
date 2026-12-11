"""The stick's file manifest: a SHA-256 for every file under `bin/`.

`scripts/make_stick.py` writes `manifest.json` when it builds a stick, and hud
checks it before starting from one, so a stick whose programs were changed
afterwards, or partly corrupted, refuses to run.

This catches corruption and casual tampering, not a determined attacker:
anyone who can rewrite a binary can rewrite the manifest too. Closing that
needs the manifest signed with a key that is not on the stick (planned, with
code signing).
"""

from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

NAME = "manifest.json"


def _digest(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def build(root: Path) -> dict:
    files = {
        str(p.relative_to(root)): _digest(p)
        for p in sorted((root / "bin").rglob("*"))
        if p.is_file()
    }
    manifest = {"version": 1, "files": files}
    (root / NAME).write_text(json.dumps(manifest, indent=1))
    return manifest


def verify(root: Path, only: str | None = None) -> str | None:
    """None if every listed file matches; otherwise what is wrong.

    `only` limits the check to files under one sub-folder of `bin/` (the
    running platform's), so start-up does not hash every platform's build.
    """
    try:
        manifest = json.loads((root / NAME).read_text())
    except OSError:
        return f"{NAME} is missing"
    except ValueError:
        return f"{NAME} is unreadable"
    files = manifest.get("files", {})
    if only is not None:
        files = {k: v for k, v in files.items() if k.startswith(f"bin/{only}/")}
        if not files:
            return f"no files for {only} in {NAME}"
    for rel, expected in files.items():
        path = root / rel
        if not path.is_file():
            return f"{rel} is missing"
        if _digest(path) != expected:
            return f"{rel} does not match {NAME}"
    return None


def verify_bundle(root: Path) -> str | None:
    """Check the running bundle. Only a frozen (built) hud has one to check;
    running from source with --portable is the development path."""
    if not getattr(sys, "frozen", False):
        return None
    exe = Path(sys.executable).resolve()
    try:
        platform_dir = exe.relative_to(root / "bin").parts[0]
    except ValueError:
        return f"the running program is not inside {root / 'bin'}"
    return verify(root, only=platform_dir)
