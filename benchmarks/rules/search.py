"""Train on each candidate rule with matching seeds and screen on playtest outcomes."""

import argparse
import json
import tomllib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from benchmarks.league_history.native import Native, NativeError
from optimizer.store import digest, read, write

from .adapt import evaluate_arm, train
from .selection import select, validate_limits


def design(args):
    cfg = tomllib.loads(args.config.read_text())
    seeds = cfg["seeds"]
    start = seeds["eval_start"] + args.offset
    schema = json.loads(Native().run(["schema", str(args.config), "--json", "-"]))
    size = 2 if schema["game"] in ("skirmish", "chess") else 1
    candidates = args.values
    if (
        len(candidates) < 2
        or len(set(candidates)) != len(candidates)
        or args.rule not in schema["settings"]
        or args.rule in ("bot", "players", "probe")
        or schema["settings"][args.rule]["kind"] != "cat"
        or not all(v.isidentifier() for v in candidates)
    ):
        raise ValueError("need distinct categorical rule values")
    if (
        args.players < 2
        or args.offset < 0
        or args.games < 2 * size
        or args.games % size
        or start % size
        or seeds.get("eval_file")
        or start + args.games
        > min(
            seeds["eval_start"] + seeds["eval_count"],
            seeds["test_start"],
            seeds["train_start"],
        )
        or args.replicas < 2
        or args.seed < 0
        or args.steps < 1
        or args.jobs < 1
    ):
        raise ValueError("invalid training budget or validation panel")
    sim = cfg["simulator"]
    if sim["kind"] != "capi":
        raise ValueError("use a local C ABI simulator for repeatable screening")
    return {
        "config": str(args.config),
        "config_hash": digest(args.config),
        "library_hash": digest(sim["library"]),
        "game": schema["game"],
        "schema_hash": schema["hash"],
        "block_size": size,
        "players": args.players,
        "rule": args.rule,
        "rules": candidates,
        "steps": args.steps,
        "start": start,
        "games": args.games,
        "seeds": list(range(args.seed, args.seed + args.replicas)),
        "limits": read(args.limits),
    }


def experiment(args):
    out = args.out
    spec = design(args)
    validate_limits(spec["limits"])
    plan = out / "plan.json"
    if plan.exists():
        if read(plan) != spec:
            raise ValueError("screen plan changed")
    elif out.exists():
        raise ValueError("output directory missing plan")
    else:
        write(plan, spec)

    def one(task):
        seed, arm = task
        folder = out / str(seed) / str(arm)
        receipt = train(Native(), folder, spec, seed, arm)
        stats, _ = evaluate_arm(folder, spec, receipt, arm)
        result = receipt | stats
        write(folder / "result.json", result)
        print(seed, receipt["rule"], receipt["steps"], stats["seat_scores"], flush=True)
        return result

    n = len(spec["rules"])
    tasks = [
        (seed, (i + shift) % n)
        for i, seed in enumerate(spec["seeds"])
        for shift in range(n)
    ]
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        runs = list(pool.map(one, tasks))
    result = select(spec, runs)
    write(out / "selection.json", result)
    print(json.dumps(result, indent=2))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--limits", type=Path, required=True)
    p.add_argument("--rule", required=True)
    p.add_argument("--values", nargs="+", required=True)
    p.add_argument("--players", type=int, default=2)
    p.add_argument("--jobs", type=int, default=1)
    p.add_argument("--replicas", type=int, default=4)
    p.add_argument("--seed", type=int, default=9100)
    p.add_argument("--steps", type=int, default=800000)
    p.add_argument("--offset", type=int, default=0)
    p.add_argument("--games", type=int, default=1024)
    args = p.parse_args()
    try:
        experiment(args)
    except (OSError, NativeError, ValueError, KeyError) as err:
        p.error(str(err))


if __name__ == "__main__":
    main()
