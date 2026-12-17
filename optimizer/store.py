"""Portable experiment manifests. SQLite is a disposable index, never the source of truth."""

import hashlib
import json
import os
import platform
import sqlite3
import subprocess
import tempfile
from pathlib import Path


def read(path):
    return json.loads(Path(path).read_text())


def identity(value):
    data = json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)
    return hashlib.sha256(data.encode()).hexdigest()


def digest(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def write(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    data = json.dumps(value, indent=2, sort_keys=True, allow_nan=False)
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False) as f:
        f.write(data + "\n")
        f.flush()
        os.fsync(f.fileno())
    os.replace(f.name, path)


def environment(binary):
    revision = subprocess.run(
        ["git", "-C", str(binary.parent.parent.parent), "rev-parse", "HEAD"],
        capture_output=True,
        check=False,
        text=True,
    )
    return {
        "revision": revision.stdout.strip() or None,
        "binary": digest(binary),
        "optimizer": identity(
            {
                p.name: digest(p)
                for p in Path(__file__).parent.glob("*.py")
                if not p.name.startswith("test_")
            }
        ),
        "python": platform.python_version(),
        "platform": platform.platform(),
        "cpu_count": os.cpu_count(),
    }


def checkpoint_info(path):
    # Only the four length-prefixed header strings. Native Net.load validates tensors.
    with Path(path).open("rb") as f:

        def field():
            size = int.from_bytes(f.read(8), "little")
            if not 0 < size <= 32 * 1024**2:
                raise ValueError("invalid checkpoint header")
            return f.read(size).decode()

        if field() != "AlphaArena Mojo 1":
            raise ValueError("unsupported checkpoint")
        shape, signatures, meta = field(), json.loads(field()), json.loads(field())
        return {
            "shape": shape,
            "inputs": signatures,
            "version": meta["version"],
            "assistance": meta.get("assistance", {}),
            "next_seed": meta.get("next_seed", 0),
            "schema": meta["schema_hash"],
            "model": meta["config"]["model"],
            "game": meta["game"],
            "steps": meta.get("counters", {}).get("env_steps", 0),
            "games": meta.get("counters", {}).get("games", 0),
            "seconds": meta.get("counters", {}).get("seconds", 0),
        }


def ancestry(path, mode, schema, cfg):
    if mode == "scratch":
        if path:
            raise ValueError("scratch cannot have a parent")
        return {}
    if mode not in ("continue", "warm") or not path:
        raise ValueError("continue/warm requires --checkpoint")
    path = Path(path).resolve()
    if path.is_dir():
        path /= "checkpoints/latest.aa"
    info = checkpoint_info(path)
    if info["game"] != schema["game"] or info["schema"] != schema["hash"]:
        raise ValueError("parent game or schema mismatch")
    for key in ("d_model", "n_layers", "n_heads", "ff_mult", "head_hidden", "cat_dim", "name_dim"):
        if info["model"].get(key) != cfg["model"].get(key):
            raise ValueError(f"incompatible parent model.{key}, use scratch")
    return {
        "path": str(path),
        "sha256": digest(path),
        "version": info["version"],
        "steps": info["steps"],
        "games": info["games"],
        "seconds": info["seconds"],
        "next_seed": info["next_seed"],
        "optimizer": "reset" if mode == "warm" else "retain",
    }


def index(root, rebuild=False):
    root = Path(root)
    db = sqlite3.connect(root / "history.sqlite", timeout=30)
    db.execute("CREATE TABLE IF NOT EXISTS runs(path TEXT PRIMARY KEY, data TEXT)")
    if rebuild:
        with db:
            db.execute("DELETE FROM runs")
            for path in root.rglob("manifest.json"):
                record(db, path)
            for path in root.rglob("run.json"):
                if any((p / "manifest.json").exists() for p in path.parents):
                    continue
                run = read(path)
                summary = path.with_name("summary.json")
                result = read(summary) if summary.exists() else {}
                data = {
                    "game": run.get("game"),
                    "schema": run.get("schema_hash"),
                    "environment": run.get("runtime"),
                    "seeds": run.get("seeds"),
                    "status": "legacy",
                    "assistance": None,
                    "score": None,
                    "wall_s": result.get("session_seconds"),
                    "lineage": run.get("resumed_from"),
                }
                db.execute(
                    "INSERT OR REPLACE INTO runs VALUES (?,?)", (str(path.resolve()), json.dumps(data))
                )
    return db


def record(db, path):
    row = read(path)
    if row.get("split") not in ("selection", "confirmation"):
        return
    db.execute("INSERT OR REPLACE INTO runs VALUES (?,?)", (str(path.resolve()), json.dumps(row)))


def query(db, game=None, schema=None, max_seconds=None, assistance=None):
    for path, raw in db.execute("SELECT path,data FROM runs ORDER BY path"):
        item = json.loads(raw)
        if game and item.get("game") != game or schema and item.get("schema") != schema:
            continue
        if max_seconds is not None and (item.get("wall_s") is None or item["wall_s"] > max_seconds):
            continue
        if assistance and not (item.get("assistance") or {}).get(assistance):
            continue
        yield dict(item, manifest=path)
