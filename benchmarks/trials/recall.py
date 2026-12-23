"""Replicate the upgraded Recall experiment on matched, independently trained agents."""

import argparse
import itertools
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from benchmarks.audit import check
from benchmarks.audit.branches import effects
from optimizer.budget import Budget
from optimizer.recipes import flags
from optimizer.runner import BINARY
from optimizer.store import checkpoint_info, digest, read, write
from optimizer.validation import paired

CONFIG = "configs/deckbuilder.toml"
RECIPE = {
    "train.device": "cpu",
    "train.actor_device": "cpu",
    "train.learner_threads": 2,
    "train.actor_threads": 1,
    "train.n_actors": 1,
    "train.envs_per_actor": 64,
    "train.steps_per_update": 4096,
    "train.minibatch": 1024,
    "train.lr": 0.001,
    "train.ema_decay": 0.95,
    "eval.background": False,
    "train.total_env_steps": 2048000,
    "train.time_limit_minutes": 25,
    "model.d_model": 32,
    "model.n_layers": 1,
    "model.n_heads": 2,
    "model.head_hidden": 64,
}


def train(root, seed, arm, options):
    folder = root / f"{seed}-{arm}"
    budget = Budget(folder, 1600)
    edits = options | {
        "train.seed": seed,
        "seeds.train_start": (seed - 3000 + 1) * 1000000,
        "settings.train.exhaust_recall": arm,
        "settings.eval.exhaust_recall": arm,
    }
    model = folder / "agent/checkpoints/latest.aa"
    ev = folder / "eval.json"
    row = {"seed": seed, "arm": arm, "status": "failed"}
    try:
        budget.run(
            "train",
            [
                str(BINARY),
                "train",
                CONFIG,
                "--run-dir",
                str(folder / "agent"),
                *flags(edits),
            ],
        )
        summary = read(folder / "agent/summary.json")
        row.update(
            sha256=digest(model), summary=summary, metadata=checkpoint_info(model)
        )
        if (
            any(summary["totals"][k] for k in ("errors", "skipped", "truncated"))
            or summary["env_steps"] < options["train.total_env_steps"]
        ):
            raise ValueError("training did not meet the experience target")
        budget.run(
            "eval",
            [
                str(BINARY),
                "eval",
                CONFIG,
                "--player",
                str(model),
                "--seeds",
                str(root / "seeds.json"),
                "--json",
                str(ev),
                "--record-actions",
                *flags(edits),
            ],
        )
        data = read(ev)
        stats = check(data, allow_cutoffs=True)
        if [r["seed"] for r in data["games_detail"]] != read(root / "seeds.json"):
            raise ValueError("panel mismatch")
        row.update(
            status="complete",
            stats=stats,
            scores=[r["score"] for r in data["games_detail"]],
        )
    except (ValueError, RuntimeError, OSError) as exc:
        row["error"] = str(exc)
    row["cost"] = budget.summary()
    write(folder / "result.json", row)
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--start", type=int, default=71000)
    parser.add_argument("--games", type=int, default=2000)
    parser.add_argument("--seeds", type=int, nargs="+", default=list(range(3043, 3049)))
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--steps", type=int, default=RECIPE["train.total_env_steps"])
    a = parser.parse_args()
    if min(a.games, a.jobs, a.steps) <= 0 or a.start < 0 or a.start + a.games > 90000:
        parser.error("use positive counts on a validation panel below the test range")
    if min(a.seeds) < 3000 or len(set(a.seeds)) != len(a.seeds) or len(a.seeds) < 2:
        parser.error("choose at least two distinct training seeds >= 3000")
    panel = list(range(a.start, a.start + a.games))
    root = a.out
    root.mkdir(parents=True)
    options = RECIPE | {"train.total_env_steps": a.steps}
    write(root / "seeds.json", panel)
    write(
        root / "frozen.json",
        {
            "seeds": a.seeds,
            "panel": panel,
            "options": options,
            "binary": digest(BINARY),
            "config": digest(CONFIG),
            "simulator": digest("target/release/libaa_deckbuilder.so"),
        },
    )
    with ThreadPoolExecutor(a.jobs) as pool:
        jobs = [
            pool.submit(train, root, s, arm, options)
            for s, arm in itertools.product(a.seeds, (0, 1))
        ]
        rows = [job.result() for job in jobs]
    result = {"runs": rows, "comparison": None, "effects": []}
    write(root / "result.json", result)
    if all(r["status"] == "complete" for r in rows):
        for seed in a.seeds:
            data = [read(root / f"{seed}-{arm}/eval.json") for arm in (0, 1)]
            for arm, report in enumerate(data):
                for row in report["games_detail"]:
                    if row["settings"].pop("exhaust_recall") != arm:
                        raise ValueError("rule assignment changed")
            result["effects"].append(effects(*data))
        arms = [[r["scores"] for r in rows if r["arm"] == a] for a in (0, 1)]
        result["comparison"] = paired(*arms, 0)
        write(root / "result.json", result)
    print(root / "result.json")


if __name__ == "__main__":
    main()
