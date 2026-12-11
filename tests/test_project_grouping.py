"""Worktrees and second clones fold into one project row.

Built with real git in a temp folder: a main repo, two worktrees, a second
clone of the same remote, and an unrelated repo.
"""

from __future__ import annotations

import subprocess
from pathlib import Path

import pytest

from hud.plugins.projects import _parse_branches
from hud.plugins.projects.group import group_checkouts, normalise_url


def git(*args: str, cwd: Path) -> None:
    subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True,
                   env={"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
                        "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t",
                        "PATH": "/usr/bin:/bin:/opt/homebrew/bin", "HOME": str(cwd)})


@pytest.fixture
def home(tmp_path: Path) -> Path:
    main = tmp_path / "rig"
    main.mkdir()
    git("init", "-q", "-b", "main", cwd=main)
    git("remote", "add", "origin", "git@github.com:someone/rig.git", cwd=main)
    git("commit", "-q", "--allow-empty", "-m", "init", cwd=main)
    git("worktree", "add", "-q", "-b", "aero", str(tmp_path / "rig-aero"), cwd=main)
    git("worktree", "add", "-q", "-b", "fixes", str(tmp_path / "rig-fixes"), cwd=main)

    clone = tmp_path / "rig-old"
    git("clone", "-q", str(main), str(clone), cwd=tmp_path)
    git("remote", "set-url", "origin", "https://github.com/someone/rig", cwd=clone)

    other = tmp_path / "other"
    other.mkdir()
    git("init", "-q", cwd=other)
    return tmp_path


def test_checkouts_fold_into_the_main_repo(home: Path):
    repos = sorted(p for p in home.iterdir() if (p / ".git").exists())
    groups = {g.main.name: sorted(o.name for o in g.others) for g in group_checkouts(repos)}
    assert groups == {"rig": ["rig-aero", "rig-fixes", "rig-old"], "other": []}


def test_url_forms_compare_equal():
    forms = [
        "git@github.com:Someone/rig.git",
        "https://github.com/someone/rig",
        "https://github.com/someone/rig.git/",
        "ssh://git@github.com/someone/rig.git",
    ]
    assert len({normalise_url(u) for u in forms}) == 1


def test_parse_branches():
    out = "main\t1000\t\naero\t900\t[ahead 2]\nold\tx\t[gone]\n"
    branches = _parse_branches(out, now=1100)
    assert [b.name for b in branches] == ["main", "aero", "old"]
    assert branches[0].age_seconds == 100
    assert branches[1].track == "[ahead 2]"
    assert branches[2].age_seconds is None
