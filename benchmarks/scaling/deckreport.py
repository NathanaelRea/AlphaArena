"""Descriptive results for every attempted Deckbuilder game, including capped runs."""

import argparse
import json
from pathlib import Path
from statistics import fmean

from benchmarks.audit import check
from optimizer.store import checkpoint_info, read
from optimizer.validation import paired

# Match the complete schedule. A failed training run cannot silently disappear.
SCREEN = (
    "full",
    "plain",
    "compact",
    "slow",
    "slowcompact",
    "exhaust",
    "recall",
    "both",
    "cap",
)
CONFIRM = ("full", "slow")
LIBRARIES = {
    "exhaust": "exhaust-sidestep",
    "both": "exhaust-sidestep-exhaust-recall",
    "recall": "exhaust-recall",
    "cap": "turn-cap",
}


def trial(root, arm, seed, level, start):
    name = f"{arm}-{seed}"
    path = root / name
    run = read(path / "run.json")
    summary = read(path / "summary.json")
    cfg = run["config"]
    data = read(root / f"{name}-{level}.json")
    stats = check(data, allow_cutoffs=True)
    replayed = read(root / f"{name}-{level}.checked")
    rows = data["games_detail"]
    info = checkpoint_info(path / "checkpoints/latest.aa")
    target = Path("target") / LIBRARIES.get(arm, "") / "release/libaa_deckbuilder.so"
    config = (
        target.parents[1] / "deckbuilder.toml"
        if arm in LIBRARIES
        else Path("configs/deckbuilder.toml")
    )
    width, depth = (48, 2) if "compact" in arm else (32, 1)
    groups = ["threat", "previews"] if arm == "plain" else []
    if (
        cfg["train"]["seed"] != seed
        or cfg["seeds"]["train_start"] != (seed - 2999) * 1000000
        or cfg["train"]["lr"] != (0.0003 if arm.startswith("slow") else 0.001)
        or cfg["model"]["d_model"] != width
        or cfg["model"]["n_layers"] != depth
        or cfg["hints"]["disable_groups"] != groups
        or cfg["simulator"]["library"] != str(target)
        or summary["stop_reason"] != "total_env_steps"
        or summary["totals"]["errors"]
        or summary["totals"]["skipped"]
        or not 2048000 <= summary["env_steps"] <= 2048000 * 1.05
        or info["version"] != summary["version"]
        or info["steps"] != summary["env_steps"]
        or info["schema"] != run["schema_hash"]
        or info["model"] != cfg["model"]
    ):
        raise ValueError(f"unmatched training run {path}")
    if (
        data["game"] != "deckbuilder"
        or data["config"] != str(config)
        or data["schema_hash"] != run["schema_hash"]
        or data["seed_split"] != "validation"
        or data["player"] != "model"
        or Path(data["checkpoint"]).resolve()
        != (path / "checkpoints/latest.aa").resolve()
        or data["version"] != info["version"]
        or not data["greedy"]
        or not data["ema"]
        or data["assistance"]["search"]["enabled"]
        or data["assistance"]["hints"]["disabled"] != groups
        or [r["seed"] for r in rows] != list(range(start, start + 1000))
        or any(r["settings"] != {"ascension": level} or r["players"] != 1 for r in rows)
        or any(stats[k] != replayed.get(k, []) for k in ("wins", "cutoffs", "games"))
        or any(len(r["actions"]) != r["steps"] for r in rows)
        or replayed["actions"] != sum(r["steps"] for r in rows)
    ):
        raise ValueError(f"unmatched evaluation or replay for {name} at level {level}")
    return {
        "seed": seed,
        "parameters": data["parameters"],
        "decisions": info["steps"],
        "training_truncations": summary["totals"]["truncated"],
        "games": stats["games"],
        "wins": stats["wins"],
        "cutoffs": stats["cutoffs"],
        "review": stats["review"],
        "actions": replayed["actions"],
    }, [int(r["win"]) for r in rows]


def panel(root, arms, seeds, level, start):
    report = {}
    scores = {}
    for arm in arms:
        runs, wins = zip(
            *(trial(root, arm, seed, level, start) for seed in seeds), strict=True
        )
        scores[arm] = list(wins)
        report[arm] = {
            "runs": runs,
            "mean": fmean(map(fmean, wins)),
            "cutoffs": sum(len(r["cutoffs"]) for r in runs),
            "training_truncations": sum(r["training_truncations"] for r in runs),
        }
    result = {"first_seed": start, "level": level, "arms": report}
    if arms == CONFIRM:
        # Intention to evaluate: a cutoff cannot earn a win. Do not promote a recipe.
        evidence = paired(scores["full"], scores["slow"], 0, looks=4)
        result["lower_rate_minus_original"] = {
            "change": evidence["delta"],
            "interval": evidence["interval"] if evidence["standard_error"] else None,
        }
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    args = parser.parse_args()
    try:
        report = {
            key: [panel(args.root, arms, seeds, level, start) for level in (0, 5)]
            for key, arms, seeds, start in (
                ("screen", SCREEN, range(3000, 3004), 85000),
                ("interim", CONFIRM, range(3004, 3012), 74000),
                ("confirmation", CONFIRM, range(3004, 3020), 74000),
            )
        }
    except (ValueError, KeyError, OSError, TypeError) as error:
        parser.error(str(error))
    print(json.dumps(report, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
