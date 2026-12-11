"""The audit log: one JSON line per action hud was asked to run.

Every outcome is recorded, not only successes: cancelled at the confirm gate,
blocked by observe mode, denied by allow_power, failed, done. Each line is
flushed and fsynced before the action's result is reported, so pulling a stick
straight after an action cannot lose its record.
"""

from __future__ import annotations

import getpass
import json
import os
from datetime import datetime, timezone
from pathlib import Path

from hud.core import portable
from hud.core.action import Action


class AuditLog:
    def __init__(self, path: Path | None = None) -> None:
        self.path = path or portable.state_dir() / "audit.log"
        self._machine = portable.machine_name()
        self._machine_id = portable.machine_id()
        try:
            self._user = getpass.getuser()
        except Exception:
            self._user = "unknown"

    def record(self, action: Action, target_label: str, outcome: str,
               returncode: int | None = None, detail: str = "") -> dict:
        entry = {
            "time": datetime.now(timezone.utc).isoformat(timespec="seconds"),
            "machine": self._machine,
            "machine_id": self._machine_id,
            "user": self._user,
            "target": target_label,
            "action": action.title,
            "argv": list(action.argv),
            "danger": action.danger.name,
            "outcome": outcome,
        }
        if returncode is not None:
            entry["returncode"] = returncode
        if detail:
            entry["detail"] = detail[:500]
        self.path.parent.mkdir(parents=True, exist_ok=True)
        with open(self.path, "a", encoding="utf-8") as f:
            f.write(json.dumps(entry) + "\n")
            f.flush()
            os.fsync(f.fileno())
        return entry

    def tail(self, n: int = 20) -> list[dict]:
        try:
            lines = self.path.read_text(encoding="utf-8").splitlines()
        except OSError:
            return []
        out = []
        for line in lines[-n:]:
            try:
                out.append(json.loads(line))
            except ValueError:
                continue
        return out
