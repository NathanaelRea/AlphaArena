"""Cross Skirmish scoring and opening rules on every layout under optimal play."""

import argparse
import json
import subprocess
from concurrent.futures import ThreadPoolExecutor
from itertools import product
from pathlib import Path

from optimizer.store import digest, read, write

from .layouts import LAYOUTS

OPENINGS = (
    "standard",
    "slow",
    "handicap",
    "guard",
    "both_delay",
    "relay_delay",
    "burst_delay",
)
SCORING = (
    "standard",
    "exposed",
    "grounded",
    "circuit",
    "fresh_brace",
    "contested",
    "channel",
    "arrival",
)


def summarize(path, settings, seeds):
    counts = {"first": 0, "second": 0, "draw": 0}
    expanded = 0
    with path.open() as stream:
        for seed, line in zip(seeds, stream, strict=True):
            row = json.loads(line)
            if (
                row["seed"] != seed
                or row["settings"] != settings
                or row["deadline"] != 32
                or row["result"] not in counts
            ):
                raise ValueError(f"incompatible exact results in {path}")
            counts[row["result"]] += 1
            expanded += row["expanded"]
    score = (counts["first"] + 0.5 * counts["draw"]) / len(seeds)
    return (
        settings
        | counts
        | {
            "score": score,
            "draw_rate": counts["draw"] / len(seeds),
            "gap": abs(score - 0.5),
            "expanded": expanded,
        }
    )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("seeds", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--solver", type=Path, default=Path("target/release/examples/exact"))
    p.add_argument("--jobs", type=int, default=1)
    p.add_argument("--max-draw", type=float, default=0.25)
    p.add_argument("--max-gap", type=float, default=0.05)
    args = p.parse_args()
    seeds = read(args.seeds)
    if (
        len(seeds) != LAYOUTS
        or len(set(seeds)) != LAYOUTS
        or any(type(s) is not int or not 0 <= s < 90000 for s in seeds)
        or not 0 <= args.max_draw <= 1
        or not 0 <= args.max_gap <= 0.5
        or args.jobs <= 0
    ):
        p.error("need 2,400 unique validation seeds and valid thresholds")
    plan = {
        "solver": digest(args.solver),
        "seeds": digest(args.seeds),
        "max_draw": args.max_draw,
        "max_gap": args.max_gap,
        "opening": list(OPENINGS),
        "scoring": list(SCORING),
    }
    manifest = args.out / "plan.json"
    if args.out.exists():
        if read(manifest) != plan:
            p.error("plan changed")
    else:
        write(manifest, plan)

    def one(pair):
        opening, scoring = pair
        settings = {"opening": opening, "scoring": scoring}
        target = args.out / f"{opening}-{scoring}.jsonl"
        if not target.exists():
            partial = target.with_suffix(".partial")
            with partial.open("w") as stream:
                subprocess.run(
                    [args.solver, json.dumps(settings), "32", args.seeds],
                    stdout=stream,
                    check=True,
                )
            summarize(partial, settings, seeds)
            partial.replace(target)
        result = summarize(target, settings, seeds)
        print(json.dumps(result), flush=True)
        return result

    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        rows = list(pool.map(one, product(OPENINGS, SCORING)))
    passing = [
        r for r in rows if r["draw_rate"] <= args.max_draw and r["gap"] <= args.max_gap
    ]
    write(
        args.out / "result.json",
        {
            "plan": plan,
            "rows": rows,
            "eligible": sorted(passing, key=lambda r: r["gap"]),
        },
    )


if __name__ == "__main__":
    main()
