"""Build a portable hud onto a stick (or any folder).

    python scripts/make_stick.py /Volumes/HUD

Builds a self-contained hud for the machine running this script with
PyInstaller (no Python needed where it runs), puts it under
`bin/<os>-<arch>/`, and writes the launchers, the portable marker, an empty
`hud-data/` and `manifest.json`. Run it once on each OS you want the stick to
carry; earlier builds for other platforms are kept and re-hashed.

Needs PyInstaller: `uv run --extra stick python scripts/make_stick.py <dir>`.
"""

from __future__ import annotations

import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO))

from hud.core import manifest  # noqa: E402
from hud.core.portable import MARKER  # noqa: E402

LAUNCH_MAC = """#!/bin/sh
# hud, portable. Double-click in Finder or run from a terminal.
here="$(cd "$(dirname "$0")" && pwd)"
exec "$here/bin/macos-$(uname -m)/hud/hud" "$@"
"""

LAUNCH_LINUX = """#!/bin/sh
# hud, portable.
here="$(cd "$(dirname "$0")" && pwd)"
exec "$here/bin/linux-$(uname -m)/hud/hud" "$@"
"""

LAUNCH_WINDOWS = """@echo off
rem hud, portable.
"%~dp0bin\\windows-%PROCESSOR_ARCHITECTURE%\\hud\\hud.exe" %*
"""

MARKER_TEXT = """# This folder is a portable hud. Everything hud writes goes to hud-data/.
version = 1
"""


def platform_dir() -> str:
    system = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}[platform.system()]
    machine = platform.machine()
    if system == "windows":
        machine = {"AMD64": "AMD64", "ARM64": "ARM64"}.get(machine.upper(), machine)
    return f"{system}-{machine}"


def build_binary(out: Path) -> None:
    sep = ";" if platform.system() == "Windows" else ":"
    with tempfile.TemporaryDirectory() as tmp:
        entry = Path(tmp) / "hud_entry.py"
        entry.write_text("from hud.__main__ import main\nmain()\n")
        subprocess.run(
            [
                sys.executable, "-m", "PyInstaller", str(entry),
                "--name", "hud", "--onedir", "--noconfirm", "--clean",
                "--distpath", str(Path(tmp) / "dist"),
                "--workpath", str(Path(tmp) / "build"),
                "--specpath", tmp,
                "--paths", str(REPO),
                "--add-data", f"{REPO / 'hud' / 'hud.tcss'}{sep}hud",
                "--add-data", f"{REPO / 'hud' / 'catalog'}{sep}hud/catalog",
                "--collect-submodules", "textual",
                "--collect-data", "textual",
                "--collect-submodules", "hud",
            ],
            check=True,
        )
        if out.exists():
            shutil.rmtree(out)
        out.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(Path(tmp) / "dist" / "hud", out / "hud", symlinks=True)


def build_rust(out: Path) -> None:
    """The Rust build is one self-contained binary: no interpreter to unpack."""
    subprocess.run(["cargo", "build", "--release", "--quiet"], cwd=REPO / "rs", check=True)
    exe = REPO / "rs" / "target" / "release" / ("hud.exe" if platform.system() == "Windows" else "hud")
    if out.exists():
        shutil.rmtree(out)
    (out / "hud").mkdir(parents=True)
    shutil.copy2(exe, out / "hud" / exe.name)


def write_layout(root: Path) -> None:
    (root / MARKER).write_text(MARKER_TEXT)
    (root / "hud-data" / "config").mkdir(parents=True, exist_ok=True)
    for name, text, executable in (
        ("hud.command", LAUNCH_MAC, True),
        ("hud.sh", LAUNCH_LINUX, True),
        ("hud.bat", LAUNCH_WINDOWS.replace("\n", "\r\n"), False),
    ):
        path = root / name
        path.write_text(text, newline="")
        if executable:
            path.chmod(0o755)


def main() -> None:
    args = [a for a in sys.argv[1:] if a != "--rust"]
    rust = "--rust" in sys.argv[1:]
    if len(args) != 1:
        sys.exit(__doc__)
    root = Path(args[0]).resolve()
    root.mkdir(parents=True, exist_ok=True)
    target = root / "bin" / platform_dir()
    print(f"building hud for {platform_dir()} into {target}")
    (build_rust if rust else build_binary)(target)
    write_layout(root)
    m = manifest.build(root)
    print(f"wrote {len(m['files'])} file hashes to {root / manifest.NAME}")
    print(f"launch with {root / ('hud.bat' if platform.system() == 'Windows' else 'hud.command' if platform.system() == 'Darwin' else 'hud.sh')}")


if __name__ == "__main__":
    main()
