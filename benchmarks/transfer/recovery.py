"""Durable results for expensive training replicas. Never resume a half-written run."""

from __future__ import annotations

import json
import os
import shutil
import tempfile
from pathlib import Path

from lib import REPO_ROOT, git_revision, load_toml

from transfer.contract import ContractError, contract_hash, file_sha256


def identity(ctx, game, recipe, track, seed):
    launcher = Path(shutil.which(ctx.alphaarena_bin) or ctx.alphaarena_bin)
    files = [launcher, *Path(__file__).parent.glob("*.py")]
    if launcher.resolve() == REPO_ROOT / "alphaarena":
        files.append(
            Path(
                os.environ.get("ALPHAARENA_BIN")
                or REPO_ROOT / "target/release/alphaarena"
            )
        )
    sim = load_toml(ctx.cwd / game["config"]).get("simulator", {})
    if sim.get("library"):
        files.append(ctx.cwd / sim["library"])
    return {
        "contract": contract_hash(ctx.manifest, ctx.profile, recipe),
        "revision": git_revision(),
        "schema": game.get("schema_hash"),
        "game": game["game"],
        "track": track,
        "seed": seed,
        "files": {str(p.resolve()): file_sha256(p) for p in files if p.is_file()},
    }


def save(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as f:
        json.dump(data, f, allow_nan=False)
    os.replace(f.name, path)


def restore(path, expected):
    if not path.is_file():
        return None
    data = json.loads(path.read_text())
    if data["identity"] != expected:
        raise ContractError(
            f"{path}: training inputs changed. Choose a new output directory."
        )
    arm = data["arm"]
    checkpoint = Path(arm["_checkpoint"]) / "checkpoints/latest.aa"
    if not checkpoint.is_file() or file_sha256(checkpoint) != data["checkpoint_sha256"]:
        raise ContractError(f"{path}: retained checkpoint is missing or changed")
    arm["_seed_scores"] = {int(k): v for k, v in arm["_seed_scores"].items()}
    return arm


def remember(path, key, arm):
    if arm["status"] == "ok" and not any(
        arm.get(k) for k in ("errors", "train_errors", "train_skipped")
    ):
        checkpoint = Path(arm["_checkpoint"]) / "checkpoints/latest.aa"
        save(
            path,
            {"identity": key, "checkpoint_sha256": file_sha256(checkpoint), "arm": arm},
        )
