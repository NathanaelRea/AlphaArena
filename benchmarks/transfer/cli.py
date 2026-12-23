#!/usr/bin/env python3
"""Cross-game transfer experiments and regression checks (docs/transfer.md).

  python3 benchmarks/transfer/cli.py status
  python3 benchmarks/transfer/cli.py plan --profile quick
  python3 benchmarks/transfer/cli.py run --profile quick --out-dir runs/transfer/quick
  python3 benchmarks/transfer/cli.py dev | freeze | transfer | report | compare ...

Exit codes: 0 success, 1 a regression or a missing required game (when asked to fail on it),
2 a protocol error such as an unfrozen recipe or a manifest edited after the freeze.
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
from pathlib import Path
from typing import Any

BENCH_DIR = Path(__file__).resolve().parent.parent
if str(BENCH_DIR) not in sys.path:
    sys.path.insert(0, str(BENCH_DIR))

from lib import format_cmd, git_revision, utc_now_iso  # noqa: E402

from transfer import contract, engine, probe, report  # noqa: E402
from transfer.contract import ContractError  # noqa: E402


def _csv(value: str | None) -> list[str]:
    return [v.strip() for v in (value or "").split(",") if v.strip()]


def _write_json(path: Path, data: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def _read_json(path: Path) -> Any:
    return json.loads(path.read_text(encoding="utf-8"))


def _setup(args: argparse.Namespace) -> tuple[dict[str, Any], str]:
    manifest = contract.load_manifest(Path(args.manifest) if args.manifest else None)
    if getattr(args, "profile", None) and args.profile not in manifest["profiles"]:
        raise ContractError(f"unknown profile {args.profile!r}; choose from {sorted(manifest['profiles'])}")
    return manifest, args.bin or manifest.get("cli", "./alphaarena")


def _select_games(manifest: dict[str, Any], splits: list[str], only: list[str]) -> list[str]:
    unknown = sorted(set(only) - set(manifest["games"]))
    if unknown:
        raise ContractError(f"unknown games: {unknown}")
    return [g for g in contract.games_in(manifest, splits) if not only or g in only]


def _probe(manifest: dict[str, Any], alphaarena_bin: str, games: list[str]) -> tuple[dict[str, Any], dict[str, Any]]:
    probes = probe.probe_all(alphaarena_bin, manifest, games)
    available = {g: p for g, p in probes.items() if p["available"]}
    unavailable = {g: p for g, p in probes.items() if not p["available"]}
    for gid, p in unavailable.items():
        kind = "optional" if p["optional"] else "required"
        print(f"UNAVAILABLE {gid} ({p['split']}, {kind}): {p['reason']}: {p['detail']}" + (f" [{p['hint']}]" if p["hint"] else ""), file=sys.stderr)
    return available, unavailable


def _context(args: argparse.Namespace, manifest: dict[str, Any], alphaarena_bin: str, out_dir: Path, stage: str) -> engine.Context:
    work = (out_dir / "work").resolve()
    recover = getattr(args, "recover", False)
    if args.keep_runs or recover:
        # Development and transfer can train the same recipe on the same game
        # with different seeds. Keep new writes separate from retained checkpoints.
        work.mkdir(parents=True, exist_ok=True)
        work = Path(tempfile.mkdtemp(prefix=stage + "-", dir=work))
    return engine.Context(alphaarena_bin=alphaarena_bin, manifest=manifest, profile=args.profile, work_dir=work, keep_runs=args.keep_runs or recover,
                          recovery_dir=out_dir.resolve() / "completed" / stage if recover else None)


# ---------------------------------------------------------------------------------------------
# Steps
# ---------------------------------------------------------------------------------------------
def do_dev(args: argparse.Namespace, manifest: dict[str, Any], alphaarena_bin: str, out_dir: Path) -> Path:
    """Run every candidate recipe on the development games, selection track only."""
    only = _csv(getattr(args, "games", None))
    if args.command == "dev":
        outside = sorted(g for g in only if g in manifest["games"] and manifest["games"][g]["split"] != "development")
        if outside:
            raise ContractError(f"`dev` runs development games only; {outside} are held-out or additional")
    games = _select_games(manifest, ["development"], only)
    if not games:
        raise ContractError("`dev` runs development games only; none of the requested games is one")
    recipes = _csv(getattr(args, "recipes", None)) or list(manifest["recipes"])
    unknown = sorted(set(recipes) - set(manifest["recipes"]))
    if unknown:
        raise ContractError(f"unknown recipes: {unknown}")
    if recipes[0] != next(iter(manifest["recipes"])):
        raise ContractError("the baseline recipe (first in the manifest) must be part of every development run")
    available, unavailable = _probe(manifest, alphaarena_bin, games)
    ctx = _context(args, manifest, alphaarena_bin, out_dir, "development")
    track = manifest.get("selection", {}).get("track", "zero_knowledge")
    seed_base = int(manifest.get("seeds", {}).get("selection_base", 1000))
    results: dict[str, Any] = {}
    for recipe in recipes:
        results[recipe] = {"games": {}}
        for gid, p in available.items():
            ctx.log(f"== development: recipe {recipe}, game {gid}")
            results[recipe]["games"][gid] = engine.run_game(ctx, gid, p, recipe, [track], seed_base)
    summary = {
        "kind": "development",
        "schema_version": 1,
        "generated_at": utc_now_iso(),
        "git_revision": git_revision(),
        "profile": args.profile,
        "selection_track": track,
        "games_run": sorted(available),
        "unavailable": {g: {k: p.get(k) for k in ("split", "optional", "reason", "detail", "hint")} for g, p in unavailable.items()},
        "recipes": results,
    }
    path = out_dir / "development.json"
    _write_json(path, summary)
    print(f"development summary: {path}")
    return path


def _previous_lock(lock_path: Path, force: bool) -> dict[str, Any] | None:
    """The lock a freeze would replace. Refuses one already used on held-out games unless forced."""
    if not lock_path.is_file():
        return None
    previous = contract.read_lock(lock_path)
    if previous.get("exposures") and not force:
        raise ContractError(
            f"{lock_path} has already been used on non-development games ({len(previous['exposures'])} run(s)). "
            "Choosing a recipe again after seeing them is no longer a transfer test; pass --force-refreeze to do it anyway "
            "(the new lock and every later report will say so)."
        )
    return previous


def do_freeze(args: argparse.Namespace, manifest: dict[str, Any], dev_path: Path, lock_path: Path) -> dict[str, Any]:
    previous = _previous_lock(lock_path, args.force_refreeze)
    lock = contract.build_lock(manifest, args.profile, _read_json(dev_path), dev_summary_path=dev_path, previous=previous)
    contract.write_lock(lock_path, lock)
    sel = lock["selection"]
    print(f"frozen recipe: {lock['recipe_name']} ({'baseline kept' if sel['kept_baseline'] else 'replaces ' + sel['baseline']}), contract {lock['contract_sha256'][:12]}, lock {lock_path}")
    for name, cand in sel["candidates"].items():
        delta = "n/a" if cand["mean_delta"] is None else f"{cand['mean_delta']:+.3f}"
        print(f"  candidate {name}: mean gain {delta}" + (f", rejected: {cand['rejected']}" if cand["rejected"] else ", accepted"))
    return lock


def do_transfer(args: argparse.Namespace, manifest: dict[str, Any], alphaarena_bin: str, out_dir: Path, lock_path: Path) -> tuple[dict[str, Any], Path]:
    lock = contract.read_lock(lock_path)
    contract.verify_lock(lock, manifest, args.profile)
    splits = _csv(getattr(args, "splits", None)) or list(contract.SPLITS)
    bad = sorted(set(splits) - set(contract.SPLITS))
    if bad:
        raise ContractError(f"unknown splits: {bad}")
    tracks = _csv(getattr(args, "tracks", None)) or list(manifest["tracks"])
    bad = sorted(set(tracks) - set(manifest["tracks"]))
    if bad:
        raise ContractError(f"unknown tracks: {bad}")
    games = _select_games(manifest, splits, _csv(getattr(args, "games", None)))
    available, unavailable = _probe(manifest, alphaarena_bin, games)
    ctx = _context(args, manifest, alphaarena_bin, out_dir, "transfer")
    seed_base = int(manifest.get("seeds", {}).get("transfer_base", 2000))
    # The lock is marked before the first held-out game runs, so an interrupted run still counts.
    contract.record_exposure(lock_path, lock, list(available))
    records: dict[str, Any] = {}
    for gid, p in available.items():
        ctx.log(f"== transfer: {p['split']} game {gid}, recipe {lock['recipe_name']}")
        records[gid] = engine.run_game(ctx, gid, p, lock["recipe_name"], tracks, seed_base)
    summary = report.build_summary(manifest, args.profile, lock, records, unavailable, tracks=tracks)
    json_path = Path(args.out_json) if getattr(args, "out_json", None) else out_dir / "transfer.json"
    md_path = Path(args.out_md) if getattr(args, "out_md", None) else out_dir / "transfer.md"
    _write_json(json_path, summary)
    md_path.parent.mkdir(parents=True, exist_ok=True)
    md_path.write_text(report.render_markdown(summary), encoding="utf-8")
    print(f"transfer summary: {json_path}\ntransfer report:  {md_path}")
    for w in summary["warnings"]:
        print(f"warning: {w}", file=sys.stderr)
    return summary, json_path


def _missing_required(summary: dict[str, Any]) -> list[str]:
    missing = [g for g, u in summary["unavailable"].items() if not u["optional"]]
    for gid, rec in summary["games"].items():
        if rec.get("status") != "ok" or any(
            cell.get("status") == "failed" or cell.get("violations")
            or cell.get("reliability", {}).get("failures")
            for cell in rec.get("tracks", {}).values()
        ):
            missing.append(gid)
    return sorted(missing)


# ---------------------------------------------------------------------------------------------
# Commands
# ---------------------------------------------------------------------------------------------
def cmd_status(args: argparse.Namespace) -> int:
    manifest, alphaarena_bin = _setup(args)
    probes = probe.probe_all(alphaarena_bin, manifest, list(manifest["games"]))
    for p in probes.values():
        p["tracks"] = {t: probe.track_availability(manifest, p, t) for t in manifest["tracks"]} if p["available"] else {}
    if args.json:
        print(json.dumps(probes, indent=2, sort_keys=True))
    else:
        for gid, p in probes.items():
            if p["available"]:
                tracks = ", ".join(t if a["available"] else f"{t} (no {'+'.join(a['missing_capabilities'])})" for t, a in p["tracks"].items())
                print(f"ok           {gid:<13} {p['split']:<12} players {p['players']['min']}-{p['players']['max']}  tracks: {tracks}")
            else:
                kind = "optional" if p["optional"] else "required"
                print(f"UNAVAILABLE  {gid:<13} {p['split']:<12} {kind}: {p['reason']}: {p['detail']}" + (f" [{p['hint']}]" if p["hint"] else ""))
    missing = [g for g, p in probes.items() if not p["available"] and not p["optional"]]
    return 1 if args.strict and missing else 0


def cmd_plan(args: argparse.Namespace) -> int:
    manifest, alphaarena_bin = _setup(args)
    prof = manifest["profiles"][args.profile]
    recipes = list(manifest["recipes"])
    target = f"{prof['env_steps']} env steps" if prof["env_steps"] else f"{prof['time_limit_minutes']} minutes"
    print(f"# profile {args.profile}: {prof['replicas']} replicas, {target} per arm, {prof['eval_games']} evaluation games")
    print(f"# 1. dev: recipes {recipes} on {contract.games_in(manifest, ['development'])}, track {manifest['selection']['track']}")
    print("# 2. freeze: keep the baseline recipe unless a candidate clears [selection]")
    print(f"# 3. transfer: the frozen recipe, tracks {list(manifest['tracks'])}, on every split")
    print("# Commands for one replica of one game (RUN is the work directory):")
    print("# HINT_GROUPS stands for the list discovered from the live schema at execution time.")
    for gid in manifest["games"]:
        recipe = engine.game_recipe(manifest["recipes"][recipes[0]], manifest["games"][gid].get("metric", "score"), ["HINT_GROUPS"])
        cfg = contract.game_config(manifest, gid)
        budget = engine.game_budget(manifest, args.profile, gid)
        seed = int(manifest["seeds"]["transfer_base"])
        teacher = manifest["tracks"].get("teacher", {})
        labels = engine.teacher_labels(prof, budget, teacher)
        print(f"\n## {gid} ({manifest['games'][gid]['split']})")
        steps = [
            engine.cmd_eval(alphaarena_bin, cfg, "random", games=budget["eval_games"], opponent=None, overrides=[engine.NO_LOOKAHEAD]),
            engine.cmd_eval(alphaarena_bin, cfg, "reference", games=budget["eval_games"], opponent=None, overrides=[engine.NO_LOOKAHEAD]),
            engine.cmd_train(alphaarena_bin, cfg, "RUN/zero_knowledge/r0", prof, recipe, seed=seed, env_steps=budget["env_steps"], time_limit_minutes=budget["time_limit_minutes"], curve_opponent=None),
            engine.cmd_eval(alphaarena_bin, cfg, "RUN/zero_knowledge/r0", games=budget["eval_games"], opponent=None, overrides=engine.direct_overrides(prof, recipe)),
        ]
        if "sampled" in manifest["tracks"]:
            steps.append(engine.cmd_eval(alphaarena_bin, cfg, "RUN/zero_knowledge/r0", games=budget["eval_games"], opponent=None,
                                         overrides=engine.direct_overrides(prof, recipe, sampled=True)))
        if "teacher" in manifest["tracks"]:
            steps += [
                engine.cmd_teacher_collect(alphaarena_bin, cfg, prof, recipe, teacher=teacher.get("teacher", "reference"), labels=labels, out="RUN/teacher/demonstrations.jsonl", report="RUN/teacher/collect.json"),
                engine.cmd_clone(alphaarena_bin, cfg, prof, recipe, data="RUN/teacher/demonstrations.jsonl", run_dir="RUN/teacher/clone0", seed=seed),
                engine.cmd_train(
                    alphaarena_bin, cfg, "RUN/teacher/r0", prof, recipe, seed=seed, env_steps=max(0, budget["env_steps"] - labels),
                    time_limit_minutes=budget["time_limit_minutes"], curve_opponent=None, resume="RUN/teacher/clone0",
                    extra=['distill.data=["RUN/teacher/demonstrations.jsonl"]', f"distill.seed={seed}"] + list(teacher.get("distill_overrides", [])),
                ),
            ]
        if "search" in manifest["tracks"]:
            planner = manifest["tracks"]["search"].get("planner", "rollout")
            steps.append(engine.cmd_eval(alphaarena_bin, cfg, f"{planner}:RUN/zero_knowledge/r0", games=int(prof["plan_games"]), opponent=None, overrides=engine.plan_overrides(prof, recipe)))
        for argv in steps:
            print(format_cmd(argv))
    print("\n# Multiplayer games add `--opponent reference|random` to evaluations and `eval.opponents` to training.")
    return 0


def cmd_dev(args: argparse.Namespace) -> int:
    manifest, alphaarena_bin = _setup(args)
    do_dev(args, manifest, alphaarena_bin, Path(args.out_dir or f"runs/transfer/{args.profile}"))
    return 0


def cmd_freeze(args: argparse.Namespace) -> int:
    manifest, _ = _setup(args)
    out_dir = Path(args.out_dir or f"runs/transfer/{args.profile}")
    do_freeze(args, manifest, Path(args.dev_summary or out_dir / "development.json"), Path(args.lock or out_dir / "recipe.lock.json"))
    return 0


def cmd_transfer(args: argparse.Namespace) -> int:
    manifest, alphaarena_bin = _setup(args)
    out_dir = Path(args.out_dir or f"runs/transfer/{args.profile}")
    summary, _ = do_transfer(args, manifest, alphaarena_bin, out_dir, Path(args.lock or out_dir / "recipe.lock.json"))
    return 1 if args.require_all and _missing_required(summary) else 0


def cmd_run(args: argparse.Namespace) -> int:
    manifest, alphaarena_bin = _setup(args)
    out_dir = Path(args.out_dir or f"runs/transfer/{args.profile}")
    lock_path = Path(args.lock or out_dir / "recipe.lock.json")
    if args.recover and lock_path.exists():
        if args.force_refreeze:
            raise ContractError("use a new directory for a new selection with --recover")
        # Once frozen, never repeat selection, even after an interruption.
        summary, _ = do_transfer(args, manifest, alphaarena_bin, out_dir, lock_path)
        return 1 if args.require_all and _missing_required(summary) else 0
    _previous_lock(lock_path, args.force_refreeze)  # fail before training, not after
    dev_path = do_dev(args, manifest, alphaarena_bin, out_dir)
    do_freeze(args, manifest, dev_path, lock_path)
    summary, _ = do_transfer(args, manifest, alphaarena_bin, out_dir, lock_path)
    return 1 if args.require_all and _missing_required(summary) else 0


def cmd_report(args: argparse.Namespace) -> int:
    text = report.render_markdown(_read_json(Path(args.summary)))
    if args.out_md:
        Path(args.out_md).write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)
    return 0


def cmd_compare(args: argparse.Namespace) -> int:
    result = report.compare_summaries(_read_json(Path(args.baseline)), _read_json(Path(args.candidate)))
    if args.out_json:
        _write_json(Path(args.out_json), result)
    print(json.dumps(result, indent=2, sort_keys=True) if args.json else report.render_comparison(result))
    if not result["comparable"]:
        return 2
    failed = bool(result["regressions"]) or (args.strict and bool(result["warnings"]))
    return 1 if args.fail_on_regression and failed else 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0], formatter_class=argparse.RawDescriptionHelpFormatter, epilog=__doc__)
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--manifest", help="experiment manifest (default benchmarks/transfer/manifest.toml)")
    common.add_argument("--bin", help="alphaarena launcher (default: the manifest's `cli`)")
    runner = argparse.ArgumentParser(add_help=False)
    runner.add_argument("--profile", default="quick")
    runner.add_argument("--out-dir", help="default runs/transfer/PROFILE")
    runner.add_argument("--lock", help="frozen recipe file (default OUT_DIR/recipe.lock.json)")
    runner.add_argument("--recover", action="store_true", help="retain and reuse completed training replicas in this output directory")
    runner.add_argument("--keep-runs", action="store_true", help="keep run directories and checkpoints under OUT_DIR/work")
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("status", parents=[common], help="which games and tracks can run here, and why the others cannot")
    p.add_argument("--json", action="store_true")
    p.add_argument("--strict", action="store_true", help="exit 1 when a non-optional game is unavailable")
    p.set_defaults(func=cmd_status)

    p = sub.add_parser("plan", parents=[common], help="print the commands a profile runs, without running them")
    p.add_argument("--profile", default="quick")
    p.set_defaults(func=cmd_plan)

    p = sub.add_parser("dev", parents=[common, runner], help="run the candidate recipes on the development games")
    p.add_argument("--games", help="comma-separated development games (default all)")
    p.add_argument("--recipes", help="comma-separated recipes, baseline first (default all)")
    p.set_defaults(func=cmd_dev)

    p = sub.add_parser("freeze", parents=[common, runner], help="select a recipe from a development summary and lock it")
    p.add_argument("--dev-summary", help="default OUT_DIR/development.json")
    p.add_argument("--force-refreeze", action="store_true", help="replace a lock that has already been used on held-out games")
    p.set_defaults(func=cmd_freeze)

    transfer_args = argparse.ArgumentParser(add_help=False)
    transfer_args.add_argument("--splits", help="comma-separated: development,held_out,additional (default all)")
    transfer_args.add_argument("--tracks", help="comma-separated: zero_knowledge,sampled,teacher,search (default all)")
    transfer_args.add_argument("--out-json", help="default OUT_DIR/transfer.json")
    transfer_args.add_argument("--out-md", help="default OUT_DIR/transfer.md")
    transfer_args.add_argument("--require-all", action="store_true", help="exit 1 when a non-optional game is unavailable or fails")

    p = sub.add_parser("transfer", parents=[common, runner, transfer_args], help="run the frozen recipe on every split")
    p.add_argument("--games", help="comma-separated games (default all in the chosen splits)")
    p.set_defaults(func=cmd_transfer)

    p = sub.add_parser("run", parents=[common, runner, transfer_args], help="dev, freeze and transfer in one go")
    p.add_argument("--games", help="comma-separated games; must include a development game (default all)")
    p.add_argument("--recipes", help="comma-separated recipes, baseline first (default all)")
    p.add_argument("--force-refreeze", action="store_true")
    p.set_defaults(func=cmd_run)

    p = sub.add_parser("report", help="render a transfer summary as Markdown")
    p.add_argument("summary")
    p.add_argument("--out-md")
    p.set_defaults(func=cmd_report)

    p = sub.add_parser("compare", help="per-game regression check of two transfer summaries")
    p.add_argument("baseline")
    p.add_argument("candidate")
    p.add_argument("--fail-on-regression", action="store_true", help="exit 1 on any regression")
    p.add_argument("--strict", action="store_true", help="with --fail-on-regression, warnings fail too")
    p.add_argument("--json", action="store_true")
    p.add_argument("--out-json")
    p.set_defaults(func=cmd_compare)
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        return int(args.func(args))
    except ContractError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
