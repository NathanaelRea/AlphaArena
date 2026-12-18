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


def arguments(argv):
    p = argparse.ArgumentParser(prog="alphaarena optimize")
    p.add_argument("config", type=Path)
    p.add_argument("--out", type=Path, default=Path("runs/optimize"))
    p.add_argument("--budget-hours", type=float, required=True)
    p.add_argument(
        "--objective",
        choices=["win-rate", "training-efficiency", "strongest", "single-pass"],
        default="win-rate",
    )
    p.add_argument("--inference-budget-ms", type=float)
    p.add_argument("--memory-mb", type=int)
    p.add_argument("--strategies", "--allowed-strategies", default=",".join(STRATEGIES))
    p.add_argument("--sizes", default="tiny", help="comma-separated tiny,small,medium,large,xl")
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
    args = p.parse_args(argv)
    for edit in args.set:
        if edit.partition("=")[0].strip() in (
            "seeds",
            "seeds.test_start",
            "seeds.test_count",
            "seeds.train_start",
        ):
            p.error("reserved and training seed boundaries come from CONFIG")
    args.start = args.start or ("continue" if args.checkpoint else "scratch")
    for field, choices in (("strategies", STRATEGIES), ("sizes", SIZES)):
        values = list(dict.fromkeys(getattr(args, field).split(",")))
        if field == "strategies" and values == ["none"]:
            values = []
        if set(values) - set(choices):
            p.error(f"unknown {field}, choose from {', '.join(choices)}")
        setattr(args, field, values)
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
    a = arguments(sys.argv[1:])
    from .scheduler import optimize

    a.out = a.out.resolve()
    a.out.mkdir(exist_ok=True, parents=True)
    with (a.out / ".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        signal.signal(signal.SIGTERM, signal.default_int_handler)
        result = optimize(a)
        print(json.dumps(result, indent=2))


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
    except (OSError, RuntimeError, ValueError) as error:
        sys.exit(f"optimize: {error}")
