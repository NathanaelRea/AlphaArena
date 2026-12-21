"""Find out which games can run here, and say exactly why the others cannot."""

from __future__ import annotations

import json
import shutil
import tomllib
from pathlib import Path
from typing import Any

from lib import REPO_ROOT, load_toml

from transfer.contract import game_config
from transfer.proc import run_step


def _first_line(text: str) -> str:
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    return lines[-1][:300] if lines else ""


def probe_game(alphaarena_bin: str, manifest: dict[str, Any], game_id: str, *, cwd: Path = REPO_ROOT, timeout: float = 120.0) -> dict[str, Any]:
    """Return `{"available": bool, "reason", "detail", ...}` for one game.

    Reasons: `config_missing`, `config_invalid`, `simulator_library_missing`,
    `simulator_command_missing`, `schema_probe_failed`. An available game also carries its live
    schema facts (players, capabilities, schema hash).
    """
    game = manifest["games"][game_id]
    cfg_rel = game_config(manifest, game_id)
    out: dict[str, Any] = {
        "game": game_id,
        "split": game["split"],
        "optional": bool(game.get("optional", False)),
        "config": cfg_rel,
        "available": False,
        "hint": game.get("hint", ""),
    }
    cfg_path = cwd / cfg_rel
    if not cfg_path.is_file():
        return out | {"reason": "config_missing", "detail": f"{cfg_rel} does not exist"}
    try:
        config = load_toml(cfg_path)
    except (tomllib.TOMLDecodeError, OSError) as exc:
        return out | {"reason": "config_invalid", "detail": f"{cfg_rel}: {exc}"}
    sim = config.get("simulator", {})
    kind = sim.get("kind", "mojo")
    out["simulator_kind"] = kind
    # The summary gives us the schema hash, but only the raw schema marks derived hints.
    step = run_step([alphaarena_bin, "schema", cfg_rel, "--raw", "-", "--json", "-"], cwd=cwd, timeout=timeout)
    if not step["ok"]:
        # Name the missing piece when it is one of the usual ones; otherwise pass the error on.
        detail = step["reason"] or _first_line(step.get("stderr", ""))
        if kind == "capi":
            library = str(sim.get("library", ""))
            if not library or not ((cwd / library).is_file() or (cfg_path.parent / library).is_file()):
                return out | {
                    "reason": "simulator_library_missing",
                    "detail": f"shared library {library or '<unset>'} is not built",
                    "hint": out["hint"] or "build the game's library (see the comment at the top of its config)",
                }
        if kind == "pipe":
            command = sim.get("command") or []
            program = str(command[0]).replace("{config_dir}", str(cfg_path.parent)) if command else ""
            if not program or not ((cwd / program).is_file() or shutil.which(program) is not None):
                return out | {"reason": "simulator_command_missing", "detail": f"pipe command {program or '<unset>'} was not found"}
        return out | {"reason": "schema_probe_failed", "detail": detail}
    try:
        data = step["stdout"].lstrip()
        raw, end = json.JSONDecoder().raw_decode(data)
        schema = json.loads(data[end:])
    except json.JSONDecodeError as exc:
        return out | {"reason": "schema_probe_failed", "detail": f"schema output is not JSON: {exc}"}
    fields = [f for entity in raw["entity_types"] for f in entity.get("fields", [])]
    fields.extend(raw.get("action_fields", []))
    groups = {f["hint_group"] for f in fields if f.get("hint_group")}
    groups.update(config.get("hints", {}).get("disable_groups", []))
    return out | {
        "disabled_hints": sorted(groups),
        "available": True,
        "reason": "",
        "detail": "",
        "game_name": schema.get("game"),
        "game_version": schema.get("game_version"),
        "schema_hash": schema.get("hash"),
        "players": schema.get("players", {"min": 1, "max": 1}),
        "capabilities": list(schema.get("capabilities", [])),
    }


def probe_all(alphaarena_bin: str, manifest: dict[str, Any], game_ids: list[str], *, cwd: Path = REPO_ROOT) -> dict[str, dict[str, Any]]:
    return {gid: probe_game(alphaarena_bin, manifest, gid, cwd=cwd) for gid in game_ids}


def track_availability(manifest: dict[str, Any], probe: dict[str, Any], track: str) -> dict[str, Any]:
    """A track is unavailable on a game whose simulator lacks a capability the track needs."""
    required = list(manifest["tracks"].get(track, {}).get("required_capabilities", []))
    missing = sorted(set(required) - set(probe.get("capabilities", [])))
    if missing:
        return {"available": False, "reason": "capability_unavailable", "missing_capabilities": missing}
    return {"available": True, "reason": ""}
