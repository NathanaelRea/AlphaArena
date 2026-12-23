"""Compare saved model sizes, learning rates or hint configurations on paired validation games at similar experience."""

import argparse
import json
from copy import deepcopy
from pathlib import Path
from statistics import fmean

from benchmarks.audit import check
from optimizer.store import checkpoint_info, read
from optimizer.validation import opening_scores, paired


def load(path):
    data = read(path)
    check(data)
    checkpoint = Path(data["checkpoint"])
    root = checkpoint.parent.parent
    info = checkpoint_info(checkpoint)
    run = read(root / "run.json")
    summary = read(root / "summary.json")
    if (
        data["player"] != "model"
        or data["seed_split"] != "validation"
        or not data["greedy"]
        or data["assistance"]["search"]["enabled"]
        or data["schema_hash"] != run["schema_hash"]
        or info["schema"] != run["schema_hash"]
        or info["game"] != data["game"]
        or info["version"] != data["version"]
        or info["model"] != run["config"]["model"]
        or not 0 < info["steps"] <= summary["env_steps"]
        or any(summary["totals"][k] for k in ("errors", "truncated", "skipped"))
    ):
        raise ValueError(f"expected a clean direct validation result for {path}")
    return data, run["config"], info["steps"]


def assistance(data, factor):
    settings = data["assistance"].copy()
    if factor in ("hints", "eval-hints"):
        settings.pop("hints")
    return settings


def compare(control, candidate, looks, factor="size"):
    if len(control) < 2 or len(candidate) != len(control):
        raise ValueError("need matching panels with at least two training seeds")
    anchor = control[0][0]
    fields = ("seed", "seat", "players", "settings", "opponent")
    expected = [tuple(r[k] for k in fields) for r in anchor["games_detail"]]
    seed_order = [r[0] for r in expected]
    recipe = None
    counts = []
    scores = []
    checkpoints = {}
    result = {}
    for name, trials in (("control", control), ("candidate", candidate)):
        steps = []
        panels = {}
        model = trials[0][1]["model"]
        parameters = trials[0][0]["parameters"]
        threads = trials[0][1]["train"]["learner_threads"]
        hints = trials[0][0]["assistance"].get("hints")
        lr = trials[0][1]["train"].get("lr")
        for data, cfg, cost in trials:
            config = deepcopy(cfg)
            shape = config["model"]
            train = config["train"]
            seed = train.pop("seed")
            if (
                shape != model
                or data["parameters"] != parameters
                or train["learner_threads"] != threads
                or train.get("lr") != lr
                or data["assistance"].get("hints") != hints
            ):
                raise ValueError("mixed models or thread counts within arm")
            if factor in ("hints", "eval-hints") and any(
                r["opponent"] not in ("random", "reference", "")
                for r in data["games_detail"]
            ):
                raise ValueError("hint changes would also affect a learned opponent")
            if factor == "size":
                train.pop("learner_threads")
                for key in ("d_model", "n_heads", "n_layers", "head_hidden"):
                    shape.pop(key)
            elif factor == "lr":
                train.pop("lr")
            elif factor == "eval-hints":
                if hints["lookahead"] or data["checkpoint"] != checkpoints.setdefault(
                    seed, data["checkpoint"]
                ):
                    raise ValueError(
                        "evaluation-only ablation needs the identical checkpoint"
                    )
            elif factor == "hints":
                if hints["lookahead"] or sorted(hints["disabled"]) != sorted(
                    config["hints"].pop("disable_groups")
                ):
                    raise ValueError("unexpected lookahead or disabled groups")
            else:
                raise ValueError("unknown comparison factor")
            for key in (
                "time_limit_minutes",
                "total_updates",
                "total_env_steps",
                "checkpoint_every",
            ):
                train.pop(key, None)
            # Different replicas may draw different training panels. Within a
            # pair, the initial training stream must match exactly.
            start = config["seeds"].pop("train_start")
            if recipe is None:
                recipe = config
            rows = data["games_detail"]
            if (
                config != recipe
                or seed in panels
                or assistance(data, factor) != assistance(anchor, factor)
                or any(
                    data[k] != anchor[k]
                    for k in ("game", "schema_hash", "ema", "temperature")
                )
                or [tuple(r[k] for k in fields) for r in rows] != expected
            ):
                raise ValueError("unmatched games, training recipe or inference")
            panels[seed] = (
                start,
                opening_scores(data["game"], seed_order, [r["score"] for r in rows]),
            )
            steps.append(cost)
        counts.extend(steps)
        scores.append(panels)
        means = [fmean(row) for _, row in panels.values()]
        result[name] = {
            "parameters": parameters,
            "hints": hints,
            "threads": threads,
            "learning_rate": lr,
            "steps": steps,
            "seeds": list(panels),
            "scores": means,
            "score": fmean(means),
        }
    if min(counts) <= 0 or max(counts) > 1.05 * min(counts):
        raise ValueError("training decisions differ by over 5%")
    a, b = scores
    if a.keys() != b.keys() or any(a[k][0] != b[k][0] for k in a):
        raise ValueError("unmatched training seeds or streams")
    change = paired([a[k][1] for k in a], [b[k][1] for k in a], 0, looks=looks)
    if change["standard_error"] == 0:
        change["decision"] = "inconclusive"
    return result | {"comparison": change, "games": len(expected)}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--control", type=Path, nargs="+", required=True)
    p.add_argument("--candidate", type=Path, nargs="+", required=True)
    p.add_argument("--looks", type=int, default=1)
    p.add_argument(
        "--factor", choices=["size", "hints", "eval-hints", "lr"], default="size"
    )
    args = p.parse_args()
    try:
        result = compare(
            list(map(load, args.control)),
            list(map(load, args.candidate)),
            args.looks,
            args.factor,
        )
    except (OSError, ValueError, TypeError, KeyError) as err:
        p.error(str(err))
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
