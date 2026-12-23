"""Compare mirror and independent Skirmish policies on all layouts, in both seat orders."""

import argparse
import json
import tomllib
from concurrent.futures import ThreadPoolExecutor
from itertools import product
from pathlib import Path
from statistics import fmean

from benchmarks.audit import replay
from benchmarks.league_history.native import Native
from optimizer.store import digest, read, write

from .budget import freeze
from .layouts import LAYOUTS
from .strata import describe, layout_keys


def summarize(matches, seeds, exact, keys):
    if set(matches) != set(product(seeds, repeat=2)) or len(set(seeds)) != len(seeds):
        raise ValueError("need all ordered pairs")
    result = {}
    for name, mirror in (("mirror", True), ("cross", False)):
        tables = [m for (a, b), m in matches.items() if (a == b) == mirror]
        if not tables or any(len(m["scores"]) != len(exact) for m in tables):
            raise ValueError("incomplete board schedule")
        per_board = list(map(fmean, zip(*(m["scores"] for m in tables), strict=True)))
        match = [
            v == w
            for m in tables
            for v, w in zip(m["scores"], exact.values(), strict=True)
        ]
        result[name] = {
            **describe(dict(zip(exact, per_board, strict=True)), keys),
            "games": len(match),
            "actions": sum(m["actions"] for m in tables),
            "draw": fmean(v == 0.5 for m in tables for v in m["scores"]),
            "matches_perfect_outcome": fmean(match),
            "mean_absolute_board_gap": fmean(abs(v - 0.5) for v in per_board),
            **{
                k: fmean(m[k] for m in tables) for k in ("capture", "limit", "knockout")
            },
        }
    result["review_lineups"] = [
        [a, b]
        for (a, b), m in matches.items()
        if m["scores"].count(1) * 100 >= 99 * len(exact)
    ]
    result["cross_by_seed"] = {
        str(a): fmean(
            (fmean(matches[a, b]["scores"]) + 1 - fmean(matches[b, a]["scores"])) / 2
            for b in seeds
            if b != a
        )
        for a in seeds
    }
    return result


def experiment(root, grid, out, jobs):
    plan = read(root / "plan.json")
    config = Path(plan["config"])
    cfg = tomllib.loads(config.read_text())
    if (
        plan["game"] != "skirmish"
        or plan["rule"] != "scoring"
        or digest(config) != plan["config_hash"]
        or digest(cfg["simulator"]["library"]) != plan["library_hash"]
    ):
        raise ValueError("need unchanged Skirmish scoring search")
    for i, rule in enumerate(plan["rules"]):
        tournament(root, grid, out / rule, jobs, plan, cfg, i)


def tournament(root, grid, folder, jobs, plan, cfg, i):
    config = Path(plan["config"])
    opening = cfg["settings"]["eval"]["opening"]
    seeds = plan["seeds"]
    rule = plan["rules"][i]
    receipts = {s: read(root / str(s) / str(i) / "receipt.json") for s in seeds}
    if any(
        r["seed"] != s or r["rule"] != rule or digest(r["checkpoint"]) != r["sha256"]
        for s, r in receipts.items()
    ):
        raise ValueError("changed model or training conditions")
    path = grid / f"{opening}-{rule}.jsonl"
    exact = {}
    with path.open() as f:
        for line in f:
            row = json.loads(line)
            if (
                row["settings"] != {"opening": opening, "scoring": rule}
                or row["deadline"] != 32
                or row["seed"] % 2
                or not 0
                <= row["seed"]
                < min(cfg["seeds"]["test_start"], cfg["seeds"]["train_start"])
            ):
                raise ValueError("unexpected solved layout")
            if row["seed"] in exact:
                raise ValueError("duplicate seed")
            exact[row["seed"]] = {"first": 1.0, "draw": 0.5, "second": 0.0}[
                row["result"]
            ]
    if len(exact) != LAYOUTS:
        raise ValueError("incomplete grid")
    freeze(
        folder / "plan.json",
        {
            "training": plan,
            "models": list(receipts.values()),
            "solver_results": digest(path),
            "binary": digest(Native().binary),
        },
    )
    layouts = folder / "layouts.json"
    freeze(layouts, list(exact))
    settings = cfg["settings"]["eval"] | {"scoring": rule}

    def one(pair):
        a, b = pair
        first, second = receipts[a]["checkpoint"], receipts[b]["checkpoint"]
        native = Native()
        output = folder / f"{a}-{b}.json"
        if not output.exists():
            partial = output.with_suffix(".partial")
            native.run(
                [
                    "eval",
                    str(config),
                    "--player",
                    first,
                    "--opponent",
                    second,
                    "--seat",
                    "0",
                    "--seeds",
                    str(LAYOUTS),
                    "--settings",
                    f"scoring={rule}",
                    "--set",
                    f"seeds.eval_file={layouts.resolve()}",
                    "--set",
                    "hints.lookahead.enabled=false",
                    "--record-actions",
                    "--json",
                    str(partial),
                ]
            )
            partial.replace(output)
        data = read(output)
        rows = data["games_detail"]
        if (
            data["schema_hash"] != plan["schema_hash"]
            or data["checkpoint"] != first
            or data["version"] != receipts[a]["version"]
            or data["seed_split"] != "validation"
            or not data["greedy"]
            or data["assistance"]["search"]["enabled"]
            or [r["seed"] for r in rows] != list(exact)
            or any(
                r["seat"] != 0 or r["opponent"] != second or r["settings"] != settings
                for r in rows
            )
        ):
            raise ValueError(f"unexpected lineup or boards in {output}")
        audit = replay(data, config, native.binary)
        if audit["initial_views"] != LAYOUTS:
            raise ValueError("repeated boards")
        print(opening, rule, a, b, audit["score"], flush=True)
        return {
            "actions": audit["actions"],
            "scores": [r["score"] for r in rows],
            **{
                k: fmean(r["scalars"][k] for r in rows)
                for k in ("capture", "limit", "knockout")
            },
        }

    tasks = list(product(seeds, repeat=2))
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        matches = dict(zip(tasks, pool.map(one, tasks), strict=True))
    write(
        folder / "comparison.json",
        summarize(matches, seeds, exact, layout_keys(config, list(exact))),
    )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("search", type=Path)
    p.add_argument("grid", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--jobs", type=int, default=1)
    a = p.parse_args()
    experiment(a.search, a.grid, a.out, a.jobs)


if __name__ == "__main__":
    main()
