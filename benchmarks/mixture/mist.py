"""Evaluate Mist Run mixtures against each policy's exact opposing strategy."""

import argparse
import json
from pathlib import Path
from statistics import fmean

from games.commitment.audit import CONFIG, HITS, ROLES, measure, read_policy
from optimizer.discovery import SimulatorClient
from optimizer.runner import BINARY
from optimizer.store import read, write
from optimizer.validation import paired

from . import evaluate, plan


def oracle(policy):
    # Opponent sees the public policy distribution, never the actual sampled member.
    answers = []
    for role in ROLES:
        weights = [x * y for x, y in zip(policy[role], HITS, strict=True)]
        choose = min if role == "inspector" else max
        answers.append(choose(range(3), key=weights.__getitem__))
    return {
        "lane_against_seat": answers,
        "expectation": measure(policy)["versus_best_response"],
        "policy": policy,
    }


def optimal_replies(spec):
    policies = [read_policy(m["path"])[0] for m in spec["pool"]]
    mixture = {
        role: [
            fmean(column) for column in zip(*(p[role] for p in policies), strict=True)
        ]
        for role in ROLES
    }
    return {"final": oracle(policies[-1]), "mixture": oracle(mixture)}


def intervene(rows, replies):
    """A single move per role. Reuse the sampled policy action only on an identical frame."""
    scores = []
    with SimulatorClient([str(BINARY), "serve", CONFIG, "--stdio"]) as client:
        client.new(256)
        for i in range(0, len(rows), 128):
            batch = rows[i : i + 128]
            n = len(batch)
            ids = list(range(2 * n))
            seeds = [r["seed"] for r in batch]
            settings = {"first": "inspector"}
            client.reset_many(ids, seeds * 2, settings)
            forced = []
            for row in batch:
                if (
                    row["settings"] != settings
                    or row["steps"] != 2
                    or row["players"] != 2
                ):
                    raise ValueError("unexpected Mist Run settings")
                seat = row["seat"]
                actions = row["actions"].copy()
                actions[1 - seat] = replies[seat]
                forced.append(actions)
            for step in (0, 1):
                frames = client.encode_frames(ids)
                for j, row in enumerate(batch):
                    if (
                        frames[j].to_play != step
                        or frames[j].raw_bytes != frames[n + j].raw_bytes
                    ):
                        raise ValueError("opponent choice changed a policy input")
                outcomes = client.step_many(
                    ids, [r["actions"][step] for r in batch] + [a[step] for a in forced]
                )
                if any(x["status"] < 0 or x["done"] != bool(step) for x in outcomes):
                    raise ValueError("unexpected step result")
            for j, row in enumerate(batch):
                if row["scores"] != outcomes[j]["scores"][:2]:
                    raise ValueError("reference replay mismatch")
                scores.append(outcomes[n + j]["scores"][row["seat"]])
    return scores


def audit(root, out, seed, start, games, verify):
    if start % 2 or games % 2:
        raise ValueError("need an even start and an even panel")
    folder = out / f"current-{seed}"
    spec = plan(
        Path(CONFIG),
        root / f"current-{seed}",
        start,
        games,
        seed + 100000,
        0,
        "reference",
    )
    if spec["training_seed"] != seed:
        raise ValueError("incorrect training seed")
    replies = optimal_replies(spec)
    _, base, mixed = evaluate(spec, folder, verify)
    for name, rows in (("final", base), ("mixture", mixed)):
        result = replies[name]
        scores = intervene(rows, result["lane_against_seat"])
        result.update(
            scores=scores,
            observed=fmean(scores),
            by_seat=[fmean(scores[i::2]) for i in range(2)],
        )
    path = folder / "oracle.json"
    if verify:
        if read(path) != replies:
            raise ValueError("changed oracle")
    else:
        write(path, replies)
    return replies


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("root", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--seed", type=int, default=9100)
    p.add_argument("--replicas", type=int, default=16)
    p.add_argument("--start", type=int, default=20000)
    p.add_argument("--games", type=int, default=8192)
    p.add_argument("--verify", action="store_true")
    args = p.parse_args()
    if args.replicas < 2:
        p.error("need at least two runs")
    trials = []
    for seed in range(args.seed, args.seed + args.replicas):
        trials.append(
            audit(args.root, args.out, seed, args.start, args.games, args.verify)
        )
        print(f"Completed seed {seed}", flush=True)
    report = {}
    panels = []
    for name in ("final", "mixture"):
        report[name] = {
            key: fmean(t[name][key] for t in trials)
            for key in ("expectation", "observed")
        }
        # Adjacent seeds contain one trial of each role. Average the roles before inference.
        panels.append(
            [
                [
                    (a + b) / 2
                    for a, b in zip(
                        t[name]["scores"][::2], t[name]["scores"][1::2], strict=True
                    )
                ]
                for t in trials
            ]
        )
    report["paired"] = paired(panels[0], panels[1], 0)
    print(json.dumps(report, indent=2))
    path = args.out / "response.json"
    if args.verify:
        if read(path) != report:
            raise ValueError("response aggregate mismatch")
    else:
        write(path, report)


if __name__ == "__main__":
    main()
