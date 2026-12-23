"""Assemble a transfer summary, render it as Markdown, and compare two summaries per game."""

from __future__ import annotations

import math
from typing import Any

from lib import git_revision, t_crit_95, utc_now_iso

from transfer import stats
from transfer.contract import SPLITS, TRACKS

OTHER_SPLITS = ("held_out", "additional")


# ---------------------------------------------------------------------------------------------
# Summary
# ---------------------------------------------------------------------------------------------
def _track_cells(games: dict[str, Any], track: str, split: str) -> dict[str, dict[str, Any]]:
    return {g: rec.get("tracks", {}).get(track) or {"status": "not_run"} for g, rec in games.items() if rec.get("split") == split}


def _normalized_of(cell: dict[str, Any], game: dict[str, Any]) -> dict[str, Any]:
    if game.get("status") != "ok":
        return {"status": "game_failed"}
    if cell.get("status") != "ok":
        return {"status": f"track_{cell.get('status', 'not_run')}"}
    if cell.get("violations"):
        return {"status": "unexpected_assistance"}
    if game.get("budget_check", {}).get("matched") is False:
        return {"status": "budget_unmatched"}
    reliability = cell["reliability"]
    if reliability["replicas_ok"] != reliability["replicas_attempted"] or reliability["train_errors"] or reliability["eval_errors"]:
        return {"status": "incomplete_result"}
    return cell["normalized"]


def aggregate(games: dict[str, Any]) -> dict[str, Any]:
    """Per track and split: normalized score, threshold and reliability roll-ups.

    These describe a split. They never replace the per-game rows: `compare` works game by game.
    """
    out: dict[str, Any] = {}
    for track in TRACKS:
        if not any(track in rec.get("tracks", {}) for rec in games.values()):
            continue
        out[track] = {}
        for split in SPLITS:
            cells = _track_cells(games, track, split)
            if not cells:
                continue
            ok = {g: c for g, c in cells.items() if c.get("status") == "ok" and games[g].get("status") == "ok"}
            thresholds = {g: c["threshold"] for g, c in ok.items() if c.get("threshold", {}).get("replicas")}
            rel = [c["reliability"] for c in ok.values()]
            out[track][split] = {
                "games": sorted(cells),
                "normalized": stats.aggregate_normalized({g: _normalized_of(c, games[g]) for g, c in cells.items()}),
                "threshold": {
                    "games_with_curve": len(thresholds),
                    "games_reached_by_majority": sum(1 for t in thresholds.values() if t["median_env_steps"] is not None),
                    "replicas_reached": sum(t["reached"] for t in thresholds.values()),
                    "replicas": sum(t["replicas"] for t in thresholds.values()),
                },
                "reliability": {
                    "games_ok": len(ok),
                    "games": len(cells),
                    "not_ok": {g: c.get("status", "not_run") if games[g].get("status") == "ok" else "game_failed" for g, c in cells.items() if g not in ok},
                    "replicas_ok": sum(r["replicas_ok"] for r in rel),
                    "replicas_attempted": sum(r["replicas_attempted"] for r in rel),
                    "eval_errors": sum(r["eval_errors"] for r in rel),
                    "train_errors": sum(r["train_errors"] for r in rel),
                    "worst_replica_span": max((r["span"] for r in rel if r["span"] is not None), default=None),
                },
            }
    return out


def generalization_table(aggregates: dict[str, Any]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for track, by_split in aggregates.items():
        dev = by_split.get("development")
        out[track] = {}
        for split in OTHER_SPLITS:
            if split not in by_split:
                continue
            if dev is None:
                out[track][split] = {"status": "unavailable", "gap": None, "reason": "no development game was run with the frozen recipe"}
                continue
            out[track][split] = stats.generalization(dev["normalized"], by_split[split]["normalized"])
    return out


def collect_warnings(summary: dict[str, Any]) -> list[str]:
    warnings: list[str] = []
    lock = summary.get("lock", {})
    if lock.get("prior_exposures"):
        warnings.append(
            f"The recipe was frozen again after {lock['prior_exposures']} earlier run(s) on non-development games; "
            "held-out results are no longer a clean transfer."
        )
    missing_dev = sorted(set(lock.get("development_games", [])) - set(lock.get("development_games_run", [])))
    if missing_dev:
        warnings.append(f"The recipe was selected without these development games (unavailable or deselected at freeze): {', '.join(missing_dev)}.")
    for gid, info in sorted(summary.get("unavailable", {}).items()):
        kind = "optional dependency" if info.get("optional") else "required game"
        warnings.append(f"{gid} ({info.get('split')}, {kind}) did not run: {info.get('reason')}: {info.get('detail')}".rstrip(": "))
    replicas = summary.get("budget", {}).get("replicas", 0)
    if replicas == 1:
        warnings.append("Only one replica ran per arm. This run cannot estimate variability across training seeds.")
    elif replicas < 3:
        warnings.append(f"Only {replicas} replicas ran per arm. Intervals over replicas are very wide or absent.")
    for gid, game in sorted(summary.get("games", {}).items()):
        if game.get("status") != "ok":
            warnings.append(f"{gid}: failed ({game.get('reason')}).")
            continue
        if gid == "catanatron":
            warnings.append(
                "catanatron: upstream bots receive the full game state. Their use of hidden information "
                "has not been audited. Treat reference scores and teacher labels as external benchmarks."
            )
        for w in game.get("warnings", []):
            warnings.append(f"{gid}: {w}.")
        if not game.get("budget_check", {}).get("matched", False):
            warnings.append(f"{gid}: budgets are not matched ({game.get('budget_check', {}).get('reason') or 'no trained arm'}); track comparisons there are not like for like.")
        zk = game.get("tracks", {}).get("zero_knowledge", {})
        if zk.get("violations"):
            warnings.append(f"{gid}: zero-knowledge checkpoints report assistance: {', '.join(zk['violations'])}.")
        for track, cell in game.get("tracks", {}).items():
            if cell.get("status") == "failed":
                warnings.append(f"{gid}/{track}: failed ({cell.get('reason')}).")
            elif cell.get("status") == "ok":
                for arm in cell.get("arms", []):
                    for opponent, panel in arm.get("by_opponent", {}).items():
                        rate = panel.get("win_rate")
                        if rate is not None and rate >= 0.99:
                            warnings.append(
                                f"{gid}/{arm['arm']} against {opponent}: {rate:.2%} wins over {panel['games']} games. "
                                "Check opponent strength, raw results and fresh seeds before drawing conclusions."
                            )
                if cell.get("identical_seed_scores"):
                    warnings.append(f"{gid}/{track}: all completed replicas had identical scores on every evaluation seed.")
                norm = cell["normalized"]
                if norm.get("status") == "ok" and norm.get("reliable") is False:
                    warnings.append(f"{gid}/{track}: random and reference intervals overlap, so the normalized score is unreliable.")
                points = cell.get("threshold", {}).get("min_curve_points")
                if points is not None and points < 3:
                    warnings.append(f"{gid}/{track}: the learning curve has only {points} point(s) in some replica, so steps to threshold are coarse.")
                rel = cell["reliability"]
                if rel["replicas_ok"] < rel["replicas_attempted"]:
                    warnings.append(f"{gid}/{track}: {rel['replicas_attempted'] - rel['replicas_ok']} of {rel['replicas_attempted']} replicas failed.")
                if rel["eval_errors"] or rel["train_errors"]:
                    warnings.append(f"{gid}/{track}: {rel['eval_errors']} evaluation and {rel['train_errors']} training game errors.")
    for track, by_split in summary.get("generalization", {}).items():
        for split, gen in by_split.items():
            for w in gen.get("warnings", []):
                warnings.append(f"generalization {track}/{split}: {w}.")
    return list(dict.fromkeys(warnings))


def build_summary(
    manifest: dict[str, Any],
    profile: str,
    lock: dict[str, Any],
    games: dict[str, Any],
    unavailable: dict[str, Any],
    *,
    tracks: list[str],
) -> dict[str, Any]:
    prof = manifest["profiles"][profile]
    summary: dict[str, Any] = {
        "kind": "transfer",
        "schema_version": 1,
        "generated_at": utc_now_iso(),
        "git_revision": git_revision(),
        "profile": profile,
        "manifest_version": manifest.get("manifest_version"),
        "tracks_requested": tracks,
        "budget": {k: prof.get(k) for k in ("replicas", "env_steps", "time_limit_minutes", "eval_games", "curve_every", "curve_games", "confirm")},
        "lock": {
            k: lock.get(k)
            for k in ("recipe_name", "recipe", "contract_sha256", "frozen_at", "git_revision", "prior_exposures", "development_games", "development_games_run")
        }
        | {"exposures": len(lock.get("exposures", [])), "kept_baseline": lock.get("selection", {}).get("kept_baseline")},
        "threshold_rule": manifest.get("threshold", {}),
        "normalization_rule": manifest.get("normalization", {}),
        "regression_rule": manifest.get("regression", {}),
        "games": games,
        "unavailable": {
            g: {k: p.get(k) for k in ("split", "optional", "config", "reason", "detail", "hint")} for g, p in unavailable.items()
        },
    }
    summary["aggregates"] = aggregate(games)
    summary["generalization"] = generalization_table(summary["aggregates"])
    summary["warnings"] = collect_warnings(summary)
    return summary


# ---------------------------------------------------------------------------------------------
# Markdown
# ---------------------------------------------------------------------------------------------
def _f(value: Any, digits: int = 3) -> str:
    if value is None:
        return "—"
    if isinstance(value, float):
        if math.isnan(value) or math.isinf(value):
            return "—"
        return f"{value:.{digits}f}"
    return str(value)


def _ci(ci: Any) -> str:
    if not ci or ci[0] is None or ci[1] is None:
        return "—"
    return f"[{ci[0]:.3f}, {ci[1]:.3f}]"


def _steps(value: Any) -> str:
    return "—" if value is None else f"{int(value):,}"


def _table(header: list[str], rows: list[list[str]]) -> list[str]:
    if not rows:
        return ["_None._", ""]
    numeric = [all(r[i] and (r[i][0].isdigit() or r[i][0] in "-+—[") for r in rows) for i in range(len(header))]
    lines = ["| " + " | ".join(header) + " |", "|" + "|".join("---:" if n and i else "---" for i, n in enumerate(numeric)) + "|"]
    lines += ["| " + " | ".join(r) + " |" for r in rows]
    return lines + [""]


def render_markdown(summary: dict[str, Any]) -> str:
    lock = summary["lock"]
    budget = summary["budget"]
    games = summary["games"]
    target = f"{budget['env_steps']:,} env steps with a {budget['time_limit_minutes']} min limit" if budget["env_steps"] else f"{budget['time_limit_minutes']} min of training"
    out = [
        f"# Cross-game transfer: `{summary['profile']}` profile",
        "",
        (f"Generated {summary['generated_at']} at `{summary['git_revision']}`. "
        f"Recipe `{lock['recipe_name']}` (overrides: {', '.join(f'`{o}`' for o in lock['recipe'].get('overrides', [])) or 'none'}), "
        f"frozen {lock['frozen_at']} on {len(lock.get('development_games_run') or [])} development games, "
        f"contract `{str(lock['contract_sha256'])[:12]}`. "
        f"Each trained arm targets {target}, "
        f"{budget['replicas']} replica{'s' if budget['replicas'] != 1 else ''} and {budget['eval_games']} evaluation games."),
        "",
    ]
    if summary["warnings"]:
        out += ["## Warnings", ""] + [f"- {w}" for w in summary["warnings"]] + [""]

    out += ["## Games that did not run", ""]
    out += _table(
        ["Game", "Split", "Optional", "Reason", "Detail", "Hint"],
        [[g, u["split"], "yes" if u["optional"] else "no", u["reason"] or "", u["detail"] or "", u["hint"] or ""] for g, u in sorted(summary["unavailable"].items())],
    )

    out += ["## Strength per game", "", ("Mean against the primary opponent with a 95% t interval across training seeds. "
            "Normalized scores set random play to 0 and the reference bot to 1."), ""]
    for metric in sorted({g.get("metric", "score") for g in games.values()} - {"score"}):
        names = ", ".join(sorted(gid for gid, game in games.items() if game.get("metric") == metric))
        out += [f"{names} use the outcome scalar `{metric}` for raw scores and differences.", ""]
    rows = []
    for split in SPLITS:
        for gid, game in sorted(games.items()):
            if game.get("split") != split:
                continue
            if game.get("status") != "ok":
                rows.append([gid, split, "—", "failed", "—", "—", "—", "—", "—", game.get("reason", "")])
                continue
            base = game["baselines"][game["primary_opponent"] or "solo"]
            for track, cell in game["tracks"].items():
                anchors = cell.get("anchor_scores", {})
                random = anchors.get("random", (base.get("random") or {}).get("score"))
                reference = anchors.get("reference", (base.get("reference") or {}).get("score"))
                if cell.get("status") != "ok":
                    note = cell.get("reason", "") + (": " + ", ".join(cell["missing_capabilities"]) if cell.get("missing_capabilities") else "")
                    rows.append([gid, split, track, cell.get("status", ""), "—", "—", _f(random), _f(reference), "—", note])
                    continue
                norm = cell["normalized"]
                rows.append(
                    [
                        gid, split, track, _f(cell["score"]["mean"]), _ci(cell["score"]["ci95"]), _f(cell["score"]["std"]), _f(random), _f(reference),
                        _f(norm.get("value")) if norm["status"] == "ok" else "—",
                        "; ".join(
                            ([] if norm["status"] == "ok" else [norm["status"]])
                            + (["excluded from averages due to anchor uncertainty"] if norm["status"] == "ok" and not norm.get("reliable") else [])
                            + ([f"clipped to {norm['clipped']:g} in averages"] if norm.get("was_clipped") and norm.get("reliable") else [])
                        ),
                    ]
                )
    out += _table(["Game", "Split", "Track", "Score", "95% CI", "Std", "Random", "Reference", "Normalized", "Note"], rows)

    out += ["## Performance against the reference", "",
            ("Differences use matched validation seeds. Intervals describe variation across training replicas on those seeds. "
            "Time to reference uses the first confirmed crossing of the reference mean. Evaluation time includes process startup and opponents."), ""]
    rows = []
    for gid, game in sorted(games.items()):
        for track, cell in game.get("tracks", {}).items():
            comparison = cell.get("vs_reference")
            if not comparison:
                continue
            reached = cell.get("reference_crossing", {})
            count = f"{reached['reached']}/{reached['replicas']}" if reached else "—"
            rows.append([gid, track, _f(comparison["diff"]), _ci(comparison["ci95"]), count,
                         _f(reached.get("median_time_s"), 1), _f(cell.get("eval_seconds_per_game"), 4)])
    out += _table(["Game", "Track", "Difference", "95% CI", "Reached", "Median train s", "Eval s/game"], rows)

    out += ["## Steps and time to threshold", "", "Median over replicas; a replica that never reaches the threshold counts as later than any that does.", ""]
    rows = []
    for gid, game in sorted(games.items()):
        if game.get("status") != "ok":
            continue
        thr = game["threshold"]
        for track, cell in game["tracks"].items():
            t = cell.get("threshold")
            if cell.get("status") != "ok" or t is None:
                continue
            rows.append(
                [
                    gid, track, _f(thr.get("score")), thr.get("kind", ""), f"{t['reached']}/{t['replicas']}",
                    _steps(t["median_env_steps"]), _f(t["median_time_s"], 1), _steps(t.get("censored_at_env_steps")),
                    _steps(cell["cost"]["charged_env_steps"]), _f(cell["cost"]["train_s"], 1),
                ]
            )
    out += _table(["Game", "Track", "Threshold", "Kind", "Reached", "Median steps", "Median s", "Censored at", "Steps spent", "Train s"], rows)

    out += ["## Track comparisons", "", "Difference from the zero-knowledge track on the same validation seeds, averaged over replicas.", ""]
    rows = []
    for gid, game in sorted(games.items()):
        for name, cmp in game.get("comparisons", {}).items():
            matched = "yes" if game.get("budget_check", {}).get("matched") else "no"
            rows.append([gid, name.replace("_vs_zero_knowledge", ""), _f(cmp["diff"]), _ci(cmp["ci95"]), str(cmp["replicas"]), matched])
    out += _table(["Game", "Track", "Difference", "95% CI", "Replicas", "Budgets matched"], rows)

    out += ["## Generalization", "", "Mean clipped normalized score per split with the frozen recipe; gap = split minus development.", ""]
    rows = []
    for track, by_split in summary["aggregates"].items():
        for split, agg in by_split.items():
            norm = agg["normalized"]
            gen = summary["generalization"].get(track, {}).get(split, {})
            excluded = ", ".join(f"{g} ({why})" for g, why in sorted(norm["excluded"].items()))
            rows.append([track, split, f"{norm['n']}/{len(agg['games'])}", _f(norm["mean"]), _f(norm["median"]), _f(norm["min"]), _f(gen.get("gap")), excluded])
    out += _table(["Track", "Split", "Games scored", "Mean", "Median", "Worst", "Gap", "Not scored"], rows)

    out += ["## Reliability", ""]
    rows = []
    for gid, game in sorted(games.items()):
        for track, cell in game.get("tracks", {}).items():
            if cell.get("status") != "ok":
                continue
            rel = cell["reliability"]
            rows.append(
                [
                    gid, track, f"{rel['replicas_ok']}/{rel['replicas_attempted']}", _f(rel["worst"]), _f(rel["span"]),
                    "—" if rel["replicas_above_random"] is None else f"{rel['replicas_above_random']}/{rel['replicas_ok']}",
                    str(rel["eval_errors"]), str(rel["train_errors"]),
                ]
            )
    out += _table(["Game", "Track", "Replicas ok", "Worst", "Span", "Above random", "Eval errors", "Train errors"], rows)
    return "\n".join(out).rstrip() + "\n"


# ---------------------------------------------------------------------------------------------
# Regression comparison
# ---------------------------------------------------------------------------------------------
def _finding(game: str, track: str, kind: str, message: str, **extra: Any) -> dict[str, Any]:
    return {"game": game, "track": track, "kind": kind, "message": message} | extra


def _score_margin(a: dict[str, Any], b: dict[str, Any]) -> float | None:
    """Welch 95% margin, rounding degrees of freedom down for the t table."""
    if any(s["n"] < 2 or not s.get("se") for s in (a, b)):
        return None
    x, y = a["se"] ** 2, b["se"] ** 2
    df = (x + y) ** 2 / (x**2 / (a["n"] - 1) + y**2 / (b["n"] - 1))
    return t_crit_95(max(1, math.floor(df))) * math.sqrt(x + y)


def compare_summaries(baseline: dict[str, Any], candidate: dict[str, Any], *, rule: dict[str, Any] | None = None) -> dict[str, Any]:
    """Per-game, per-track regression check of two transfer summaries.

    A score drop is a regression when it exceeds the tolerance and the estimated 95% margin.
    A drop past the tolerance alone is a warning. Aggregates are never used to
    excuse a game.
    """
    rule = rule or baseline.get("regression_rule", {})
    tol = float(rule.get("score_tolerance", 0.03))
    slowdown = float(rule.get("steps_slowdown", 1.5))
    gap_tol = float(rule.get("gap_tolerance", 0.10))
    regressions: list[dict[str, Any]] = []
    warnings: list[dict[str, Any]] = []
    improvements: list[dict[str, Any]] = []
    notes: list[str] = []
    if baseline.get("kind") != "transfer" or candidate.get("kind") != "transfer":
        return {"comparable": False, "passed": False, "notes": ["both files must be transfer summaries"], "regressions": [], "warnings": [], "improvements": []}
    if baseline.get("profile") != candidate.get("profile"):
        return {
            "comparable": False, "passed": False, "regressions": [], "warnings": [], "improvements": [],
            "notes": [f"profiles differ: {baseline.get('profile')} vs {candidate.get('profile')}"],
        }
    if baseline["lock"].get("contract_sha256") != candidate["lock"].get("contract_sha256"):
        notes.append(
            f"frozen contract changed ({str(baseline['lock'].get('contract_sha256'))[:12]} -> {str(candidate['lock'].get('contract_sha256'))[:12]}; "
            f"recipe {baseline['lock'].get('recipe_name')} -> {candidate['lock'].get('recipe_name')})"
        )

    b_games, c_games = baseline.get("games", {}), candidate.get("games", {})
    for gid in sorted(b_games.keys() & c_games.keys()):
        b, c = b_games[gid], c_games[gid]
        if b.get("status") != "ok" or c.get("status") != "ok":
            continue
        if b.get("schema_hash") != c.get("schema_hash"):
            notes.append(f"{gid}: simulator schema changed")
        if b.get("primary_opponent") != c.get("primary_opponent"):
            notes.append(f"{gid}: primary opponent changed")
    if notes:
        return {"comparable": False, "passed": False, "regressions": [], "warnings": [], "improvements": [], "notes": notes}
    for gid in sorted(set(b_games) | set(c_games) | set(baseline.get("unavailable", {})) | set(candidate.get("unavailable", {}))):
        b, c = b_games.get(gid), c_games.get(gid)
        b_ok, c_ok = bool(b and b.get("status") == "ok"), bool(c and c.get("status") == "ok")
        if not b_ok:
            if c_ok:
                improvements.append(_finding(gid, "", "newly_running", "runs in the candidate but not in the baseline"))
            continue
        if not c_ok:
            why = (c or {}).get("reason") or candidate.get("unavailable", {}).get(gid, {}).get("reason") or "missing from the candidate"
            regressions.append(_finding(gid, "", "game_lost", f"no longer runs: {why}"))
            continue
        opponent = b.get("primary_opponent") or "solo"
        for player in ("random", "reference"):
            before, after = [(game.get("baselines", {}).get(opponent, {}).get(player) or {}).get("score") for game in (b, c)]
            if before is not None and after is not None and abs(after - before) > tol:
                warnings.append(_finding(gid, "", "anchor_shift", f"{player} baseline moved from {before:.3f} to {after:.3f}"))
        if b.get("budget_check", {}).get("matched") and not c.get("budget_check", {}).get("matched"):
            regressions.append(_finding(gid, "", "budget_unmatched", "budgets are no longer matched across arms"))
        for track, bt in b.get("tracks", {}).items():
            ct = c.get("tracks", {}).get(track)
            if bt.get("status") != "ok":
                if ct and ct.get("status") == "ok":
                    improvements.append(_finding(gid, track, "newly_running", "track runs in the candidate but not in the baseline"))
                continue
            if not ct or ct.get("status") != "ok":
                regressions.append(_finding(gid, track, "track_lost", f"track is {(ct or {}).get('status', 'missing')}: {(ct or {}).get('reason', '')}"))
                continue
            bs, cs = bt["score"], ct["score"]
            delta = cs["mean"] - bs["mean"]
            noise = _score_margin(bs, cs)
            detail = {"baseline": bs["mean"], "candidate": cs["mean"], "delta": delta, "tolerance": tol, "noise": noise}
            if noise is None:
                if abs(delta) > tol:
                    warnings.append(_finding(gid, track, "score_not_assessable", f"score changed by {delta:+.3f} with insufficient replica variation", **detail))
            elif delta < -tol and delta < -noise:
                regressions.append(_finding(gid, track, "score", f"score {bs['mean']:.3f} -> {cs['mean']:.3f} ({delta:+.3f})", **detail))
            elif delta < -tol:
                warnings.append(_finding(gid, track, "score_within_noise", f"score {bs['mean']:.3f} -> {cs['mean']:.3f} ({delta:+.3f}), inside replica noise ±{noise:.3f}", **detail))
            elif delta > tol and delta > noise:
                improvements.append(_finding(gid, track, "score", f"score {bs['mean']:.3f} -> {cs['mean']:.3f} ({delta:+.3f})", **detail))
            br, cr = bt["reliability"], ct["reliability"]
            if cr["replicas_ok"] < br["replicas_ok"]:
                regressions.append(_finding(gid, track, "replicas_failed", f"{cr['replicas_ok']} replicas completed, was {br['replicas_ok']}"))
            b_err, c_err = br["eval_errors"] + br["train_errors"], cr["eval_errors"] + cr["train_errors"]
            if c_err > b_err:
                regressions.append(_finding(gid, track, "errors", f"{c_err} game errors, was {b_err}"))
            new_violations = sorted(set(ct.get("violations", [])) - set(bt.get("violations", [])))
            if new_violations:
                regressions.append(_finding(gid, track, "assistance", f"zero-knowledge track now reports assistance: {', '.join(new_violations)}"))
            bth, cth = bt.get("threshold"), ct.get("threshold")
            if bth and cth and bth.get("replicas") and cth.get("replicas"):
                if bth["median_env_steps"] is not None and cth["median_env_steps"] is None:
                    regressions.append(_finding(gid, track, "threshold_lost", f"most replicas no longer reach the threshold ({cth['reached']}/{cth['replicas']}, was {bth['reached']}/{bth['replicas']})"))
                elif bth["median_env_steps"] and cth["median_env_steps"] and cth["median_env_steps"] > slowdown * bth["median_env_steps"]:
                    warnings.append(_finding(gid, track, "slower", f"median steps to threshold {bth['median_env_steps']:.0f} -> {cth['median_env_steps']:.0f}"))
                elif cth["reached_fraction"] < bth["reached_fraction"]:
                    warnings.append(_finding(gid, track, "threshold_less_often", f"threshold reached in {cth['reached']}/{cth['replicas']} replicas, was {bth['reached']}/{bth['replicas']}"))

    for track, by_split in baseline.get("generalization", {}).items():
        for split, bg in by_split.items():
            cg = candidate.get("generalization", {}).get(track, {}).get(split, {})
            if bg.get("gap") is not None and cg.get("gap") is not None and cg["gap"] < bg["gap"] - gap_tol:
                warnings.append(_finding(f"<{split}>", track, "generalization_gap", f"gap to development {bg['gap']:+.3f} -> {cg['gap']:+.3f}"))

    return {
        "comparable": True,
        "compared_at": utc_now_iso(),
        "passed": not regressions,
        "regressions": regressions,
        "warnings": warnings,
        "improvements": improvements,
        "notes": notes,
    }


def render_comparison(result: dict[str, Any]) -> str:
    lines = []
    for note in result.get("notes", []):
        lines.append(f"note: {note}")
    for label, key in (("REGRESSION", "regressions"), ("warning", "warnings"), ("improved", "improvements")):
        for f in result.get(key, []):
            where = f["game"] + (f"/{f['track']}" if f["track"] else "")
            lines.append(f"{label}: {where}: {f['message']}")
    if not result.get("comparable", False):
        lines.append("not comparable")
    else:
        lines.append(f"{len(result['regressions'])} regressions, {len(result['warnings'])} warnings, {len(result['improvements'])} improvements")
    return "\n".join(lines)
