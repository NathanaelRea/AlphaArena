"""Render the exact Skirmish experiment and optional round robins as one offline HTML file."""

import argparse
import json
from itertools import product
from pathlib import Path

from optimizer.discovery import SimulatorClient
from optimizer.runner import BINARY
from optimizer.store import digest, read

from .grid import OPENINGS, SCORING, summarize
from .layouts import LAYOUTS


def geometry(config, seeds):
    with SimulatorClient([str(BINARY), "serve", str(config), "--stdio"]) as client:
        if client.schema()["game"] != "skirmish":
            raise ValueError("expected Skirmish")
        client.new(100)
        layouts = []
        for first in range(0, len(seeds), 100):
            batch = seeds[first : first + 100]
            ids = list(range(len(batch)))
            client.reset_many(
                ids, batch, {"opening": "standard", "scoring": "standard"}
            )
            for seed, frame in zip(batch, client.encode_frames(ids), strict=True):
                cells = frame.entity_fields[2]
                spawn = int(frame.entity_fields[1][1])
                walls = [i for i, v in enumerate(cells[2::6]) if v]
                cover = [i for i, v in enumerate(cells[3::6]) if v]
                if (
                    len(walls) != 2
                    or sum(walls) != 24
                    or walls[0] not in (5, 6, 8, 9)
                    or len(cover) != 6
                    or cover != [24 - i for i in reversed(cover)]
                    or spawn not in range(5)
                ):
                    raise ValueError("unexpected layout geometry")
                layouts.append([seed, spawn, walls[0] - 5, *cover[:3]])
    if len({tuple(row[1:]) for row in layouts}) != LAYOUTS:
        raise ValueError("need every distinct board")
    return layouts


def build(config, panel, grid, league):
    report = read(grid / "result.json")
    seeds = read(panel)
    if (
        digest(panel) != report["plan"]["seeds"]
        or len(set(seeds)) != LAYOUTS
        or len(seeds) != LAYOUTS
    ):
        raise ValueError("different grid panel")
    exact = {}
    learned = {}
    for (opening, scoring), row in zip(
        product(OPENINGS, SCORING), report["rows"], strict=True
    ):
        path = grid / f"{opening}-{scoring}.jsonl"
        if row != summarize(path, {"opening": opening, "scoring": scoring}, seeds):
            raise ValueError("grid result changed")
        with path.open() as stream:
            exact[f"{opening}/{scoring}"] = "".join(
                {"first": "2", "draw": "1", "second": "0"}[json.loads(line)["result"]]
                for line in stream
            )
        if league and (league / opening / scoring / "comparison.json").exists():
            folder = league / opening / scoring
            if digest(path) != read(folder / "plan.json")["solver_results"]:
                raise ValueError("league used a different grid")
            stats = read(folder / "comparison.json")
            learned[f"{opening}/{scoring}"] = {
                key: [stats[key]["games"], stats[key]["score"], stats[key]["draw"]]
                for key in ("mirror", "cross")
            }
    return {"layouts": geometry(config, seeds), "exact": exact, "learned": learned}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("config", type=Path)
    parser.add_argument("panel", type=Path)
    parser.add_argument("grid", type=Path)
    parser.add_argument("--league", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    data = build(args.config, args.panel, args.grid, args.league)
    template = Path(__file__).with_suffix(".html").read_text()
    payload = json.dumps(data, separators=(",", ":"), allow_nan=False).replace(
        "<", "\\u003c"
    )
    args.out.write_text(template.replace("/*DATA*/", payload))


if __name__ == "__main__":
    main()
