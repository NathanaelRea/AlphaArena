"""Run one game under one recipe: baselines, matched-budget replicas per track, and their summary."""

from __future__ import annotations

import json
import shutil
import sys
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from lib import (
    REPO_ROOT,
    eval_json_seed_scores,
    paired_from_maps,
    set_override_args,
    wilson_ci,
)

from transfer import recovery, stats
from transfer.probe import track_availability
from transfer.proc import run_step

NO_LOOKAHEAD = "hints.lookahead.enabled=false"


def game_recipe(recipe: dict[str, Any], metric: str, disabled_hints: list[str]) -> dict[str, Any]:
    """Keep the input schema and game objective identical in all tracks."""
    terms = [] if metric == "score" else [{"scalar": metric, "weight": 1.0}]
    return recipe | {
        "inputs": ["model.privileged_critic=false", "hints.disable_groups=" + json.dumps(disabled_hints)],
        "objective": [
            "reward.win=1.0" if metric == "score" else "reward.win=0.0",
            "reward.loss=0.0", "reward.win_only=false", "reward.shaping=" + json.dumps(terms),
        ],
    }


def _stderr(message: str) -> None:
    print(message, file=sys.stderr, flush=True)


@dataclass
class Context:
    alphaarena_bin: str
    manifest: dict[str, Any]
    profile: str
    work_dir: Path
    cwd: Path = REPO_ROOT
    keep_runs: bool = False
    recovery_dir: Path | None = None
    log: Callable[[str], None] = field(default=_stderr)

    @property
    def prof(self) -> dict[str, Any]:
        return self.manifest["profiles"][self.profile]


# ---------------------------------------------------------------------------------------------
# Command lines (pure, so `plan` can print them)
# ---------------------------------------------------------------------------------------------
def train_overrides(prof: dict[str, Any], recipe: dict[str, Any]) -> list[str]:
    """Train against only the current policy and its own earlier snapshots."""
    return [
        *prof.get("train_overrides", []), *prof.get("model_overrides", []), *recipe.get("overrides", []),
        *recipe.get("inputs", []), *recipe.get("objective", []), NO_LOOKAHEAD,
        "selfplay.current=0.8", "selfplay.snapshot=0.2", "selfplay.reference=0.0",
        "selfplay.random=0.0", "selfplay.frozen=0.0", "selfplay.curriculum=[]", "selfplay.frozen_paths=[]",
    ]


def model_overrides(prof: dict[str, Any], recipe: dict[str, Any]) -> list[str]:
    """The subset an evaluation needs to rebuild the trained model."""
    return list(prof.get("model_overrides", [])) + [o for o in recipe.get("overrides", []) if o.startswith("model.")] + recipe.get("inputs", [])


def cmd_eval(
    alphaarena_bin: str,
    config: str,
    player: str,
    *,
    games: int,
    opponent: str | None,
    overrides: list[str],
) -> list[str]:
    argv = [alphaarena_bin, "eval", config, "--player", player, "--seeds", str(games), "--quiet", "--json", "-"]
    if opponent:
        argv += ["--opponent", opponent]
    return argv + set_override_args(overrides)


def cmd_train(
    alphaarena_bin: str,
    config: str,
    run_dir: Path | str,
    prof: dict[str, Any],
    recipe: dict[str, Any],
    *,
    seed: int,
    env_steps: int,
    time_limit_minutes: float,
    curve_opponent: str | None,
    resume: Path | str | None = None,
    extra: list[str] | None = None,
) -> list[str]:
    overrides = train_overrides(prof, recipe) + [
        f"train.seed={seed}",
        "train.total_updates=0",
        f"train.total_env_steps={env_steps}",
        f"train.time_limit_minutes={time_limit_minutes}",
        "eval.background=true",
        f"eval.every={int(prof['curve_every'])}",
        f"eval.games={int(prof['curve_games'])}",
    ]
    if curve_opponent:
        overrides.append(f'eval.opponents=["{curve_opponent}"]')
    overrides += list(extra or [])
    argv = [alphaarena_bin, "train", config, "--run-dir", str(run_dir)]
    if resume is not None:
        argv += ["--resume", str(resume)]
    return argv + set_override_args(overrides)


def cmd_teacher_collect(alphaarena_bin: str, config: str, prof: dict[str, Any], recipe: dict[str, Any], *, teacher: str, labels: int, out: Path | str, report: Path | str) -> list[str]:
    # Every game has at least one decision, so `labels` games always reach the label budget.
    argv = [alphaarena_bin, "teacher-collect", config, "--teacher", teacher, "--labels", str(labels), "--games", str(labels), "--out", str(out), "--json", str(report)]
    return argv + set_override_args(model_overrides(prof, recipe) + recipe.get("objective", []) + [NO_LOOKAHEAD])


def cmd_clone(alphaarena_bin: str, config: str, prof: dict[str, Any], recipe: dict[str, Any], *, data: Path | str, run_dir: Path | str, seed: int) -> list[str]:
    argv = [alphaarena_bin, "clone", config, "--data", str(data), "--run-dir", str(run_dir), "--epochs", str(int(prof.get("clone_epochs", 2)))]
    return argv + set_override_args(train_overrides(prof, recipe) + [f"train.seed={seed}", f"distill.seed={seed}"])


def plan_overrides(prof: dict[str, Any], recipe: dict[str, Any]) -> list[str]:
    return model_overrides(prof, recipe) + [
        NO_LOOKAHEAD,
        "eval.greedy=true",
        "eval.use_ema=true",
        f"plan.worlds={int(prof.get('plan_worlds', 4))}",
        f"plan.sim_steps={int(prof.get('plan_sim_steps', 24))}",
        f"plan.depth={int(prof.get('plan_depth', 2))}",
    ]


def direct_overrides(prof: dict[str, Any], recipe: dict[str, Any], *, sampled: bool = False) -> list[str]:
    mode = ["eval.greedy=false"] if sampled else ["eval.greedy=true"]
    return model_overrides(prof, recipe) + [NO_LOOKAHEAD, *mode, "eval.use_ema=true"]


def game_budget(manifest: dict[str, Any], profile: str, game_id: str) -> dict[str, Any]:
    prof = manifest["profiles"][profile]
    scale = float(manifest["games"][game_id].get("budget_scale", 1.0))
    return {
        "env_steps": round(int(prof["env_steps"]) * scale),
        "time_limit_minutes": float(prof["time_limit_minutes"]) * scale,
        "budget_scale": scale,
        "replicas": int(prof["replicas"]),
        "eval_games": int(prof["eval_games"]),
    }


def game_opponents(probe: dict[str, Any]) -> list[str | None]:
    """Single-player games have no opponent. Otherwise the reference bot (if any), then random."""
    if int(probe.get("players", {}).get("max", 1)) <= 1:
        return [None]
    return (["reference"] if "reference_bot" in probe.get("capabilities", []) else []) + ["random"]


# ---------------------------------------------------------------------------------------------
# Execution
# ---------------------------------------------------------------------------------------------
def _assistance(data: dict[str, Any]) -> dict[str, Any]:
    a = data.get("assistance") or {}
    if not a:
        return {}
    return {
        "teacher": bool(a.get("teacher", {}).get("enabled", False)),
        "search": bool(a.get("search", {}).get("enabled", False)),
        "lookahead": bool(a.get("hints", {}).get("lookahead", False)),
        "shaping": bool(a.get("shaping", {}).get("enabled", False)),
        "history": bool(a.get("history", {}).get("enabled", False)),
        "hint_groups": list(a.get("hints", {}).get("groups", []) or []),
        "mismatches": list(data.get("assistance_mismatches", []) or []),
    }


def metric_scores(data: dict[str, Any], metric: str) -> dict[int, float]:
    """Per-seed value of the game's metric. Errored games score 0 on "score" and are left out of a scalar."""
    if metric == "score":
        return eval_json_seed_scores(data)
    out: dict[int, float] = {}
    for row in data.get("games_detail", []):
        value = (row.get("scalars") or {}).get(metric)
        if value is not None and int(row.get("result", 0)) >= 0:
            out[int(row["seed"])] = float(value)
    return out


def seed_summary(values: list[float], metric: str) -> dict[str, Any]:
    """Use the same intervals for direct evaluation and the planner's seed subset."""
    summary = stats.replica_summary(values)
    ci = summary["ci95"]
    if metric == "score" and set(values) <= {0, 1}:
        ci = wilson_ci(int(sum(values)), len(values))
    return {"score": summary["mean"], "score_ci95": ci}


def evaluate(ctx: Context, config: str, player: str, *, games: int, opponent: str | None, overrides: list[str], metric: str = "score") -> dict[str, Any]:
    """Play `games` validation seeds and return a compact record plus per-seed scores."""
    step = run_step(
        cmd_eval(ctx.alphaarena_bin, config, player, games=games, opponent=opponent, overrides=overrides),
        cwd=ctx.cwd,
        timeout=float(ctx.prof["timeout_s"]),
    )
    if not step["ok"]:
        return {"status": "failed", "reason": step["reason"], "command": step["command"]}
    try:
        data = json.loads(step["stdout"])
    except json.JSONDecodeError as exc:
        return {"status": "failed", "reason": f"evaluation output is not JSON: {exc}", "command": step["command"]}
    seed_scores = metric_scores(data, metric)
    if len(seed_scores) != games:
        return {"status": "failed", "reason": f"expected {games} distinct seeds with {metric!r}, got {len(seed_scores)}", "command": step["command"]}
    return {
        "status": "ok",
        "metric": metric,
        **seed_summary(list(seed_scores.values()), metric),
        "win_rate": data.get("win_rate"),
        "games": data.get("games"),
        "errors": int(data.get("errors", 0) or 0),
        "fair_share": data.get("fair_share"),
        "latency_ms": data.get("latency_ms"),
        "wall_s": round(step["wall_s"], 3),
        "command": step["command"],
        "assistance": _assistance(data),
        "_seed_scores": seed_scores,
    }


def _read_jsonl(path: Path) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    if path.is_file():
        for line in path.read_text(encoding="utf-8").splitlines():
            try:
                rows.append(json.loads(line))
            except json.JSONDecodeError:
                continue  # a torn final line
    return rows


def read_curve(run_dir: Path, opponent: str | None, *, metric: str = "score", step_offset: int = 0, time_offset: float = 0.0) -> list[dict[str, Any]]:
    """The background evaluator's learning curve, shifted by any cost paid before training."""
    curve = []
    for row in _read_jsonl(run_dir / "eval.jsonl"):
        cell = row.get("by_opponent", {}).get(opponent) if opponent else None
        source = cell or row
        score = source.get("score") if metric == "score" else (source.get("scalars") or {}).get(metric)
        if score is None or row.get("env_steps") is None:
            continue
        curve.append(
            {
                "version": row.get("version"),
                "env_steps": int(row["env_steps"]) + step_offset,
                "time_s": round(float(row.get("train_elapsed_s", 0.0)) + time_offset, 3),
                "score": float(score),
            }
        )
    return sorted(curve, key=lambda p: p["env_steps"])


def training_assistance(run_config: dict[str, Any]) -> dict[str, Any]:
    """What a training run was given, read from the config it recorded in run.json."""
    config = run_config.get("config", {})
    if not config:
        return {"recorded": False}
    distill = config.get("distill", {})
    mixture = config.get("selfplay", {})
    return {
        "recorded": True,
        "external_opponents": any(stage.get(k, 0) for stage in [mixture, *mixture.get("curriculum", [])]
                                  for k in ("reference", "frozen")),
        "privileged_critic": bool(config.get("model", {}).get("privileged_critic")),
        "teacher": bool(distill.get("data")) or float(distill.get("weight", 0.0) or 0.0) > 0.0,
        "pretrained": bool(run_config.get("resumed_from")),
        "lookahead": bool(config.get("hints", {}).get("lookahead", {}).get("enabled", False)),
        "reward_shaping": bool(config.get("reward", {}).get("shaping")),
        "history": bool(config.get("history", {}).get("enabled", False)),
        "search": False,
    }


def train(ctx: Context, argv: list[str], run_dir: Path) -> dict[str, Any]:
    step = run_step(argv, cwd=ctx.cwd, timeout=float(ctx.prof["timeout_s"]))
    out: dict[str, Any] = {"ok": step["ok"], "reason": step["reason"], "command": step["command"], "wall_s": round(step["wall_s"], 3)}
    if not step["ok"]:
        return out
    summary_path = run_dir / "summary.json"
    if not summary_path.is_file() or not (run_dir / "checkpoints" / "latest.aa").is_file():
        return out | {"ok": False, "reason": "training wrote no summary or checkpoint"}
    summary = json.loads(summary_path.read_text(encoding="utf-8"))
    try:
        run_config = json.loads((run_dir / "run.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        run_config = {}
    metrics = _read_jsonl(run_dir / "metrics.jsonl")
    last = metrics[-1] if metrics else {}
    return out | {
        "env_steps": int(summary.get("env_steps", last.get("env_steps", 0))),
        "updates": int(summary.get("version", last.get("version", 0))),
        "train_s": round(float(summary.get("session_seconds", 0.0)), 3),
        "stop_reason": summary.get("stop_reason", "unknown"),
        "train_errors": int(last.get("errors_total", 0)),
        "train_skipped": int(last.get("skipped_total", 0)),
        "assistance": training_assistance(run_config),
    }


def _failed_arm(track: str, replica: int, seed: int, reason: str, commands: list[str]) -> dict[str, Any]:
    return {"arm": f"{track}/r{replica}", "track": track, "replica": replica, "train_seed": seed, "status": "failed", "reason": reason, "commands": commands}


def _score_checkpoint(ctx: Context, arm: dict[str, Any], config: str, player: str, opponents: list[str | None], overrides: list[str], games: int, metric: str) -> dict[str, Any]:
    """Evaluate a trained arm against every opponent; the first opponent gives the arm's score."""
    by_opponent: dict[str, Any] = {}
    for opponent in opponents:
        ev = evaluate(ctx, config, player, games=games, opponent=opponent, overrides=overrides, metric=metric)
        arm["commands"].append(ev["command"])
        if ev["status"] != "ok":
            return arm | {"status": "failed", "reason": f"evaluation vs {opponent or 'the game'}: {ev['reason']}"}
        by_opponent[opponent or "solo"] = ev
    first = by_opponent[opponents[0] or "solo"]
    arm |= {
        "status": "ok",
        "score": first["score"],
        "score_ci95": first["score_ci95"],
        "errors": sum(e["errors"] for e in by_opponent.values()),
        "eval_wall_s": round(sum(e["wall_s"] for e in by_opponent.values()), 3),
        "latency_ms": first.get("latency_ms"),
        "assistance": arm.get("assistance", {}) | {f"eval_{k}": v for k, v in first.get("assistance", {}).items() if k in ("search", "lookahead", "mismatches", "hint_groups")},
        "by_opponent": {k: {f: e.get(f) for f in ("score", "score_ci95", "win_rate", "games", "errors")} for k, e in by_opponent.items()},
        "_seed_scores": first["_seed_scores"],
    }
    return arm


def run_trained_arm(
    ctx: Context,
    game: dict[str, Any],
    recipe: dict[str, Any],
    track: str,
    replica: int,
    seed: int,
    *,
    demos: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Train one replica of the zero-knowledge or teacher track on the game's budget and score it."""
    prof, config = ctx.prof, game["config"]
    primary = game["opponents"][0]
    budget = game["budget"]
    run_dir = game["_work"] / track / f"r{replica}"
    commands: list[str] = []
    step_offset, time_offset, resume, extra = 0, 0.0, None, []
    seconds = budget["time_limit_minutes"] * 60
    if demos is not None:
        if demos["wall_s"] >= seconds or (budget["env_steps"] and demos["env_steps"] >= budget["env_steps"]):
            return _failed_arm(track, replica, seed, "teacher collection exhausted the training budget", [demos["command"]])
        clone_dir = game["_work"] / track / f"clone{replica}"
        step = run_step(cmd_clone(ctx.alphaarena_bin, config, prof, recipe, data=demos["path"], run_dir=clone_dir, seed=seed),
                        cwd=ctx.cwd, timeout=min(float(prof["timeout_s"]), seconds - demos["wall_s"]))
        commands += [demos["command"], step["command"]]
        if not step["ok"]:
            return _failed_arm(track, replica, seed, f"clone: {step['reason']}", commands)
        step_offset, time_offset, resume = demos["env_steps"], demos["wall_s"] + step["wall_s"], clone_dir
        extra = [f'distill.data=["{demos["path"]}"]', f"distill.seed={seed}"] + list(ctx.manifest["tracks"]["teacher"].get("distill_overrides", []))
    ppo_target = max(0, budget["env_steps"] - step_offset)
    if seconds <= time_offset:
        return _failed_arm(track, replica, seed, "teacher preparation exhausted the time budget", commands)
    argv = cmd_train(
        ctx.alphaarena_bin, config, run_dir, prof, recipe,
        seed=seed, env_steps=ppo_target, time_limit_minutes=(seconds - time_offset) / 60, curve_opponent=primary, resume=resume, extra=extra,
    )
    tr = train(ctx, argv, run_dir)
    commands.append(tr["command"])
    if not tr["ok"]:
        return _failed_arm(track, replica, seed, f"training: {tr['reason']}", commands)
    arm = {
        "arm": f"{track}/r{replica}",
        "track": track,
        "replica": replica,
        "train_seed": seed,
        "commands": commands,
        "ppo_env_steps": tr["env_steps"],
        "teacher_env_steps": step_offset,
        "charged_env_steps": tr["env_steps"] + step_offset,
        "updates": tr["updates"],
        "stop_reason": tr["stop_reason"],
        "wall_s": round(tr["wall_s"] + time_offset, 3),
        "train_s": round(tr["train_s"] + time_offset, 3),
        "train_errors": tr["train_errors"],
        "train_skipped": tr["train_skipped"],
        "assistance": tr["assistance"],
        "curve": read_curve(run_dir, primary, metric=game["metric"], step_offset=step_offset, time_offset=time_offset),
        "_checkpoint": str(run_dir),
    }
    arm = _score_checkpoint(ctx, arm, config, str(run_dir), game["opponents"], direct_overrides(prof, recipe), budget["eval_games"], game["metric"])
    # The background evaluator may skip the last versions. The final evaluation closes the curve.
    arm["curve_points_during_training"] = len(arm["curve"])
    if arm["status"] == "ok" and (not arm["curve"] or arm["curve"][-1]["env_steps"] < arm["charged_env_steps"]):
        arm["curve"].append({"version": arm["updates"], "env_steps": arm["charged_env_steps"], "time_s": arm["train_s"], "score": float(arm["score"]), "final": True})
    return arm


def run_sampled_arm(ctx: Context, game: dict[str, Any], recipe: dict[str, Any], source: dict[str, Any]) -> dict[str, Any]:
    replica, seed = source["replica"], source["train_seed"]
    if source.get("status") != "ok":
        return _failed_arm("sampled", replica, seed, "source training failed", [])
    arm = {
        "arm": f"sampled/r{replica}", "track": "sampled", "replica": replica, "train_seed": seed,
        "commands": [], "source_arm": source["arm"], "assistance": dict(source["assistance"]),
    }
    return _score_checkpoint(ctx, arm, game["config"], source["_checkpoint"], game["opponents"],
                             direct_overrides(ctx.prof, recipe, sampled=True), game["budget"]["eval_games"], game["metric"])


def run_search_arm(ctx: Context, game: dict[str, Any], recipe: dict[str, Any], source: dict[str, Any]) -> dict[str, Any]:
    """Evaluate a zero-knowledge replica's checkpoint through the sampled-world planner."""
    prof = ctx.prof
    replica, seed = source["replica"], source["train_seed"]
    if source.get("status") != "ok":
        return _failed_arm("search", replica, seed, "the zero-knowledge replica it searches from failed", [])
    planner = ctx.manifest["tracks"]["search"].get("planner", "rollout")
    arm = {
        "arm": f"search/r{replica}",
        "track": "search",
        "replica": replica,
        "train_seed": seed,
        "commands": [],
        "source_arm": source["arm"],
        "assistance": dict(source.get("assistance", {})) | {"search": True},
        "search": {"planner": planner, "worlds": prof.get("plan_worlds"), "sim_steps": prof.get("plan_sim_steps"), "depth": prof.get("plan_depth")},
    }
    arm = _score_checkpoint(
        ctx, arm, game["config"], f"{planner}:{source['_checkpoint']}", game["opponents"][:1], plan_overrides(prof, recipe), int(prof.get("plan_games", 12)), game["metric"]
    )
    if arm["status"] == "ok":
        arm["seconds_per_game"] = round(arm["eval_wall_s"] / max(1, int(prof.get("plan_games", 12))), 4)
    return arm


def teacher_labels(prof: dict[str, Any], budget: dict[str, Any], track: dict[str, Any]) -> int:
    if budget["env_steps"] == 0:
        return int(prof["teacher_labels"])
    return max(1, int(budget["env_steps"] * float(track.get("teacher_fraction", 0.25))))


def collect_demonstrations(ctx: Context, game: dict[str, Any], recipe: dict[str, Any]) -> dict[str, Any]:
    """Label teacher games once per game. Every teacher replica is charged the full cost."""
    track = ctx.manifest["tracks"]["teacher"]
    labels = teacher_labels(ctx.prof, game["budget"], track)
    out = game["_work"] / "teacher" / "demonstrations.jsonl"
    report = game["_work"] / "teacher" / "collect.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    argv = cmd_teacher_collect(ctx.alphaarena_bin, game["config"], ctx.prof, recipe, teacher=track.get("teacher", "reference"), labels=labels, out=out, report=report)
    step = run_step(argv, cwd=ctx.cwd, timeout=min(float(ctx.prof["timeout_s"]), game["budget"]["time_limit_minutes"] * 60))
    if not step["ok"]:
        return {"ok": False, "reason": f"teacher-collect: {step['reason']}", "command": step["command"]}
    try:
        cost = json.loads(report.read_text(encoding="utf-8")).get("cost", {})
    except (OSError, json.JSONDecodeError) as exc:
        return {"ok": False, "reason": f"teacher-collect wrote no cost report: {exc}", "command": step["command"]}
    return {
        "ok": True,
        "path": str(out),
        "command": step["command"],
        "env_steps": int(cost.get("total_steps", cost.get("play_steps", labels))),
        "labels": int(cost.get("queries", labels)) - int(cost.get("abstentions", 0)),
        "wall_s": round(step["wall_s"], 3),
        "teacher": track.get("teacher", "reference"),
    }


# ---------------------------------------------------------------------------------------------
# Summaries
# ---------------------------------------------------------------------------------------------
def zero_knowledge_violations(arm: dict[str, Any]) -> list[str]:
    """Assistance a zero-knowledge checkpoint must not report."""
    a = arm.get("assistance") or {}
    found = [name for name in ("teacher", "pretrained", "lookahead", "search", "eval_search", "eval_lookahead",
                               "external_opponents", "privileged_critic", "eval_hint_groups") if a.get(name)]
    if not a.get("recorded", False):
        found.append("training config not recorded")
    return found


def search_anchors(anchors: dict[str, Any], seed_scores: dict[int, float]) -> dict[str, Any]:
    """Score random and reference on just the seeds the planner actually played."""
    result = {}
    for name, anchor in anchors.items():
        if not anchor or anchor.get("score") is None:
            result[name] = anchor
            continue
        scores = anchor["_seed_scores"]
        if not seed_scores or not seed_scores.keys() <= scores.keys():
            result[name] = {"score": None, "unavailable": "missing_anchor_seeds"}
            continue
        result[name] = seed_summary([scores[seed] for seed in seed_scores], anchor["metric"])
    return result


def summarize_track(manifest: dict[str, Any], prof: dict[str, Any], track: str, arms: list[dict[str, Any]], anchors: dict[str, Any], threshold: dict[str, Any]) -> dict[str, Any]:
    norm_cfg = manifest.get("normalization", {})
    clip = tuple(norm_cfg.get("clip", [-1.0, 2.0]))
    min_gap = float(norm_cfg.get("min_gap", 0.05))
    ok = [a for a in arms if a.get("status") == "ok"]
    score = stats.replica_summary([float(a["score"]) for a in ok])
    anchor = anchors.get("reference")
    if anchor and anchor.get("_seed_scores"):
        for arm in ok:
            pair = paired_from_maps(arm["_seed_scores"], anchor["_seed_scores"])
            if pair["n"] == len(arm["_seed_scores"]):
                arm["vs_reference"] = pair
    if track == "search" and ok:
        anchors = search_anchors(anchors, ok[0]["_seed_scores"])
    random, reference = anchors.get("random"), anchors.get("reference")
    out: dict[str, Any] = {
        "status": "ok" if ok else "failed",
        "reason": "" if ok else "; ".join(sorted({a.get("reason", "") for a in arms})) or "no replica",
        "score": score,
        "anchor_scores": {k: (v or {}).get("score") for k, v in anchors.items()},
        "identical_seed_scores": len(ok) > 1 and all(a["_seed_scores"] == ok[0]["_seed_scores"] for a in ok[1:]),
        "normalized": stats.normalized_score(score["mean"], random, reference, min_gap=min_gap, clip=clip),
        "normalized_per_replica": [
            stats.normalized_score(float(a["score"]), random, reference, min_gap=min_gap, clip=clip)["value"] for a in ok
        ],
        "reliability": stats.reliability(arms, random_score=(random or {}).get("score")),
        "assistance": ok[0].get("assistance", {}) if ok else {},
        "arms": arms,
    }
    opponents = sorted({k for a in ok for k in a.get("by_opponent", {})})
    out["by_opponent"] = {
        k: stats.replica_summary([float(a["by_opponent"][k]["score"]) for a in ok if k in a["by_opponent"]]) for k in opponents
    }
    if ok and all("vs_reference" in a for a in ok):
        out["vs_reference"] = stats.paired_replica_difference([a["vs_reference"] for a in ok])
    per_game = [a["eval_wall_s"] / (len(a["by_opponent"]) * len(a["_seed_scores"])) for a in ok]
    out["eval_seconds_per_game"] = stats.replica_summary(per_game)["mean"]
    if track in ("sampled", "search"):
        out["cost"] = {"training": "shared with zero_knowledge", "seconds_per_game": out["eval_seconds_per_game"]}
        return out
    if reference and reference.get("score") is not None:
        out["reference_crossing"] = stats.crossing_summary([
            stats.first_crossing(a["curve"], reference["score"], confirm=int(prof.get("confirm", 1))) for a in ok
        ])
    crossings = []
    for arm in ok:
        arm["crossing"] = stats.first_crossing(arm.get("curve", []), threshold.get("score"), confirm=int(prof.get("confirm", 1)))
        crossings.append(arm["crossing"])
    out["threshold"] = stats.crossing_summary(crossings) | {"min_curve_points": min((len(a.get("curve", [])) for a in ok), default=0)}
    out["cost"] = {
        "charged_env_steps": stats.replica_summary([a["charged_env_steps"] for a in ok])["mean"],
        "teacher_env_steps": ok[0]["teacher_env_steps"] if ok else None,
        "train_s": stats.replica_summary([a["train_s"] for a in ok])["mean"],
        "wall_s": stats.replica_summary([a["wall_s"] for a in ok])["mean"],
    }
    if track == "zero_knowledge":
        out["violations"] = sorted({v for a in ok for v in zero_knowledge_violations(a)})
    return out


def compare_tracks(a_arms: list[dict[str, Any]], b_arms: list[dict[str, Any]]) -> dict[str, Any]:
    """Track A minus track B on the same validation seeds, replica by replica."""
    b_by_replica = {b["replica"]: b for b in b_arms if b.get("status") == "ok"}
    per_replica = []
    for a in a_arms:
        b = b_by_replica.get(a["replica"])
        if a.get("status") != "ok" or b is None:
            continue
        pair = paired_from_maps(a["_seed_scores"], b["_seed_scores"])
        per_replica.append({"replica": a["replica"], "diff": pair["diff"], "ci95": pair["ci95"], "seeds": pair["n"]})
    return stats.paired_replica_difference(per_replica) | {"per_replica_detail": per_replica}


def _strip_private(value: Any) -> Any:
    if isinstance(value, dict):
        return {k: _strip_private(v) for k, v in value.items() if not k.startswith("_")}
    if isinstance(value, list):
        return [_strip_private(v) for v in value]
    return value


def run_game(ctx: Context, game_id: str, probe: dict[str, Any], recipe_name: str, tracks: list[str], seed_base: int) -> dict[str, Any]:
    """Baselines, then every requested track with matched budgets. Never raises for a failed step."""
    manifest, prof = ctx.manifest, ctx.prof
    metric = manifest["games"][game_id].get("metric", "score")
    recipe = game_recipe(manifest["recipes"][recipe_name], metric, probe["disabled_hints"])
    opponents = game_opponents(probe)
    primary = opponents[0] or "solo"
    game: dict[str, Any] = {
        "game": game_id,
        "split": probe["split"],
        "status": "ok",
        "config": probe["config"],
        "schema_hash": probe.get("schema_hash"),
        "players": probe.get("players"),
        "capabilities": probe.get("capabilities", []),
        "opponents": opponents,
        "primary_opponent": opponents[0],
        "metric": metric,
        "recipe": recipe_name,
        "budget": game_budget(manifest, ctx.profile, game_id),
        "_work": ctx.work_dir / recipe_name / game_id,
    }
    budget = game["budget"]

    # Anchors: random and the reference bot on the same seeds and against the same opponents.
    has_reference = "reference_bot" in game["capabilities"]
    baselines: dict[str, Any] = {}
    for opponent in opponents:
        cell: dict[str, Any] = {}
        for player in ("random", "reference"):
            if player == "reference" and not has_reference:
                cell[player] = None
                continue
            ctx.log(f"[{game_id}] baseline {player}" + (f" vs {opponent}" if opponent else ""))
            cell[player] = evaluate(ctx, game["config"], player, games=budget["eval_games"], opponent=opponent, overrides=[NO_LOOKAHEAD], metric=game["metric"])
        baselines[opponent or "solo"] = cell
    game["baselines"] = baselines
    anchors = {k: (v if v and v.get("status") == "ok" else None) for k, v in baselines[primary].items()}
    if anchors.get("random") is None:
        reason = (baselines[primary].get("random") or {}).get("reason", "random baseline missing")
        return _strip_private(game | {"status": "failed", "reason": f"random baseline: {reason}", "tracks": {}})
    if has_reference and anchors.get("reference") is None:
        game.setdefault("warnings", []).append("reference baseline failed: " + str((baselines[primary].get("reference") or {}).get("reason")))
        anchors["reference"] = {"score": None, "unavailable": "reference_baseline_failed"}
    norm_cfg, thr_cfg = manifest.get("normalization", {}), manifest.get("threshold", {})
    game["threshold"] = stats.threshold_score(
        anchors["random"], anchors.get("reference"),
        normalized=float(thr_cfg.get("normalized", 0.5)), fallback_gain=float(thr_cfg.get("fallback_gain", 0.10)), min_gap=float(norm_cfg.get("min_gap", 0.05)),
    )

    wanted = [t for t in ("zero_knowledge", "sampled", "teacher", "search") if t in tracks or (t == "zero_knowledge" and {"sampled", "search"}.intersection(tracks))]
    arms: dict[str, list[dict[str, Any]]] = {}
    summaries: dict[str, Any] = {}
    replicas = range(budget["replicas"])
    for track in wanted:
        avail = track_availability(manifest, probe, track)
        if not avail["available"]:
            summaries[track] = {"status": "unavailable", **{k: v for k, v in avail.items() if k != "available"}}
            ctx.log(f"[{game_id}] {track}: unavailable ({', '.join(avail.get('missing_capabilities', []))})")
            continue
        cached = {}
        entries = {}
        if ctx.recovery_dir and track in ("zero_knowledge", "teacher"):
            for r in replicas:
                path = ctx.recovery_dir / recipe_name / game_id / track / f"r{r}.json"
                key = recovery.identity(ctx, game, recipe_name, track, seed_base + r)
                entries[r] = (path, key)
                cached[r] = recovery.restore(path, key)
        demos = None
        if track == "teacher" and not all(cached.get(r) for r in replicas):
            ctx.log(f"[{game_id}] teacher: collecting demonstrations")
            demos = collect_demonstrations(ctx, game, recipe)
            if not demos["ok"]:
                summaries[track] = {"status": "failed", "reason": demos["reason"], "arms": []}
                continue
        track_arms = []
        for r in replicas:
            ctx.log(f"[{game_id}] {track} replica {r + 1}/{budget['replicas']}")
            if cached.get(r):
                ctx.log(f"[{game_id}] reusing retained {track}/r{r}")
                track_arms.append(cached[r])
            elif track in ("sampled", "search"):
                evaluate_source = run_sampled_arm if track == "sampled" else run_search_arm
                track_arms.append(evaluate_source(ctx, game, recipe, arms["zero_knowledge"][r]))
            else:
                arm = run_trained_arm(ctx, game, recipe, track, r, seed_base + r, demos=demos)
                if demos:
                    arm["teacher_data"] = {k: demos[k] for k in ("teacher", "labels", "env_steps", "wall_s")}
                if r in entries:
                    recovery.remember(*entries[r], arm)
                track_arms.append(arm)
        arms[track] = track_arms
        summaries[track] = summarize_track(manifest, prof, track, track_arms, anchors, game["threshold"])
        if track == "teacher":
            summaries[track]["teacher_data"] = track_arms[0]["teacher_data"]

    trained = [a for t in ("zero_knowledge", "teacher") for a in arms.get(t, []) if a.get("status") == "ok"]
    game["budget_check"] = stats.budget_check(
        trained, target_env_steps=budget["env_steps"], time_limit_s=budget["time_limit_minutes"] * 60.0,
        max_ratio=float(manifest.get("budget", {}).get("max_ratio", 1.25)),
    )
    game["comparisons"] = {
        f"{t}_vs_zero_knowledge": compare_tracks(arms[t], arms["zero_knowledge"]) for t in ("sampled", "teacher", "search") if t in arms and "zero_knowledge" in arms
    }
    game["tracks"] = summaries
    if not ctx.keep_runs:
        shutil.rmtree(game["_work"], ignore_errors=True)
    return _strip_private(game)
