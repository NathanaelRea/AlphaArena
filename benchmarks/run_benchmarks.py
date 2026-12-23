#!/usr/bin/env python3
"""AlphaArena versioned benchmark suite runner (Issue #7).

Commands:
  python3 benchmarks/run_benchmarks.py validate [--check-schema]
  python3 benchmarks/run_benchmarks.py run --profile quick|full [--cases toy,toy_mp,...] [--out-dir DIR]
  python3 benchmarks/run_benchmarks.py compare BASELINE.json CANDIDATE.json [--fail-on-regression]

Stores reproducible JSON and Markdown summaries without checking model binaries into git.
Separates greedy, sampled, and planning policies and reports per-game regressions separately.
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
from pathlib import Path
from typing import Any

# Allow invoking as `python3 benchmarks/run_benchmarks.py` from repo root or elsewhere.
THIS_DIR = Path(__file__).resolve().parent
if str(THIS_DIR) not in sys.path:
    sys.path.insert(0, str(THIS_DIR))

from lib import (  # noqa: E402
    REPO_ROOT,
    compare_benchmark_summaries,
    eval_planning_policy,
    eval_player,
    get_schema_info,
    git_revision,
    load_suite,
    train_ppo,
    utc_now_iso,
    validate_suite,
)


def _compact_eval_record(res: dict[str, Any], *, policy_kind: str, assistance: dict[str, Any]) -> dict[str, Any]:
    s = res["summary"]
    return {
        "status": "ok",
        "policy_kind": policy_kind,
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
        "seeds": s.get("seeds"),
        "seed_split": s.get("seed_split"),
        "settings": s.get("settings"),
        "assistance": assistance,
    }


def _opponents_for_case(case: dict[str, Any]) -> list[str | None]:
    opps = case.get("opponents", {}).get("list", [])
    return list(opps) if opps else [None]


def run_case_benchmark(
    alphaarena_bin: str,
    case: dict[str, Any],
    profile: str,
    work_dir: Path,
    *,
    include_trained: bool = True,
    device: str = "cpu",
    cwd: Path = REPO_ROOT,
) -> dict[str, Any]:
    cid = case["case_id"]
    if case["status"] == "external_placeholder":
        return {
            "case_id": cid,
            "case_version": case["case_version"],
            "status": "external_placeholder",
            "enabled": False,
            "simulator": case["simulator"],
            "rules": case["rules"],
            "seeds": case["seeds"],
            "notes": "External adapter placeholder (not required to run or pass core benchmark suite).",
        }

    budget = case["budgets"][profile]
    cfg_rel = case["simulator"]["config"]
    schema = get_schema_info(alphaarena_bin, cfg_rel, cwd=cwd)
    opponents = _opponents_for_case(case)
    eval_games = int(budget["eval_games"])
    eval_envs = int(budget["envs"])
    max_steps = int(budget["max_steps"])
    model_overrides = list(budget.get("model_overrides", []))
    extra_train_overrides = list(budget.get("extra_train_overrides", []))

    baselines_out: dict[str, Any] = {}
    for bname in ("random", "reference"):
        player = case["baselines"][bname]["player"]
        for opp in opponents:
            key = f"{bname}_vs_{opp}" if opp else bname
            res = eval_player(
                alphaarena_bin,
                case,
                player,
                games=eval_games,
                envs=eval_envs,
                max_steps=max_steps,
                opponent=opp,
                cwd=cwd,
            )
            baselines_out[key] = _compact_eval_record(
                res,
                policy_kind="baseline",
                assistance={"hints_enabled": False, "lookahead": False, "planning": False},
            )

    policies_out: dict[str, Any] = {}
    training_info: dict[str, Any] | None = None

    if include_trained:
        run_dir = work_dir / cid / "ppo"
        tr = train_ppo(
            alphaarena_bin,
            case,
            run_dir,
            updates=int(budget["train_updates"]),
            steps_per_update=int(budget["steps_per_update"]),
            minibatch=int(budget["minibatch"]),
            epochs=int(budget["epochs"]),
            n_actors=int(budget["n_actors"]),
            envs_per_actor=int(budget["envs_per_actor"]),
            train_seed=0,
            model_overrides=model_overrides,
            extra_overrides=extra_train_overrides,
            device=device,
            cwd=cwd,
        )
        # Never persist binary checkpoint paths as git artifacts; record reproducibility metadata only.
        training_info = {
            "command": tr["command"],
            "wall_s": tr["wall_s"],
            "version": tr["version"],
            "env_steps": tr["env_steps"],
            "games_total": tr["games_total"],
            "errors_total": tr["errors_total"],
            "skipped_total": tr["skipped_total"],
            "stop_reason": tr["stop_reason"],
            "model_overrides": model_overrides,
            "checkpoint_persisted_in_git": False,
        }
        ckpt = tr["checkpoint"]

        # 1) Direct greedy policy
        greedy_cfg = case["policies"]["greedy"]
        for opp in opponents:
            key = f"greedy_vs_{opp}" if opp else "greedy"
            res = eval_player(
                alphaarena_bin,
                case,
                ckpt,
                games=eval_games,
                envs=eval_envs,
                max_steps=max_steps,
                opponent=opp,
                cli_flags=list(greedy_cfg.get("cli_flags", [])),
                set_overrides=list(greedy_cfg.get("set_overrides", [])) + model_overrides,
                cwd=cwd,
            )
            policies_out[key] = _compact_eval_record(
                res,
                policy_kind="direct_greedy",
                assistance={"hints_enabled": False, "lookahead": False, "planning": False},
            )

        # 2) Direct sampled policy
        sampled_cfg = case["policies"]["sampled"]
        for opp in opponents:
            key = f"sampled_vs_{opp}" if opp else "sampled"
            res = eval_player(
                alphaarena_bin,
                case,
                ckpt,
                games=eval_games,
                envs=eval_envs,
                max_steps=max_steps,
                opponent=opp,
                cli_flags=list(sampled_cfg.get("cli_flags", [])),
                set_overrides=list(sampled_cfg.get("set_overrides", [])) + model_overrides,
                cwd=cwd,
            )
            policies_out[key] = _compact_eval_record(
                res,
                policy_kind="direct_sampled",
                assistance={"hints_enabled": False, "lookahead": False, "planning": False},
            )

        # 3) Separate fair online planning policy (`--player rollout:CHECKPOINT` where `sample_hidden` is available;
        # never exact-snapshot lookahead).
        plan_cfg = case["policies"]["planning"]
        plan_games = int(budget.get("planning_games", min(eval_games, 12)))
        plan_worlds = int(budget.get("planning_worlds", 4))
        plan_sim_steps = int(budget.get("planning_sim_steps", 24))
        plan_depth = int(budget.get("planning_depth", 2))
        if plan_cfg.get("enabled") and plan_games > 0:
            primary_opp = case.get("opponents", {}).get("primary") or None
            key = f"planning_vs_{primary_opp}" if primary_opp else "planning"
            plan_res = eval_planning_policy(
                alphaarena_bin,
                case,
                ckpt,
                schema,
                games=plan_games,
                worlds=plan_worlds,
                sim_steps=plan_sim_steps,
                depth=plan_depth,
                envs=min(eval_envs, plan_games),
                max_steps=max_steps,
                opponent=primary_opp,
                model_overrides=model_overrides,
                cwd=cwd,
            )
            # Drop raw per-seed score dict before writing committed summary JSON.
            plan_res.pop("seed_scores", None)
            policies_out[key] = plan_res

    return {
        "case_id": cid,
        "case_version": case["case_version"],
        "status": "active",
        "game": case["simulator"]["game"],
        "game_version": schema.get("game_version"),
        "config": cfg_rel,
        "schema_hash": schema.get("hash"),
        "rules": case["rules"],
        "settings_eval": case.get("settings", {}).get("eval", {}),
        "seeds": case["seeds"],
        "seating": case["seating"],
        "opponents": case["opponents"],
        "primary_metric": case["metrics"]["primary"],
        "regression_tolerance": case["metrics"]["regression_tolerance"],
        "budget": budget,
        "baselines": baselines_out,
        "training": training_info,
        "policies": policies_out,
    }


def render_benchmark_markdown(summary: dict[str, Any]) -> str:
    lines: list[str] = [
        f"# AlphaArena Benchmark Summary (`{summary['profile']}` profile)",
        "",
        f"- **Suite version**: `{summary['suite_version']}` (schema v{summary['schema_version']})",
        f"- **Git revision**: `{summary['git_revision']}`",
        f"- **Generated (UTC)**: `{summary['generated_at']}`",
        f"- **CLI**: `{summary['cli']}` (no model binaries committed)",
        "",
        "## Per-Game Results (Baselines vs Direct Policies vs Planning)",
        "",
        "| Case | Draw / Seats | Primary | Random | Reference | Direct Greedy | Direct Sampled | Planning (separate) | Errors |",
        "|---|---|---|---:|---:|---:|---:|---:|---:|",
    ]

    def fmt_score(entry: dict[str, Any] | None, metric: str) -> str:
        if not entry:
            return "—"
        if entry.get("status") != "ok":
            return f"`{entry.get('status')}`"
        val = entry.get(metric, entry.get("scalars", {}).get(metric))
        if val is None:
            val = entry.get("score")
        if val is None:
            return "—"
        return f"{float(val):.3f} (n={entry.get('games', '?')})"

    for cid, cdata in summary["cases"].items():
        if cdata.get("status") == "external_placeholder":
            lines.append(
                f"| `{cid}` | external placeholder | — | — | — | — | — | `external_placeholder` | 0 |"
            )
            continue
        metric = cdata["primary_metric"]
        opp = cdata["opponents"].get("primary") or ""
        sfx = f"_vs_{opp}" if opp else ""
        mode = (
            cdata["rules"].get("draw_mode")
            if cdata["rules"].get("draw_mode") not in (None, "none")
            else f"{cdata['seating']['eval_players']}p ({cdata['seating']['rotation']})"
        )
        baselines = cdata.get("baselines", {})
        pols = cdata.get("policies", {})
        total_err = sum(int(e.get("errors", 0)) for e in baselines.values()) + sum(
            int(e.get("errors", 0)) for e in pols.values() if e.get("status") == "ok"
        )
        plan_entry = pols.get(f"planning{sfx}") or pols.get("planning")
        lines.append(
            f"| `{cid}` | {mode} | `{metric}` | "
            f"{fmt_score(baselines.get(f'random{sfx}'), metric)} | "
            f"{fmt_score(baselines.get(f'reference{sfx}'), metric)} | "
            f"{fmt_score(pols.get(f'greedy{sfx}'), metric)} | "
            f"{fmt_score(pols.get(f'sampled{sfx}'), metric)} | "
            f"{fmt_score(plan_entry, metric)} | {total_err} |"
        )

    lines.extend(["", "## Seed Partitions & Per-Seat Rotations", ""])
    lines.append("| Case | Validation | Reserved Test | Train Start | Seating & Opponents | Schema Hash |")
    lines.append("|---|---|---|---|---|---|")
    for cid, cdata in summary["cases"].items():
        s = cdata["seeds"]
        val_rng = f"`{s['validation_start']}..{s['validation_start'] + s['validation_count'] - 1}`"
        test_rng = f"`{s['test_start']}..{s['test_start'] + s['test_count'] - 1}`"
        if cdata.get("status") == "external_placeholder":
            lines.append(f"| `{cid}` | {val_rng} | {test_rng} | `{s['train_start']}` | external adapter | — |")
            continue
        seat = cdata["seating"]
        opps = ", ".join(cdata["opponents"]["list"]) if cdata["opponents"]["list"] else "single-player"
        sh = (cdata.get("schema_hash") or "")[:12]
        lines.append(
            f"| `{cid}` | {val_rng} | {test_rng} | `{s['train_start']}` | "
            f"{seat['eval_players']}p `{seat['rotation']}` vs {opps} | `{sh}` |"
        )

    lines.extend(["", "## Multiplayer Per-Seat Breakdown (Reference Baseline)", ""])
    mp_found = False
    for cid, cdata in summary["cases"].items():
        if cdata.get("status") != "active" or cdata["seating"]["eval_players"] <= 1:
            continue
        mp_found = True
        opp = cdata["opponents"]["primary"]
        ref_entry = cdata["baselines"].get(f"reference_vs_{opp}", {})
        by_seat = ref_entry.get("by_seat") or {}
        seat_str = ", ".join(f"{k}: {v['score']:.3f} (n={v['games']})" for k, v in sorted(by_seat.items()))
        lines.append(f"- **`{cid}`** (vs `{opp}`, fair share {cdata['seating']['fair_share']:.3f}): {seat_str}")
    if not mp_found:
        lines.append("- None selected in this run.")

    lines.extend(["", "## Exact Reproduction Command", "", "```bash", summary["reproduce_command"], "```", ""])
    return "\n".join(lines)


def cmd_validate(args: argparse.Namespace) -> int:
    bundle = load_suite(Path(args.manifest) if args.manifest else None)
    errors = validate_suite(
        bundle,
        alphaarena_bin=args.alphaarena,
        check_live_schema=args.check_schema,
    )
    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1
    active = [c["case_id"] for c in bundle["cases"] if c["status"] == "active"]
    placeholders = [c["case_id"] for c in bundle["cases"] if c["status"] == "external_placeholder"]
    print(
        json.dumps(
            {
                "ok": True,
                "suite_version": bundle["manifest"]["suite_version"],
                "active_cases": active,
                "external_placeholders": placeholders,
                "checked_live_schema": bool(args.check_schema),
            },
            indent=2,
        )
    )
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    bundle = load_suite(Path(args.manifest) if args.manifest else None)
    errors = validate_suite(bundle, alphaarena_bin=args.alphaarena, check_live_schema=False)
    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1

    selected_ids = (
        [x.strip() for x in args.cases.split(",") if x.strip()]
        if args.cases
        else [c["case_id"] for c in bundle["cases"]]
    )
    for cid in selected_ids:
        if cid not in bundle["cases_by_id"]:
            print(f"ERROR: unknown benchmark case '{cid}'", file=sys.stderr)
            return 2

    out_json = Path(args.out_json) if args.out_json else None
    out_md = Path(args.out_md) if args.out_md else None

    with tempfile.TemporaryDirectory(prefix="aa-bench-") as tmp:
        work_dir = Path(args.work_dir) if args.work_dir else Path(tmp)
        work_dir.mkdir(parents=True, exist_ok=True)
        case_results: dict[str, Any] = {}
        for cid in selected_ids:
            case = bundle["cases_by_id"][cid]
            case_results[cid] = run_case_benchmark(
                args.alphaarena,
                case,
                args.profile,
                work_dir,
                include_trained=not args.baselines_only,
                device=args.device,
            )

    repro_parts = ["python3", "benchmarks/run_benchmarks.py", "run", "--profile", args.profile]
    if args.cases:
        repro_parts.extend(["--cases", args.cases])
    if args.baselines_only:
        repro_parts.append("--baselines-only")
    if out_json:
        repro_parts.extend(["--out-json", str(out_json)])
    if out_md:
        repro_parts.extend(["--out-md", str(out_md)])

    summary = {
        "schema_version": bundle["manifest"]["schema_version"],
        "suite_version": bundle["manifest"]["suite_version"],
        "profile": args.profile,
        "cli": args.alphaarena,
        "git_revision": git_revision(),
        "generated_at": utc_now_iso(),
        "baselines_only": bool(args.baselines_only),
        "reproduce_command": " ".join(repro_parts),
        "cases": case_results,
    }

    md_text = render_benchmark_markdown(summary)
    if out_json:
        out_json.parent.mkdir(parents=True, exist_ok=True)
        out_json.write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    if out_md:
        out_md.parent.mkdir(parents=True, exist_ok=True)
        out_md.write_text(md_text, encoding="utf-8")

    if not args.quiet:
        print(md_text)
    return 0


def cmd_compare(args: argparse.Namespace) -> int:
    baseline = json.loads(Path(args.baseline).read_text(encoding="utf-8"))
    candidate = json.loads(Path(args.candidate).read_text(encoding="utf-8"))
    report = compare_benchmark_summaries(baseline, candidate, default_tolerance=args.tolerance)
    if args.out_json:
        p = Path(args.out_json)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2, sort_keys=True))
    if args.fail_on_regression and not report["passed"]:
        return 1
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="AlphaArena versioned benchmark suite (Issue #7)")
    p.add_argument("--manifest", default=None, help="Path to suite.toml (default: benchmarks/suite.toml)")
    p.add_argument("--alphaarena", default="./alphaarena", help="Path to native Mojo ./alphaarena CLI")
    sub = p.add_subparsers(dest="cmd", required=True)

    pv = sub.add_parser("validate", help="Validate benchmark manifests, seed partitions, and schemas")
    pv.add_argument("--check-schema", action="store_true", help="Also verify live `./alphaarena schema` match")
    pv.set_defaults(func=cmd_validate)

    pr = sub.add_parser("run", help="Run quick CI or opt-in full benchmark suite")
    pr.add_argument("--profile", choices=["quick", "full"], default="quick")
    pr.add_argument("--cases", default=None, help="Comma-separated case_ids (default: all suite cases)")
    pr.add_argument("--baselines-only", action="store_true", help="Skip short training and evaluate random/reference only")
    pr.add_argument("--device", default="cpu", help="Training/eval device (default: cpu)")
    pr.add_argument("--work-dir", default=None, help="Scratch dir for temporary checkpoints (default: temp dir)")
    pr.add_argument("--out-json", default=None, help="Write reproducible summary JSON")
    pr.add_argument("--out-md", default=None, help="Write reproducible summary Markdown")
    pr.add_argument("--quiet", action="store_true")
    pr.set_defaults(func=cmd_run)

    pc = sub.add_parser("compare", help="Compare candidate vs baseline summary, reporting per-game regressions separately")
    pc.add_argument("baseline", help="Baseline summary JSON")
    pc.add_argument("candidate", help="Candidate summary JSON")
    pc.add_argument("--tolerance", type=float, default=0.03, help="Fallback score drop tolerance")
    pc.add_argument("--out-json", default=None, help="Write regression comparison JSON")
    pc.add_argument("--fail-on-regression", action="store_true", help="Exit 1 if any per-game regression is detected")
    pc.set_defaults(func=cmd_compare)

    return p


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
