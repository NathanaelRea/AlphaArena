"""Screen legal setting changes, lock promising candidates, then measure adaptation on fresh deals."""

import itertools
import json
import signal
import sys
from collections import defaultdict
from pathlib import Path
from statistics import fmean

from benchmarks.audit.branches import evaluate, review

from .budget import Budget
from .recipes import flags
from .runner import BINARY
from .store import checkpoint_info, digest, read, write
from .validation import opening_scores, paired


def proposals(settings, current, limit):
    """Interleave one-factor neighbors, then try two-mechanic interactions."""
    axes = []
    for spec in settings:
        name = spec["name"]
        value = current.get(name, spec["default"])
        if name in ("players", "lesson") or isinstance(value, list):
            continue
        if spec["kind"] == "cat":
            values = [x for x in spec["values"] if x != value]
        elif spec["kind"] in ("int", "float"):
            lo, hi = spec["min"], spec["max"]
            step = 1 if spec["kind"] == "int" else (hi - lo) / 8
            values = list(
                dict.fromkeys(
                    v
                    for v in (value - step, value + step, lo, hi)
                    if lo <= v <= hi and v != value
                )
            )
        else:
            continue
        if values:
            axes.append([{name: v} for v in values])
    neighbors = [p for group in itertools.zip_longest(*axes) for p in group if p]
    combos = [a[0] | b[0] for a, b in itertools.combinations(axes, 2)]
    if combos and limit > len(axes):
        neighbors[len(axes) : len(axes)] = combos
    return neighbors[:limit]


def extra_panel(exp):
    cfg = exp["config"]
    count = exp["request"]["games"]
    s = cfg["seeds"]
    if s["eval_file"]:
        path = Path(s["eval_file"])
        if not path.exists():
            path = Path(cfg["_config_path"]).parent / path
        text = path.read_text()
        try:
            pool = json.loads(text)
        except ValueError:
            pool = list(map(int, text.split()))
        if isinstance(pool, dict):
            pool = pool["seeds"]
    else:
        pool = range(s["eval_start"], s["eval_start"] + s["eval_count"])
    seen = set(itertools.chain.from_iterable(exp["deals"].values()))
    result = [v for v in pool if v not in seen][:count]
    if len(result) != count:
        return []
    opening_scores(exp["schema"]["game"], result, result)
    return result


def metrics(rows, choices, *, shared=False, target=None):
    seats = sorted({r["seat"] for r in rows})
    scores = [fmean(r["score"] for r in rows if r["seat"] == s) for s in seats]
    mean = fmean(scores)
    rates = {
        k: v[0] / v[1] for k, v in choices.items() if v[1] >= max(4, len(rows) // 2)
    }
    concentrated = {k: v for k, v in rates.items() if v >= 0.9}
    neglected = {k: v for k, v in rates.items() if v <= 0.05}
    spread = 0 if shared else max(scores) - min(scores)
    cutoffs = sum(bool(r["error"]) for r in rows) / len(rows)
    problem = spread + cutoffs + max(rates.values(), default=0) * 0.25
    if target is not None:
        problem += abs(mean - target)
    return {
        "score": mean,
        "by_seat": scores,
        "spread": spread,
        "cutoffs": cutoffs,
        "mean_steps": fmean(r["steps"] for r in rows),
        "selection": rates,
        "concentrated": concentrated,
        "neglected": neglected,
        "problem": problem,
        "openings": rows,
    }


def contrast(before, after):
    pairs = list(zip(before["openings"], after["openings"], strict=True))
    if not all((a["seed"], a["seat"]) == (b["seed"], b["seat"]) for a, b in pairs):
        raise ValueError("unmatched rule panels")
    return {
        "gained": sum(a["score"] < 1 and b["score"] == 1 for a, b in pairs),
        "sacrificed": sum(a["score"] == 1 and b["score"] < 1 for a, b in pairs),
        "length_change": after["mean_steps"] - before["mean_steps"],
        "score_change": after["score"] - before["score"],
        "reduction": before["problem"] - after["problem"],
        "replacements": sorted(
            set(after["concentrated"]) - set(before["concentrated"])
        ),
        "before": before,
        "after": after,
    }


class Trial:
    def __init__(self, root, seconds):
        self.root = root
        self.exp = exp = read(root / "experiment.json")
        self.spec = exp["request"]
        self.cfg = exp["config"]
        self.raw = read(root / "raw.json")
        self.solve = read(root / "solve.json")
        self.player = self.solve["frozen"]["eval"]
        self.recipe = read(
            root / "deploy" / self.solve["frozen"]["winner"] / "recipe.json"
        )
        # Retain the selected architecture, memory and learning hyperparameters.
        # Start each arm from scratch so earlier demonstrations cannot encode the old rules.
        self.learning = {
            k: v
            for k, v in self.recipe["recipe"]["overrides"].items()
            if k.startswith(("model.", "train.", "history."))
        }
        self.multiplayer = exp["schema"]["players"]["max"] > 1
        self.shared = self.raw["outcome"].get("scoring") == "shared"
        self.out = root / "rules"
        self.budget = Budget(self.out, seconds, self.spec["memory_mb"])
        self.base = [
            str(BINARY),
            "eval",
            self.spec["config"],
            *(x for s in self.spec["set"] for x in ("--set", s)),
        ]
        self.report = {
            "status": "Screening in progress",
            "screen": [],
            "failures": [],
            "adaptations": [],
            "training": {},
        }

    def save(self, status):
        self.report["status"] = status
        write(self.root / "rules.json", self.report)

    def panel(self, name, player, seeds, patch, opponent=None):
        rows = []
        choices = {}
        cfg = self.cfg["settings"]["eval"]
        players = cfg.get(
            "players",
            self.exp["schema"]["settings"]
            .get("players", {})
            .get("default", self.exp["schema"]["players"]["min"]),
        )
        if isinstance(players, list):
            raise TypeError("use a fixed player count for matched rule trials")
        for seat in range(players):
            argv = [
                *player,
                "--seat",
                str(seat),
                *flags({"settings.eval." + k: v for k, v in patch.items()}),
            ]
            if self.multiplayer:
                argv.extend(["--opponent", opponent or self.solve["opponent"]])
            data, _ = evaluate(self.out, self.budget, f"{name}-{seat}", argv, seeds)
            observed = review(
                data, self.spec["config"], limit=0, overrides=self.spec["set"]
            )
            rows.extend(observed["openings"])
            for r in observed["choices"]:
                stat = choices.setdefault(r["move"], [0, 0])
                stat[0] += r["chosen"]
                stat[1] += r["offers"]
        return metrics(
            rows, choices, shared=self.shared, target=self.spec.get("target_score")
        )

    def train(self, name, seed, patch, updates, target=None):
        run = self.out / name
        options = self.learning | {"settings.train." + k: v for k, v in patch.items()}
        options.update(
            {
                "train.seed": seed,
                "train.total_updates": updates,
                "train.time_limit_minutes": 0,
                "train.total_env_steps": 0,
                "eval.background": False,
                "distill.data": [],
                "distill.weight": 0.0,
                "selfplay.curriculum": [],
                "seeds.train_start": self.cfg["seeds"]["train_start"] + seed * 1000000,
            }
        )
        if target:
            options.update(
                {
                    "selfplay.current": 0.5,
                    "selfplay.snapshot": 0.0,
                    "selfplay.reference": 0.0,
                    "selfplay.random": 0.0,
                    "selfplay.frozen": 0.5,
                    "selfplay.frozen_paths": [str(target)],
                    "selfplay.curriculum": [],
                }
            )
        cmd = [
            str(BINARY),
            "train",
            *self.base[2:],
            "--run-dir",
            str(run),
            *flags(options),
        ]
        receipt = run / "training.receipt.json"
        model = run / "checkpoints/latest.aa"
        if receipt.exists():
            if read(receipt) != {"command": cmd, "digest": digest(model)}:
                raise ValueError(f"changed retraining artifacts in {name}")
        else:
            self.budget.run(name, cmd)
        summary = read(run / "summary.json")
        if summary["version"] != updates or any(
            summary["totals"][k] for k in ("errors", "skipped", "truncated")
        ):
            raise ValueError(f"invalid adapted run {name}")
        write(receipt, {"command": cmd, "digest": digest(model)})
        info = checkpoint_info(model)
        self.report["training"][name] = {
            "seed": seed,
            "rules": patch,
            "checkpoint": str(model),
            "sha256": digest(model),
            "updates": summary["version"],
            "steps": summary["env_steps"],
            "assistance": info["assistance"],
            "target": str(target) if target else None,
        }
        return model

    def run(self):
        spec = self.spec
        current = self.cfg["settings"]["eval"]
        if spec["rules"] == "auto":
            patches = proposals(self.raw["settings"], current, spec["max_changes"])
        else:
            if digest(spec["rules"]) != spec["rule_digest"]:
                raise ValueError("rule file changed")
            patches = read(spec["rules"])
            if not isinstance(patches, list) or not all(
                isinstance(x, dict)
                and x
                and "players" not in x
                and x.keys() <= self.exp["schema"]["settings"].keys()
                for x in patches
            ):
                raise ValueError(
                    "expected a list of simulator setting changes with fixed seats"
                )
        if not patches:
            return self.save("No adjustable rule was declared.")
        held = extra_panel(self.exp)
        if not held:
            return self.save(
                "Insufficient fresh validation openings for a fourth panel."
            )
        development = self.exp["deals"]["selection"]
        control = self.panel("screen-control", self.player, development, {})
        for i, patch in enumerate(patches):
            try:
                result = self.panel(f"screen-{i}", self.player, development, patch)
                self.report["screen"].append(
                    dict(patch=patch, **contrast(control, result))
                )
            except (RuntimeError, ValueError) as exc:
                self.report["failures"].append({"patch": patch, "error": str(exc)})
            self.save("Screening in progress")
        if not self.report["screen"]:
            raise ValueError("no valid rule candidates")
        best = max(
            self.report["screen"], key=lambda x: (x["reduction"], -x["sacrificed"])
        )
        winners = [best] + [
            item
            for item in self.report["screen"]
            if item is not best and item["reduction"] > 0 and not item["replacements"]
        ]
        patch = best["patch"]
        self.report.update(candidate=patch, held_out=held, other_candidates=[])
        target = spec["adapt_updates"] or spec["updates"]
        if spec["automatic"] and not spec["adapt_updates"]:
            allocated = read(self.root / "allocation.json")["updates"]
            cost = self.recipe["training_s"]
            jobs = spec["replicas"] * len(winners) * (6 if self.multiplayer else 3)
            target = max(
                1,
                min(
                    allocated,
                    int(allocated * self.budget.remaining / (max(cost, 0.01) * jobs)),
                ),
            )
        if (spec["steps"] or spec["seconds"]) and not spec["adapt_updates"]:
            # Match the actual update count of the selected run for step/time budgets.
            initial = self.exp.get("parent") or {}
            target = max(
                1,
                checkpoint_info(self.solve["frozen"]["checkpoint"])["version"]
                - (initial.get("version", 0) if spec["start"] == "continue" else 0),
            )
        frozen = self.out / "frozen.json"
        if frozen.exists():
            prior = read(frozen)
            if (
                prior["patches"] != [x["patch"] for x in winners]
                or prior["held_out"] != held
            ):
                raise ValueError("screen changed after rule freeze")
            target = prior["updates"]
        write(
            self.out / "frozen.json",
            {
                "patch": patch,
                "patches": [x["patch"] for x in winners],
                "updates": target,
                "held_out": held,
                "selection": development,
                "metric": "seat spread + cutoff rate + 0.25 * peak selection + optional target distance",
            },
        )
        self.save("Candidate frozen before evaluation")
        for index, screen in enumerate(winners):
            result = (
                self.report
                if index == 0
                else {"candidate": screen["patch"], "adaptations": []}
            )
            if index:
                self.report["other_candidates"].append(result)
            self.confirm(
                result, "trial-" + str(index), screen, held, target, len(winners)
            )
        self.save(self.report["verdict"])

    def confirm(self, result, label_prefix, best, held, target, looks):
        spec = self.spec
        patch = best["patch"]
        original = {
            k: self.cfg["settings"]["eval"].get(
                k, self.exp["schema"]["settings"][k]["default"]
            )
            for k in patch
        }
        rules = [original, patch]
        for label, player in (
            ("unchanged", self.player),
            (
                "ordinary",
                [
                    *self.base,
                    "--player",
                    self.solve["opponent"]
                    or (
                        "reference"
                        if "reference_bot" in self.exp["schema"]["capabilities"]
                        else "random"
                    ),
                ],
            ),
        ):
            result[label] = contrast(
                *(
                    self.panel(f"{label_prefix}-{label}-{i}", player, held, r)
                    for i, r in enumerate(rules)
                )
            )
        self.save("Retraining in progress")
        count = spec["replicas"]
        result["updates"] = target
        for k in range(count):
            seed = self.cfg["train"]["seed"] + 100 + k
            arms = []
            for i, r in enumerate(rules):
                name = f"{label_prefix}-adapt-{k}-{i}"
                trained = self.train(name, seed, r, target)
                opponent = (
                    self.train(name + "-challenger", seed + count, r, target, trained)
                    if self.multiplayer
                    else None
                )
                arms.append(
                    self.panel(
                        name,
                        [*self.base, *flags(self.learning), "--player", str(trained)],
                        held,
                        r,
                        str(opponent) if opponent else None,
                    )
                )
            result["adaptations"].append(dict(seed=seed, **contrast(*arms)))
            self.save("Retraining in progress")
        adapted = result["adaptations"]

        def scores(a):
            by_board = defaultdict(list)
            for row in a["openings"]:
                by_board[row["seed"]].append(row["score"])
            return opening_scores(
                self.exp["schema"]["game"], held, [fmean(by_board[s]) for s in held]
            )

        evidence = paired(
            [scores(a["before"]) for a in adapted],
            [scores(a["after"]) for a in adapted],
            0,
            looks=looks,
        )
        result["adapted"] = {
            k: sum(a[k] for a in adapted) for k in ("gained", "sacrificed")
        }
        result["adapted"].update(
            length_change=fmean(a["length_change"] for a in adapted),
            score_change=evidence,
        )
        result["survived"] = (
            all(
                a["reduction"] > 0 and not a["replacements"]
                for a in [best, result["unchanged"], *adapted]
            )
            and result["ordinary"]["score_change"] >= -0.05
            and result["ordinary"]["after"]["cutoffs"]
            <= result["ordinary"]["before"]["cutoffs"]
            and all(
                a["after"]["cutoffs"] <= a["before"]["cutoffs"]
                for a in [result["unchanged"], *adapted]
            )
        )
        result["verdict"] = (
            "Passed the exploratory screen, pending human review."
            if result["survived"]
            else "No demonstrated improvement that survived adaptation and ordinary-play checks."
        )


if __name__ == "__main__":
    # Let the inner Budget reap its native process group on a parent timeout.
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    Trial(Path(sys.argv[1]), float(sys.argv[2])).run()
