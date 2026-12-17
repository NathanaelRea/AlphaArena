#!/usr/bin/env python3
"""Cross-game validation harness for AlphaArena (Issue #25).

Exercises the full workflow across the versioned example suite:
  1. Equal-budget PPO control (`./alphaarena optimize --strategies none`) with independent replicas.
  2. Separate direct-policy (`greedy`, `sampled`) and fair online planning (`--player rollout:CHECKPOINT`
     where `sample_hidden` is available; never exact-snapshot lookahead).
  3. Teacher screening gate before expensive distillation.
  4. Budgeted optimizer (`./alphaarena optimize` -> `decision.json`) compared against equal-budget PPO.
  5. Explicit baseline-retention check (`--minimum 0.99` -> `winner == "control"`).
  6. Held-out game transfer evaluation (`hextrade`) using frozen strategy choices from development games.
  7. Independent training variability, paired intervals, per-game regressions, actual costs, and assistance.

Commands:
  python3 benchmarks/cross_game.py plan --profile quick|full
  python3 benchmarks/cross_game.py run --profile quick|full [--dev-cases ...] [--held-out-cases ...]
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
from collections import Counter
from pathlib import Path
from typing import Any

THIS_DIR = Path(__file__).resolve().parent
if str(THIS_DIR) not in sys.path:
    sys.path.insert(0, str(THIS_DIR))

from lib import (  # noqa: E402
    REPO_ROOT,
    eval_planning_policy,
    eval_player,
    get_schema_info,
    git_revision,
    load_suite,
    load_toml,
    paired_from_maps,
    probe_subcommand,
    replica_variability,
    run_optimize,
    utc_now_iso,
)


def screen_teacher(
    alphaarena_bin: str,
    case: dict[str, Any],
    baseline_seed_scores: dict[int, float],
    *,
    screening_games: int,
    envs: int,
    max_steps: int,
    min_paired_gain: float,
    require_positive_ci: bool,
    teacher_player: str = "reference",
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    """Screen a candidate teacher on paired seeds before paying for expensive distillation."""
    opp = case.get("opponents", {}).get("primary") or None
    t_eval = eval_player(
        alphaarena_bin,
        case,
        teacher_player,
        games=screening_games,
        envs=min(envs, screening_games),
        max_steps=max_steps,
        opponent=opp,
        cwd=cwd,
    )
    paired = paired_from_maps(t_eval["seed_scores"], baseline_seed_scores)
    diff = paired["diff"]
    ci_lo = paired["ci95"][0] if paired["ci95"] else None
    meets_gain = diff is not None and diff >= min_paired_gain
    meets_ci = (not require_positive_ci) or (ci_lo is not None and ci_lo > 0.0)
    passed = bool(meets_gain and meets_ci)

    if passed:
        reason = f"teacher beats baseline by {diff:+.4f} (95% CI [{ci_lo:+.4f}, {paired['ci95'][1]:+.4f}]) >= {min_paired_gain:.4f}"
    elif diff is None:
        reason = "insufficient paired screening seeds"
    elif not meets_gain:
        reason = f"teacher paired gain {diff:+.4f} below threshold {min_paired_gain:.4f}; skipping distillation"
    else:
        reason = f"teacher 95% paired CI lower bound {ci_lo} is not positive; skipping distillation"

    return {
        "teacher": teacher_player,
        "opponent": opp,
        "screening_games": screening_games,
        "command": t_eval["command"],
        "teacher_wall_s": t_eval["wall_s"],
        "teacher_score": t_eval["summary"].get("score"),
        "paired": paired,
        "min_paired_gain": min_paired_gain,
        "require_positive_ci": require_positive_ci,
        "gate_passed": passed,
        "distillation_unlocked": passed,
        "reason": reason,
    }


def _equal_budget_set_overrides(case: dict[str, Any], profile_cfg: dict[str, Any], profile: str) -> list[str]:
    budget = case["budgets"][profile]
    overrides = [
        "train.device=cpu",
        "train.actor_device=cpu",
        f"train.n_actors={int(profile_cfg['equal_budget_n_actors'])}",
        f"train.envs_per_actor={int(profile_cfg['equal_budget_envs_per_actor'])}",
        f"train.steps_per_update={int(profile_cfg['equal_budget_steps_per_update'])}",
        f"train.minibatch={int(profile_cfg['equal_budget_minibatch'])}",
        f"train.epochs={int(profile_cfg['equal_budget_epochs'])}",
        "eval.device=cpu",
        f"plan.worlds={int(profile_cfg.get('planning_worlds', budget.get('planning_worlds', 4)))}",
        f"plan.sim_steps={int(profile_cfg.get('planning_sim_steps', budget.get('planning_sim_steps', 24)))}",
        f"plan.depth={int(profile_cfg.get('planning_depth', budget.get('planning_depth', 2)))}",
    ]
    overrides.extend(list(budget.get("model_overrides", [])))
    overrides.extend(list(budget.get("extra_train_overrides", [])))
    return overrides


def _eval_direct_and_planning(
    alphaarena_bin: str,
    case: dict[str, Any],
    checkpoint: str,
    schema: dict[str, Any],
    *,
    eval_games: int,
    planning_games: int,
    planning_worlds: int,
    planning_sim_steps: int,
    planning_depth: int,
    envs: int,
    max_steps: int,
    model_overrides: list[str],
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    """Evaluate direct greedy, direct sampled, and fair online planning separately."""
    opp = case.get("opponents", {}).get("primary") or None
    greedy_cfg = case["policies"]["greedy"]
    sampled_cfg = case["policies"]["sampled"]

    greedy = eval_player(
        alphaarena_bin,
        case,
        checkpoint,
        games=eval_games,
        envs=min(envs, eval_games),
        max_steps=max_steps,
        opponent=opp,
        cli_flags=list(greedy_cfg.get("cli_flags", [])),
        set_overrides=list(greedy_cfg.get("set_overrides", [])) + model_overrides,
        cwd=cwd,
    )
    sampled = eval_player(
        alphaarena_bin,
        case,
        checkpoint,
        games=eval_games,
        envs=min(envs, eval_games),
        max_steps=max_steps,
        opponent=opp,
        cli_flags=list(sampled_cfg.get("cli_flags", [])),
        set_overrides=list(sampled_cfg.get("set_overrides", [])) + model_overrides,
        cwd=cwd,
    )
    planning = eval_planning_policy(
        alphaarena_bin,
        case,
        checkpoint,
        schema,
        games=planning_games,
        worlds=planning_worlds,
        sim_steps=planning_sim_steps,
        depth=planning_depth,
        envs=min(envs, planning_games),
        max_steps=max_steps,
        opponent=opp,
        model_overrides=model_overrides,
        cwd=cwd,
    )

    sampled_vs_greedy = paired_from_maps(sampled["seed_scores"], greedy["seed_scores"])
    planning_vs_greedy: dict[str, Any] | None = None
    if planning.get("status") == "ok" and planning.get("seed_scores"):
        planning_vs_greedy = paired_from_maps(planning["seed_scores"], greedy["seed_scores"])
    elif planning.get("status") == "ok" and "search_only_wins" in planning:
        n_pg = int(planning.get("games", 0))
        s_only = int(planning.get("search_only_wins", 0))
        c_only = int(planning.get("checkpoint_only_wins", 0))
        planning_vs_greedy = {
            "n": n_pg,
            "diff": planning.get("win_rate_difference"),
            "gains": s_only,
            "losses": c_only,
            "ties": max(0, n_pg - s_only - c_only),
            "source": "solitaire_search_report",
        }

    # Strip raw per-seed score dicts from persisted summaries.
    plan_clean = {k: v for k, v in planning.items() if k != "seed_scores"}
    return {
        "direct_greedy": {
            "command": greedy["command"],
            "wall_s": greedy["wall_s"],
            "games": greedy["summary"].get("games"),
            "win_rate": greedy["summary"].get("win_rate"),
            "ci95": greedy["summary"].get("ci95"),
            "score": greedy["summary"].get("score"),
            "score_ci95": greedy["summary"].get("score_ci95"),
            "mean_steps": greedy["summary"].get("mean_steps"),
            "errors": greedy["summary"].get("errors", 0),
            "by_seat": greedy["summary"].get("by_seat"),
            "scalars": greedy["summary"].get("scalars", {}),
            "assistance": {"search": False, "lookahead": False, "teacher": False, "single_pass": True},
        },
        "direct_sampled": {
            "command": sampled["command"],
            "wall_s": sampled["wall_s"],
            "games": sampled["summary"].get("games"),
            "win_rate": sampled["summary"].get("win_rate"),
            "ci95": sampled["summary"].get("ci95"),
            "score": sampled["summary"].get("score"),
            "score_ci95": sampled["summary"].get("score_ci95"),
            "mean_steps": sampled["summary"].get("mean_steps"),
            "errors": sampled["summary"].get("errors", 0),
            "by_seat": sampled["summary"].get("by_seat"),
            "scalars": sampled["summary"].get("scalars", {}),
            "assistance": {"search": False, "lookahead": False, "teacher": False, "single_pass": True},
        },
        "online_planning": plan_clean,
        "paired_sampled_vs_greedy": sampled_vs_greedy,
        "paired_planning_vs_greedy": planning_vs_greedy,
        "_greedy_seed_scores": greedy["seed_scores"],
    }


def _winner_model_overrides(decision: dict[str, Any], base_model_overrides: list[str]) -> list[str]:
    """Merge base model overrides with any model.* overrides selected by the optimizer winner."""
    merged: dict[str, str] = {}
    for item in base_model_overrides:
        k, v = item.split("=", 1)
        merged[k] = v
    winner = decision.get("winner")
    for opt in decision.get("options", []):
        if opt.get("name") == winner:
            for k, v in opt.get("recipe", {}).get("overrides", {}).items():
                if k.startswith("model.") or k.startswith("hints.") or k.startswith("history."):
                    merged[k] = json.dumps(v, separators=(",", ":")) if not isinstance(v, (int, float)) else str(v)
            break
    return [f"{k}={v}" for k, v in sorted(merged.items())]


def run_game_validation(
    alphaarena_bin: str,
    case: dict[str, Any],
    harness_cfg: dict[str, Any],
    profile: str,
    work_dir: Path,
    *,
    role: str,
    strategies_override: list[str] | None = None,
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    """Run full equal-budget PPO + teacher screening + optimizer + direct/planning evaluation for one game."""
    cid = case["case_id"]
    prof = harness_cfg["profiles"][profile]
    opt_cfg = harness_cfg["optimizer"]
    screen_cfg = harness_cfg["teacher_screening"]
    budget = case["budgets"][profile]
    cfg_rel = case["simulator"]["config"]
    schema = get_schema_info(alphaarena_bin, cfg_rel, cwd=cwd)

    eval_players = int(case["seating"]["eval_players"])
    eval_games = int(prof["eval_games"])
    if eval_players > 1 and eval_games % eval_players != 0:
        eval_games = ((eval_games + eval_players - 1) // eval_players) * eval_players
    opt_games = int(prof["optimizer_games"])
    if eval_players > 1 and opt_games % eval_players != 0:
        opt_games = ((opt_games + eval_players - 1) // eval_players) * eval_players

    is_sol = case["simulator"]["game"] == "klondike"
    plan_games = int(prof["solitaire_planning_games"] if is_sol else prof["planning_eval_games"])
    if eval_players > 1 and plan_games % eval_players != 0:
        plan_games = ((plan_games + eval_players - 1) // eval_players) * eval_players
    plan_worlds = int(prof["solitaire_planning_worlds"] if is_sol else prof.get("planning_worlds", budget.get("planning_worlds", 4)))
    plan_sim_steps = int(prof.get("planning_sim_steps", budget.get("planning_sim_steps", 24)))
    plan_depth = int(prof.get("planning_depth", budget.get("planning_depth", 2)))

    model_overrides = list(budget.get("model_overrides", []))
    equal_overrides = _equal_budget_set_overrides(case, prof, profile)
    envs = int(budget["envs"])
    max_steps = int(budget["max_steps"])
    replicas = int(prof["optimizer_replicas"])
    updates = int(prof["optimizer_updates"])
    budget_hours = float(prof["optimizer_budget_hours"])

    # 1) Equal-budget PPO control (`./alphaarena optimize --strategies none`).
    control_run = run_optimize(
        alphaarena_bin,
        case,
        work_dir / cid / "equal_budget_control",
        budget_hours=budget_hours,
        updates=updates,
        games=opt_games,
        replicas=replicas,
        strategies=[],
        minimum=0.01,
        set_overrides=equal_overrides,
        cwd=cwd,
    )
    control_ckpt = control_run["decision"].get("checkpoint", "")
    control_eval = _eval_direct_and_planning(
        alphaarena_bin,
        case,
        control_ckpt,
        schema,
        eval_games=eval_games,
        planning_games=plan_games,
        planning_worlds=plan_worlds,
        planning_sim_steps=plan_sim_steps,
        planning_depth=plan_depth,
        envs=envs,
        max_steps=max_steps,
        model_overrides=model_overrides,
        cwd=cwd,
    )
    control_greedy_seeds = control_eval.pop("_greedy_seed_scores")

    # 2) Teacher screening BEFORE expensive distillation.
    screening_games = min(int(prof["screening_games"]), eval_games)
    if eval_players > 1 and screening_games % eval_players != 0:
        screening_games = ((screening_games + eval_players - 1) // eval_players) * eval_players
    teacher_screen = screen_teacher(
        alphaarena_bin,
        case,
        control_greedy_seeds,
        screening_games=screening_games,
        envs=envs,
        max_steps=max_steps,
        min_paired_gain=float(screen_cfg["min_paired_gain"]),
        require_positive_ci=bool(screen_cfg["require_positive_ci"]),
        teacher_player=str(screen_cfg.get("candidate_teacher", "reference")),
        cwd=cwd,
    )

    # 3) Budgeted optimizer run (unlocking distillation strategy ONLY if teacher screening passed).
    chosen_strategies = list(strategies_override) if strategies_override is not None else list(opt_cfg["base_strategies"])
    distill_strat = str(opt_cfg.get("distill_strategy", "teacher"))
    if teacher_screen["distillation_unlocked"] and distill_strat not in chosen_strategies and strategies_override is None:
        chosen_strategies.append(distill_strat)

    # Include `search` strategy only if simulator supports fair `sample_hidden` + `snapshot_restore`.
    caps = set(schema.get("capabilities", []))
    fair_search_supported = {"sample_hidden", "snapshot_restore"} <= caps

    opt_run = run_optimize(
        alphaarena_bin,
        case,
        work_dir / cid / "optimizer",
        budget_hours=budget_hours,
        updates=updates,
        games=opt_games,
        replicas=replicas,
        strategies=chosen_strategies,
        minimum=0.01,
        sizes=str(prof.get("optimizer_sizes", "tiny")),
        set_overrides=equal_overrides,
        cwd=cwd,
    )
    opt_summary = opt_run["summary"]
    winner_ckpt = opt_run["decision"].get("checkpoint", "")
    winner_model_ov = _winner_model_overrides(opt_run["decision"], model_overrides)

    winner_eval = _eval_direct_and_planning(
        alphaarena_bin,
        case,
        winner_ckpt,
        schema,
        eval_games=eval_games,
        planning_games=plan_games,
        planning_worlds=plan_worlds,
        planning_sim_steps=plan_sim_steps,
        planning_depth=plan_depth,
        envs=envs,
        max_steps=max_steps,
        model_overrides=winner_model_ov,
        cwd=cwd,
    )
    winner_greedy_seeds = winner_eval.pop("_greedy_seed_scores")
    paired_opt_vs_control = paired_from_maps(winner_greedy_seeds, control_greedy_seeds)

    # Detect per-game regressions from both optimizer decision evidence and direct paired evaluation.
    regressions: list[dict[str, Any]] = []
    tol = float(case["metrics"]["regression_tolerance"])
    for opt_item in opt_summary.get("options", []):
        if opt_item.get("decision") == "regressed":
            regressions.append(
                {
                    "case_id": cid,
                    "source": "optimizer_confirmation",
                    "candidate": opt_item["name"],
                    "strategy": opt_item["strategy"],
                    "delta": opt_item.get("evidence", {}).get("delta"),
                    "interval": opt_item.get("evidence", {}).get("interval"),
                }
            )
    if (
        paired_opt_vs_control["diff"] is not None
        and paired_opt_vs_control["ci95"][1] is not None
        and paired_opt_vs_control["ci95"][1] < 0.0
        and paired_opt_vs_control["diff"] < -tol
    ):
        regressions.append(
            {
                "case_id": cid,
                "source": "paired_direct_eval",
                "candidate": opt_summary.get("winner"),
                "delta": paired_opt_vs_control["diff"],
                "interval": paired_opt_vs_control["ci95"],
            }
        )

    total_wall_s = round(
        control_run["wall_s"]
        + control_eval["direct_greedy"]["wall_s"]
        + control_eval["direct_sampled"]["wall_s"]
        + float(control_eval["online_planning"].get("wall_s", 0.0))
        + teacher_screen["teacher_wall_s"]
        + opt_run["wall_s"]
        + winner_eval["direct_greedy"]["wall_s"]
        + winner_eval["direct_sampled"]["wall_s"]
        + float(winner_eval["online_planning"].get("wall_s", 0.0)),
        4,
    )

    return {
        "case_id": cid,
        "role": role,
        "game": case["simulator"]["game"],
        "config": cfg_rel,
        "schema_hash": schema.get("hash"),
        "capabilities": sorted(caps),
        "fair_search_supported": fair_search_supported,
        "seating": case["seating"],
        "equal_budget_control": {
            "command": control_run["command"],
            "wall_s": control_run["wall_s"],
            "decision_summary": control_run["summary"],
            "policies": control_eval,
        },
        "teacher_screening": teacher_screen,
        "optimizer": {
            "command": opt_run["command"],
            "wall_s": opt_run["wall_s"],
            "strategies_requested": chosen_strategies,
            "decision_summary": opt_summary,
            "winner_policies": winner_eval,
        },
        "paired_winner_vs_equal_budget_control": paired_opt_vs_control,
        "regressions": regressions,
        "total_wall_s": total_wall_s,
    }


def run_baseline_retention_check(
    alphaarena_bin: str,
    case: dict[str, Any],
    harness_cfg: dict[str, Any],
    profile: str,
    work_dir: Path,
    *,
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    """Demonstrate that `./alphaarena optimize --minimum 0.99` retains the baseline (`winner == 'control'`)."""
    prof = harness_cfg["profiles"][profile]
    opt_cfg = harness_cfg["optimizer"]
    equal_overrides = _equal_budget_set_overrides(case, prof, profile)
    strategies = list(opt_cfg.get("retention_strategies", ["ppo"]))
    minimum = float(opt_cfg.get("retention_minimum", 0.99))

    run = run_optimize(
        alphaarena_bin,
        case,
        work_dir / "baseline_retention_check",
        budget_hours=float(prof["optimizer_budget_hours"]),
        updates=int(prof["optimizer_updates"]),
        games=int(prof["optimizer_games"]),
        replicas=int(prof["optimizer_replicas"]),
        strategies=strategies,
        minimum=minimum,
        sizes=str(prof.get("optimizer_sizes", "tiny")),
        set_overrides=equal_overrides,
        cwd=cwd,
    )
    summary = run["summary"]
    retained = summary.get("winner") == "control"
    return {
        "case_id": case["case_id"],
        "command": run["command"],
        "wall_s": run["wall_s"],
        "minimum_threshold": minimum,
        "strategies_tested": strategies,
        "winner": summary.get("winner"),
        "retained_baseline": retained,
        "passed": retained,
        "control_score": summary.get("control_score"),
        "options": summary.get("options", []),
        "cost": summary.get("cost", {}),
    }


def select_transfer_strategies(dev_results: dict[str, Any], default_strategies: list[str]) -> dict[str, Any]:
    """Freeze winning non-control strategy family from development games for held-out transfer."""
    counts: Counter[str] = Counter()
    per_dev: dict[str, str] = {}
    for cid, res in dev_results.items():
        opt_sum = res["optimizer"]["decision_summary"]
        winner = opt_sum.get("winner", "control")
        strat = opt_sum.get("winner_strategy") or "control"
        per_dev[cid] = f"{winner} ({strat})"
        if winner != "control" and strat and strat != "control":
            counts[strat] += 1
    if counts:
        top_strategy = counts.most_common(1)[0][0]
        frozen = [top_strategy]
        reason = f"selected most frequent winning development strategy '{top_strategy}' ({counts[top_strategy]} wins)"
    else:
        frozen = list(default_strategies)
        reason = "all development games retained control; transferring base candidate strategy set to verify held-out safety"
    return {
        "per_development_case": per_dev,
        "frozen_strategies": frozen,
        "reason": reason,
    }


def render_cross_game_markdown(report: dict[str, Any]) -> str:
    lines: list[str] = [
        f"# AlphaArena Cross-Game Validation Summary (`{report['profile']}` profile)",
        "",
        f"- **Harness version**: `{report['harness_version']}` (schema v{report['schema_version']})",
        f"- **Git revision**: `{report['git_revision']}`",
        f"- **Generated (UTC)**: `{report['generated_at']}`",
        f"- **CLI**: `{report['cli']}` (no model binaries committed)",
        f"- **Optimizer baseline retention (`--minimum {report['baseline_retention']['minimum_threshold']}`)**: "
        f"`{'PASS (retained control)' if report['baseline_retention']['passed'] else 'FAIL'}` on `{report['baseline_retention']['case_id']}`",
        "",
        "## Development & Held-Out Games: Equal-Budget PPO vs Optimizer (Direct vs Planning)",
        "",
        "| Case | Role | Control Replicas (mean ± std) | Teacher Screen Gate | Optimizer Winner | Direct Greedy | Direct Sampled | Online Planning (separate) | Paired Diff (Winner − Control) | Wall (s) |",
        "|---|---|---|---|---|---|---:|---:|---:|---:|",
    ]

    def fmt_opt_reps(opt_sum: dict[str, Any]) -> str:
        for o in opt_sum.get("options", []):
            if o.get("name") == "control":
                rv = o.get("replica_variability", {})
                if rv.get("mean") is not None:
                    return f"{rv['mean']:.3f} ± {rv['std']:.3f} (n={rv['n']})"
        return "—"

    def fmt_num(val: float | None) -> str:
        return f"{val:.3f}" if val is not None else "—"

    def fmt_plan(plan: dict[str, Any]) -> str:
        st = plan.get("status")
        if st != "ok":
            return f"`{st}`"
        val = plan.get("score") if plan.get("score") is not None else plan.get("win_rate")
        return f"{float(val):.3f} ({plan.get('planner', plan.get('method'))})" if val is not None else "`ok`"

    def fmt_paired(p: dict[str, Any]) -> str:
        if p.get("diff") is None:
            return "—"
        ci = p.get("ci95") or [None, None]
        if ci[0] is not None and ci[1] is not None:
            return f"{p['diff']:+.3f} [{ci[0]:+.3f}, {ci[1]:+.3f}]"
        return f"{p['diff']:+.3f}"

    for cid, g in list(report["development"].items()) + list(report["held_out_transfer"]["results"].items()):
        ctrl_reps = fmt_opt_reps(g["equal_budget_control"]["decision_summary"])
        ts = g["teacher_screening"]
        gate = f"{'PASS' if ts['gate_passed'] else 'SKIP'} ({ts['paired']['diff']:+.3f})" if ts["paired"]["diff"] is not None else "SKIP"
        opt_sum = g["optimizer"]["decision_summary"]
        winner = opt_sum.get("winner", "—")
        wp = g["optimizer"]["winner_policies"]
        lines.append(
            f"| `{cid}` | {g['role']} | {ctrl_reps} | {gate} | `{winner}` | "
            f"{fmt_num(wp['direct_greedy'].get('score'))} | "
            f"{fmt_num(wp['direct_sampled'].get('score'))} | "
            f"{fmt_plan(wp['online_planning'])} | "
            f"{fmt_paired(g['paired_winner_vs_equal_budget_control'])} | "
            f"{g['total_wall_s']:.2f} |"
        )

    lines.extend(["", "## Transfer Protocol & Held-Out Game", ""])
    tr = report["held_out_transfer"]
    lines.append(f"- **Frozen transfer strategies**: `{', '.join(tr['transfer_selection']['frozen_strategies'])}`")
    lines.append(f"- **Selection rationale**: {tr['transfer_selection']['reason']}")
    lines.append(f"- **External optional cases (not required)**: `{', '.join(report['external_optional_cases'])}`")

    lines.extend(["", "## Per-Game Regressions", ""])
    all_regs = report["regressions"]
    if not all_regs:
        lines.append("- None detected across any development or held-out game.")
    else:
        for reg in all_regs:
            lines.append(f"- **`{reg['case_id']}`** ({reg['source']}): candidate `{reg.get('candidate')}` delta={reg.get('delta')} interval={reg.get('interval')}")

    lines.extend(["", "## Actual Costs & Assistance", ""])
    lines.append("| Case | Control Cost (s / peak MB) | Optimizer Cost (s / cpu s / peak MB) | Winner Assistance |")
    lines.append("|---|---:|---:|---|")
    for cid, g in list(report["development"].items()) + list(report["held_out_transfer"]["results"].items()):
        cc = g["equal_budget_control"]["decision_summary"].get("cost", {})
        oc = g["optimizer"]["decision_summary"].get("cost", {})
        wa = g["optimizer"]["decision_summary"].get("winner_assistance", {})
        assist_str = ", ".join(f"{k}={v}" for k, v in sorted(wa.items())) if wa else "none"
        lines.append(
            f"| `{cid}` | {cc.get('spent_s', 0):.2f}s / {cc.get('peak_mb', 0):.1f}MB | "
            f"{oc.get('spent_s', 0):.2f}s / {oc.get('cpu_s', 0):.2f}s / {oc.get('peak_mb', 0):.1f}MB | `{assist_str}` |"
        )

    lines.extend(["", "## Exact Reproduction Command", "", "```bash", report["reproduce_command"], "```", ""])
    return "\n".join(lines)


def build_command_plan(
    alphaarena_bin: str,
    suite_bundle: dict[str, Any],
    harness_cfg: dict[str, Any],
    profile: str,
    dev_ids: list[str],
    held_out_ids: list[str],
) -> dict[str, Any]:
    prof = harness_cfg["profiles"][profile]
    opt_cfg = harness_cfg["optimizer"]
    commands: list[dict[str, Any]] = []

    for role, ids in (("development", dev_ids), ("held_out_transfer", held_out_ids)):
        for cid in ids:
            case = suite_bundle["cases_by_id"][cid]
            cfg_rel = case["simulator"]["config"]
            eq_ov = _equal_budget_set_overrides(case, prof, profile)
            set_flags = " ".join(f"--set {x}" for x in eq_ov)
            commands.append(
                {
                    "case_id": cid,
                    "role": role,
                    "equal_budget_control": (
                        f"{alphaarena_bin} optimize {cfg_rel} --out runs/cross_game/{cid}/control "
                        f"--budget-hours {prof['optimizer_budget_hours']} --updates {prof['optimizer_updates']} "
                        f"--games {prof['optimizer_games']} --replicas {prof['optimizer_replicas']} "
                        f"--strategies none {set_flags}"
                    ),
                    "optimizer": (
                        f"{alphaarena_bin} optimize {cfg_rel} --out runs/cross_game/{cid}/optimize "
                        f"--budget-hours {prof['optimizer_budget_hours']} --updates {prof['optimizer_updates']} "
                        f"--games {prof['optimizer_games']} --replicas {prof['optimizer_replicas']} "
                        f"--strategies {','.join(opt_cfg['base_strategies'])} --sizes {prof['optimizer_sizes']} {set_flags}"
                    ),
                    "online_planning_eval": (
                        f"{alphaarena_bin} eval {cfg_rel} --player rollout:CHECKPOINT "
                        f"--seeds {prof['planning_eval_games']} --set hints.lookahead.enabled=false "
                        f"--set plan.worlds={prof.get('planning_worlds', 4)} "
                        f"--set plan.sim_steps={prof.get('planning_sim_steps', 24)} "
                        f"--set plan.depth={prof.get('planning_depth', 2)}"
                    ),
                }
            )

    ret_cid = opt_cfg["retention_check_case"]
    ret_case = suite_bundle["cases_by_id"][ret_cid]
    ret_ov = _equal_budget_set_overrides(ret_case, prof, profile)
    commands.append(
        {
            "case_id": ret_cid,
            "role": "baseline_retention_check",
            "command": (
                f"{alphaarena_bin} optimize {ret_case['simulator']['config']} --out runs/cross_game/retention "
                f"--budget-hours {prof['optimizer_budget_hours']} --updates {prof['optimizer_updates']} "
                f"--games {prof['optimizer_games']} --replicas {prof['optimizer_replicas']} "
                f"--strategies {','.join(opt_cfg['retention_strategies'])} --minimum {opt_cfg['retention_minimum']} "
                + " ".join(f"--set {x}" for x in ret_ov)
            ),
        }
    )
    return {"profile": profile, "cli": alphaarena_bin, "plan": commands}


def cmd_plan(args: argparse.Namespace) -> int:
    harness_cfg = load_toml(Path(args.config))
    suite_bundle = load_suite(REPO_ROOT / harness_cfg["suite_manifest"])
    dev_ids = [x.strip() for x in args.dev_cases.split(",") if x.strip()] if args.dev_cases else list(harness_cfg["development_cases"])
    held_ids = [x.strip() for x in args.held_out_cases.split(",") if x.strip()] if args.held_out_cases else list(harness_cfg["held_out_cases"])
    plan = build_command_plan(args.alphaarena, suite_bundle, harness_cfg, args.profile, dev_ids, held_ids)
    print(json.dumps(plan, indent=2))
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    harness_cfg = load_toml(Path(args.config))
    suite_bundle = load_suite(REPO_ROOT / harness_cfg["suite_manifest"])
    dev_ids = [x.strip() for x in args.dev_cases.split(",") if x.strip()] if args.dev_cases else list(harness_cfg["development_cases"])
    held_ids = [x.strip() for x in args.held_out_cases.split(",") if x.strip()] if args.held_out_cases else list(harness_cfg["held_out_cases"])

    probe = probe_subcommand(args.alphaarena, harness_cfg["optimizer"]["subcommand"])
    if not probe["available"]:
        print(
            f"ERROR: `{args.alphaarena} optimize --help` failed (rc={probe['returncode']}): {probe['stderr']}",
            file=sys.stderr,
        )
        return 1

    if args.strategies:
        harness_cfg["optimizer"]["base_strategies"] = [x.strip() for x in args.strategies.split(",") if x.strip()]
    with tempfile.TemporaryDirectory(prefix="aa-xgame-") as tmp:
        work_dir = Path(args.work_dir) if args.work_dir else Path(tmp)
        work_dir.mkdir(parents=True, exist_ok=True)

        dev_results: dict[str, Any] = {}
        for cid in dev_ids:
            dev_results[cid] = run_game_validation(
                args.alphaarena,
                suite_bundle["cases_by_id"][cid],
                harness_cfg,
                args.profile,
                work_dir,
                role="development",
            )

        # Baseline retention verification (`--minimum 0.99` -> winner == "control").
        ret_cid = harness_cfg["optimizer"]["retention_check_case"]
        retention = run_baseline_retention_check(
            args.alphaarena,
            suite_bundle["cases_by_id"][ret_cid],
            harness_cfg,
            args.profile,
            work_dir,
        )

        # Freeze strategies from development games and test transfer to held-out game(s).
        transfer_sel = select_transfer_strategies(dev_results, list(harness_cfg["optimizer"]["base_strategies"]))
        held_results: dict[str, Any] = {}
        for cid in held_ids:
            held_results[cid] = run_game_validation(
                args.alphaarena,
                suite_bundle["cases_by_id"][cid],
                harness_cfg,
                args.profile,
                work_dir,
                role="held_out_transfer",
                strategies_override=transfer_sel["frozen_strategies"],
            )

    all_regressions: list[dict[str, Any]] = []
    for res in list(dev_results.values()) + list(held_results.values()):
        all_regressions.extend(res["regressions"])

    repro_parts = ["python3", "benchmarks/cross_game.py", "run", "--profile", args.profile]
    if args.dev_cases:
        repro_parts.extend(["--dev-cases", args.dev_cases])
    if args.held_out_cases:
        repro_parts.extend(["--held-out-cases", args.held_out_cases])
    if args.out_json:
        repro_parts.extend(["--out-json", args.out_json])
    if args.out_md:
        repro_parts.extend(["--out-md", args.out_md])

    report = {
        "schema_version": harness_cfg["schema_version"],
        "harness_version": harness_cfg["harness_version"],
        "profile": args.profile,
        "cli": args.alphaarena,
        "git_revision": git_revision(),
        "generated_at": utc_now_iso(),
        "reproduce_command": " ".join(repro_parts),
        "development": dev_results,
        "baseline_retention": retention,
        "held_out_transfer": {
            "transfer_selection": transfer_sel,
            "results": held_results,
        },
        "external_optional_cases": list(harness_cfg.get("external_optional_cases", [])),
        "regressions": all_regressions,
        "passed": retention["passed"] and len(all_regressions) == 0,
    }

    md_text = render_cross_game_markdown(report)
    if args.out_json:
        p = Path(args.out_json)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    if args.out_md:
        p = Path(args.out_md)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(md_text, encoding="utf-8")

    if not args.quiet:
        print(md_text)
    if args.fail_on_regression and not report["passed"]:
        return 1
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="AlphaArena cross-game validation harness (Issue #25)")
    p.add_argument("--config", default="benchmarks/cross_game.toml", help="Cross-game config TOML")
    p.add_argument("--alphaarena", default="./alphaarena", help="Path to native Mojo ./alphaarena CLI")
    sub = p.add_subparsers(dest="cmd", required=True)

    pp = sub.add_parser("plan", help="Print exact cross-game commands without running training")
    pp.add_argument("--profile", choices=["quick", "full"], default="quick")
    pp.add_argument("--dev-cases", default=None)
    pp.add_argument("--held-out-cases", default=None)
    pp.set_defaults(func=cmd_plan)

    pr = sub.add_parser("run", help="Execute cross-game validation workflow")
    pr.add_argument("--profile", choices=["quick", "full"], default="quick")
    pr.add_argument("--dev-cases", default=None, help="Override comma-separated development case_ids")
    pr.add_argument("--held-out-cases", default=None, help="Override comma-separated held-out case_ids")
    pr.add_argument("--strategies", default=None, help="Override comma-separated optimizer strategies (e.g. size,ppo,search)")
    pr.add_argument("--work-dir", default=None, help="Scratch directory for temporary runs (default: temp dir)")
    pr.add_argument("--out-json", default=None, help="Write reproducible JSON summary")
    pr.add_argument("--out-md", default=None, help="Write reproducible Markdown summary")
    pr.add_argument("--fail-on-regression", action="store_true")
    pr.add_argument("--quiet", action="store_true")
    pr.set_defaults(func=cmd_run)

    return p


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
