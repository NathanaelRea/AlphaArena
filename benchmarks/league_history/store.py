"""Append-only league store: history.jsonl, frozen roster, archived checkpoints, raw native output.

Layout of STORE_ROOT/<league_id>/:
  history.jsonl          one JSON event per line, never rewritten
  roster/<label>.aa      frozen copies of roster checkpoints
  archive/<run>/vN.aa    every checkpoint that was evaluated, kept after its run is gone
  native/<event>/...     files written by the native commands for that event
  summary.json, summary.md, dashboard.html   derived, safe to delete
"""

from __future__ import annotations

import contextlib
import fcntl
import json
import os
import shutil
import time
from pathlib import Path
from typing import Any, Iterator

from .manifest import Manifest, ManifestError, sha256_file

DEFAULT_ROOT = "runs/league-history"


class StoreError(RuntimeError):
    pass


def checkpoint_id(run: str, version: int) -> str:
    return f"{run}@v{version}"


def roster_id(label: str) -> str:
    return f"roster:{label}"


class Store:
    def __init__(self, root: Path, league_id: str):
        self.dir = Path(root) / league_id
        self.history_path = self.dir / "history.jsonl"

    @classmethod
    def for_manifest(cls, manifest: Manifest, root: str | Path | None = None) -> "Store":
        return cls(manifest.resolve(str(root or DEFAULT_ROOT)), manifest.league_id)

    # --- events -------------------------------------------------------------------------------
    def events(self) -> list[dict[str, Any]]:
        if not self.history_path.is_file():
            return []
        out = []
        for number, line in enumerate(self.history_path.read_text().splitlines(), 1):
            if not line.strip():
                continue
            try:
                out.append(json.loads(line))
            except json.JSONDecodeError as error:
                raise StoreError(f"{self.history_path}:{number} is not valid JSON: {error}") from error
        return out

    def append(self, kind: str, body: dict[str, Any], epoch: int) -> dict[str, Any]:
        self.dir.mkdir(parents=True, exist_ok=True)
        event = {"seq": self.next_seq(), "type": kind, "time": time.time(), "epoch": epoch, **body}
        with self.history_path.open("a") as handle:
            handle.write(json.dumps(event, sort_keys=True) + "\n")
            handle.flush()
            os.fsync(handle.fileno())
        return event

    def next_seq(self) -> int:
        events = self.events()
        return (events[-1]["seq"] + 1) if events else 1

    def native_dir(self, seq: int, name: str) -> Path:
        return self.dir / "native" / f"{seq:06d}-{name}"

    @contextlib.contextmanager
    def lock(self) -> Iterator[None]:
        """One writer at a time: a watcher and a manual tick must not interleave."""
        self.dir.mkdir(parents=True, exist_ok=True)
        with (self.dir / ".lock").open("w") as handle:
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError as error:
                raise StoreError(f"another league-history process holds {self.dir}/.lock") from error
            try:
                yield
            finally:
                fcntl.flock(handle, fcntl.LOCK_UN)

    # --- files --------------------------------------------------------------------------------
    def rel(self, path: Path) -> str:
        return str(Path(path).relative_to(self.dir))

    def write_derived(self, name: str, text: str) -> Path:
        path = self.dir / name
        temporary = path.with_name(path.name + ".tmp")
        temporary.write_text(text)
        temporary.replace(path)
        return path

    def archive(self, run: str, version: int, source: Path) -> dict[str, str]:
        """Copy a checkpoint into the store. A different file under the same run and version is refused:
        it means the run directory was reused for other training."""
        target = self.dir / "archive" / run / f"v{version:06d}.aa"
        digest = sha256_file(source)
        if target.is_file():
            if sha256_file(target) != digest:
                raise StoreError(
                    f"{source} differs from the archived {run} v{version}; "
                    "track restarted training under a new [[run]] label"
                )
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            temporary = target.with_name(target.name + ".tmp")
            shutil.copyfile(source, temporary)
            temporary.replace(target)
        return {"path": self.rel(target), "sha256": digest}

    def archived(self) -> list[tuple[str, int, Path]]:
        out = []
        for path in sorted((self.dir / "archive").glob("*/v*.aa")):
            with contextlib.suppress(ValueError):
                out.append((path.parent.name, int(path.stem[1:]), path))
        return out

    def roster_pins(self, manifest: Manifest, frozen: list[dict[str, str]]) -> list[dict[str, str]]:
        """Pins (label, spec, sha256) of the manifest's roster. A member that is already frozen is
        described by its frozen copy, so the original file may be moved, replaced or deleted."""
        by_label = {pin["label"]: pin for pin in frozen}
        pins = []
        for entry in manifest.roster:
            known = by_label.get(entry.label)
            if known and known["spec"] == entry.spec and bool(known["sha256"]) == entry.is_checkpoint:
                if known["sha256"]:
                    copy = self.dir / "roster" / f"{entry.label}.aa"
                    if not copy.is_file() or sha256_file(copy) != known["sha256"]:
                        raise StoreError(f"frozen roster copy {copy} is missing or was modified")
                    if entry.sha256 and entry.sha256 != known["sha256"]:
                        raise ManifestError(f"roster {entry.label}: sha256 pin differs from the frozen copy")
                pins.append(dict(known))
                continue
            digest = ""
            if entry.is_checkpoint:
                source = manifest.resolve(entry.spec)
                if not source.is_file():
                    raise ManifestError(f"roster {entry.label}: checkpoint not found: {entry.spec}")
                digest = sha256_file(source)
                if entry.sha256 and entry.sha256 != digest:
                    raise ManifestError(f"roster {entry.label}: {entry.spec} does not match its sha256 pin")
            pins.append({"label": entry.label, "spec": entry.spec, "sha256": digest})
        return pins

    def freeze_roster(self, manifest: Manifest, pins: list[dict[str, str]]) -> None:
        """Copy roster checkpoints that are not in the store yet."""
        for pin in pins:
            target = self.dir / "roster" / f"{pin['label']}.aa"
            if not pin["sha256"] or (target.is_file() and sha256_file(target) == pin["sha256"]):
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(manifest.resolve(pin["spec"]), target)
            if sha256_file(target) != pin["sha256"]:
                raise StoreError(f"roster {pin['label']}: {pin['spec']} changed while it was being frozen")

    def roster_spec(self, pin: dict[str, str]) -> str:
        """What to pass to the native CLI for a roster member."""
        return str(self.dir / "roster" / f"{pin['label']}.aa") if pin["sha256"] else pin["spec"]
