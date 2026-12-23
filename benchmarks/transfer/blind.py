"""Freeze a native training prescription before connecting held-out adapters."""

import argparse
import math
from pathlib import Path

from benchmarks.audit import check
from optimizer.budget import Budget
from optimizer.recipes import flags, split_seeds
from optimizer.runner import BINARY
from optimizer.scheduler import simulator_digest
from optimizer.store import digest, identity, read, write


def freeze(root, games, steps, seconds, replicas, panel):
    if (
        not games
        or len(set(games)) != len(games)
        or min(steps, seconds, replicas, panel) < 1
        or not math.isfinite(seconds)
    ):
        raise ValueError("need distinct adapter IDs and positive allocations")
    root.mkdir(parents=True)
    # No adapter config or evaluation result is opened during registration.
    plan = {
        "games": games,
        "steps": steps,
        "seconds_per_game": seconds,
        "replicas": replicas,
        "panel": panel,
        "binary": digest(BINARY),
        "source": digest(__file__),
        "training_seed": 1001,
        "overrides": {
            "model.d_model": 32,
            "model.n_heads": 2,
            "model.n_layers": 1,
            "model.head_hidden": 64,
            "model.ff_mult": 2,
            "model.cat_dim": 4,
            "train.learner_threads": 2,
            "train.actor_threads": 1,
            "train.device": "cpu",
            "train.actor_device": "cpu",
            "train.n_actors": 1,
            "train.envs_per_actor": 16,
            "train.steps_per_update": min(512, steps),
            "train.minibatch": min(128, steps),
            "train.epochs": 2,
            "train.lr": 0.001,
            "train.total_updates": 0,
            "train.time_limit_minutes": 0,
            "train.total_env_steps": steps,
            "selfplay.current": 1.0,
            "selfplay.snapshot": 0.0,
            "selfplay.frozen": 0.0,
            "selfplay.reference": 0.0,
            "selfplay.random": 0.0,
            "selfplay.curriculum": [],
            "distill.data": [],
            "distill.weight": 0.0,
            "eval.background": False,
            "eval.device": "cpu",
            "hints.lookahead.enabled": False,
            "plan.diagnostic_true_deal": False,
            "history.enabled": False,
            "reward.shaping": [],
        },
    }
    write(root / "freeze.json", plan)
    return identity(plan)


def execute(root, key, adapters):
    plan = read(root / "freeze.json")
    if (
        key != identity(plan)
        or digest(BINARY) != plan["binary"]
        or digest(__file__) != plan["source"]
    ):
        raise ValueError("procedure changed since registration")
    if not adapters.keys() <= set(plan["games"]):
        raise ValueError("unregistered adapter")
    report = {"plan": key, "results": {}}
    # A single consumption including missing adapters and failed attempts.
    with (root / "consumed").open("x") as f:
        f.write(key)
    for index, name in enumerate(plan["games"]):
        out = root / f"adapter-{index}"
        budget = Budget(out, plan["seconds_per_game"])
        result = report["results"][name] = {
            "status": "missing",
            "replicas": [],
            "charged_s": 0,
        }
        config = adapters.get(name)
        if config and Path(config).is_file():
            result.update(config=config, config_hash=digest(config), status="failed")
            try:
                base = [str(BINARY), "schema", config, *flags(plan["overrides"])]
                budget.run(
                    "schema",
                    [
                        *base,
                        "--json",
                        str(out / "schema.json"),
                        "--resolved",
                        str(out / "resolved.json"),
                    ],
                )
                cfg = read(out / "resolved.json")
                result.update(
                    schema=read(out / "schema.json")["hash"],
                    simulator=simulator_digest(cfg),
                )
                seeds = split_seeds(cfg, plan["panel"])["confirmation"]
                write(out / "seeds.json", seeds)
                for i in range(plan["replicas"]):
                    record = {"seed": plan["training_seed"] + i, "status": "failed"}
                    result["replicas"].append(record)
                    folder = out / str(i)
                    try:
                        budget.run(
                            f"train-{i}",
                            [
                                str(BINARY),
                                "train",
                                *base[2:],
                                "--run-dir",
                                str(folder),
                                *flags(
                                    {
                                        "train.seed": record["seed"],
                                        "seeds.train_start": cfg["seeds"]["train_start"]
                                        + i * 10000000,
                                    }
                                ),
                            ],
                            timeout=budget.remaining / (plan["replicas"] - i) * 0.85,
                        )
                        summary = read(folder / "summary.json")
                        record.update(
                            steps=summary["env_steps"],
                            version=summary["version"],
                            totals=summary["totals"],
                        )
                        if any(
                            summary["totals"][k]
                            for k in ("errors", "truncated", "skipped")
                        ):
                            raise ValueError("invalid training games")
                        model = folder / "checkpoints/latest.aa"
                        budget.run(
                            f"eval-{i}",
                            [
                                str(BINARY),
                                "eval",
                                *base[2:],
                                "--player",
                                str(model),
                                "--seeds",
                                str(out / "seeds.json"),
                                "--record-actions",
                                "--json",
                                str(folder / "evaluation.json"),
                            ],
                        )
                        ev = read(folder / "evaluation.json")
                        check(ev)
                        if [g["seed"] for g in ev["games_detail"]] != seeds:
                            raise ValueError("panel changed")
                        record.update(
                            status="complete",
                            score=ev["score"],
                            assistance=ev["assistance"],
                            checkpoint=digest(model),
                        )
                    except (ValueError, RuntimeError, OSError) as error:
                        record["error"] = str(error)
                if all(r["status"] == "complete" for r in result["replicas"]):
                    result["status"] = "complete"
            except (ValueError, RuntimeError, OSError) as error:
                result.update(error=str(error))
        result["charged_s"] = budget.summary()["spent_s"]
        write(root / "report.json", report)
    return report


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode", choices=["freeze", "run"])
    p.add_argument("root", type=Path)
    p.add_argument("--games", nargs="+")
    p.add_argument("--seconds", type=float, default=600)
    p.add_argument("--steps", type=int, default=32768)
    p.add_argument("--replicas", type=int, default=3)
    p.add_argument("--panel", type=int, default=96)
    p.add_argument("--key")
    p.add_argument("--adapter", action="append", default=[])
    a = p.parse_args()
    if a.mode == "freeze":
        print(freeze(a.root, a.games, a.steps, a.seconds, a.replicas, a.panel))
    else:
        execute(a.root, a.key, dict(item.split("=", 1) for item in a.adapter))
        print(a.root / "report.json")


if __name__ == "__main__":
    main()
