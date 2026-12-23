"""Measure exact best responses, deployment behavior and commitment-order invariance."""

import argparse
import json
import math
import subprocess
import sys
from pathlib import Path
from statistics import fmean
from tempfile import TemporaryDirectory

CONFIG = "configs/commitment.toml"
ROLES = ("inspector", "courier")
LANES = ("clear", "haze", "fog")
HITS = (1.0, 0.5, 0.25)
ARMS = ("current", "pool", "random")
GAMES = 4096


def read(path):
    return json.loads(path.read_text())


def measure(policy):
    """Role-balanced scores when opponent chooses a best response or plays uniformly."""
    payoffs = {}
    for role in ROLES:
        p = policy[role]
        if (
            len(p) != 3
            or not all(0 <= v <= 1 for v in p)
            or not math.isclose(sum(p), 1)
        ):
            raise ValueError("invalid policy")
        payoffs[role] = [a * b for a, b in zip(p, HITS, strict=True)]
    i, c = map(payoffs.__getitem__, ROLES)
    return {
        "policy": policy,
        "inspector_floor": min(i),
        "courier_floor": 1 - max(c),
        "versus_best_response": (1 + min(i) - max(c)) / 2,
        "versus_uniform": (1 + fmean(i) - fmean(c)) / 2,
        "exploitability": (max(c) - min(i)) / 2,
    }


def read_policy(checkpoint):
    # A role has one information set. Verify all seeds and both orderings agree.
    probabilities = {}
    greedy = {}
    for first in ROLES:
        with TemporaryDirectory() as folder:
            subprocess.run(
                [
                    "./alphaarena",
                    "report",
                    CONFIG,
                    "--checkpoint",
                    str(checkpoint),
                    "--games",
                    "16",
                    "--top",
                    "0",
                    "--set",
                    f"settings.eval.first={first}",
                    "--out",
                    folder,
                ],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            lines = (Path(folder) / "decisions.jsonl").read_text().splitlines()
        if len(lines) != 16:
            raise ValueError("incomplete probability probe")
        for line, seed in zip(lines, range(16), strict=True):
            row = json.loads(line)
            seat = seed % 2
            role = ROLES[ROLES.index(first) ^ seat]
            p = row["probabilities"]
            choice = row["action"]["index"]
            onehot = [float(i == choice) for i in range(3)]
            if (
                not row["finished"]
                or row["settings"] != {"first": first}
                or row["seat"] != seat
                or row["seed"] != seed
                or row["step"] != seat
                or [a["type"] for a in row["state"]["actions"]] != list(LANES)
                or row["state"]["entities"]["role"][0]["fields"]["inspector"]
                != (role == "inspector")
                or probabilities.setdefault(role, p) != p
                or greedy.setdefault(role, onehot) != onehot
                or p[choice] != max(p)
            ):
                raise ValueError(
                    f"unexpected or order-dependent policy at {checkpoint}"
                )
    return probabilities, greedy


def deployment(folder, checkpoint):
    traces = {}
    by_role = {}
    for first in ROLES:
        for seat in (0, 1):
            path = folder / f"{first}-{seat}.json"
            subprocess.run(
                [
                    "./alphaarena",
                    "eval",
                    CONFIG,
                    "--player",
                    str(checkpoint),
                    "--opponent",
                    "reference",
                    "--sample",
                    "--seat",
                    str(seat),
                    "--set",
                    f"settings.eval.first={first}",
                    "--record-actions",
                    "--seeds",
                    str(GAMES),
                    "--json",
                    str(path),
                ],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            ledger = json.loads(
                subprocess.check_output(
                    [
                        sys.executable,
                        "-m",
                        "benchmarks.audit",
                        str(path),
                        "--replay",
                        CONFIG,
                    ]
                )
            )
            data = read(path)
            if (
                ledger["reference_actions"] != GAMES
                or ledger["actions"] != 2 * GAMES
                or data["greedy"]
                or not data["ema"]
                or data["seed_split"] != "validation"
                or data["checkpoint"] != str(checkpoint)
            ):
                raise ValueError(f"unexpected inference in {path}")
            role = ROLES[ROLES.index(first) ^ seat]
            entries = []
            for seed, row in enumerate(data["games_detail"]):
                if (
                    row["settings"] != {"first": first}
                    or row["seat"] != seat
                    or row["seed"] != seed
                ):
                    raise ValueError("unmatched panel")
                entries.append(
                    (row["actions"][seat], row["actions"][1 - seat], row["score"])
                )
            if traces.setdefault(role, entries) != entries:
                raise ValueError(f"changed decisions after swapping order at {path}")
            by_role[role] = data["score"]
    return by_role


def analyze(root, arm, seed):
    folder = root / f"{arm}-{seed}"
    cfg = read(folder / "run.json")["config"]
    expected = {
        "current": (1.0, 0.0, 0.0),
        "pool": (0.25, 0.75, 0.0),
        "random": (0.0, 0.0, 1.0),
    }
    if (
        cfg["train"]["seed"] != seed
        or cfg["history"]["enabled"]
        or cfg["hints"]["lookahead"]["enabled"]
        or not cfg["eval"]["use_ema"]
        or cfg["eval"]["repeat_penalty"]
        or tuple(cfg["selfplay"][k] for k in ("current", "snapshot", "random"))
        != expected[arm]
    ):
        raise ValueError(f"incorrect run recipe {folder}")
    summary = read(folder / "summary.json")
    if (
        summary["version"] != 150
        or summary["stop_reason"] != "total_updates"
        or any(summary["totals"][k] for k in ("errors", "truncated", "skipped"))
    ):
        raise ValueError(f"bad training run {folder}")
    snapshots = []
    for update in range(10, 151, 10):
        checkpoint = folder / "checkpoints" / f"v{update:06d}.aa"
        policy, greedy = read_policy(checkpoint)
        snapshots.append(policy)
    mixture = {
        role: [fmean(col) for col in zip(*(p[role] for p in snapshots), strict=True)]
        for role in ROLES
    }
    return {
        "seed": seed,
        "steps": summary["env_steps"],
        "policy_steps": summary["totals"]["policy_steps"],
        "greedy": measure(greedy),
        "sampled": measure(policy),
        "mixture": measure(mixture),
        "versus_reference": deployment(folder, checkpoint),
        "snapshots": snapshots,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument(
        "--replication",
        action="store_true",
        help="repeat current self-play on seeds 9100–9115",
    )
    args = parser.parse_args()
    root = args.folder
    seeds = range(9100, 9116) if args.replication else range(9000, 9008)
    runs = {}
    for arm in ("current",) if args.replication else ARMS:
        rows = [analyze(root, arm, seed) for seed in seeds]
        runs[arm] = rows
        print(
            arm,
            "mean env steps",
            fmean(r["steps"] for r in rows),
            "mean policy steps",
            fmean(r["policy_steps"] for r in rows),
            flush=True,
        )
        print(
            "reference",
            [fmean(r["versus_reference"][role] for r in rows) for role in ROLES],
        )
        for mode in ("greedy", "sampled", "mixture"):
            print(
                mode,
                {
                    k: round(fmean(r[mode][k] for r in rows), 5)
                    for k in (
                        "versus_uniform",
                        "versus_best_response",
                        "exploitability",
                    )
                },
                flush=True,
            )
        gain = [
            r["mixture"]["versus_best_response"] - r["sampled"]["versus_best_response"]
            for r in rows
        ]
        print(
            f"Mixture gain {fmean(gain):+.2%}, positive on {sum(g > 0 for g in gain)}/{len(gain)} seeds"
        )
    (root / "audit.json").write_text(json.dumps(runs, indent=2, allow_nan=False) + "\n")


if __name__ == "__main__":
    main()
