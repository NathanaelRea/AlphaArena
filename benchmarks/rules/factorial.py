"""Estimate opening and scoring effects on first-seat score after retraining."""

import argparse
from pathlib import Path
from statistics import fmean

from optimizer.store import read, write
from optimizer.validation import opening_scores, paired

from . import index


def contrasts(standard, grounded, slow, both):
    tests = {
        "slow": (standard, slow),
        "grounded": (standard, grounded),
        "slow_given_grounded": (grounded, both),
        "grounded_given_slow": (slow, both),
        "joint": (standard, both),
    }

    def difference(a, b):
        return [
            [y - x for x, y in zip(row, other, strict=True)]
            for row, other in zip(a, b, strict=True)
        ]

    tests["interaction"] = (difference(standard, grounded), difference(slow, both))
    result = {}
    for key, (a, b) in tests.items():
        change = paired(a, b, 0, looks=len(tests))
        result[key] = {
            "delta": change["delta"],
            "interval": change["interval"] if change["standard_error"] else None,
        }
    return result


def load(root):
    plans = [read(root / opening / "plan.json") for opening in ("standard", "slow")]
    if any(
        plans[0][k] != plans[1][k]
        for k in plans[0]
        if k not in ("config", "config_hash")
    ):
        raise ValueError("different training or validation plans")
    spec = plans[0]
    if (
        spec["rule"] != "scoring"
        or spec["rules"] != ["standard", "grounded"]
        or spec["game"] != "skirmish"
    ):
        raise ValueError("unexpected scoring comparison")
    seeds = list(range(spec["start"], spec["start"] + spec["games"]))
    panels = []
    for opening in ("standard", "slow"):
        for arm, rule in enumerate(spec["rules"]):
            panel = []
            for seed in spec["seeds"]:
                folder = root / opening / str(seed) / str(arm)
                receipt = read(folder / "result.json")
                data = read(folder / f"evaluation-{arm}.json")
                rows = index(data, seeds, receipt["checkpoint"], "scoring", rule)
                values = [r["score"] for r in rows]
                if (
                    data["seed_split"] != "validation"
                    or data["schema_hash"] != spec["schema_hash"]
                    or receipt["seed"] != seed
                    or receipt["rule"] != rule
                    or receipt["version"] != data["version"]
                    or fmean(values) != receipt["seat_scores"][0]
                    or any(r["settings"]["opening"] != opening for r in rows)
                ):
                    raise ValueError("unmatched opening, checkpoint or scores")
                panel.append(opening_scores("skirmish", seeds, values))
            panels.append(panel)
    return panels


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("root", type=Path)
    root = p.parse_args().root
    write(root / "contrasts.json", contrasts(*load(root)))


if __name__ == "__main__":
    main()
