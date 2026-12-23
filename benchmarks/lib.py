#!/usr/bin/env python3
"""Shared stdlib Python 3.11+ library for AlphaArena benchmarks (#7) and cross-game validation (#25)."""

from __future__ import annotations

import csv
import datetime as dt
import json
import math
import shlex
import statistics
import subprocess
import time
import tomllib
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent

# Two-sided 95% Student-t critical values by degrees of freedom.
_T_CRIT_95 = {
    1: 12.7062,
    2: 4.3027,
    3: 3.1824,
    4: 2.7764,
    5: 2.5706,
    6: 2.4469,
    7: 2.3646,
    8: 2.3060,
    9: 2.2622,
    10: 2.2281,
    11: 2.2010,
    12: 2.1788,
    13: 2.1604,
    14: 2.1448,
    15: 2.1314,
    16: 2.1199,
    17: 2.1098,
    18: 2.1009,
    19: 2.0930,
    20: 2.0860,
    24: 2.0639,
    30: 2.0423,
    40: 2.0211,
    60: 2.0003,
    120: 1.9799,
}


def t_crit_95(df: int) -> float:
    """Return two-sided 95% Student-t critical value for df >= 1."""
    if df <= 0:
        return 1.96
    if df in _T_CRIT_95:
        return _T_CRIT_95[df]
    if df > 120:
        return 1.959964
    keys = sorted(_T_CRIT_95)
    lo = max(k for k in keys if k < df)
    hi = min(k for k in keys if k > df)
    # Linear interpolation in 1/df is accurate to < 0.001.
    frac = (1.0 / df - 1.0 / lo) / (1.0 / hi - 1.0 / lo)
    return _T_CRIT_95[lo] + frac * (_T_CRIT_95[hi] - _T_CRIT_95[lo])


def wilson_ci(wins: int, games: int, z: float = 1.959964) -> list[float | None]:
    """Wilson score 95% confidence interval for a binomial proportion."""
    if games <= 0:
        return [None, None]
    p = wins / games
    denom = 1.0 + (z * z) / games
    center = (p + (z * z) / (2.0 * games)) / denom
    half = (z / denom) * math.sqrt((p * (1.0 - p)) / games + (z * z) / (4.0 * games * games))
    return [max(0.0, center - half), min(1.0, center + half)]


def paired_interval(
    scores_a: list[float], scores_b: list[float], *, use_t: bool = True
) -> dict[str, Any]:
    """Compute paired score difference (A - B) and 95% confidence interval on matched seeds."""
    if len(scores_a) != len(scores_b):
        raise ValueError(f"paired score length mismatch: {len(scores_a)} vs {len(scores_b)}")
    n = len(scores_a)
    if n == 0:
        return {
            "n": 0,
            "mean_a": None,
            "mean_b": None,
            "diff": None,
            "se": None,
            "ci95": [None, None],
            "gains": 0,
            "losses": 0,
            "ties": 0,
            "critical_value": None,
        }
    diffs = [float(a) - float(b) for a, b in zip(scores_a, scores_b)]
    mean_a = sum(scores_a) / n
    mean_b = sum(scores_b) / n
    diff = sum(diffs) / n
    gains = sum(1 for d in diffs if d > 1e-12)
    losses = sum(1 for d in diffs if d < -1e-12)
    ties = n - gains - losses
    if n < 2:
        return {
            "n": n,
            "mean_a": mean_a,
            "mean_b": mean_b,
            "diff": diff,
            "se": None,
            "ci95": [None, None],
            "gains": gains,
            "losses": losses,
            "ties": ties,
            "critical_value": None,
        }
    sd = statistics.stdev(diffs)
    se = sd / math.sqrt(n)
    crit = t_crit_95(n - 1) if use_t else 1.959964
    half = crit * se
    return {
        "n": n,
        "mean_a": mean_a,
        "mean_b": mean_b,
        "diff": diff,
        "se": se,
        "ci95": [diff - half, diff + half],
        "gains": gains,
        "losses": losses,
        "ties": ties,
        "critical_value": crit,
    }


def paired_from_maps(
    map_a: dict[int, float], map_b: dict[int, float], *, use_t: bool = True
) -> dict[str, Any]:
    """Compute paired interval on sorted common seeds from two {seed: score} maps."""
    common = sorted(set(map_a) & set(map_b))
    return paired_interval([map_a[s] for s in common], [map_b[s] for s in common], use_t=use_t)


def replica_variability(values: list[float]) -> dict[str, Any]:
    """Summarize independent training-seed variability (mean, sample std, min, max, span)."""
    n = len(values)
    if n == 0:
        return {"n": 0, "values": [], "mean": None, "std": None, "min": None, "max": None, "span": None}
    mean_v = sum(values) / n
    std_v = statistics.stdev(values) if n >= 2 else 0.0
    lo = min(values)
    hi = max(values)
    return {
        "n": n,
        "values": list(values),
        "mean": mean_v,
        "std": std_v,
        "min": lo,
        "max": hi,
        "span": hi - lo,
    }


def load_toml(path: Path) -> dict[str, Any]:
    with path.open("rb") as f:
        return tomllib.load(f)


def load_eval_csv_scores(csv_path: Path) -> dict[int, float]:
    """Load per-seed scores from an `alphaarena eval --csv` file."""
    scores: dict[int, float] = {}
    with csv_path.open("r", newline="", encoding="utf-8") as f:
        reader = csv.DictReader(f)
        for row in reader:
            seed = int(row["seed"])
            result = int(row["result"])
            if result < 0:
                scores[seed] = 0.0
            elif int(row["players"]) == 1:
                scores[seed] = 1.0 if row["win"] == "1" else 0.0
            else:
                scores[seed] = float(row["score"])
    return scores


def eval_json_seed_scores(eval_data: dict[str, Any]) -> dict[int, float]:
    """Extract {seed: score} from `alphaarena eval --json` output."""
    scores: dict[int, float] = {}
    for row in eval_data.get("games_detail", []):
        seed = int(row["seed"])
        result = int(row.get("result", 0))
        if result < 0:
            scores[seed] = 0.0
        elif int(row.get("players", 1)) == 1:
            scores[seed] = 1.0 if row.get("win") else 0.0
        else:
            scores[seed] = float(row.get("score", 0.0))
    return scores


def utc_now_iso() -> str:
    return dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def format_cmd(argv: list[str]) -> str:
    return " ".join(shlex.quote(str(a)) for a in argv)


def run_cmd(
    argv: list[str],
    *,
    cwd: Path = REPO_ROOT,
    check: bool = True,
    timeout: float | None = None,
) -> dict[str, Any]:
    t0 = time.monotonic()
    proc = subprocess.run(
        argv,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    wall_s = time.monotonic() - t0
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"command failed (rc={proc.returncode}): {format_cmd(argv)}\n"
            f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    return {
        "argv": list(argv),
        "command": format_cmd(argv),
        "returncode": proc.returncode,
        "stdout": proc.stdout,
        "stderr": proc.stderr,
        "wall_s": wall_s,
    }


def git_revision(cwd: Path = REPO_ROOT) -> str:
    try:
        res = run_cmd(["git", "describe", "--always", "--dirty", "--abbrev=7"], cwd=cwd, check=True)
        return res["stdout"].strip()
    except Exception:
        return "unknown"


def probe_subcommand(alphaarena_bin: str, subcommand: str, *, cwd: Path = REPO_ROOT) -> dict[str, Any]:
    """Probe whether `./alphaarena <subcommand> --help` is supported by the current binary."""
    try:
        res = run_cmd([alphaarena_bin, subcommand, "--help"], cwd=cwd, check=False, timeout=15)
        available = res["returncode"] == 0
        return {
            "available": available,
            "returncode": res["returncode"],
            "stderr": res["stderr"].strip()[:300],
            "stdout": res["stdout"].strip()[:300],
        }
    except Exception as exc:
        return {"available": False, "returncode": -1, "stderr": str(exc), "stdout": ""}


def load_suite(manifest_path: Path | None = None, *, repo_root: Path = REPO_ROOT) -> dict[str, Any]:
    """Load suite.toml and all referenced versioned case manifests."""
    manifest_file = manifest_path or (repo_root / "benchmarks" / "suite.toml")
    suite = load_toml(manifest_file)
    base_dir = manifest_file.parent
    loaded_cases: list[dict[str, Any]] = []
    cases_by_id: dict[str, dict[str, Any]] = {}
    for rel in suite.get("cases", []):
        cpath = (base_dir / rel).resolve()
        case = load_toml(cpath)
        case["_path"] = str(cpath.relative_to(repo_root)) if cpath.is_relative_to(repo_root) else str(cpath)
        loaded_cases.append(case)
        cid = case["case_id"]
        if cid in cases_by_id:
            raise ValueError(f"duplicate case_id in suite: {cid}")
        cases_by_id[cid] = case
    return {
        "manifest": suite,
        "manifest_path": str(manifest_file.relative_to(repo_root))
        if manifest_file.is_relative_to(repo_root)
        else str(manifest_file),
        "cases": loaded_cases,
        "cases_by_id": cases_by_id,
    }


def _check_disjoint_seeds(
    case_id: str,
    train_start: int,
    val_start: int,
    val_count: int,
    test_start: int,
    test_count: int,
    errors: list[str],
) -> None:
    if val_start < 0 or val_count <= 0:
        errors.append(f"{case_id}: validation seed range must have start >= 0 and count > 0")
    if test_start < 0 or test_count <= 0:
        errors.append(f"{case_id}: reserved test seed range must have start >= 0 and count > 0")
    if train_start <= 0:
        errors.append(f"{case_id}: train_start must be positive")
    val_end = val_start + val_count
    test_end = test_start + test_count
    if val_end > train_start:
        errors.append(f"{case_id}: validation seeds [{val_start}, {val_end}) overlap train_start={train_start}")
    if test_end > train_start:
        errors.append(f"{case_id}: test seeds [{test_start}, {test_end}) overlap train_start={train_start}")
    if val_start < test_end and test_start < val_end:
        errors.append(
            f"{case_id}: validation seeds [{val_start}, {val_end}) overlap reserved test [{test_start}, {test_end})"
        )


def validate_suite(
    suite_bundle: dict[str, Any],
    *,
    repo_root: Path = REPO_ROOT,
    alphaarena_bin: str | None = None,
    check_live_schema: bool = False,
) -> list[str]:
    """Validate suite manifest, all cases, seed partitions, policy separation, and optionally live schemas."""
    errors: list[str] = []
    manifest = suite_bundle["manifest"]
    if manifest.get("schema_version") != 1:
        errors.append(f"suite.toml: unsupported schema_version {manifest.get('schema_version')}")
    for pol in ("greedy", "sampled", "planning"):
        if pol not in manifest.get("policies", {}):
            errors.append(f"suite.toml: missing top-level policy contract [policies.{pol}]")
    if not manifest.get("regression", {}).get("aggregate_hiding_forbidden", False):
        errors.append("suite.toml: regression.aggregate_hiding_forbidden must be true")

    expected_active = {"toy", "toy_mp", "solitaire_draw1", "solitaire_draw3", "deckbuilder", "hextrade", "idle_factory", "paperclips"}
    seen_active: set[str] = set()
    seen_placeholders: set[str] = set()

    for case in suite_bundle["cases"]:
        cid = case.get("case_id", "<missing>")
        if case.get("schema_version") != 1:
            errors.append(f"{cid}: schema_version must be 1")
        if not case.get("case_version"):
            errors.append(f"{cid}: missing case_version")
        status = case.get("status")
        if status not in ("active", "external_placeholder"):
            errors.append(f"{cid}: invalid status {status!r}")
            continue

        # Seed partition checks apply to every case including external placeholders.
        seeds = case.get("seeds", {})
        _check_disjoint_seeds(
            cid,
            int(seeds.get("train_start", -1)),
            int(seeds.get("validation_start", -1)),
            int(seeds.get("validation_count", -1)),
            int(seeds.get("test_start", -1)),
            int(seeds.get("test_count", -1)),
            errors,
        )

        # Policy separation checks.
        policies = case.get("policies", {})
        for pol in ("greedy", "sampled", "planning"):
            if pol not in policies:
                errors.append(f"{cid}: missing [policies.{pol}]")
        if "--sample" in policies.get("greedy", {}).get("cli_flags", []):
            errors.append(f"{cid}: greedy policy must not pass --sample")
        if "--sample" not in policies.get("sampled", {}).get("cli_flags", []):
            errors.append(f"{cid}: sampled policy must pass --sample")

        # Baselines recorded.
        baselines = case.get("baselines", {})
        for bname in ("random", "reference"):
            if bname not in baselines:
                errors.append(f"{cid}: missing [baselines.{bname}]")

        # Metrics recorded.
        metrics = case.get("metrics", {})
        if not metrics.get("primary"):
            errors.append(f"{cid}: missing metrics.primary")
        if not metrics.get("outcome_scalars"):
            errors.append(f"{cid}: missing metrics.outcome_scalars")

        if status == "external_placeholder":
            seen_placeholders.add(cid)
            if case.get("enabled", True):
                errors.append(f"{cid}: external_placeholder must have enabled=false")
            if not case.get("simulator", {}).get("adapter_contract"):
                errors.append(f"{cid}: external_placeholder must document simulator.adapter_contract")
            continue

        seen_active.add(cid)
        sim = case.get("simulator", {})
        cfg_rel = sim.get("config", "")
        cfg_path = repo_root / cfg_rel
        if not cfg_rel or not cfg_path.is_file():
            errors.append(f"{cid}: config file not found: {cfg_rel}")
        else:
            game_cfg = load_toml(cfg_path)
            cfg_seeds = game_cfg.get("seeds", {})
            if int(cfg_seeds.get("train_start", -1)) != int(seeds.get("train_start", -2)):
                errors.append(f"{cid}: seeds.train_start disagrees with {cfg_rel}")
            if int(cfg_seeds.get("eval_start", -1)) != int(seeds.get("validation_start", -2)):
                errors.append(f"{cid}: seeds.validation_start disagrees with {cfg_rel}")
            if int(cfg_seeds.get("eval_count", -1)) != int(seeds.get("validation_count", -2)):
                errors.append(f"{cid}: seeds.validation_count disagrees with {cfg_rel}")
            if int(cfg_seeds.get("test_start", -1)) != int(seeds.get("test_start", -2)):
                errors.append(f"{cid}: seeds.test_start disagrees with {cfg_rel}")
            if int(cfg_seeds.get("test_count", -1)) != int(seeds.get("test_count", -2)):
                errors.append(f"{cid}: seeds.test_count disagrees with {cfg_rel}")

        # Seating & rotation checks.
        seating = case.get("seating", {})
        pmin = int(seating.get("players_min", 1))
        pmax = int(seating.get("players_max", 1))
        eval_p = int(seating.get("eval_players", 1))
        if not (pmin <= eval_p <= pmax):
            errors.append(f"{cid}: eval_players={eval_p} outside [{pmin}, {pmax}]")
        expected_fair = 1.0 / eval_p
        if abs(float(seating.get("fair_share", -1.0)) - expected_fair) > 1e-6:
            errors.append(f"{cid}: fair_share must match 1/{eval_p}")
        opponents = case.get("opponents", {})
        opp_list = opponents.get("list", [])
        if eval_p > 1:
            if seating.get("rotation") != "seed_mod_players":
                errors.append(f"{cid}: multiplayer case must specify rotation='seed_mod_players'")
            if not opp_list or opponents.get("primary") not in opp_list:
                errors.append(f"{cid}: multiplayer case must define opponents.list and opponents.primary")
        else:
            if seating.get("rotation") != "none":
                errors.append(f"{cid}: single-player case should use rotation='none'")

        # Budgets checks.
        val_count = int(seeds.get("validation_count", 0))
        for prof in ("quick", "full"):
            budget = case.get("budgets", {}).get(prof, {})
            eg = int(budget.get("eval_games", 0))
            if eg <= 0 or eg > val_count:
                errors.append(f"{cid}: budgets.{prof}.eval_games={eg} must be in [1, {val_count}]")
            if eval_p > 1 and eg % eval_p != 0:
                errors.append(
                    f"{cid}: budgets.{prof}.eval_games={eg} must be divisible by eval_players={eval_p} for balanced seat rotation"
                )

        # Planning fairness guard: never allow exact-snapshot lookahead in planning policies.
        plan = policies.get("planning", {})
        if not plan.get("forbid_exact_snapshot_lookahead", False):
            errors.append(f"{cid}: planning policy must set forbid_exact_snapshot_lookahead=true")
        if plan.get("method") == "lookahead_hints":
            errors.append(f"{cid}: planning policy must not use exact-snapshot lookahead_hints")
        for ov in plan.get("set_overrides", []):
            if ov.replace(" ", "") == "hints.lookahead.enabled=true":
                errors.append(f"{cid}: planning policy must not enable hints.lookahead.enabled=true")

        # Live schema check against compiled ./alphaarena binary.
        if check_live_schema and alphaarena_bin and cfg_path.is_file():
            res = run_cmd([alphaarena_bin, "schema", cfg_rel, "--json", "-"], cwd=repo_root, check=True)
            live = json.loads(res["stdout"])
            if live.get("game") != sim.get("game"):
                errors.append(f"{cid}: live schema game={live.get('game')} != {sim.get('game')}")
            if int(live["players"]["min"]) != pmin or int(live["players"]["max"]) != pmax:
                errors.append(f"{cid}: live schema players bounds disagree with seating")
            if sorted(live.get("outcome_scalars", [])) != sorted(metrics.get("outcome_scalars", [])):
                errors.append(
                    f"{cid}: outcome_scalars mismatch: manifest={metrics.get('outcome_scalars')} live={live.get('outcome_scalars')}"
                )

    missing_active = expected_active - seen_active
    if missing_active:
        errors.append(f"suite.toml: missing required active cases: {sorted(missing_active)}")
    if "sts2" not in seen_placeholders:
        errors.append("suite.toml: missing required future external placeholder case 'sts2'")

    return errors


def setting_cli_args(settings_eval: dict[str, Any]) -> list[str]:
    """Convert a case's [settings.eval] dict to repeatable `--settings KEY=VALUE` args."""
    args: list[str] = []
    for k, v in sorted(settings_eval.items()):
        if isinstance(v, bool):
            val = "true" if v else "false"
        else:
            val = str(v)
        args.extend(["--settings", f"{k}={val}"])
    return args


MODEL_KEYS = ("d_model", "n_layers", "n_heads", "cat_dim", "head_hidden", "ff_mult", "name_dim", "privileged_critic")


def overrides_from_run(run_dir: Path) -> list[str]:
    """`--set` overrides that rebuild a run's network: checkpoints do not carry their model shape."""
    try:
        config = json.loads((run_dir / "run.json").read_text())["config"]
    except (OSError, KeyError, json.JSONDecodeError):
        return []
    out = []
    for key in MODEL_KEYS:
        value = config.get("model", {}).get(key)
        if value is not None:
            out.append(f"model.{key}={json.dumps(value)}")
    history = config.get("history", {})
    if history.get("enabled"):
        out += ["history.enabled=true", f"history.length={history.get('length', 8)}",
                f"history.repeat_field={json.dumps(bool(history.get('repeat_field', True)))}"]  # fmt: skip
    hints = config.get("hints", {})
    if "disable_groups" in hints:
        out.append(f"hints.disable_groups={json.dumps(hints['disable_groups'])}")
    if hints.get("lookahead", {}).get("enabled"):
        out.append("hints.lookahead.enabled=true")
    return out


def set_override_args(overrides: list[str]) -> list[str]:
    args: list[str] = []
    for item in overrides:
        args.extend(["--set", item])
    return args


def get_schema_info(alphaarena_bin: str, config_rel: str, *, cwd: Path = REPO_ROOT) -> dict[str, Any]:
    res = run_cmd([alphaarena_bin, "schema", config_rel, "--json", "-"], cwd=cwd, check=True)
    return json.loads(res["stdout"])


def eval_player(
    alphaarena_bin: str,
    case: dict[str, Any],
    player: str,
    *,
    games: int,
    envs: int,
    max_steps: int,
    opponent: str | None = None,
    cli_flags: list[str] | None = None,
    set_overrides: list[str] | None = None,
    csv_path: Path | None = None,
    json_path: Path | None = None,
    seeds_arg: str | None = None,
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    """Run `./alphaarena eval` and return parsed JSON summary, command, and wall cost."""
    cfg_rel = case["simulator"]["config"]
    argv = [
        alphaarena_bin,
        "eval",
        cfg_rel,
        "--player",
        player,
        "--seeds",
        seeds_arg if seeds_arg is not None else str(games),
        "--envs",
        str(envs),
        "--max-steps",
        str(max_steps),
        "--quiet",
    ]
    if opponent:
        argv.extend(["--opponent", opponent])
    argv.extend(setting_cli_args(case.get("settings", {}).get("eval", {})))
    if cli_flags:
        argv.extend(cli_flags)
    if set_overrides:
        argv.extend(set_override_args(set_overrides))
    if csv_path is not None:
        csv_path.parent.mkdir(parents=True, exist_ok=True)
        argv.extend(["--csv", str(csv_path)])
    if json_path is not None:
        json_path.parent.mkdir(parents=True, exist_ok=True)
        argv.extend(["--json", str(json_path)])
    else:
        argv.extend(["--json", "-"])

    res = run_cmd(argv, cwd=cwd, check=True)
    if json_path is not None:
        data = json.loads(json_path.read_text(encoding="utf-8"))
    else:
        data = json.loads(res["stdout"])

    # Keep lightweight summary (strip verbose per-game array when storing committed summaries).
    seed_scores = eval_json_seed_scores(data)
    compact = {k: v for k, v in data.items() if k != "games_detail"}
    return {
        "command": res["command"],
        "wall_s": round(res["wall_s"], 4),
        "summary": compact,
        "seed_scores": seed_scores,
    }


def train_ppo(
    alphaarena_bin: str,
    case: dict[str, Any],
    run_dir: Path,
    *,
    updates: int,
    steps_per_update: int,
    minibatch: int,
    epochs: int,
    n_actors: int,
    envs_per_actor: int,
    train_seed: int,
    model_overrides: list[str] | None = None,
    extra_overrides: list[str] | None = None,
    device: str = "cpu",
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    """Run `./alphaarena train` for a fixed budget and return checkpoint + cost metrics."""
    cfg_rel = case["simulator"]["config"]
    run_dir.mkdir(parents=True, exist_ok=True)
    overrides = [
        f"train.device={device}",
        f"train.actor_device={device}",
        f"train.n_actors={n_actors}",
        f"train.envs_per_actor={envs_per_actor}",
        f"train.steps_per_update={steps_per_update}",
        f"train.minibatch={minibatch}",
        f"train.epochs={epochs}",
        f"train.total_updates={updates}",
        f"train.checkpoint_every={max(1, updates)}",
        f"train.seed={train_seed}",
        "eval.background=false",
    ]
    # Apply case-specific training settings (e.g. draw=1 vs draw=3 for Solitaire cases).
    for k, v in sorted(case.get("settings", {}).get("train", {}).items()):
        if isinstance(v, list):
            overrides.append(f"settings.train.{k}={json.dumps(v, separators=(',', ':'))}")
        else:
            overrides.append(f"settings.train.{k}={v}")
    if model_overrides:
        overrides.extend(model_overrides)
    if extra_overrides:
        overrides.extend(extra_overrides)

    argv = [alphaarena_bin, "train", cfg_rel, "--run-dir", str(run_dir)] + set_override_args(overrides)
    res = run_cmd(argv, cwd=cwd, check=True)
    summary_path = run_dir / "summary.json"
    summary = json.loads(summary_path.read_text(encoding="utf-8")) if summary_path.is_file() else {}
    metrics_path = run_dir / "metrics.jsonl"
    metrics_rows = (
        [json.loads(line) for line in metrics_path.read_text(encoding="utf-8").splitlines() if line.strip()]
        if metrics_path.is_file()
        else []
    )
    last_m = metrics_rows[-1] if metrics_rows else {}
    hint_decisions = sum(int(r.get("hints", {}).get("decisions", 0)) for r in metrics_rows)
    hint_s = sum(float(r.get("hints", {}).get("time_s", 0.0)) for r in metrics_rows)
    checkpoint = run_dir / "checkpoints" / "latest.aa"
    return {
        "command": res["command"],
        "run_dir": str(run_dir),
        "checkpoint": str(checkpoint),
        "wall_s": round(res["wall_s"], 4),
        "version": int(summary.get("version", last_m.get("version", 0))),
        "env_steps": int(last_m.get("env_steps", 0)),
        "games_total": int(last_m.get("games_total", 0)),
        "errors_total": int(last_m.get("errors_total", 0)),
        "skipped_total": int(last_m.get("skipped_total", 0)),
        "hint_decisions": hint_decisions,
        "hint_s": round(hint_s, 4),
        "stop_reason": summary.get("stop_reason", "unknown"),
    }


def eval_planning_policy(
    alphaarena_bin: str,
    case: dict[str, Any],
    checkpoint_or_player: str,
    schema: dict[str, Any],
    *,
    games: int,
    worlds: int,
    envs: int,
    max_steps: int,
    sim_steps: int = 24,
    depth: int = 2,
    opponent: str | None = None,
    model_overrides: list[str] | None = None,
    seeds_arg: str | None = None,
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    """Evaluate fair online planning (`--player rollout:CHECKPOINT`) where `sample_hidden` is available.

    Never uses exact-snapshot lookahead (`hints.lookahead.enabled=true`). Always bounds search with
    explicit `plan.sim_steps` and `plan.depth` overrides. Falls back to `solitaire-search-report`
    on Klondike if `sample_hidden` is not yet in the binary/schema, otherwise reports
    `capability_unavailable` cleanly.
    """
    plan_cfg = case["policies"]["planning"]
    caps = set(schema.get("capabilities", []))
    required = set(plan_cfg.get("required_capabilities", ["sample_hidden", "snapshot_restore"]))
    missing = sorted(required - caps)
    planner_name = plan_cfg.get("planner", "rollout")

    if not missing:
        player_spec = f"{planner_name}:{checkpoint_or_player}"
        overrides = list(
            dict.fromkeys(
                list(plan_cfg.get("set_overrides", []))
                + [
                    "hints.lookahead.enabled=false",
                    f"plan.worlds={worlds}",
                    f"plan.sim_steps={sim_steps}",
                    f"plan.depth={depth}",
                ]
                + (list(model_overrides) if model_overrides else [])
            )
        )
        try:
            res = eval_player(
                alphaarena_bin,
                case,
                player_spec,
                games=games,
                envs=min(envs, games),
                max_steps=max_steps,
                opponent=opponent,
                set_overrides=overrides,
                seeds_arg=seeds_arg,
                cwd=cwd,
            )
            s = res["summary"]
            return {
                "status": "ok",
                "method": "rollout_planner",
                "planner": planner_name,
                "policy_kind": "planning",
                "command": res["command"],
                "wall_s": res["wall_s"],
                "games": s.get("games"),
                "wins": s.get("wins"),
                "win_rate": s.get("win_rate"),
                "ci95": s.get("ci95"),
                "score": s.get("score"),
                "score_ci95": s.get("score_ci95"),
                "fair_share": s.get("fair_share"),
                "mean_steps": s.get("mean_steps"),
                "errors": s.get("errors", 0),
                "scalars": s.get("scalars", {}),
                "by_seat": s.get("by_seat"),
                "plan_stats": s.get("player", {}).get("plan") if isinstance(s.get("player"), dict) else None,
                "seed_scores": res["seed_scores"],
                "assistance": {
                    "search": True,
                    "planner": planner_name,
                    "worlds": worlds,
                    "sim_steps": sim_steps,
                    "depth": depth,
                    "lookahead": False,
                    "forbid_exact_snapshot_lookahead": True,
                    "requires_capabilities": sorted(required),
                },
            }
        except RuntimeError as exc:
            # Planning API may still be landing in the compiled binary even if schema declared capability.
            if plan_cfg.get("fallback_tool"):
                try:
                    fb = run_solitaire_planning(
                        case,
                        checkpoint_or_player,
                        games=games,
                        worlds=worlds,
                        set_overrides=model_overrides,
                        cwd=cwd,
                    )
                    fb["policy_kind"] = "planning"
                    fb["planner_fallback_reason"] = str(exc).splitlines()[0][:200]
                    fb["assistance"] = {
                        "search": True,
                        "planner": "solitaire_search_report",
                        "worlds": worlds,
                        "lookahead": False,
                        "forbid_exact_snapshot_lookahead": True,
                    }
                    return fb
                except RuntimeError:
                    pass
            return {
                "status": "planner_unavailable",
                "method": "rollout_planner",
                "planner": planner_name,
                "policy_kind": "planning",
                "reason": str(exc).splitlines()[0][:240],
                "assistance": {
                    "search": True,
                    "planner": planner_name,
                    "lookahead": False,
                    "forbid_exact_snapshot_lookahead": True,
                },
            }

    # Fair public-information fallback for Klondike if `sample_hidden` isn't yet declared.
    if plan_cfg.get("fallback_tool"):
        fb = run_solitaire_planning(
            case,
            checkpoint_or_player,
            games=games,
            worlds=worlds,
            set_overrides=model_overrides,
            cwd=cwd,
        )
        fb["policy_kind"] = "planning"
        fb["missing_schema_capabilities"] = missing
        fb["assistance"] = {
            "search": True,
            "planner": "solitaire_search_report",
            "worlds": worlds,
            "lookahead": False,
            "forbid_exact_snapshot_lookahead": True,
        }
        return fb

    return {
        "status": "capability_unavailable",
        "method": "rollout_planner",
        "planner": planner_name,
        "policy_kind": "planning",
        "missing_capabilities": missing,
        "required_capabilities": sorted(required),
        "reason": f"simulator schema lacks required fair-planning capabilities: {', '.join(missing)}",
        "assistance": {
            "search": False,
            "planner": planner_name,
            "lookahead": False,
            "forbid_exact_snapshot_lookahead": True,
        },
    }


def run_optimize(
    alphaarena_bin: str,
    case: dict[str, Any],
    out_dir: Path,
    *,
    budget_hours: float,
    updates: int,
    games: int,
    replicas: int,
    strategies: list[str],
    minimum: float = 0.01,
    sizes: str | None = None,
    objective: str = "win-rate",
    set_overrides: list[str] | None = None,
    dry_run: bool = False,
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    """Run `./alphaarena optimize` and parse its `decision.json` output."""
    cfg_rel = case["simulator"]["config"]
    out_dir.mkdir(parents=True, exist_ok=True)
    strat_arg = ",".join(strategies) if strategies else "none"
    argv = [
        alphaarena_bin,
        "optimize",
        cfg_rel,
        "--out",
        str(out_dir),
        "--budget-hours",
        str(budget_hours),
        "--objective",
        objective,
        "--updates",
        str(updates),
        "--games",
        str(games),
        "--replicas",
        str(replicas),
        "--minimum",
        str(minimum),
        "--strategies",
        strat_arg,
    ]
    if sizes:
        argv.extend(["--sizes", sizes])
    # Apply case-specific train/eval settings (e.g., draw=1 vs draw=3 for Solitaire).
    overrides: list[str] = []
    for split_key in ("train", "eval"):
        for k, v in sorted(case.get("settings", {}).get(split_key, {}).items()):
            if isinstance(v, list):
                overrides.append(f"settings.{split_key}.{k}={json.dumps(v, separators=(',', ':'))}")
            else:
                overrides.append(f"settings.{split_key}.{k}={v}")
    if set_overrides:
        overrides.extend(set_overrides)
    argv.extend(set_override_args(overrides))
    if dry_run:
        argv.append("--dry-run")

    res = run_cmd(argv, cwd=cwd, check=True)
    decision_path = out_dir / "decision.json"
    decision = json.loads(decision_path.read_text(encoding="utf-8")) if decision_path.is_file() else {}
    return {
        "command": res["command"],
        "wall_s": round(res["wall_s"], 4),
        "out_dir": str(out_dir),
        "decision_path": str(decision_path),
        "decision": decision,
        "summary": summarize_decision_json(decision),
    }


def summarize_decision_json(decision: dict[str, Any]) -> dict[str, Any]:
    """Extract a lightweight, git-safe summary from `./alphaarena optimize` `decision.json`."""
    if not decision:
        return {"status": "empty"}
    winner = decision.get("winner")
    options_summary: list[dict[str, Any]] = []
    control_score: float | None = None
    winner_score: float | None = None
    winner_option: dict[str, Any] | None = None

    for opt in decision.get("options", []):
        rep_scores = [float(r["score"]) for r in opt.get("replicas", []) if r.get("score") is not None]
        ev = opt.get("evidence")
        totals = opt.get("summary", {}).get("totals", {}) if isinstance(opt.get("summary"), dict) else {}
        item = {
            "name": opt.get("name"),
            "strategy": opt.get("recipe", {}).get("strategy"),
            "overrides": opt.get("recipe", {}).get("overrides", {}),
            "decision": opt.get("decision"),
            "score": opt.get("score"),
            "replica_variability": replica_variability(rep_scores),
            "evidence": ev,
            "assistance": opt.get("assistance", {}),
            "search": bool(opt.get("search", False)),
            "wall_s": opt.get("wall_s"),
            "training_s": opt.get("training_s"),
            "peak_mb": opt.get("peak_mb"),
            "latency_ms": opt.get("latency_ms"),
            "p95_ms": opt.get("p95_ms"),
            "parameters": opt.get("parameters"),
            "env_steps": totals.get("env_steps"),
        }
        options_summary.append(item)
        if opt.get("name") == "control":
            control_score = opt.get("score")
        if opt.get("name") == winner:
            winner_score = opt.get("score")
            winner_option = item

    cost = decision.get("cost", {})
    return {
        "status": "ok",
        "experiment": decision.get("experiment"),
        "objective": decision.get("objective"),
        "winner": winner,
        "retained_baseline": winner == "control",
        "control_score": control_score,
        "winner_score": winner_score,
        "winner_strategy": winner_option["strategy"] if winner_option else None,
        "winner_overrides": winner_option["overrides"] if winner_option else {},
        "winner_assistance": winner_option["assistance"] if winner_option else {},
        "frontier": decision.get("frontier", []),
        "options": options_summary,
        "selection_scores": decision.get("selection", {}).get("scores", {}),
        "selection_skipped": decision.get("selection", {}).get("skipped", {}),
        "failures": decision.get("failures", {}),
        "rejected": decision.get("rejected", {}),
        "cost": {
            "spent_s": cost.get("spent_s"),
            "cpu_s": cost.get("cpu_s"),
            "budget_s": cost.get("budget_s"),
            "peak_mb": cost.get("peak_mb"),
            "attempts": cost.get("attempts"),
            "ok": cost.get("ok"),
            "failed": cost.get("failed"),
        },
    }


def run_solitaire_planning(
    case: dict[str, Any],
    checkpoint_or_player: str,
    *,
    games: int,
    worlds: int,
    set_overrides: list[str] | None = None,
    seed_start: int | None = None,
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    """Run fair public-information sampled-deal rollout search via solitaire-search-report."""
    plan_cfg = case["policies"]["planning"]
    tool_rel = plan_cfg.get("fallback_tool", plan_cfg.get("tool_binary", "target/release/solitaire-search-report"))
    search_rel = plan_cfg.get("search_binary", "target/release/solitaire-search")
    tool_path = cwd / tool_rel
    search_path = cwd / search_rel
    draw = int(plan_cfg.get("draw", case.get("settings", {}).get("eval", {}).get("draw", 1)))
    if not tool_path.is_file() or not search_path.is_file():
        return {
            "status": "tool_not_built",
            "method": "solitaire_search_report",
            "build_command": "uv run aa tools",
            "reason": f"missing {tool_rel} or {search_rel}; run `uv run aa tools` to enable fair Solitaire rollout search",
        }
    argv = [
        str(tool_rel),
        checkpoint_or_player,
        "--config",
        case["simulator"]["config"],
        "--binary",
        str(search_rel),
        "--draw",
        str(draw),
        "--games",
        str(games),
        "--worlds",
        str(worlds),
        "--holdout-worlds",
        str(worlds),
        "--play-search",
        "--skip-counterfactuals",
    ]
    if seed_start is not None:
        argv.extend(["--seed-start", str(seed_start)])
    if set_overrides:
        argv.extend(set_override_args(set_overrides))
    res = run_cmd(argv, cwd=cwd, check=True)
    # stdout is a single JSON object (ignore any stderr warnings).
    payload = json.loads(res["stdout"].strip().splitlines()[-1])
    sr = payload.get("search_results", {})
    return {
        "status": "ok",
        "method": "solitaire_search_report",
        "command": res["command"],
        "wall_s": round(res["wall_s"], 4),
        "draw": draw,
        "worlds": worlds,
        "games": int(sr.get("games", games)),
        "wins": int(sr.get("wins", 0)),
        "win_rate": sr.get("win_rate"),
        "score": sr.get("win_rate"),
        "ci95": sr.get("ci95"),
        "search_only_wins": int(sr.get("search_only_wins", 0)),
        "checkpoint_only_wins": int(sr.get("checkpoint_only_wins", 0)),
        "win_rate_difference": sr.get("win_rate_difference"),
        "proof": payload.get("proof", {}),
        "forbid_private_state": True,
    }


def _extract_primary_metric(entry: dict[str, Any], primary_key: str) -> float | None:
    if primary_key in entry and entry[primary_key] is not None:
        return float(entry[primary_key])
    if primary_key in entry.get("scalars", {}):
        return float(entry["scalars"][primary_key])
    if "score" in entry and entry["score"] is not None:
        return float(entry["score"])
    if "win_rate" in entry and entry["win_rate"] is not None:
        return float(entry["win_rate"])
    return None


def compare_benchmark_summaries(
    baseline: dict[str, Any],
    candidate: dict[str, Any],
    *,
    default_tolerance: float = 0.03,
) -> dict[str, Any]:
    """Compare candidate vs baseline benchmark summary, reporting per-game regressions separately."""
    base_cases = baseline.get("cases", {})
    cand_cases = candidate.get("cases", {})
    per_game: dict[str, Any] = {}
    regressions: list[dict[str, Any]] = []
    improvements: list[dict[str, Any]] = []

    all_case_ids = sorted(set(base_cases) | set(cand_cases))
    for cid in all_case_ids:
        bcase = base_cases.get(cid)
        ccase = cand_cases.get(cid)
        if bcase is None:
            per_game[cid] = {"status": "new_in_candidate", "checks": [], "regressions": []}
            continue
        if bcase.get("status") == "external_placeholder":
            per_game[cid] = {"status": "external_placeholder", "checks": [], "regressions": []}
            continue
        if ccase is None:
            reg = {
                "case_id": cid,
                "section": "case",
                "entry": cid,
                "reason": "case missing from candidate summary",
            }
            regressions.append(reg)
            per_game[cid] = {"status": "regressed", "checks": [], "regressions": [reg]}
            continue

        primary_key = bcase.get("primary_metric", "score")
        tol = float(bcase.get("regression_tolerance", default_tolerance))
        game_checks: list[dict[str, Any]] = []
        game_regs: list[dict[str, Any]] = []

        # Check schema hash drift if both present.
        bhash = bcase.get("schema_hash")
        chash = ccase.get("schema_hash")
        schema_changed = bool(bhash and chash and bhash != chash)

        def check_entry(section: str, key: str, b_obj: dict[str, Any], c_obj: dict[str, Any] | None) -> None:
            non_comparable = ("tool_not_built", "skipped", "external_placeholder", "capability_unavailable", "planner_unavailable")
            if b_obj.get("status") in non_comparable:
                return
            if c_obj is None:
                reg = {
                    "case_id": cid,
                    "section": section,
                    "entry": key,
                    "reason": f"{section}.{key} missing from candidate",
                }
                game_regs.append(reg)
                regressions.append(reg)
                return
            if c_obj.get("status") in non_comparable:
                return
            c_errors = int(c_obj.get("errors", 0))
            b_val = _extract_primary_metric(b_obj, primary_key)
            c_val = _extract_primary_metric(c_obj, primary_key)
            delta = (c_val - b_val) if (b_val is not None and c_val is not None) else None
            status = "pass"
            reason = ""
            if c_errors > 0:
                status = "regressed"
                reason = f"nonzero evaluation errors ({c_errors})"
            elif delta is not None and delta < -tol:
                status = "regressed"
                reason = f"{primary_key} dropped by {delta:+.4f} (exceeds tolerance -{tol:.4f})"
            elif delta is not None and delta > tol:
                status = "improved"
                reason = f"{primary_key} improved by {delta:+.4f}"

            rec = {
                "case_id": cid,
                "section": section,
                "entry": key,
                "metric": primary_key,
                "baseline": b_val,
                "candidate": c_val,
                "delta": delta,
                "tolerance": tol,
                "errors": c_errors,
                "status": status,
                "reason": reason,
            }
            game_checks.append(rec)
            if status == "regressed":
                game_regs.append(rec)
                regressions.append(rec)
            elif status == "improved":
                improvements.append(rec)

        # Compare baselines (random, reference, per opponent)
        for bkey, bval in sorted(bcase.get("baselines", {}).items()):
            check_entry("baselines", bkey, bval, ccase.get("baselines", {}).get(bkey))

        # Compare separated policy modes (greedy, sampled, planning, per opponent)
        for pkey, pval in sorted(bcase.get("policies", {}).items()):
            check_entry("policies", pkey, pval, ccase.get("policies", {}).get(pkey))

        game_status = "regressed" if game_regs else ("schema_changed" if schema_changed else "pass")
        per_game[cid] = {
            "status": game_status,
            "schema_changed": schema_changed,
            "baseline_schema_hash": bhash,
            "candidate_schema_hash": chash,
            "checks": game_checks,
            "regressions": game_regs,
        }

    return {
        "compared_at": utc_now_iso(),
        "passed": len(regressions) == 0,
        "regression_count": len(regressions),
        "improvement_count": len(improvements),
        "regressions": regressions,
        "improvements": improvements,
        "per_game": per_game,
    }
