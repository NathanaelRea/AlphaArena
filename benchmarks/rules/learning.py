"""Compare measured score and minimax losses across matched training seeds and layouts."""

import argparse
from pathlib import Path
from statistics import fmean

from optimizer.store import read, write
from optimizer.validation import opening_scores, paired

FIELDS = ("score", "lost", "gained")


def load(paths):
    reference = None
    results = {}
    for name, folders in paths.items():
        panels = []
        for folder in folders:
            rows = read(folder / "mistakes.json")
            keys = [(r["seed"], r["seat"], r["initial"]) for r in rows]
            if reference is None:
                reference = keys
            if keys != reference or any(
                r["seat"] != r["seed"] % 2
                or r["score"] != r["initial"] - r["lost"] + r["gained"]
                for r in rows
            ):
                raise ValueError("unmatched validation games or inconsistent score")
            seeds = [r["seed"] for r in rows]
            panels.append(
                {
                    k: opening_scores("skirmish", seeds, [r[k] for r in rows])
                    for k in FIELDS
                }
            )
        results[name] = {k: [panel[k] for panel in panels] for k in FIELDS}
    return results


def summarize(paths, comparisons):
    results = load(paths)
    means = {
        name: {key: fmean(map(fmean, panels)) for key, panels in data.items()}
        for name, data in results.items()
    }
    changes = []
    for before, after in comparisons:
        for key in ("score", "lost"):
            change = paired(
                results[before][key], results[after][key], 0, looks=2 * len(comparisons)
            )
            changes.append(
                {
                    "from": before,
                    "to": after,
                    "metric": key,
                    "delta": change["delta"],
                    "interval": change["interval"]
                    if change["standard_error"]
                    else None,
                }
            )
    return {"means": means, "changes": changes}


def pilot(root):
    stages = ("primary", "followup", "aggregate")
    comparisons = [(s + "-control", s + "-corrected") for s in stages]
    paths = {
        name: [root / str(seed) / name / "regret" for seed in range(9400, 9408)]
        for pair in comparisons
        for name in pair
    }
    comparisons.extend(
        [
            ("primary-corrected", "followup-corrected"),
            ("primary-corrected", "aggregate-corrected"),
        ]
    )
    return paths, comparisons


def replication(root):
    bots = ("greedy", "reply", "tactical")
    comparisons = [(f"primary-{bot}", f"aggregate-{bot}") for bot in bots]
    paths = {
        f"{arm}-{bot}": [root / str(seed) / arm / bot for seed in range(9500, 9516)]
        for arm in ("primary", "aggregate")
        for bot in bots
    }
    return paths, comparisons


def scaling(root):
    manifest = read(root / "report.json")
    sizes = manifest["sizes"]
    if len(manifest["seeds"]) < 2:
        raise ValueError("need multiple training seeds")
    return (
        {
            size: [root / size / str(seed) / "regret" for seed in manifest["seeds"]]
            for size in sizes
        },
        [(sizes[0], size) for size in sizes[1:]],
    )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("root", type=Path)
    modes = {"pilot": pilot, "replication": replication, "scaling": scaling}
    p.add_argument("--mode", choices=list(modes), default="pilot")
    a = p.parse_args()
    paths, comparisons = modes[a.mode](a.root)
    report = summarize(paths, comparisons)
    write(a.root / "comparison.json", report)
    for name, metrics in report["means"].items():
        print(name, *(round(metrics[k], 4) for k in FIELDS))
    for change in report["changes"]:
        print(
            change["from"],
            change["to"],
            change["metric"],
            round(change["delta"], 4),
            [round(v, 4) for v in change["interval"]] if change["interval"] else None,
        )


if __name__ == "__main__":
    main()
