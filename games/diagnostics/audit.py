"""Replay frozen diagnostic policies on disjoint validation seeds. See docs/results/diagnostic-audit.md."""

import argparse
import json
import subprocess
from pathlib import Path

START = 56576
COUNT = 512


def evaluate(run, task, length, window=None, flip=False, sample=False):
    cmd = [
        "./alphaarena",
        "eval",
        f"configs/diagnostic_{task}.toml",
        "--player",
        str(run),
        "--settings",
        f"length={length}",
        "--set",
        f"seeds.eval_start={START}",
        "--seeds",
        str(COUNT),
        "--quiet",
        "--json",
        "-",
    ]
    if window is not None:
        cmd.extend(["--set", f"history.length={window}"])
    if sample:
        cmd.append("--sample")
    if flip:
        cmd.extend(
            [
                "--set",
                "simulator.kind=pipe",
                "--set",
                'simulator.command=["target/debug/examples/flip_ack","--stdio"]',
            ]
        )
    result = json.loads(subprocess.check_output(cmd))
    rows = result["games_detail"]
    if (
        result["errors"]
        or result["seed_split"] != "validation"
        or sorted(row["seed"] for row in rows) != list(range(START, START + COUNT))
        or any(
            row["settings"] != {"length": length, "task": task} or row["error"]
            for row in rows
        )
    ):
        raise ValueError(f"invalid panel for {run}")
    return {row["seed"] for row in rows if row["win"]}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument(
        "controls",
        type=Path,
        help="directory containing diagnostic_TASK/zero_knowledge",
    )
    p.add_argument(
        "memory", type=Path, help="optimizer output directory for length ten"
    )
    args = p.parse_args()
    for task in ("delay", "chain", "recall"):
        models = [
            args.controls / f"diagnostic_{task}/zero_knowledge/r{i}" for i in range(3)
        ]
        print(
            task,
            "sampled",
            6,
            [len(evaluate(run, task, 6, sample=True)) for run in models],
        )
        for length in (6, 9, 10, 17, 18):
            wins = [evaluate(run, task, length) for run in models]
            print(task, length, [len(w) for w in wins], flush=True)
            if task == "recall" and length in (6, 10):
                flipped = [evaluate(run, task, length, flip=True) for run in models]
                print(
                    "inverted",
                    length,
                    [len(w) for w in flipped],
                    "decisions changed",
                    [len(a ^ b) for a, b in zip(wins, flipped)],
                    flush=True,
                )
    for name, window in [("control", 8), ("long-history", 16)]:
        models = [args.memory / f"confirm/{name}/{i}" for i in range(1, 4)]
        for length, k in [(10, window), (17, window), (18, window), (10, 24 - window)]:
            print(
                name,
                length,
                "window",
                k,
                [len(evaluate(run, "recall", length, k)) for run in models],
                flush=True,
            )


if __name__ == "__main__":
    main()
