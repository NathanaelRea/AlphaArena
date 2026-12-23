"""The experiment manifest, the frozen-recipe lock, and recipe selection on development games."""

from __future__ import annotations

import copy
import hashlib
import json
from pathlib import Path
from typing import Any

from lib import REPO_ROOT, git_revision, load_toml, utc_now_iso

TRANSFER_DIR = Path(__file__).resolve().parent
DEFAULT_MANIFEST = TRANSFER_DIR / "manifest.toml"
SPLITS = ("development", "held_out", "additional")
TRACKS = ("zero_knowledge", "sampled", "teacher", "search")
LOCK_FORMAT = "alphaarena-transfer-lock"

# Overrides a recipe may not carry: they would turn the zero-knowledge track into an assisted one,
# move the seed partitions, or break the matched budget.
FORBIDDEN_RECIPE_PREFIXES = (
    "seeds.",
    "settings.",
    "simulator.",
    "distill.",
    "teacher.",
    "plan.",
    "hints.",
    "reward.",
    "selfplay.",
    "model.privileged_critic",
    "history.",
    "eval.",
    "train.total_env_steps",
    "train.total_updates",
    "train.time_limit_minutes",
    "train.seed",
)


class ContractError(Exception):
    """The manifest or lock breaks the transfer protocol."""


def load_manifest(path: Path | None = None) -> dict[str, Any]:
    path = path or DEFAULT_MANIFEST
    manifest = load_toml(path)
    manifest["_path"] = str(path)
    errors = validate_manifest(manifest)
    if errors:
        raise ContractError("invalid manifest " + str(path) + ":\n  " + "\n  ".join(errors))
    return manifest


def validate_manifest(manifest: dict[str, Any]) -> list[str]:
    errors: list[str] = []
    if manifest.get("schema_version") != 1:
        errors.append(f"unsupported schema_version {manifest.get('schema_version')!r}")
    games = manifest.get("games", {})
    by_split = {s: [g for g, v in games.items() if v.get("split") == s] for s in SPLITS}
    for gid, game in games.items():
        if game.get("split") not in SPLITS:
            errors.append(f"games.{gid}: split must be one of {SPLITS}")
        if float(game.get("budget_scale", 1.0)) <= 0:
            errors.append(f"games.{gid}: budget_scale must be positive")
    if not by_split["development"]:
        errors.append("no development games")
    if not by_split["held_out"]:
        errors.append("no held-out games")
    recipes = manifest.get("recipes", {})
    if not recipes:
        errors.append("no [recipes.*]")
    for name, recipe in recipes.items():
        for override in recipe.get("overrides", []):
            key = override.split("=", 1)[0].strip()
            if "=" not in override:
                errors.append(f"recipes.{name}: override {override!r} is not KEY=VALUE")
            if key.startswith(FORBIDDEN_RECIPE_PREFIXES):
                errors.append(f"recipes.{name}: override {key!r} is not allowed in a recipe")
    tracks = manifest.get("tracks", {})
    for track in tracks:
        if track not in TRACKS:
            errors.append(f"tracks.{track}: unknown track")
    if "zero_knowledge" not in tracks:
        errors.append("tracks.zero_knowledge is required")
    if manifest.get("selection", {}).get("track", "zero_knowledge") not in tracks:
        errors.append("selection.track is not a declared track")
    fraction = float(tracks.get("teacher", {}).get("teacher_fraction", 0.25))
    if not 0 < fraction < 1:
        errors.append("tracks.teacher.teacher_fraction must be between 0 and 1")
    clip = manifest.get("normalization", {}).get("clip", [-1.0, 2.0])
    if len(clip) != 2 or clip[0] >= clip[1]:
        errors.append("normalization.clip must be [low, high]")
    for name, profile in manifest.get("profiles", {}).items():
        steps = int(profile.get("env_steps", -1))
        if steps < 0 or (steps == 0 and int(profile.get("teacher_labels", 0)) <= 0):
            errors.append(f"profiles.{name}: specify positive env_steps or zero with positive teacher_labels for timed runs")
        for key in ("replicas", "eval_games", "curve_every", "curve_games", "timeout_s"):
            if int(profile.get(key, 0)) <= 0:
                errors.append(f"profiles.{name}.{key} must be positive")
        if float(profile.get("time_limit_minutes", 0)) <= 0:
            errors.append(f"profiles.{name}.time_limit_minutes must be positive")
        if not 0 < int(profile.get("plan_games", 12)) <= int(profile.get("eval_games", 0)):
            errors.append(f"profiles.{name}.plan_games must be positive and at most eval_games")
        for key in ("eval_games", "curve_games", "plan_games"):
            if int(profile.get(key, 12)) % 12:
                errors.append(f"profiles.{name}.{key} must be a multiple of 12 (balanced 2-, 3- and 4-seat rotation)")
        for override in list(profile.get("train_overrides", [])) + list(profile.get("model_overrides", [])):
            if override.split("=", 1)[0].strip().startswith(("seeds.", "train.total_", "train.seed", "train.time_limit")):
                errors.append(f"profiles.{name}: override {override!r} is set by the harness")
    if not manifest.get("profiles"):
        errors.append("no [profiles.*]")
    return errors


def games_in(manifest: dict[str, Any], splits: list[str] | tuple[str, ...]) -> list[str]:
    return [g for g, v in manifest["games"].items() if v["split"] in splits]


def game_config(manifest: dict[str, Any], game_id: str) -> str:
    return manifest["games"][game_id].get("config", f"configs/{game_id}.toml")


def _strip(value: Any) -> Any:
    """Drop the keys that describe rather than define: they may be edited after a freeze."""
    if isinstance(value, dict):
        return {k: _strip(v) for k, v in sorted(value.items()) if k not in ("description", "hint") and not k.startswith("_")}
    if isinstance(value, list):
        return [_strip(v) for v in value]
    return value


def contract_view(manifest: dict[str, Any], profile: str, recipe_name: str) -> dict[str, Any]:
    """Everything a held-out result depends on, for one profile and one recipe."""
    paths = {gid: REPO_ROOT / game_config(manifest, gid) for gid in manifest["games"]}
    return _strip(
        {
            "scoring_version": 2,  # Same seed intervals for planner and direct policy evaluations.
            "game_config_sha256": {gid: file_sha256(path) if path.is_file() else None for gid, path in paths.items()},
            "schema_version": manifest["schema_version"],
            "profile": profile,
            "budget": manifest["profiles"][profile],
            "recipe_name": recipe_name,
            "recipe": manifest["recipes"][recipe_name],
            "tracks": manifest["tracks"],
            "games": manifest["games"],
            "seeds": manifest.get("seeds", {}),
            "normalization": manifest.get("normalization", {}),
            "budget_limits": manifest.get("budget", {}),
            "threshold": manifest.get("threshold", {}),
        }
    )


def contract_hash(manifest: dict[str, Any], profile: str, recipe_name: str) -> str:
    blob = json.dumps(contract_view(manifest, profile, recipe_name), sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(blob.encode()).hexdigest()


def file_sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


# ---------------------------------------------------------------------------------------------
# Recipe selection
# ---------------------------------------------------------------------------------------------
def select_recipe(dev_summary: dict[str, Any], manifest: dict[str, Any]) -> dict[str, Any]:
    """Pick the recipe to freeze from a development summary.

    The first recipe is the baseline and is kept unless a candidate improves the mean per-game
    result by `selection.min_gain` without losing more than `selection.max_game_regression` on any
    development game. Games without reliable normalization or a complete result reject the
    candidate: a recipe is not adopted on evidence from a subset of the games.
    """
    rule = manifest.get("selection", {})
    track = rule.get("track", "zero_knowledge")
    min_gain = float(rule.get("min_gain", 0.02))
    max_regression = float(rule.get("max_game_regression", 0.05))
    recipes = list(manifest["recipes"])
    baseline = recipes[0]
    results = dev_summary.get("recipes", {})
    games = sorted(dev_summary.get("games_run", []))

    def cell(recipe: str, game: str) -> dict[str, Any] | None:
        record = results.get(recipe, {}).get("games", {}).get(game, {})
        result = record.get("tracks", {}).get(track, {})
        reliability = result.get("reliability", {})
        if (record.get("budget_check", {}).get("matched") is False
                or result.get("status") != "ok" or result.get("violations")
                or reliability.get("replicas_ok") != reliability.get("replicas_attempted")
                or reliability.get("train_errors") or reliability.get("eval_errors")):
            return None
        return result

    candidates: dict[str, Any] = {}
    for recipe in recipes[1:]:
        per_game: dict[str, Any] = {}
        rejected = "" if recipe in results else "not run"
        for game in games if recipe in results else []:
            base, cand = cell(baseline, game), cell(recipe, game)
            if not base or not cand or base.get("score", {}).get("mean") is None or cand.get("score", {}).get("mean") is None:
                rejected = rejected or f"no complete result on {game}"
                continue
            bn, cn = base.get("normalized", {}), cand.get("normalized", {})
            if any(n.get("status") != "ok" or not n.get("reliable") for n in (bn, cn)):
                rejected = rejected or f"no reliable normalized comparison on {game}"
                continue
            delta = cn["clipped"] - bn["clipped"]
            per_game[game] = {"delta": delta, "unit": "normalized"}
            if delta < -max_regression:
                rejected = rejected or f"regresses {game} by {delta:+.3f}"
        mean_delta = sum(v["delta"] for v in per_game.values()) / len(per_game) if per_game else None
        if not rejected and (mean_delta is None or mean_delta < min_gain):
            rejected = "no development result" if mean_delta is None else f"mean gain {mean_delta:+.3f} below {min_gain}"
        candidates[recipe] = {"mean_delta": mean_delta, "per_game": per_game, "rejected": rejected}

    accepted = {r: c for r, c in candidates.items() if not c["rejected"]}
    winner = max(accepted, key=lambda r: accepted[r]["mean_delta"]) if accepted else baseline
    return {
        "winner": winner,
        "baseline": baseline,
        "kept_baseline": winner == baseline,
        "track": track,
        "min_gain": min_gain,
        "max_game_regression": max_regression,
        "games": games,
        "candidates": candidates,
    }


# ---------------------------------------------------------------------------------------------
# Lock
# ---------------------------------------------------------------------------------------------
def build_lock(
    manifest: dict[str, Any],
    profile: str,
    dev_summary: dict[str, Any],
    *,
    dev_summary_path: Path | None = None,
    previous: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Freeze the selected recipe. Raises when the evidence is not development-only."""
    if dev_summary.get("kind") != "development":
        raise ContractError("freeze needs a development summary (written by `dev`)")
    if dev_summary.get("profile") != profile:
        raise ContractError(f"development summary is for profile {dev_summary.get('profile')!r}, not {profile!r}")
    development = set(games_in(manifest, ["development"]))
    leaked = sorted(set(dev_summary.get("games_run", [])) - development)
    if leaked:
        raise ContractError(f"development summary contains non-development games: {leaked}")
    if not dev_summary.get("games_run"):
        raise ContractError("development summary has no completed game; nothing to select on")
    selection = select_recipe(dev_summary, manifest)
    winner = selection["winner"]
    prior = int((previous or {}).get("prior_exposures", 0)) + len((previous or {}).get("exposures", []))
    return {
        "format": LOCK_FORMAT,
        "version": 1,
        "frozen_at": utc_now_iso(),
        "git_revision": git_revision(),
        "profile": profile,
        "recipe_name": winner,
        "recipe": copy.deepcopy(_strip(manifest["recipes"][winner])),
        "contract_sha256": contract_hash(manifest, profile, winner),
        "manifest_version": manifest.get("manifest_version"),
        "development_games": sorted(development),
        "development_games_run": sorted(dev_summary["games_run"]),
        "development_games_unavailable": dev_summary.get("unavailable", {}),
        "dev_summary_sha256": file_sha256(dev_summary_path) if dev_summary_path else None,
        "selection": selection,
        # Held-out exposures: each `transfer` run appends one. A recipe frozen again after the
        # held-out games were seen is no longer a clean transfer; the count is carried forward.
        "prior_exposures": prior,
        "exposures": [],
    }


def read_lock(path: Path) -> dict[str, Any]:
    if not path.is_file():
        raise ContractError(f"no frozen recipe at {path}; run `dev` and `freeze` first")
    lock = json.loads(path.read_text(encoding="utf-8"))
    if lock.get("format") != LOCK_FORMAT or lock.get("version") != 1:
        raise ContractError(f"{path} is not a version 1 transfer lock")
    return lock


def write_lock(path: Path, lock: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(lock, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def verify_lock(lock: dict[str, Any], manifest: dict[str, Any], profile: str) -> None:
    """Refuse a transfer run whose manifest differs from the one that was frozen."""
    if lock.get("profile") != profile:
        raise ContractError(f"lock was frozen for profile {lock.get('profile')!r}, not {profile!r}")
    name = lock.get("recipe_name")
    if name not in manifest["recipes"]:
        raise ContractError(f"frozen recipe {name!r} is no longer in the manifest")
    current = contract_hash(manifest, profile, name)
    if current != lock.get("contract_sha256"):
        raise ContractError(
            "the manifest or a game config changed after the recipe was frozen "
            f"(contract {current[:12]} != frozen {str(lock.get('contract_sha256'))[:12]}). "
            "Restore it, or run `dev` and `freeze` again."
        )
    overlap = sorted(set(lock.get("development_games", [])) & set(games_in(manifest, ["held_out", "additional"])))
    if overlap:
        raise ContractError(f"games used for selection are now marked held-out or additional: {overlap}")


def record_exposure(path: Path, lock: dict[str, Any], games: list[str]) -> None:
    """Note in the lock that these non-development games have now been evaluated."""
    exposed = [g for g in games if g not in lock.get("development_games", [])]
    if not exposed:
        return
    lock.setdefault("exposures", []).append({"at": utc_now_iso(), "git_revision": git_revision(), "games": sorted(exposed)})
    write_lock(path, lock)
