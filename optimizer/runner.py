"""Isolated native training branches and paired, batch-one evaluation panels."""

from pathlib import Path
from statistics import mean

from .recipes import flags
from .store import checkpoint_info, digest, identity, index, read, record, write

ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target/release/alphaarena"


def command(args, verb, *extra, overrides=None):
    return [
        str(BINARY),
        verb,
        str(args.config),
        *(v for item in args.set for v in ("--set", item)),
        *flags(overrides or {}),
        *map(str, extra),
    ]


class Runner:
    def __init__(self, args, budget, experiment):
        self.args, self.budget, self.exp = args, budget, experiment
        self.cfg = experiment["config"]
        self.schema = experiment["schema"]
        self.root = args.out
        self.db = index(self.root)
        self.reserve = args.budget_hours * 3600 * args.reserve
        self.failures = {}
        self.device = self.cfg["eval"]["device"]
        if self.device == "auto":
            self.device = "cpu"

    def task(self, folder, name, argv):
        receipt = folder / (name + ".cost.json")
        if receipt.exists():
            return read(receipt)
        remaining = self.budget.remaining - self.reserve
        if remaining <= 0:
            raise RuntimeError("validation reserve reached")
        key = str(receipt.relative_to(self.root)).replace("/", "-")
        cost = self.budget.run(key, argv, timeout=remaining)
        write(receipt, cost)
        return cost

    def save(self, folder, row):
        path = folder / "manifest.json"
        if row["status"] in ("failed", "interrupted"):
            prefix = str(folder.relative_to(self.root)).replace("/", "-") + "-"
            row["wall_s"] = sum(
                cost["wall_s"]
                for key, cost in self.budget.summary()["keys"].items()
                if key.startswith(prefix)
            )
        write(path, row)
        with self.db:
            record(self.db, path)

    def branch(self, recipe, stage, replica=0, previous=None, reuse=None):
        name = recipe["name"]
        folder = self.root / stage / name / str(replica)
        path = folder / "manifest.json"
        if path.exists():
            prior = read(path)
            if prior["recipe"] != recipe:
                raise ValueError(f"recipe changed in {folder}")
            if prior["status"] == "complete":
                if digest(prior["checkpoint"]) != prior["checkpoint_sha256"]:
                    raise ValueError(f"changed checkpoint in {folder}")
                return prior
            if prior["status"] == "failed":
                self.failures[str(folder)] = prior["error"]
                return None
        split = "confirmation" if replica else "selection"
        training = self.cfg["train"]["seed"] + replica
        seeds = self.exp["deals"][split]
        row = {
            "experiment": self.exp["id"],
            "game": self.schema["game"],
            "game_version": self.schema["game_version"],
            "schema": self.schema["hash"],
            "environment": self.exp["environment"],
            "objective": self.args.objective,
            "budget": self.exp["limits"],
            "recipe": recipe,
            "name": name,
            "stage": stage,
            "split": split,
            "seeds": {"training": training, "deals": seeds},
            "lineage": self.exp["parent"],
            "status": "running",
            "device": self.device,
            "batch": 1,
            "search": bool(recipe.get("planner")),
            "artifacts": str(folder),
        }
        # Diagnostics contain measured times. They explain why the scheduler chose
        # this arm but are not inputs to its identity.
        row["id"] = identity(
            {
                "experiment": row["experiment"],
                "stage": stage,
                "replica": replica,
                "recipe": {k: v for k, v in recipe.items() if k not in ("proposal", "reason")},
            }
        )
        if previous:
            row["lineage"] = {
                "path": previous["checkpoint"],
                "optimizer": "retain",
                "sha256": previous["checkpoint_sha256"],
                "steps": previous["summary"]["env_steps"],
                "games": previous["summary"]["totals"]["games"],
            }
        self.save(folder, row)
        try:
            if reuse:
                checkpoint = Path(reuse["checkpoint"])
                row["shared_training"] = reuse["id"]
                row["continuation_parameters"] = reuse["parameters"]
                row["resolved"] = reuse["resolved"]
                row["assistance_details"] = reuse.get("assistance_details", {}).copy()
                row["training_s"] = reuse["training_s"]
                row["training_peak_mb"] = reuse["training_peak_mb"]
            else:
                checkpoint = self.train(folder, row, previous)
            row.update(checkpoint=str(checkpoint), checkpoint_sha256=digest(checkpoint))
            self.evaluate(folder, row, checkpoint)
            row["status"] = "complete"
        except KeyboardInterrupt:
            row["status"] = "interrupted"
            self.save(folder, row)
            raise
        except (RuntimeError, OSError, ValueError) as exc:
            row["error"] = str(exc)
            row["status"] = "interrupted" if self.budget.remaining <= self.reserve + 0.1 else "failed"
            self.failures[str(folder)] = str(exc)
        self.save(folder, row)
        return row if row["status"] == "complete" else None

    def train(self, folder, row, previous):
        a, recipe = self.args, row["recipe"]
        parent = self.exp["parent"]
        checkpoint = folder / "checkpoints/latest.aa"
        seed = row["seeds"]["training"]
        start = max(parent.get("next_seed", 0), self.cfg["seeds"]["train_start"]) + 10000000 * (
            seed - self.cfg["train"]["seed"]
        )
        multiplier = recipe.get("multiplier", 1)
        target = a.grace if row["stage"] == "grace" else a.updates * multiplier
        edits = recipe["overrides"] | {
            "train.seed": seed,
            "seeds.train_start": start,
            "eval.background": False,
            "train.total_updates": 0 if a.steps or a.seconds else target + parent.get("version", 0),
            "train.total_env_steps": parent.get("steps", 0) + a.steps * multiplier if a.steps else 0,
            "train.time_limit_minutes": (a.seconds or 0) * multiplier / 60,
        }
        if a.steps:
            edits["train.steps_per_update"] = min(a.steps, self.cfg["train"]["steps_per_update"])
        generation = 0
        if recipe.get("teacher"):
            data = folder / "demonstrations.jsonl"
            tc = self.cfg["teacher"]
            charge = self.task(
                folder,
                "labels",
                command(
                    a,
                    "teacher-collect",
                    "--teacher",
                    recipe["teacher"],
                    "--out",
                    data,
                    "--games",
                    tc["candidate_games"],
                    "--labels",
                    tc["label_budget"],
                    "--json",
                    folder / "labels.json",
                    overrides={"seeds.train_start": start, "teacher.seed": seed},
                ),
            )
            generation = charge["wall_s"]
            row["teacher_cost"] = read(folder / "labels.json").get("cost")
            edits.update(
                {
                    "distill.data": [str(data)],
                    "distill.weight": 0.5,
                    "distill.decay_updates": target,
                    "distill.seed": seed,
                }
            )
            if a.steps:
                remaining = a.steps - row["teacher_cost"]["total_steps"]
                if remaining <= 0:
                    raise RuntimeError("teacher generation consumed the training step allocation")
                edits["train.total_env_steps"] = parent.get("steps", 0) + remaining
                edits["train.steps_per_update"] = min(remaining, edits["train.steps_per_update"])
            if a.seconds:
                if generation >= a.seconds:
                    raise RuntimeError("teacher generation consumed the training allocation")
                edits["train.time_limit_minutes"] = (a.seconds - generation) / 60
        resume = parent.get("path")
        if previous:
            resume = previous["checkpoint"]
        if checkpoint.exists():
            resume = str(checkpoint)
            if a.seconds:
                elapsed = checkpoint_info(checkpoint)["seconds"] - parent.get("seconds", 0)
                edits["train.time_limit_minutes"] = max(
                    0.000001, edits["train.time_limit_minutes"] - elapsed / 60
                )
        elif resume and not previous and a.start == "warm":
            reset = folder / "warm.aa"
            self.task(
                folder,
                "reset",
                command(
                    a,
                    "checkpoint",
                    "--checkpoint",
                    resume,
                    "--reset-optimizer",
                    "--out",
                    reset,
                    overrides=edits,
                ),
            )
            resume = str(reset)
        argv = command(a, "train", "--run-dir", folder, overrides=edits)
        if resume:
            argv += ["--resume", resume]
        cost = self.task(folder, "train", argv)
        summary = read(folder / "summary.json")
        if summary["stop_reason"] == "signal":
            (folder / "train.cost.json").unlink(missing_ok=True)
            raise KeyboardInterrupt
        if summary["version"] <= parent.get("version", 0):
            raise RuntimeError("training stopped before the requested target")
        row["training_s"] = (
            generation
            + self.budget.summary()["keys"][cost["key"]]["wall_s"]
            + (previous["training_s"] if previous else 0)
        )
        row["training_peak_mb"] = cost.get("peak_mb")
        row["summary"] = summary
        row["assistance_details"] = checkpoint_info(checkpoint)["assistance"]
        row["resolved"] = read(folder / "run.json")["config"]
        row["curve"] = str(folder / "metrics.jsonl")
        if resume and resume != str(checkpoint):
            old, new = checkpoint_info(resume)["inputs"], checkpoint_info(checkpoint)["inputs"]
            row["remap"] = {
                "added": sorted(new.keys() - old.keys()),
                "removed": sorted(old.keys() - new.keys()),
            }
        return checkpoint

    def evaluate(self, folder, row, checkpoint):
        recipe = row["recipe"]
        player = str(checkpoint)
        if recipe.get("planner"):
            player = recipe["planner"] + ":" + player
        player = recipe.get("player", player)
        cfg = self.cfg
        opponents = [None]
        if self.schema["players"]["max"] > 1:
            opponents = [
                x
                for x in cfg["eval"]["opponents"]
                if x != "reference" or "reference_bot" in self.schema["capabilities"]
            ] or ["random"]
        panel, costs = [], []
        for i, opponent in enumerate(opponents):
            path = folder / f"eval-{i}.json"
            argv = command(
                self.args,
                "eval",
                "--player",
                player,
                "--device",
                self.device,
                "--envs",
                1,
                "--seeds",
                self.root / (row["split"] + ".json"),
                "--json",
                path,
                "--quiet",
                overrides=recipe["overrides"],
            )
            if opponent:
                argv += ["--opponent", opponent]
            costs.append(self.task(folder, f"eval-{i}", argv))
            result = read(path)
            if result["errors"]:
                if not getattr(self.args, "playtest", False):
                    raise ValueError(f"invalid evaluation in {path}")
                from benchmarks.audit import check
                checked = check(result, allow_cutoffs=True)
                row.setdefault("cutoffs", {})[str(opponent)] = checked["cutoffs"]
            row["assistance_mismatches"] = result.get("assistance_mismatches", [])
            if any("inputs differ" in msg for msg in row["assistance_mismatches"]):
                raise ValueError(f"training/evaluation input mismatch in {path}")
            if [g["seed"] for g in result["games_detail"]] != row["seeds"]["deals"]:
                raise ValueError("evaluation seed mismatch")
            panel.append(result)
        metric = "win" if self.args.objective == "win-rate" else "score"
        values = [
            mean(float(game[metric]) for game in games)
            for games in zip(*(r["games_detail"] for r in panel))
        ]
        params = panel[0].get("parameters") or row.get("continuation_parameters")
        peaks = [x.get("peak_mb") for x in costs] + [row["training_peak_mb"]]
        edits = recipe["overrides"]
        assistance = {
            "search": row["search"],
            "teacher": bool(
                recipe.get("teacher") or row["assistance_details"].get("teacher", {}).get("enabled")
            ),
            "history": edits.get("history.enabled", cfg.get("history", {}).get("enabled", False)),
            "lookahead": cfg["hints"]["lookahead"]["enabled"],
            "shaping": bool(edits.get("reward.shaping", cfg["reward"]["shaping"])),
        }
        details = row["assistance_details"]
        if row["search"]:
            details["search"] = {
                "enabled": True,
                "planner": recipe["planner"],
                "config": cfg.get("plan", {}) | {k[5:]: v for k, v in edits.items()},
            }
            row["planning"] = [entry.get("plan") for entry in panel]
            if any(not r.get("fair") for r in panel):
                raise ValueError("planner did not attest to fair sampling")
            if not any((stats or {}).get("worlds", 0) for stats in row["planning"]):
                raise ValueError("no sampled worlds available for evaluation")
        for key in ("critic", "hints", "history"):
            if key in details:
                assistance[key] = details[key]["enabled"]
        row["by_opponent"] = {}
        for opponent, result in zip(opponents, panel):
            games = result["games_detail"]
            row["by_opponent"][opponent or "solo"] = {
                str(seat): mean(g["score"] for g in games if g["seat"] == seat)
                for seat in sorted({g["seat"] for g in games})
            }
        if any(r.get("p95_ms") is None or r.get("latency_ms") is None for r in panel):
            raise ValueError("missing inference measurements")
        row.update(
            player=player,
            scores=values,
            score=mean(values),
            parameters=params,
            parameter_bytes=params * 4 if params else None,
            assistance=assistance,
            opponents=opponents,
            wall_s=row["training_s"],
            evaluation_s=sum(c["wall_s"] for c in costs),
            peak_mb=max(peaks) if None not in peaks else None,
            latency_ms=mean(r["latency_ms"] for r in panel),
            p95_ms=max(r["p95_ms"] for r in panel),
        )


def cost_report(run):
    """Count only increments. Promoted children inherit cumulative checkpoint counters."""
    costs = run.budget.summary()
    costs["gpu_s"] = None
    training_steps = training_games = eval_steps = eval_games = teacher_steps = search_steps = 0
    ranking = run.root / "teachers/teachers.json"
    if ranking.exists() and (ranking.parent / "rank.cost.json").exists():
        teacher_steps += read(ranking)["cost"]["sim_steps"]
    for manifest in run.root.rglob("manifest.json"):
        row = read(manifest)
        folder = manifest.parent
        if (folder / "summary.json").exists():
            totals = read(folder / "summary.json")["totals"]
            lineage = row["lineage"]
            training_steps += max(0, totals.get("env_steps", 0) - lineage.get("steps", 0))
            training_games += max(0, totals.get("games", 0) - lineage.get("games", 0))
        if (folder / "labels.cost.json").exists():
            teacher_steps += read(folder / "labels.json")["cost"]["total_steps"]
        for receipt in folder.glob("eval-*.cost.json"):
            result = read(folder / receipt.name.replace(".cost.json", ".json"))
            eval_steps += sum(game["steps"] for game in result["games_detail"])
            eval_games += result["games"] - result["errors"]
            search_steps += result.get("plan", {}).get("sim_steps", 0)
    costs.update(
        training_steps=training_steps,
        training_games=training_games,
        eval_steps=eval_steps,
        eval_games=eval_games,
        teacher_steps=teacher_steps,
        search_steps=search_steps,
    )
    return costs
