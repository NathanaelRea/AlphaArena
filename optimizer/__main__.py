"""Budgeted experiment entry point for the native AlphaArena launcher."""

import argparse
import fcntl
import json
import math
import signal
import sys
from pathlib import Path

from .recipes import SIZES, STRATEGIES
from .store import index, query


def duration(value):
    units = {"s": 1, "m": 60, "h": 3600}
    if not value or value[-1] not in units:
        raise argparse.ArgumentTypeError("supply a budget such as 300s, 5m or 1h")
    return float(value[:-1]) * units[value[-1]] / 3600


def arguments(argv, *, solve=False, playtest=False):
    p = argparse.ArgumentParser(prog="alphaarena playtest" if playtest else "alphaarena solve" if solve else "alphaarena optimize")
    p.add_argument("config", type=Path)
    p.add_argument("--out", type=Path, default=Path("runs/solve" if solve else "runs/optimize"))
    if playtest:
        p.set_defaults(out=Path("runs/playtest"), playtest=True)
        p.add_argument("--branches", type=int, default=8, help="paired counterfactual openings")
        p.add_argument("--rules", default="auto", help="auto, off, or a JSON list of setting patches")
        p.add_argument("--max-changes", type=int, default=6)
        p.add_argument("--adapt-updates", type=int, help="updates per independent retraining run")
        p.add_argument("--target-score", type=float, help="optional designer target in (0, 1]")
    if solve:
        p.add_argument("--mistakes", type=int, metavar="N",
                       help="inspect the first N audit games for likely mistakes in direct play")
        p.add_argument("--budget", dest="budget_hours", type=duration, required=True,
                       help="total job time including final audit, e.g. 5m or 1h")
    else:
        p.add_argument("--budget-hours", type=float, required=True)
    p.add_argument(
        "--objective",
        choices=["win-rate", "training-efficiency", "strongest", "single-pass"],
        default="win-rate",
    )
    p.add_argument("--inference-budget-ms", type=float)
    p.add_argument("--memory-mb", type=int)
    p.add_argument("--strategies", "--allowed-strategies", default=",".join(STRATEGIES))
    p.add_argument("--sizes", default="tiny", help="auto or comma-separated " + ",".join(SIZES))
    p.add_argument("--replicas", type=int, default=3, help="fresh confirmation training seeds")
    p.add_argument("--games", type=int, default=32, help="validation deals per split")
    p.add_argument("--minimum", type=float, default=0.01)
    p.add_argument("--finalists", type=int, default=2)
    p.add_argument("--reserve", type=float, default=0.4)
    p.add_argument("--grace", type=int, default=1, help="updates before first elimination")
    limit = p.add_mutually_exclusive_group()
    limit.add_argument("--updates", type=int, help="fixed target, otherwise estimate from the control")
    limit.add_argument("--steps", type=int)
    limit.add_argument("--seconds", type=float)
    p.add_argument("--checkpoint", type=Path)
    p.add_argument("--start", choices=["continue", "warm", "scratch"])
    p.add_argument("--teacher", action="append", help="teacher to screen (repeatable)")
    p.add_argument("--potential")
    p.add_argument("--potential-weight", type=float, default=0.005)
    p.add_argument("--history", type=Path)
    p.add_argument("--no-history", action="store_true")
    p.add_argument("--set", action="append", default=[])
    p.add_argument("--dry-run", action="store_true")
    p.add_argument("--resume", action="store_true")
    if solve:
        p.set_defaults(solve=True, sizes=None, objective="single-pass",
                       strategies="size,sampling,ppo,exploration,memory,teacher,selfplay")
    args = p.parse_args(argv)
    if solve and args.sizes is None:
        args.sizes = "auto" if "size" in args.strategies.split(",") and not args.checkpoint else "tiny"
    for edit in args.set:
        if edit.partition("=")[0].strip() in (
            "seeds",
            "seeds.test_start",
            "seeds.test_count",
            "seeds.train_start",
        ):
            p.error("reserved and training seed boundaries come from CONFIG")
    if playtest:
        if args.target_score and args.target_score > 1:
            p.error("--target-score cannot exceed 1")
        if args.rules not in ("auto", "off"):
            from .store import digest
            args.rule_digest = digest(args.rules)
    args.start = args.start or ("continue" if args.checkpoint else "scratch")
    for field, choices in (("strategies", STRATEGIES), ("sizes", SIZES)):
        values = list(dict.fromkeys(getattr(args, field).split(",")))
        if field == "strategies" and values == ["none"]:
            values = []
        if field == "sizes" and values == ["auto"]:
            if "size" not in args.strategies or args.checkpoint:
                p.error("--sizes auto requires the size strategy and scratch training")
        elif set(values) - set(choices):
            p.error(f"unknown {field}, choose from {', '.join(choices)}")
        setattr(args, field, values)
    if solve and args.mistakes and args.mistakes > args.games:
        p.error("--mistakes cannot exceed the audit panel size (--games)")
    if args.replicas < 2 or args.games < 2 or not 0 < args.reserve < 1 or args.minimum < 0:
        p.error("need >=2 replicas and games, 0 < reserve < 1 and minimum >= 0")
    for name, val in vars(args).items():
        if type(val) is float and not math.isfinite(val):
            p.error(f"invalid {name}")
        if type(val) in (float, int) and name not in ("potential_weight", "minimum") and val <= 0:
            p.error(f"{name} must be positive")
    args.automatic = not any((args.updates, args.steps, args.seconds))
    args.updates = args.updates or max(4, args.grace + 1)
    if args.grace > args.updates:
        p.error("--grace cannot exceed --updates")
    if args.resume and args.dry_run:
        p.error("dry runs are separate from resumable runs")
    return args


def main():
    if sys.argv[1:2] == ["history"]:
        p = argparse.ArgumentParser(prog="alphaarena optimize history")
        p.add_argument("root", type=Path)
        p.add_argument("--rebuild", action="store_true")
        for name in ("game", "schema", "assistance"):
            p.add_argument("--" + name)
        p.add_argument("--max-seconds", type=float)
        a = p.parse_args(sys.argv[2:])
        for row in query(index(a.root, a.rebuild), a.game, a.schema, a.max_seconds, a.assistance):
            print(json.dumps(row))
        return
    playtest = sys.argv[1:2] == ["playtest"]
    solve = playtest or sys.argv[1:2] == ["solve"]
    a = arguments(sys.argv[2:] if solve else sys.argv[1:], solve=solve, playtest=playtest)
    from .scheduler import optimize

    a.out = a.out.resolve()
    a.out.mkdir(exist_ok=True, parents=True)
    with (a.out / ".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        signal.signal(signal.SIGTERM, signal.default_int_handler)
        if playtest:
            from .playtest import playtest_game

            result = playtest_game(a)
        elif solve:
            from .solve import solve_game

            result = solve_game(a)
        else:
            result = optimize(a)
        print(json.dumps(result, indent=2))


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
    except (OSError, RuntimeError, ValueError) as error:
        verb = sys.argv[1] if sys.argv[1:2] in (["solve"], ["playtest"]) else "optimize"
        sys.exit(f"{verb}: {error}")
