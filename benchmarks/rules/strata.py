"""Find first-seat imbalances concealed by the average across Skirmish maps."""

import argparse
import json
from collections import defaultdict
from pathlib import Path
from statistics import fmean

from optimizer.discovery import SimulatorClient
from optimizer.runner import BINARY
from optimizer.store import read, write

from .layouts import LAYOUTS


def layout_keys(config, seeds):
    with SimulatorClient([str(BINARY), "serve", str(config), "--stdio"]) as client:
        if client.schema()["game"] != "skirmish":
            raise ValueError("expected Skirmish")
        client.new(100)
        keys = {}
        for first in range(0, len(seeds), 100):
            batch = seeds[first : first + 100]
            ids = list(range(len(batch)))
            client.reset_many(
                ids, batch, {"opening": "standard", "scoring": "standard"}
            )
            for seed, f in zip(batch, client.encode_frames(ids), strict=True):
                # Pilot location is its second field. Cell field two is the wall bit.
                spawn = int(f.entity_fields[1][1])
                wall = f.entity_fields[2][2::6].index(1.0)
                if spawn not in range(5) or wall not in (5, 6, 8, 9):
                    raise ValueError("unexpected opening layout")
                keys[seed] = (spawn, wall)
    return keys


def describe(scores, keys):
    if scores.keys() != keys.keys():
        raise ValueError("unmatched seeds")
    groups = defaultdict(list)
    for seed, key in keys.items():
        value = scores[seed]
        if not 0 <= value <= 1:
            raise ValueError("invalid score")
        groups[key].append(value)
    rows = [
        {
            "spawn": spawn,
            "wall": wall,
            "count": len(values),
            "first_score": fmean(values),
        }
        for (spawn, wall), values in sorted(groups.items())
    ]
    return {
        "score": fmean(scores.values()),
        "groups": rows,
        "one_sided": sum(r["first_score"] in (0, 1) for r in rows),
        "mean_local_gap": fmean(abs(r["first_score"] - 0.5) for r in rows),
        "worst_gap": max(abs(r["first_score"] - 0.5) for r in rows),
    }


def exact(config, root):
    grid = read(root / "result.json")
    values = {"first": 1.0, "second": 0.0, "draw": 0.5}
    result = []
    keys = None
    for row in grid["rows"]:
        path = root / f"{row['opening']}-{row['scoring']}.jsonl"
        with path.open() as f:
            records = [json.loads(line) for line in f]
        if len(records) != LAYOUTS or any(
            r["deadline"] != 32
            or r["settings"] != {"opening": row["opening"], "scoring": row["scoring"]}
            for r in records
        ):
            raise ValueError("incomplete search or mixed settings")
        scores = {r["seed"]: values[r["result"]] for r in records}
        if keys is None:
            keys = layout_keys(config, list(scores))
        stats = describe(scores, keys)
        if (
            len(stats["groups"]) != 20
            or any(r["count"] != 120 for r in stats["groups"])
            or stats["score"] != row["score"]
        ):
            raise ValueError("incorrect enumeration or mean")
        result.append(row | stats)
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("grid", type=Path)
    a = p.parse_args()
    rows = exact(a.config, a.grid)
    write(a.grid / "strata.json", rows)
    for row in sorted(rows, key=lambda r: r["gap"])[:8]:
        print(
            row["opening"],
            row["scoring"],
            round(row["score"], 4),
            row["one_sided"],
            round(row["mean_local_gap"], 4),
        )


if __name__ == "__main__":
    main()
