"""Experiments in memory, shared representations and few-shot transfer on public views."""

import argparse
import copy
import json
import random
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path
from statistics import fmean

import numpy as np

from optimizer.discovery import (
    SimulatorClient,
    _canonical_schema_hash,
    _players_for_settings,
    _sample_settings,
    load_config,
)
from optimizer.recipes import split_seeds
from optimizer.runner import BINARY
from optimizer.scheduler import simulator_digest
from optimizer.store import digest, write
from optimizer.validation import opening_scores, paired

from .model import MODES, Memory, Policy, batch, encode
from .serving import evaluate_jobs


class Task:
    def __init__(self, path, stack):
        self.cfg = load_config(path)
        self.client = stack.enter_context(
            SimulatorClient.from_config(self.cfg, alphaarena_bin=BINARY)[0]
        )
        self.schema = self.client.schema()
        if "reference_bot" not in self.schema["capabilities"]:
            raise ValueError(f"{path} needs a public reference for imitation")
        self.client.new(1)
        self.name = self.schema["game"]
        self.start = self.cfg["seeds"]["train_start"]
        self.identity = {
            "game": self.name,
            "version": self.schema["game_version"],
            "schema": _canonical_schema_hash(self.schema),
            "config": digest(path),
            "simulator": simulator_digest(self.cfg),
        }
        self.cost = {"games": 0, "decisions": 0, "queries": 0, "seconds": 0.0}

    def play(
        self,
        seed,
        *,
        model=None,
        mem=None,
        style="reference",
        settings=None,
        training=False,
    ):
        cfg = self.cfg
        c = self.client
        start = time.monotonic()
        rng = random.Random(seed)
        environment = _sample_settings(
            cfg["settings"]["train" if training else "eval"], rng
        ) | (settings or {})
        players = _players_for_settings(self.schema, environment)
        hero = seed % players
        c.reset_many([0], [seed], environment)
        history = mem or Memory()
        episode = []
        previous = None
        brier = []
        for _ in range(cfg["eval"]["max_steps"]):
            frame = c.encode_frames([0])[0]
            if frame.to_play == hero:
                obs = encode(frame, self.schema, c.layout)
                if previous is not None and obs.revealed >= 0:
                    target = np.zeros_like(previous)
                    target[obs.revealed] = 1
                    brier.append(float(np.square(previous - target).sum()))
                if model is None:
                    self.cost["queries"] += 1
                    move = c.reference_actions([0])[0]
                else:
                    probabilities, previous = model.cached(
                        obs,
                        history,
                        (self.name, style, json.dumps(environment, sort_keys=True)),
                    )
                    move = int(probabilities.argmax())
                    if model.mode == "belief":
                        previous = history.counts / history.counts.sum()
                    elif model.mode != "prediction":
                        # The other modes have no trained prediction head.
                        previous = None
                episode.append((obs, move))
            elif style == "reference":
                move = c.reference_actions([0])[0]
            elif style == "random":
                move = rng.randrange(frame.n_actions)
            elif style == "passive":
                move = 0
            elif style == "aggressive":
                move = frame.n_actions - 1
            else:
                raise ValueError(style)
            self.cost["decisions"] += 1
            out = c.step_many([0], [move])[0]
            if out["status"]:
                raise ValueError(c.last_error(0))
            if out["done"]:
                self.cost["games"] += 1
                self.cost["seconds"] += time.monotonic() - start
                return episode, out["scores"][hero], brier
        raise ValueError(f"cutoff at {self.name} seed {seed}")

    def examples(self, n, settings=None, offset=0):
        episodes = []
        for i in range(n):
            ep, _, _ = self.play(
                self.start + offset + i, training=True, settings=settings
            )
            episodes.append(ep)
        if not any(episodes):
            raise ValueError("no teacher decisions")
        return episodes

    def panel(self, n):
        cfg = copy.deepcopy(self.cfg)
        cfg["seeds"].setdefault("eval_file", "")
        cfg["_config_path"] = cfg["_path"]
        return split_seeds(cfg, n)["confirmation"]

    def evaluate(self, model, seeds, *, adapt=False, style="reference", settings=None):
        scores = []
        errors = []
        mem = Memory()
        for seed in seeds:
            _, score, brier = self.play(
                seed,
                model=model,
                mem=mem if adapt else None,
                style=style,
                settings=settings,
            )
            scores.append(score)
            errors.extend(brier)
        return {
            "score": fmean(scores),
            "scores": scores,
            "brier": fmean(errors) if errors else None,
            "observed_bids": len(errors),
        }


def fit(model, data, args):
    start = time.monotonic()
    steps = model.fit(data, args.epochs, args.seed)
    elapsed = time.monotonic() - start
    return {
        "epochs": args.epochs,
        "updates": steps,
        "version": model.version,
        "labels": sum(map(len, data)),
        "seconds": elapsed,
    }


def memory(args, task):
    seeds = task.panel(args.games)
    if task.name != "auction":
        raise ValueError("the opponent study requires the auction's public bid history")
    data = []
    styles = ("passive", "aggressive", "reference", "random")
    for i in range(args.examples):
        obs, _, _ = task.play(task.start + i, style=styles[(i // 4) % 4], training=True)
        data.append(obs)
    report = {}
    for mode in MODES:
        model = Policy(mode, args.seed)
        training = fit(model, data, args)
        model.save(args.out / (mode + ".npz"))
        result = {}
        for style in styles:
            result[style] = {
                "within": task.evaluate(model, seeds, style=style),
                "repeated": task.evaluate(model, seeds, style=style, adapt=True),
            }
        report[mode] = {"training": training, "styles": result}
        if mode != "none":
            # Same demonstrations, grouped by the same opponent for up to four games.
            series = [
                [sample for game in data[i : i + 4] for sample in game]
                for i in range(0, len(data), 4)
            ]
            trained = Policy(mode, args.seed)
            cost = fit(trained, series, args)
            trained.save(args.out / (mode + "-series.npz"))
            report[mode]["trained_on_series"] = {
                "training": cost,
                "repeated": {
                    style: task.evaluate(trained, seeds, style=style, adapt=True)
                    for style in styles
                },
            }
        write(args.out / "memory.json", report)
    return report


def transfer(args, sources, target):
    if not sources or target.name in {t.name for t in sources}:
        raise ValueError("specify source families distinct from the target")
    data = []
    for task in sources:
        data.extend(task.examples(args.examples))
    model = Policy("none", args.seed)
    pretrain = fit(model, data, args)
    pretrain["collection"] = {s.name: s.cost.copy() for s in sources}
    model.save(args.out / "shared.npz")
    # Freeze pretraining before any target observations enter the learner.
    write(args.out / "pretraining.json", pretrain)
    panels = {task.name: task.panel(args.games) for task in [*sources, target]}

    def source_scores(net):
        return {s.name: s.evaluate(net, panels[s.name])["score"] for s in sources}

    before = source_scores(model)
    report = {
        "pretraining": pretrain,
        "before": before,
        "panels": panels,
        "adaptation": {},
    }
    examples = target.examples(args.shots)
    trials = [("unfamiliar", {}, examples)]
    if args.change:
        change = json.loads(args.change)
        if not isinstance(change, dict) or not change:
            raise ValueError("expected a nonempty rule patch")
        # Familiarize both initializations on the base rules before the rule shift.
        trials.append(
            ("rule_change", change, target.examples(args.shots, change, args.shots))
        )
    for name, settings, training in trials:
        arms = {}
        for label in ("fresh", "pretrained"):
            net = (
                Policy.load(args.out / "shared.npz")
                if label == "pretrained"
                else Policy("none", args.seed)
            )
            warmup = fit(net, examples, args) if name == "rule_change" else None
            initial = target.evaluate(net, panels[target.name], settings=settings)
            cost = fit(net, training, args)
            net.save(args.out / f"{name}-{label}.npz")
            final = target.evaluate(net, panels[target.name], settings=settings)
            arms[label] = {
                "zero_shot": initial,
                "warmup": warmup,
                "adaptation": cost,
                "final": final,
            }
            if label == "pretrained":
                after = source_scores(net)
                arms[label].update(
                    source_after=after,
                    forgetting={key: before[key] - v for key, v in after.items()},
                )
        delta = arms["pretrained"]["final"]["score"] - arms["fresh"]["final"]["score"]
        report["adaptation"][name] = {
            "arms": arms,
            "delta": delta,
            "negative_transfer": delta < 0,
        }
    return report


def replicate(args, sources, target):
    """Match demonstrations and panels, perturb only initialization and training order."""
    trials = []
    tasks = [*sources, target]
    for i in range(args.replicas):
        sub = copy.copy(args)
        sub.seed += i
        sub.out = args.out / f"seed-{sub.seed}"
        sub.out.mkdir()
        initial = [task.cost for task in tasks]
        for task in tasks:
            task.cost = {k: 0 for k in task.cost}
        result = transfer(sub, sources, target)
        result.update(seed=sub.seed, cost={task.name: task.cost for task in tasks})
        for task, old in zip(tasks, initial, strict=True):
            task.cost = {k: old[k] + v for k, v in task.cost.items()}
        write(sub.out / "results.json", result)
        trials.append(result)
    summary = {}
    panels = trials[0]["panels"]
    for condition in trials[0]["adaptation"]:
        results = [r["adaptation"][condition] for r in trials]

        def matrix(arm, results=results):
            return [
                opening_scores(
                    target.name, panels[target.name], r["arms"][arm]["final"]["scores"]
                )
                for r in results
            ]

        summary[condition] = {
            "evidence": paired(
                matrix("fresh"),
                matrix("pretrained"),
                0,
                looks=len(trials[0]["adaptation"]),
            ),
            "negative_replicas": sum(r["negative_transfer"] for r in results),
            "forgetting": {
                s.name: fmean(
                    r["arms"]["pretrained"]["forgetting"][s.name] for r in results
                )
                for s in sources
            },
        }
    return {"replicas": trials, "summary": summary}


def performance(args, task):
    episodes = task.examples(args.examples)

    def train_job(i):
        policy = Policy("none", args.seed + i)
        cost = fit(policy, episodes, args)
        return policy, cost

    start = time.monotonic()
    serial = [train_job(i) for i in range(2)]
    serial_s = time.monotonic() - start
    start = time.monotonic()
    with ThreadPoolExecutor(2) as pool:
        concurrent = list(pool.map(train_job, range(2)))
    parallel_s = time.monotonic() - start
    models = [p for p, _ in concurrent]
    training = {
        "serial_s": serial_s,
        "parallel_s": parallel_s,
        "serial": [c for _, c in serial],
        "parallel": [c for _, c in concurrent],
        "identical_weights": all(
            a.version == b.version and all(np.array_equal(a.w[k], b.w[k]) for k in a.w)
            for (a, _), (b, _) in zip(serial, concurrent, strict=True)
        ),
    }
    requests = [
        (models[i % 2], o) for i, episode in enumerate(episodes) for o, _ in episode
    ][:256]
    if not requests:
        raise ValueError("no inference positions")

    def timed(fn):
        start = time.monotonic()
        result = fn()
        return result, time.monotonic() - start

    reference, duration = timed(
        lambda: [m.forward(o, Memory())[0] for m, o in requests]
    )
    result = {"calls": len(requests), "single_seconds": duration, "training": training}
    for name, kwargs in [
        ("padded", {"padded": True}),
        ("packed", {}),
        ("mixed", {"mixed": True}),
    ]:
        predictions, seconds = timed(lambda kwargs=kwargs: batch(requests, **kwargs))
        error = max(
            float(np.max(np.abs(a - b)))
            for a, b in zip(reference, predictions, strict=True)
        )
        agreements = sum(
            a.argmax() == b.argmax()
            for a, b in zip(reference, predictions, strict=True)
        )
        result[name] = {
            "seconds": seconds,
            "max_error": error,
            "agreement": float(agreements / len(reference)),
            "passed": bool(error <= 0.002 and agreements == len(reference)),
        }

    # Compare end-to-end greedy policy quality in addition to fixed-position logits.
    class Mixed:
        mode = "none"

        def cached(self, obs, mem, settings):
            return batch([(models[0], obs)], mixed=True)[0], None

    seeds = task.panel(args.games)
    individual, seconds = timed(
        lambda: [task.evaluate(model, seeds)["scores"] for model in models]
    )
    batched = evaluate_jobs(task, models, seeds, BINARY)
    batched.update(single_job_loop_s=seconds, passed=individual == batched["scores"])
    result["concurrent"] = batched
    fp32 = task.evaluate(models[0], seeds)
    half = task.evaluate(Mixed(), seeds)
    result["quality"] = {
        "fp32": fp32,
        "mixed": half,
        "passed": fp32["scores"] == half["scores"],
    }
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode", choices=["transfer", "memory", "performance", "eval"])
    p.add_argument("target", type=Path)
    p.add_argument("--source", type=Path, nargs="+", default=[])
    p.add_argument("--checkpoint", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--change", help="JSON patch applied to the target rules")
    for key, default in (
        ("seed", 73),
        ("replicas", 1),
        ("games", 32),
        ("epochs", 3),
        ("examples", 48),
        ("shots", 4),
    ):
        p.add_argument("--" + key, type=int, default=default)
    a = p.parse_args()
    if a.replicas != 1 and a.mode != "transfer":
        p.error("--replicas applies to transfer")
    if min(a.epochs, a.games, a.examples, a.shots, a.replicas) < 1:
        p.error("counts must be positive")
    a.out.mkdir(parents=True)
    with ExitStack() as stack:
        sources = [Task(path, stack) for path in a.source]
        target = Task(a.target, stack)
        report = {
            "assistance": "reference imitation on acting-seat public fields",
            "seed": a.seed,
            "adapters": [t.identity for t in [*sources, target]],
        }
        if a.mode == "transfer":
            result = (transfer if a.replicas == 1 else replicate)(a, sources, target)
        elif a.mode == "performance":
            result = performance(a, target)
        elif a.mode == "memory":
            result = memory(a, target)
        else:
            if not a.checkpoint:
                p.error("eval needs --checkpoint")
            result = target.evaluate(Policy.load(a.checkpoint), target.panel(a.games))
        report.update(result=result, cost={t.name: t.cost for t in [*sources, target]})
        write(a.out / "report.json", report)
        print(a.out / "report.json")


if __name__ == "__main__":
    main()
