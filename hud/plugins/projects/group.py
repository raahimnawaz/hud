"""Fold extra checkouts of one repo into a single project.

A repo often sits on disk more than once: `git worktree add` folders, one per
branch, and second full clones of the same remote. Each looks like its own
repo, so listing them all buries the projects under their branches. This
groups them, reading only files (no git subprocess), so discovery stays fast:

- a worktree's `.git` is a file pointing into the main repo's `.git`, so all
  worktrees of one repo share that common directory;
- separate clones share the `origin` URL.

The main checkout is the one with a real `.git` folder; among clones, the one
whose folder name matches the remote's repo name, then the shortest name.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from pathlib import Path


@dataclass
class Group:
    main: Path
    others: list[Path] = field(default_factory=list)


def common_dir(repo: Path) -> Path | None:
    """The shared `.git` directory of a checkout, or None if unreadable."""
    dot_git = repo / ".git"
    if dot_git.is_dir():
        return dot_git.resolve()
    try:
        line = dot_git.read_text().strip()
    except OSError:
        return None
    if not line.startswith("gitdir:"):
        return None
    gitdir = Path(line[len("gitdir:"):].strip())
    if not gitdir.is_absolute():
        gitdir = repo / gitdir
    try:
        rel = (gitdir / "commondir").read_text().strip()
    except OSError:
        return gitdir.resolve()
    common = Path(rel)
    return (common if common.is_absolute() else gitdir / common).resolve()


_URL = re.compile(r'^\s*url\s*=\s*(\S+)')


def origin_url(git_dir: Path) -> str | None:
    """The `origin` remote, normalised so https and ssh forms compare equal."""
    try:
        lines = (git_dir / "config").read_text().splitlines()
    except OSError:
        return None
    in_origin = False
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("["):
            in_origin = stripped.replace(" ", "") in ('[remote"origin"]',)
            continue
        if in_origin:
            m = _URL.match(line)
            if m:
                return normalise_url(m.group(1))
    return None


def normalise_url(url: str) -> str:
    url = url.strip().lower()
    url = re.sub(r"^[a-z+]+://", "", url)
    url = re.sub(r"^[^@/]+@", "", url)
    url = url.replace(":", "/", 1) if ":" in url.split("/")[0] else url
    return url.removesuffix("/").removesuffix(".git")


def group_checkouts(repos: list[Path]) -> list[Group]:
    """Group checkouts of the same repo. Input order is kept for the mains."""
    info = {r: common_dir(r) for r in repos}
    by_common: dict[Path, list[Path]] = {}
    for repo in repos:
        key = info[repo] or repo.resolve()
        by_common.setdefault(key, []).append(repo)

    # Within one common dir, the main is the checkout that owns the .git folder.
    units: list[tuple[str | None, Path, list[Path]]] = []
    for common, members in by_common.items():
        owners = [m for m in members if (m / ".git").is_dir()]
        main = owners[0] if owners else sorted(members, key=lambda p: (len(p.name), p.name))[0]
        units.append((origin_url(common), main, [m for m in members if m != main]))

    # Then merge separate clones of the same remote.
    by_url: dict[str, list[tuple[Path, list[Path]]]] = {}
    groups: list[Group] = []
    for url, main, others in units:
        if url is None:
            groups.append(Group(main, others))
        else:
            by_url.setdefault(url, []).append((main, others))
    for url, clones in by_url.items():
        name = url.rsplit("/", 1)[-1]
        clones.sort(key=lambda c: (c[0].name.lower() != name, len(c[0].name), c[0].name))
        main, others = clones[0]
        rest = [p for m, o in clones[1:] for p in (m, *o)]
        groups.append(Group(main, others + rest))

    order = {r: i for i, r in enumerate(repos)}
    for g in groups:
        g.others.sort(key=lambda p: p.name)
    return sorted(groups, key=lambda g: order[g.main])
