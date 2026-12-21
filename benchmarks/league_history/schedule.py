"""Which checkpoints exist, which are due for evaluation, and what each cost to train."""

from __future__ import annotations

import json
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable

from .manifest import Manifest, Run, sha256_file

NUMBERED = re.compile(r"^v(\d+)\.aa$")


@dataclass(frozen=True)
class Checkpoint:
    run: str
    version: int
    path: Path
    source: str  # checkpoints, pool, best, latest, folder or archive

    @property
    def id(self) -> str:
        return f"{self.run}@v{self.version}"


def _numbered(folder: Path) -> dict[int, Path]:
    out: dict[int, Path] = {}
    if folder.is_dir():
        for path in folder.iterdir():
            match = NUMBERED.match(path.name)
            if match and path.is_file():
                out[int(match.group(1))] = path
    return out


def discover_run(run: Run, manifest: Manifest, version_of: Callable[[Path], int] | None = None) -> list[Checkpoint]:
    """Numbered checkpoints of a run (checkpoints/, best/, pool/) or of a plain folder, plus
    `checkpoints/latest.aa` when it is not a copy of a numbered one."""
    base = manifest.resolve(run.path)
    found: dict[int, Checkpoint] = {}
    if (base / "checkpoints").is_dir():
        sources = [("checkpoints", base / "checkpoints"), ("best", base / "best")]
        if manifest.include_pool:
            sources.append(("pool", base / "pool"))
    else:
        sources = [("folder", base)]
    for source, folder in sources:
        for version, path in _numbered(folder).items():
            found.setdefault(version, Checkpoint(run.label, version, path, source))
    latest = base / "checkpoints" / "latest.aa"
    if manifest.include_latest and latest.is_file() and version_of:
        digest = sha256_file(latest)
        newest = found.get(max(found)) if found else None
        if not (newest and (newest.path.samefile(latest) or sha256_file(newest.path) == digest)):
            version = version_of(latest)
            found.setdefault(version, Checkpoint(run.label, version, latest, "latest"))
    return [found[v] for v in sorted(found)]


def due(checkpoints: list[Checkpoint], done: set[str], every: int, include_latest: bool, limit: int = 0) -> list[Checkpoint]:
    """Unevaluated checkpoints whose version is a multiple of `every`, plus each run's newest.
    Oldest first, so an interrupted backlog fills in order; `limit` caps one tick (0 = no cap)."""
    newest: dict[str, int] = {}
    for item in checkpoints:
        newest[item.run] = max(newest.get(item.run, -1), item.version)
    out = [
        item
        for item in checkpoints
        if item.id not in done
        and (item.version % every == 0 or (include_latest and item.version == newest[item.run]))
    ]
    out.sort(key=lambda item: (item.version, item.run))
    return out[:limit] if limit > 0 else out


def training_cost(run: Run, manifest: Manifest, version: int) -> dict[str, Any]:
    """Training spent to reach `version`, from the run's metrics.jsonl (one record per update)."""
    cost: dict[str, Any] = {"update": version, "env_steps": None, "train_seconds": None, "games": None}
    metrics = manifest.resolve(run.path) / "metrics.jsonl"
    record = None
    if metrics.is_file():
        for line in metrics.read_text().splitlines():
            try:
                row = json.loads(line)
            except json.JSONDecodeError:
                continue
            if row.get("version") == version:
                record = row  # a resumed run may repeat a version: keep the last
    if record:
        cost["env_steps"] = record.get("env_steps")
        cost["train_seconds"] = record.get("elapsed_s")
        cost["games"] = record.get("games_total")
    elif version == 0:
        cost.update(env_steps=0, train_seconds=0.0, games=0)
    if cost["env_steps"] is not None:
        cost["env_steps"] += run.steps_offset
    if cost["train_seconds"] is not None:
        cost["train_seconds"] += run.seconds_offset
    return cost
