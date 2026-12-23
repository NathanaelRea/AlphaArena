"""Break down Skirmish results by exposure to the standard opening dash."""

import argparse
from pathlib import Path
from statistics import fmean

from optimizer.discovery import SimulatorClient
from optimizer.runner import BINARY
from optimizer.store import read, write


def lanes(spec):
    if spec["game"] != "skirmish":
        raise ValueError("requires Relay Skirmish")
    exposed = {}
    with SimulatorClient([str(BINARY), "serve", spec["config"], "--stdio"]) as client:
        client.new(64)
        start, end = spec["start"], spec["start"] + spec["games"]
        for first in range(start, end, 64):
            seeds = list(range(first, min(first + 64, end)))
            ids = list(range(len(seeds)))
            client.reset_many(ids, seeds, {"opening": "standard"})
            for seed, frame in zip(seeds, client.encode_frames(ids), strict=True):
                # Moving pilot starts on the top row. Relay cells are 11 and 13.
                exposed[seed] = any(
                    kind == 1 and target in (11, 13)
                    for kind, target in zip(
                        frame.action_types, frame.action_slots, strict=True
                    )
                )
    return exposed


def breakdown(report):
    spec = report["plan"]
    exposed = lanes(spec)
    groups = []
    for side in (True, False):
        seeds = [seed for seed, is_open in exposed.items() if side == is_open]
        if not seeds:
            continue
        cells = []
        for cell in report["cells"]:
            scores = []
            for run in cell["runs"]:
                rows = read(run["raw"])["games_detail"]
                if [row["seed"] for row in rows] != list(exposed):
                    raise ValueError("mismatched seed panel")
                scores.append(
                    fmean(
                        row["scores"][0] for row in rows if exposed[row["seed"]] == side
                    )
                )
            cells.append(
                {
                    "trained": cell["trained"],
                    "played": cell["played"],
                    "scores": scores,
                    "mean": fmean(scores),
                }
            )
        groups.append({"exposed": side, "games": len(seeds), "cells": cells})
    return groups


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folder", type=Path)
    folder = p.parse_args().folder
    groups = breakdown(read(folder / "report.json"))
    write(folder / "lanes.json", groups)
    for group in groups:
        print(
            "Open lane" if group["exposed"] else "Other",
            group["games"],
            "games per run",
        )
        for cell in group["cells"]:
            print(cell["trained"], cell["played"], f"{cell['mean']:.2%}")


if __name__ == "__main__":
    main()
