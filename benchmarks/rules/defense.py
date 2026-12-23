"""Test whether standard Skirmish opening wins survive three optimal defenses."""

import argparse
import json
import tomllib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from statistics import fmean

from benchmarks.audit import check
from optimizer.runner import BINARY
from optimizer.store import digest, read, write
from optimizer.validation import paired

from .budget import ARMS, SEEDS, freeze
from .regret import evaluate

DEFENSES = ("optimal", "optimal_reply", "optimal_greedy")


def first_scores(rows, panel):
    if [(r["seed"], r["seat"]) for r in rows] != [
        (seed + seat, seat) for seed in panel for seat in (0, 1)
    ]:
        raise ValueError("unmatched layouts or seats")
    for r in rows:
        if (
            r["initial"] != 1 - r["seat"]
            or r["gained"] != 0
            or r["score"] not in (0.0, 0.5, 1.0)
            or r["score"] != r["initial"] - r["lost"]
            or (r["seat"] and r["score"])
        ):
            raise ValueError("expected standard opening values and perfect defense")
    return [r["score"] for r in rows if r["seat"] == 0]


def challenge(config, player, target, solver, held):
    """Verify both newly played and cached panels before computing the bound."""
    settings = tomllib.loads(config.read_text())["settings"]["eval"]
    if (
        settings != {"bot": target.name, "opening": "standard", "scoring": "standard"}
        or target.name not in DEFENSES
    ):
        raise ValueError("incorrect optimal defense")
    panel = read(held)
    if not (target / "report.json").exists():
        evaluate(config, player, target, solver, 0, 2 * len(panel), held)
    report = read(target / "report.json")
    recorded = read(target / "recorded.json")
    audit = check(recorded)
    rows = read(target / "mistakes.json")
    if (
        report["player"] != digest(player)
        or report["solver"] != digest(solver)
        or report["audit"]["initial_views"] != len(panel)
        or audit["score"] != report["overall"]["score"]
        or recorded["settings"] != settings
        or recorded["checkpoint"] != str(player)
        or recorded["seed_split"] != "validation"
        or not recorded["greedy"]
        or any(
            r["opponent"] != "reference"
            or r["settings"] != settings
            or (r["seed"], r["seat"], r["score"]) != (m["seed"], m["seat"], m["score"])
            for r, m in zip(recorded["games_detail"], rows, strict=True)
        )
    ):
        raise ValueError("inconsistent recorded defense or solver analysis")
    return first_scores(rows, panel)


def summarize(panels):
    # A different defense can be selected for each model and layout.
    # This gives an upper bound on the model's score against a best response.
    floors = {}
    means = {}
    for arm, data in panels.items():
        if set(data) != set(DEFENSES):
            raise ValueError("missing defense")
        floors[arm] = [
            list(map(min, zip(*seed, strict=True)))
            for seed in zip(*data.values(), strict=True)
        ]
        means[arm] = {
            k: fmean(map(fmean, v)) for k, v in (data | {"worst": floors[arm]}).items()
        }
    return {
        "first_seat": means,
        "worst_changes": {
            arm: paired(floors["duplicate"], rows, 0, looks=len(floors) - 1)
            for arm, rows in floors.items()
            if arm != "duplicate"
        },
    }


def experiment(config, root, out, solver, jobs):
    cfg = tomllib.loads(config.read_text())
    held = root / "held.json"
    if cfg["settings"]["eval"] != {
        "bot": "tactical",
        "opening": "standard",
        "scoring": "standard",
    }:
        raise ValueError("expected standard Skirmish budget configuration")
    freeze(
        out / "plan.json",
        {
            "config": digest(config),
            "library": digest(cfg["simulator"]["library"]),
            "solver": digest(solver),
            "binary": digest(BINARY),
            "holdout": digest(held),
            "arms": list(ARMS),
            "defenses": list(DEFENSES),
            "seeds": list(SEEDS),
        },
    )
    for name in DEFENSES:
        text = config.read_text().replace('bot = "tactical"', f'bot = "{name}"')
        if tomllib.loads(text)["settings"]["eval"]["bot"] != name:
            raise ValueError("cannot set defense in configuration")
        (out / f"{name}.toml").write_text(text)

    def one(task):
        seed, arm, name = task
        folder = root / str(seed) / arm
        player = folder / "checkpoints/latest.aa"
        receipt = read(folder / "verified.json")
        if receipt["seed"] != seed or digest(player) != receipt["model"]:
            raise ValueError("mismatched training receipt")
        target = out / str(seed) / arm / name
        return challenge(out / f"{name}.toml", player, target, solver, held)

    scores = {a: {d: [] for d in DEFENSES} for a in ARMS}
    tasks = [(s, a, d) for s in SEEDS for a in ARMS for d in DEFENSES]
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        for (_, arm, name), values in zip(tasks, pool.map(one, tasks), strict=True):
            scores[arm][name].append(values)
    result = summarize(scores)
    write(out / "comparison.json", result)
    print(json.dumps(result))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("config", type=Path)
    p.add_argument("budget", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument(
        "--solver", type=Path, default=Path("target/release/examples/regret")
    )
    p.add_argument("--jobs", type=int, default=1)
    args = p.parse_args()
    experiment(args.config, args.budget, args.out, args.solver, args.jobs)


if __name__ == "__main__":
    main()
