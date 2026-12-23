"""Shared controls for independently seeded, metered native experiments."""

import sys
from collections import defaultdict
from pathlib import Path
from statistics import fmean, stdev

from optimizer.budget import Budget
from optimizer.recipes import flags, split_seeds
from optimizer.runner import BINARY
from optimizer.scheduler import simulator_digest
from optimizer.store import checkpoint_info, digest, read, write
from optimizer.validation import opening_scores, paired


def uncertainty(matrix):
    """Crossed panels. Do not treat repeated boards as independent samples."""

    def estimate(xs):
        return {
            "n": len(xs),
            "mean": fmean(xs),
            "se": stdev(xs) / len(xs) ** 0.5 if len(xs) > 1 else None,
        }

    return {
        "boards": estimate([fmean(v) for v in zip(*matrix, strict=True)]),
        "replicas": estimate([fmean(v) for v in matrix]),
    }


class Study:
    def __init__(self, args):
        self.args = a = args
        self.root = root = a.out.resolve()
        root.mkdir(parents=True)
        self.budget = Budget(root, a.budget)
        self.fixed = {x.partition("=")[0] for x in a.set}
        self.common = [str(a.config), *(v for edit in a.set for v in ("--set", edit))]
        self.run(
            "schema",
            "schema",
            "--json",
            root / "schema.json",
            "--resolved",
            root / "config.json",
            "--raw",
            root / "raw.json",
        )
        self.cfg = cfg = read(root / "config.json")
        self.schema = read(root / "schema.json")
        self.seeds = split_seeds(cfg, a.games)
        write(root / "request.json", {"set": a.set})
        self.settings = cfg["settings"]["eval"]
        self.players = self.settings.get(
            "players",
            self.schema["settings"]
            .get("players", {})
            .get("default", self.schema["players"]["min"]),
        )
        self.shared = (
            read(root / "raw.json").get("outcome", {}).get("scoring") == "shared"
        )
        self.game = self.schema["game"]
        self.report = {
            "game": self.game,
            "simulator": simulator_digest(cfg),
            "schema": self.schema["hash"],
            "binary": digest(BINARY),
            "request": {
                k: str(v) if isinstance(v, Path) else v for k, v in vars(a).items()
            },
            "runs": {},
            "errors": [],
            "panels": self.seeds,
        }
        for name, seeds in self.seeds.items():
            write(root / (name + ".json"), seeds)
        self.save()

    def save(self):
        self.report["charged"] = self.budget.summary()
        write(self.root / "report.json", self.report)

    def run(self, label, verb, *args, settings=None):
        return self.budget.run(
            label,
            [str(BINARY), verb, *self.common, *flags(settings or {}), *map(str, args)],
        )

    def train(self, name, seed, patch=None, *, seconds=0, steps=0):
        run = self.root / name
        options = {
            "train.seed": seed,
            "seeds.train_start": self.cfg["seeds"]["train_start"] + 1000000 * seed,
            "eval.background": False,
            "train.total_updates": 0 if seconds or steps else self.args.updates,
            "train.time_limit_minutes": seconds / 60,
            "train.total_env_steps": steps,
            **(patch or {}),
        }
        if steps:
            options["train.steps_per_update"] = min(
                steps, self.cfg["train"]["steps_per_update"]
            )
        row = {"seed": seed, "options": options, "status": "failed"}
        self.report["runs"][name] = row
        try:
            cost = self.run(name, "train", "--run-dir", run, settings=options)
            summary = read(run / "summary.json")
            row.update(
                steps=summary["env_steps"],
                time=cost["wall_s"],
                peak_mb=cost["peak_mb"],
                updates=summary["version"],
                assistance=checkpoint_info(run / "checkpoints/latest.aa")["assistance"],
            )
            if not summary["version"] or any(
                summary["totals"][k] for k in ("errors", "skipped", "truncated")
            ):
                raise ValueError("incomplete training data")
            model = run / "checkpoints/latest.aa"
            row.update(checkpoint=str(model), sha256=digest(model), status="complete")
            return str(model)
        except (ValueError, OSError, RuntimeError) as exc:
            row["error"] = str(exc)
            self.report["errors"].append(name)
            return None
        finally:
            self.save()

    def eval(
        self, name, model, panel="selection", *, settings=None, opponent=None, seat=None
    ):
        path = self.root / (name + ".json")
        extra = []
        if opponent:
            extra += ["--opponent", opponent]
        if seat is not None:
            extra += ["--seat", seat]
        self.run(
            name,
            "eval",
            "--player",
            model,
            "--envs",
            "1",
            "--json",
            path,
            "--seeds",
            self.root / (panel + ".json"),
            "--record-actions",
            "--quiet",
            *extra,
            settings=settings,
        )
        d = read(path)
        if d["errors"] or [r["seed"] for r in d["games_detail"]] != self.seeds[panel]:
            raise ValueError("unmatched or incomplete evaluation")
        return d

    def boards(self, d):
        rows = d["games_detail"]
        return opening_scores(
            self.game, [r["seed"] for r in rows], [r["score"] for r in rows]
        )


def curriculum(study):
    s = study
    a = s.args
    if s.game != "deckbuilder" or a.updates < 6:
        raise ValueError("Deckbuilder curriculum needs at least six updates")
    schedule = [
        {"from": i * a.updates // 6, "settings": {"lesson": i + 1}} for i in range(6)
    ]
    models = {}
    for i in range(a.replicas):
        for arm in ("direct", "staged"):
            name = f"{arm}-{i}"
            patch = {
                "settings.train.lesson": 6,
                "selfplay.curriculum": schedule if arm == "staged" else [],
            }
            models[name] = s.train(name, a.seed + i, patch)
    s.report["curriculum"] = schedule
    for lesson in (0, 6):
        matrix = defaultdict(list)
        costs = defaultdict(list)
        for i in range(a.replicas):
            for arm in ("direct", "staged"):
                name = f"{arm}-{i}"
                if models[name]:
                    d = s.eval(
                        f"{name}-lesson-{lesson}",
                        models[name],
                        "confirmation",
                        settings={"settings.eval.lesson": lesson},
                    )
                    matrix[arm].append(s.boards(d))
                    costs[arm].append(s.report["runs"][name]["steps"])
        if all(len(matrix[k]) == a.replicas for k in ("direct", "staged")):
            matched = all(
                max(x, y) <= 1.1 * min(x, y)
                for x, y in zip(costs["direct"], costs["staged"])
            )
            s.report[f"lesson_{lesson}"] = {
                "actual_steps": costs,
                "matched": matched,
                "scores": matrix,
                "comparison": paired(matrix["direct"], matrix["staged"], 0, looks=2)
                if matched
                else None,
            }
    s.save()


def hardware(s):
    s.budget.run("profile", [sys.executable, "-m", "optimizer.probe", str(s.root)])
    probes = []
    cfg = s.cfg["train"]
    devices = [("cpu", "cpu")]
    try:
        s.budget.run(
            "gpu-numeric-control",
            [str(BINARY), "check-gpu", "--quick", "--json", str(s.root / "gpu.json")],
            timeout=30,
        )
        if not read(s.root / "gpu.json")["ok"]:
            raise RuntimeError("GPU failed numeric control")
        devices.extend([("gpu", "cpu"), ("gpu", "gpu")])
    except RuntimeError as error:
        s.report["gpu_unavailable"] = str(error)
    for learner, actor in devices:
        for threads, batch in [(1, 64), (2, 128), (4, 256)]:
            patch = {
                "train.device": learner,
                "train.actor_device": actor,
                "train.learner_threads": threads,
                "train.actor_threads": 1 if threads < 4 else 2,
                "train.minibatch": min(cfg["steps_per_update"], batch),
            }
            patch = {k: v for k, v in patch.items() if k not in s.fixed}
            if any(patch == p["patch"] for p in probes):
                continue
            name = "pilot-" + str(len(probes))
            model = s.train(name, s.args.seed, patch, steps=s.args.steps)
            row = s.report["runs"][name]
            probes.append(
                {
                    "patch": patch,
                    "throughput": row["steps"] / row["time"] if model else None,
                }
            )
    s.report["hardware"] = probes
    best = max(
        (p for p in probes if p["throughput"]),
        key=lambda p: p["throughput"],
        default=None,
    )
    if not best:
        raise ValueError("all hardware pilots failed")
    s.report["recommended_hardware"] = best
    s.save()
    return best["patch"]


def choose(options, quality, latency):
    valid = [
        item
        for item in options
        if item["failure_rate"] == 0
        and item["minimum"] >= quality
        and item["p95_ms"] <= latency
    ]
    return min(
        valid, key=lambda r: (r["parameters"], -r["minimum"], r["p95_ms"]), default=None
    )


def size(s):
    a = s.args
    patch = hardware(s)
    candidates = [(32, 1), (48, 2), (96, 3), (128, 4)]
    if a.historical:
        candidates.insert(1, (32, 1))
    for mode in ("steps", "seconds"):
        options = []
        for j, (width, layers) in enumerate(candidates):
            changes = patch | {
                "model.d_model": width,
                "model.n_layers": layers,
                "model.n_heads": 2 if width < 64 else 4,
                "model.head_hidden": width * 2,
            }
            if a.historical and j == 1:
                changes.update({"history.enabled": True, "history.length": 16})
            changes = {k: v for k, v in changes.items() if k not in s.fixed}
            results = []
            for i in range(a.replicas):
                name = f"{mode}-{j}-{i}"
                model = s.train(name, a.seed + i, changes, **{mode: getattr(a, mode)})
                if model:
                    try:
                        d = s.eval(name + "-screen", model, settings=changes)
                        results.append(
                            {
                                "name": name,
                                "score": d["score"],
                                "parameters": d["parameters"],
                                "p95_ms": d["p95_ms"],
                            }
                        )
                    except (ValueError, RuntimeError) as error:
                        s.report["runs"][name]["evaluation_error"] = str(error)
            options.append(
                {
                    "patch": changes,
                    "runs": results,
                    "failure_rate": 1 - len(results) / a.replicas,
                    "minimum": min((r["score"] for r in results), default=None),
                    "p95_ms": max((r["p95_ms"] for r in results), default=None),
                    "parameters": results[0]["parameters"] if results else None,
                }
            )
            s.report[mode] = {"options": options}
            s.save()
        choice = choose(options, a.quality, a.latency)
        s.report[mode]["selected"] = choice
        s.save()
        if choice:
            scores = []
            for row in choice["runs"]:
                name = row["name"]
                model = s.report["runs"][name]["checkpoint"]
                scores.append(
                    s.boards(
                        s.eval(
                            name + "-confirmation",
                            model,
                            "confirmation",
                            settings=choice["patch"],
                        )
                    )
                )
            s.report[mode]["confirmation"] = uncertainty(scores)
    s.save()


def population(s):
    if not isinstance(s.players, int) or s.players < 2:
        raise ValueError("population needs a fixed multiplayer evaluation roster")
    a = s.args
    panels = defaultdict(list)
    base = {
        "selfplay.current": 1.0,
        "selfplay.snapshot": 0.0,
        "selfplay.frozen": 0.0,
        "selfplay.reference": 0.0,
        "selfplay.random": 0.0,
        "selfplay.curriculum": [],
        "selfplay.frozen_paths": [],
    }
    s.report["populations"] = []
    for i in range(a.replicas):
        roster = {}

        def fit(role, changes, i=i, roster=roster):
            name = f"replica-{i}-{role}"
            model = s.train(name, a.seed + i * 100 + len(roster), base | changes)
            if not model:
                raise ValueError(f"failed {name}")
            roster[role] = model
            return model

        generalist = fit("generalist", {})
        champion = generalist
        archive = []
        for round_id in range(a.rounds):
            archive.append(champion)
            target = {
                "selfplay.frozen": 1.0,
                "selfplay.current": 0.0,
                "selfplay.frozen_paths": [champion],
            }
            counter = fit(f"target-{round_id}", target)
            diverse = fit(
                f"diverse-{round_id}",
                {
                    "train.entropy_coef": 0.08,
                    "selfplay.current": 0.3,
                    "selfplay.frozen": 0.7,
                    "selfplay.frozen_paths": list(dict.fromkeys(archive + [counter])),
                },
            )
            specialist = fit(
                f"specialist-{round_id}",
                {"settings.train." + k: v for k, v in s.settings.items()}
                | {"selfplay.current": 0.1, "selfplay.random": 0.9},
            )
            pool = list(dict.fromkeys(archive + [counter, diverse, specialist]))
            learner = fit(
                f"learner-{round_id}",
                {
                    "selfplay.current": 0.3,
                    "selfplay.frozen": 0.7,
                    "selfplay.frozen_paths": pool,
                    "selfplay.snapshot_sampling": "hard",
                },
            )

            # Selection sees the development boards only.
            def strength(m, roster=roster, i=i, round_id=round_id, counter=counter):
                label = next(k for k, v in roster.items() if m == v)
                return s.eval(f"duel-{i}-{round_id}-{label}", m, opponent=counter)[
                    "score"
                ]

            champion = max([champion, learner, diverse, specialist], key=strength)
        independent = fit("independent", {})
        s.report["populations"].append(
            {
                "roster": roster,
                "archive": archive,
                "champion": champion,
                "held_out": independent,
            }
        )
        s.save()
        challengers = [independent, *a.opponent]
        if "reference_bot" in s.schema["capabilities"]:
            challengers.append("reference")
        for k, opponent in enumerate(challengers):
            for role, model in (("initial", generalist), ("champion", champion)):
                results = [
                    s.boards(
                        s.eval(
                            f"challenge-{i}-{k}-{role}-{seat}",
                            model,
                            "confirmation",
                            opponent=opponent,
                            seat=seat,
                        )
                    )
                    for seat in range(s.players)
                ]
                panels[f"{role}-{k}"].append(
                    [fmean(b) for b in zip(*results, strict=True)]
                )
        mixed = list(
            dict.fromkeys(
                [champion, *challengers, counter, diverse, specialist, "random"]
            )
        )
        path = s.root / f"tables-{i}.json"
        s.run(
            f"tables-{i}",
            "league",
            "--players",
            *mixed,
            "--games",
            a.games * s.players,
            "--tables",
            path,
            settings={"seeds.eval_file": str(s.root / "confirmation.json")},
        )
        tables = read(path)
        if tables["errors"] or {row["seed"] for row in tables["games"]} != set(
            s.seeds["confirmation"]
        ):
            raise ValueError("mixed lineups failed to preserve boards")
        by_lineup = defaultdict(list)
        champion_label = next(
            r["label"] for r in tables["roster"] if r["spec"] == champion
        )
        for row in tables["games"]:
            if champion_label in row["players"]:
                idx = row["players"].index(champion_label)
                by_lineup[row["table"]].append(row["scores"][idx])
        s.report["populations"][-1]["rotated_table_scores"] = {
            k: fmean(v) for k, v in by_lineup.items()
        }
    s.report["crossed"] = {key: uncertainty(matrix) for key, matrix in panels.items()}
    s.report["differences"] = [
        paired(
            panels[f"initial-{i}"], panels[f"champion-{i}"], 0, looks=len(challengers)
        )
        for i in range(len(challengers))
    ]
    s.save()
