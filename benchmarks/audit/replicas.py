"""Compare repeated training runs to a fixed reference on matched validation games."""

import argparse
import json
from pathlib import Path
from statistics import fmean

from optimizer.store import read
from optimizer.validation import opening_scores, paired

from . import check


def summarize(baseline, trials, looks=1):
    if len(trials) < 2 or baseline["player"] != "reference":
        raise ValueError("need one reference and at least two trained players")
    game = baseline["game"]
    check(baseline)
    rows = baseline["games_detail"]
    seeds = [r["seed"] for r in rows]
    anchor = opening_scores(game, seeds, [r["score"] for r in rows])
    players = []
    training = []
    steps = []
    mode = recipe = None
    for data, run, summary in trials:
        check(data)
        if (
            baseline["seed_split"] != "validation"
            or data["seed_split"] != "validation"
            or data["game"] != game
            or data["assistance"] != baseline["assistance"]
            or data["player"] != "model"
            or data["schema_hash"] != baseline["schema_hash"]
            or data["schema_hash"] != run["schema_hash"]
            or data["version"] != summary["version"]
            or any(summary["totals"][k] for k in ("errors", "skipped", "truncated"))
        ):
            raise ValueError(
                "expected clean final model evaluations on the reference validation game"
            )
        settings = (data["greedy"], data["ema"], data.get("temperature"))
        if mode is not None and settings != mode:
            raise ValueError("mixed inference modes")
        mode = settings
        cfg = run["config"].copy()
        cfg["train"] = cfg["train"].copy()
        seed = cfg["train"].pop("seed")
        cfg["train"].pop("time_limit_minutes", None)
        if seed in training or (recipe is not None and recipe != cfg):
            raise ValueError("expected distinct training seeds and the same recipe")
        recipe = cfg
        training.append(seed)
        steps.append(summary["env_steps"])
        if min(steps) <= 0 or max(steps) > 1.1 * min(steps):
            raise ValueError("training steps differ by over 10%")
        panel = data["games_detail"]
        for a, b in zip(rows, panel, strict=True):
            if any(
                a[k] != b[k]
                for k in ("seed", "seat", "players", "opponent", "settings")
            ):
                raise ValueError("unmatched games")
        players.append(opening_scores(game, seeds, [r["score"] for r in panel]))
    evidence = paired([anchor] * len(players), players, 0, looks=looks)
    if evidence["standard_error"] == 0:
        evidence["decision"] = "inconclusive"
    return {
        "game": game,
        "games": len(rows),
        "reference": fmean(anchor),
        "training_seeds": training,
        "training_steps": steps,
        "scores": list(map(fmean, players)),
        "mean": fmean(map(fmean, players)),
        "comparison": evidence,
    }


def trial(path):
    data = read(path)
    folder = Path(data["checkpoint"]).parent.parent
    return data, read(folder / "run.json"), read(folder / "summary.json")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("reference", type=Path)
    p.add_argument("players", type=Path, nargs="+")
    p.add_argument("--looks", type=int, default=1, help="number of planned comparisons")
    a = p.parse_args()
    try:
        result = summarize(read(a.reference), [trial(f) for f in a.players], a.looks)
    except (OSError, ValueError, KeyError, TypeError) as exc:
        p.error(str(exc))
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
