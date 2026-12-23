"""Aggregate audited checkpoint mixtures across repeated training runs."""

import argparse
import json
from pathlib import Path
from statistics import fmean

from benchmarks.audit import check
from optimizer.store import digest, read
from optimizer.validation import opening_scores, paired

from . import draw, summary, validate


def panels(folder, spec):
    pool = spec["pool"]
    numbers = [draw(spec["draw_seed"], i, len(pool)) for i in range(spec["games"])]
    if spec["assignments"] != numbers:
        raise ValueError("wrong assignment")

    def load(name, slot, seeds):
        data = read(folder / name)
        check(data)
        return validate(data, spec, slot, seeds)

    seeds = list(range(spec["start"], spec["start"] + spec["games"]))
    base = load("final.json", -1, seeds)
    mixed = []
    for slot in sorted(set(numbers)):
        panel = [s for s, n in zip(seeds, numbers, strict=True) if n == slot]
        mixed.extend(load(f"member-{slot}.json", slot, panel))
    mixed.sort(key=lambda row: row["seed"])
    if summary(spec, base, mixed) != read(folder / "report.json"):
        raise ValueError("report differs from raw results")
    return base, mixed


def analyze(folders, looks):
    if len(folders) < 2:
        raise ValueError("need at least two independent training runs")
    seeds = []
    steps = []
    design = None
    arrays = [[], []]
    for folder in folders:
        spec = read(folder / "plan.json")
        if len(spec["pool"]) < 2:
            raise ValueError("expected at least two members")
        first = Path(spec["pool"][0]["path"]).parent.parent
        meta = read(first / "run.json")
        train = read(first / "summary.json")
        cfg = meta["config"]
        seed = cfg["train"].pop("seed")
        cfg["train"].pop("time_limit_minutes", None)
        if (
            seed != spec["training_seed"]
            or seed in seeds
            or meta["schema_hash"] != spec["schema_hash"]
            or train["version"] != spec["pool"][-1]["version"]
            or any(train["totals"][k] for k in ("errors", "skipped", "truncated"))
            or any(
                Path(m["path"]).parent.parent != first
                or digest(m["path"]) != m["sha256"]
                for m in spec["pool"]
            )
        ):
            raise ValueError(
                "expected distinct clean training runs and intact checkpoints"
            )
        seeds.append(seed)
        steps.append(train["env_steps"])
        # Different update counts are allowed when a step budget stops on an update boundary.
        offsets = [m["version"] for m in spec["pool"]]
        schedule = list(
            range(
                cfg["train"]["checkpoint_every"],
                train["version"],
                cfg["train"]["checkpoint_every"],
            )
        ) + [train["version"]]
        if schedule[-len(offsets) :] != offsets:
            raise ValueError("expected consecutive saved updates")
        scope = "all" if offsets == schedule else len(offsets)
        identity = (
            cfg,
            scope,
            *(
                spec[k]
                for k in (
                    "game",
                    "schema_hash",
                    "opponent",
                    "start",
                    "games",
                    "config_hash",
                    "engine",
                )
            ),
        )
        if design is not None and design != identity:
            raise ValueError("different training or evaluation designs")
        design = identity
        for matrix, rows in zip(arrays, panels(folder, spec), strict=True):
            matrix.append(
                opening_scores(
                    spec["game"], [r["seed"] for r in rows], [r["score"] for r in rows]
                )
            )
    if min(steps) <= 0 or max(steps) > 1.1 * min(steps):
        raise ValueError("training effort differs by more than ten percent")
    comparison = paired(*arrays, 0, looks=looks)
    if comparison["standard_error"] == 0:
        comparison["decision"] = "inconclusive"
    return {
        "training_seeds": seeds,
        "steps": steps,
        "final": list(map(fmean, arrays[0])),
        "mixture": list(map(fmean, arrays[1])),
        "comparison": comparison,
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folders", type=Path, nargs="+")
    p.add_argument("--looks", type=int, default=1)
    args = p.parse_args()
    try:
        print(json.dumps(analyze(args.folders, args.looks), indent=2))
    except (ValueError, TypeError, KeyError, OSError) as e:
        p.error(str(e))


if __name__ == "__main__":
    main()
