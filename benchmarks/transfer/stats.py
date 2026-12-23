"""Pure scoring functions for the transfer experiment: no subprocesses, no files."""

from __future__ import annotations

import math
import statistics
from typing import Any

from lib import t_crit_95


def replica_summary(values: list[float]) -> dict[str, Any]:
    """Mean, sample std, range and a 95% t interval over independent replicas."""
    n = len(values)
    if n == 0:
        return {"n": 0, "values": [], "mean": None, "std": None, "se": None, "min": None, "max": None, "ci95": [None, None]}
    mean = sum(values) / n
    if n < 2:
        return {"n": 1, "values": list(values), "mean": mean, "std": None, "se": None, "min": mean, "max": mean, "ci95": [None, None]}
    std = statistics.stdev(values)
    se = std / math.sqrt(n)
    half = t_crit_95(n - 1) * se
    return {
        "n": n,
        "values": list(values),
        "mean": mean,
        "std": std,
        "se": se,
        "min": min(values),
        "max": max(values),
        "ci95": [mean - half, mean + half],
    }


def normalized_score(
    score: float | None,
    random: dict[str, Any] | None,
    reference: dict[str, Any] | None,
    *,
    min_gap: float,
    clip: tuple[float, float],
) -> dict[str, Any]:
    """Score on the scale random = 0, reference = 1.

    `random` and `reference` are anchor records `{"score": float, "ci95": [lo, hi]}` measured
    against the same opponent as `score`. The value is withheld, with a reason, when it would
    not mean anything: no reference bot, a reference no better than random, or a gap below
    `min_gap`. `reliable` is false when the anchors' intervals overlap, so the gap could be noise.
    """
    out: dict[str, Any] = {"status": "ok", "value": None, "clipped": None, "was_clipped": False, "reliable": None}
    if score is None:
        return out | {"status": "no_score"}
    if random is None or random.get("score") is None:
        return out | {"status": "no_random_baseline"}
    if reference is None or reference.get("score") is None:
        return out | {"status": (reference or {}).get("unavailable", "no_reference_bot")}
    lo_anchor = float(random["score"])
    hi_anchor = float(reference["score"])
    gap = hi_anchor - lo_anchor
    out |= {"random": lo_anchor, "reference": hi_anchor, "gap": gap}
    if gap <= 0:
        return out | {"status": "reference_not_above_random"}
    if gap < min_gap:
        return out | {"status": "reference_gap_too_small"}
    value = (score - lo_anchor) / gap
    clipped = min(max(value, clip[0]), clip[1])
    random_hi = (random.get("ci95") or random.get("score_ci95") or [None, None])[1]
    reference_lo = (reference.get("ci95") or reference.get("score_ci95") or [None, None])[0]
    reliable = None if random_hi is None or reference_lo is None else bool(reference_lo > random_hi)
    return out | {"value": value, "clipped": clipped, "was_clipped": clipped != value, "reliable": reliable}


def threshold_score(
    random: dict[str, Any] | None,
    reference: dict[str, Any] | None,
    *,
    normalized: float,
    fallback_gain: float,
    min_gap: float,
) -> dict[str, Any]:
    """The score a learning curve has to reach. Falls back to random + `fallback_gain`."""
    if random is None or random.get("score") is None:
        return {"kind": "unavailable", "score": None, "reason": "no_random_baseline"}
    base = float(random["score"])
    if reference is not None and reference.get("score") is not None:
        gap = float(reference["score"]) - base
        if gap >= min_gap:
            return {"kind": "normalized", "score": base + normalized * gap, "normalized": normalized}
        reason = "reference_gap_too_small" if gap > 0 else "reference_not_above_random"
    else:
        reason = (reference or {}).get("unavailable", "no_reference_bot")
    return {"kind": "gain_over_random", "score": base + fallback_gain, "gain": fallback_gain, "reason": reason}


def first_crossing(curve: list[dict[str, Any]], threshold: float | None, *, confirm: int = 1) -> dict[str, Any]:
    """First curve point from which `confirm` consecutive points score at or above `threshold`.

    Curve points are `{"env_steps", "time_s", "score"}` in training order. An unreached threshold
    is reported as censored at the last point, never dropped.
    """
    if threshold is None:
        return {"reached": None, "reason": "no_threshold"}
    if not curve:
        return {"reached": None, "reason": "no_curve"}
    confirm = max(1, confirm)
    for i in range(len(curve) - confirm + 1):
        if all(float(p["score"]) >= threshold for p in curve[i : i + confirm]):
            p = curve[i]
            return {"reached": True, "env_steps": p["env_steps"], "time_s": p["time_s"], "points": len(curve)}
    last = curve[-1]
    return {
        "reached": False,
        "censored_at_env_steps": last["env_steps"],
        "censored_at_time_s": last["time_s"],
        "points": len(curve),
    }


def crossing_summary(crossings: list[dict[str, Any]]) -> dict[str, Any]:
    """Combine replicas. The median treats unreached replicas as later than every reached one."""
    known = [c for c in crossings if c.get("reached") is not None]
    if not known:
        return {"replicas": 0, "reached": 0, "reached_fraction": None, "median_env_steps": None, "median_time_s": None}
    reached = [c for c in known if c["reached"]]

    def median_of(key: str) -> float | None:
        values = sorted(float(c[key]) for c in reached) + [math.inf] * (len(known) - len(reached))
        mid = statistics.median(values)
        return None if math.isinf(mid) or math.isnan(mid) else mid

    return {
        "replicas": len(known),
        "reached": len(reached),
        "reached_fraction": len(reached) / len(known),
        "median_env_steps": median_of("env_steps"),
        "median_time_s": median_of("time_s"),
        "best_env_steps": min((c["env_steps"] for c in reached), default=None),
        "censored_at_env_steps": max((c["censored_at_env_steps"] for c in known if not c["reached"]), default=None),
    }


def budget_check(arms: list[dict[str, Any]], *, target_env_steps: int, time_limit_s: float, max_ratio: float = 1.25) -> dict[str, Any]:
    """Whether every arm spent the same training budget.

    Training stops after the first complete update that reaches the target, so an arm may overshoot
    by about one update (two mean updates are allowed, since update sizes vary). An arm stopped by
    the time limit, or short of the target, is not matched. Neither is a game whose largest charged
    budget exceeds its smallest by more than `max_ratio`, which happens when one update is a large
    part of the budget.
    """
    rows = []
    matched = True
    for arm in arms:
        charged = arm.get("charged_env_steps")
        updates = int(arm.get("updates") or 0)
        update_size = (arm.get("ppo_env_steps") or 0) / updates if updates else 0.0
        allowed = target_env_steps + max(2.0 * update_size, 0.05 * target_env_steps)
        reason = ""
        if charged is None:
            reason = "no training cost recorded"
        elif target_env_steps == 0:
            # Timed runs stop at an update boundary. Count teacher preparation too.
            elapsed = arm.get("train_s") or 0
            if not updates or not charged or arm.get("stop_reason") != "time_limit":
                reason = "did not train to the time limit"
            elif not time_limit_s - 0.1 <= elapsed <= time_limit_s * 1.05:
                reason = f"spent {elapsed}s against a {time_limit_s}s training budget"
        elif arm.get("stop_reason") == "time_limit":
            reason = "stopped by the time limit before the step budget"
        elif (arm.get("wall_s") or 0) > time_limit_s:
            reason = "exceeded the wall-time budget"
        elif charged < target_env_steps:
            reason = f"spent {charged} of {target_env_steps} steps"
        elif charged > allowed:
            reason = f"overshot the budget: {charged} > {allowed:.0f}"
        rows.append({"arm": arm.get("arm"), "charged_env_steps": charged, "wall_s": arm.get("wall_s"), "ok": not reason, "reason": reason})
        matched = matched and not reason
    charged_all = [r["charged_env_steps"] for r in rows if r["charged_env_steps"]]
    ratio = max(charged_all) / min(charged_all) if charged_all else None
    reason = ""
    if not rows:
        reason = "no trained arm"
    elif not matched:
        reason = "; ".join(f"{r['arm']}: {r['reason']}" for r in rows if not r["ok"])
    elif target_env_steps and ratio is not None and ratio > max_ratio:
        reason = f"arms differ by a factor of {ratio:.2f} in charged steps (limit {max_ratio})"
    return {
        "matched": not reason,
        "reason": reason,
        "target_env_steps": target_env_steps,
        "time_limit_s": time_limit_s,
        "max_ratio": ratio,
        "max_ratio_allowed": max_ratio,
        "arms": rows,
    }


def reliability(arms: list[dict[str, Any]], *, random_score: float | None) -> dict[str, Any]:
    """How dependable a (game, track) is across replicas: failures, errors, spread, worst case."""
    attempted = len(arms)
    ok = [a for a in arms if a.get("status") == "ok" and a.get("score") is not None]
    scores = [float(a["score"]) for a in ok]
    summary = replica_summary(scores)
    above = None
    if random_score is not None and ok:
        above = sum(1 for a in ok if (a.get("score_ci95") or [None])[0] is not None and a["score_ci95"][0] > random_score)
    return {
        "replicas_attempted": attempted,
        "replicas_ok": len(ok),
        "completion_rate": len(ok) / attempted if attempted else None,
        "failures": [{"replica": a.get("replica"), "reason": a.get("reason", "")} for a in arms if a.get("status") != "ok"],
        "eval_errors": sum(int(a.get("errors") or 0) for a in ok),
        "train_errors": sum(int(a.get("train_errors") or 0) for a in ok),
        "train_skipped": sum(int(a.get("train_skipped") or 0) for a in ok),
        "std": summary["std"],
        "worst": summary["min"],
        "best": summary["max"],
        "span": None if not scores else max(scores) - min(scores),
        "replicas_above_random": above,
    }


def aggregate_normalized(games: dict[str, dict[str, Any]]) -> dict[str, Any]:
    """Mean and median of clipped normalized scores, with every excluded game and its reason.

    `games` maps game id to a `normalized_score` record. Never use the aggregate to decide a
    regression: per-game results are compared separately.
    """
    unreliable = {g for g, n in games.items() if n.get("status") == "ok" and not n.get("reliable")}
    included = {g: n["clipped"] for g, n in games.items() if g not in unreliable and n.get("status") == "ok" and n.get("clipped") is not None}
    excluded = {g: "unreliable_anchors" if g in unreliable else n.get("status", "missing") for g, n in games.items() if g not in included}
    values = list(included.values())
    return {
        "n": len(values),
        "mean": sum(values) / len(values) if values else None,
        "median": statistics.median(values) if values else None,
        "min": min(values) if values else None,
        "games": included,
        "excluded": excluded,
        "unreliable_anchors": sorted(unreliable),
        "clipped_games": sorted(g for g, n in games.items() if g in included and n.get("was_clipped")),
    }


def generalization(development: dict[str, Any], other: dict[str, Any], *, min_games: int = 3) -> dict[str, Any]:
    """Gap between an `aggregate_normalized` of another split and the development split."""
    if not development.get("n") or not other.get("n"):
        return {"status": "unavailable", "gap": None, "reason": "a split has no game with a usable normalized score"}
    gap = other["mean"] - development["mean"]
    warnings = []
    if development["n"] < min_games or other["n"] < min_games:
        warnings.append(f"fewer than {min_games} games on one side ({development['n']} development, {other['n']} other)")
    def excluding_clipped(split: dict[str, Any]) -> float | None:
        scores = [v for g, v in split["games"].items() if g not in split.get("clipped_games", [])]
        return statistics.mean(scores) if scores else None

    dev_mean, other_mean = excluding_clipped(development), excluding_clipped(other)
    sensitivity = None if dev_mean is None or other_mean is None else other_mean - dev_mean
    unstable = sensitivity is None or gap * sensitivity < 0
    if unstable:
        warnings.append("gap withheld because removing clipped games changes its sign or leaves a split empty")
    return {
        "status": "unstable" if unstable else "ok",
        "gap": None if unstable else gap,
        "gap_including_clipped": gap,
        "gap_excluding_clipped": sensitivity,
        "development_mean": development["mean"],
        "other_mean": other["mean"],
        "development_n": development["n"],
        "other_n": other["n"],
        "worst_game": min(other["games"], key=other["games"].get),
        "warnings": warnings,
    }


def paired_replica_difference(per_replica: list[dict[str, Any]]) -> dict[str, Any]:
    """Combine per-replica paired differences (same seeds) into a t interval over replicas."""
    diffs = [float(p["diff"]) for p in per_replica if p.get("diff") is not None]
    summary = replica_summary(diffs)
    return {"replicas": summary["n"], "diff": summary["mean"], "ci95": summary["ci95"], "per_replica": diffs}
