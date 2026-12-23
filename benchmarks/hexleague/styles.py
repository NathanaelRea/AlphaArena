"""Compare the same measured players against ordinary and scarcity tables."""

import argparse
import json
from pathlib import Path
from statistics import fmean

from benchmarks.audit.compare import compare
from optimizer.store import read
from optimizer.validation import paired


def effect(pairs, seats, looks):
    controls, candidates = [], []
    players = set()
    for control, candidate in pairs:
        compare(control, candidate)
        key = control.get("checkpoint") or control["player"]
        if (
            control["game"] != "hextrade"
            or control["seed_split"] != "validation"
            or key in players
            or control["config"] != "configs/hextrade.toml"
            or Path(candidate["config"]).name != "scarcity.toml"
        ):
            raise ValueError("expected distinct players facing each style")
        players.add(key)
        rows = control["games_detail"]
        if [r["seed"] for r in rows] != list(range(72000, 73200)) or any(
            r["players"] != seats
            or r["seat"] != r["seed"] % seats
            or r["opponent"] != "reference"
            for r in rows
        ):
            raise ValueError("unexpected seat rotation or board panel")
        controls.append([r["score"] for r in rows])
        candidates.append([r["score"] for r in candidate["games_detail"]])
    result = paired(controls, candidates, 0, looks=looks)
    return {
        "ordinary": fmean(map(fmean, controls)),
        "scarcity": fmean(map(fmean, candidates)),
        "change": result["delta"],
        "interval": result["interval"] if result["standard_error"] else None,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    args = parser.parse_args()
    groups = {"R": [0], "A-C": [1, 2, 3], "D": [4]}
    report = {}
    try:
        for n in (3, 4):
            table = {}
            for name, indices in groups.items():
                pairs = []
                for idx in indices:
                    filename = f"{n}-{idx}.json"
                    pairs.append(
                        (
                            read(args.folder / "ordinary" / filename),
                            read(args.folder / filename),
                        )
                    )
                table[name] = effect(pairs, n, 2 * len(groups))
            report[n] = table
    except (OSError, KeyError, TypeError, ValueError) as err:
        parser.error(str(err))
    print(json.dumps(report, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
