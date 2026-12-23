"""Iterated search distillation versus an independently continued PPO control."""

import json
import subprocess
import tempfile
import time
from functools import partial
from pathlib import Path
from statistics import fmean

from optimizer.recipes import flags, split_seeds
from optimizer.runner import BINARY
from optimizer.store import checkpoint_info, digest, read, write
from optimizer.validation import opening_scores, paired


def validate(cfg, schema, planner):
    need = {"sample_hidden", "snapshot_restore"}
    if planner == "mcts":
        need.add("observation_key")
    if planner == "beam":
        need.add("heuristic_value")
    missing = need.difference(schema["capabilities"])
    if missing:
        raise ValueError(f"planner needs {sorted(missing)}")
    if (
        cfg["history"]["enabled"]
        or cfg["hints"]["lookahead"]["enabled"]
        or cfg["plan"]["diagnostic_true_deal"]
    ):
        raise ValueError(
            "checkpoint search requires history, exact lookahead and true-deal diagnostics off"
        )
    if cfg["distill"]["data"] or cfg["distill"]["weight"]:
        raise ValueError("the PPO control requires an unassisted distillation config")


def invoke(args, verb, options, *extra):
    command = [str(BINARY), verb, str(args.config), *flags(options), *map(str, extra)]
    start = time.monotonic()
    subprocess.run(command, check=True)
    return {"argv": command, "wall_s": time.monotonic() - start}


def cached(folder, key, execute):
    """An interrupted native job has no receipt. Retry it in a new directory."""
    path = folder / "receipt.json"
    if path.exists():
        row = read(path)
        if row["key"] != key or digest(row["checkpoint"]) != row["sha256"]:
            raise ValueError(f"changed parent or checkpoint in {folder}")
        return row
    folder.mkdir(parents=True, exist_ok=True)
    row = execute(Path(tempfile.mkdtemp(dir=folder, prefix="attempt-")))
    row.update(key=key, sha256=digest(row["checkpoint"]))
    write(path, row)
    return row


def bootstrap(args, options, folder):
    job = invoke(
        args,
        "train",
        options
        | {
            "train.total_updates": args.warmup,
            "train.time_limit_minutes": 0,
            "train.total_env_steps": 0,
        },
        "--run-dir",
        folder,
    )
    summary = read(folder / "summary.json")
    check_training(summary)
    if summary["next_seed"] >= options["seeds.train_start"] + 100_000_000:
        raise ValueError("warmup exhausted its allocated seed range")
    return dict(
        job,
        checkpoint=str(folder / "checkpoints/latest.aa"),
        steps=summary["env_steps"],
    )


def check_training(summary):
    if not isinstance(summary, dict) or any(
        summary["totals"][k] for k in ("errors", "skipped", "truncated")
    ):
        raise ValueError(f"training failed or incomplete: {summary}")


def advance(args, options, parent, arm, steps, folder):
    # The reduced control trains independently with the hybrid generation charge deducted.
    if arm == "reduced":
        arm = "ppo"
    if arm=="hybrid" and getattr(args,"select","all")!="all":
        arm="selective"
        options=options | {"teacher.select":args.select,"teacher.candidate_games":args.candidate_games,
                           "teacher.label_budget":args.labels}
    teacher = f"{args.planner}:{parent['checkpoint']}"
    job = invoke(
        args,
        "distill-compare",
        options,
        "--checkpoint",
        parent["checkpoint"],
        "--teacher",
        teacher,
        "--budget",
        steps,
        "--unit",
        "steps",
        "--share",
        args.share,
        "--arms",
        arm,
        "--eval-games",
        args.games,
        "--agreement-games",
        0,
        "--out",
        folder,
    )
    info = read(folder / "summary.json")["arms"][arm]
    check_training(info["train"])
    if info["train"]["next_seed"] >= options["seeds.train_start"] + 50_000_000:
        raise ValueError("PPO consumed the training range reserved for teacher games")
    ev, cost = info["student_only"], info["cost"]
    if ev["errors"] or ev["games"] != args.games:
        raise ValueError("incomplete selection evaluation")
    step_delta = (
        info["train"]["env_steps"] - checkpoint_info(parent["checkpoint"])["steps"]
    )
    if step_delta <= 0 or step_delta != cost["training"]:
        raise ValueError("training did not advance by the reported charge")
    if arm in ("hybrid","selective"):
        with (folder / arm / "demos.jsonl").open() as f:
            header = json.loads(next(f))
        provenance = header["teacher"]
        search = provenance["search"]
        if (
            header["split"] != "train"
            or provenance["observation"] != "public"
            or not search["fair"]
            or search["checkpoint"] != parent["checkpoint"]
            or info["labels"] <= 0
            or info["generation"]["sim_steps"] <= 0
            or cost["generation"] != header["cost"]["total_steps"]
        ):
            raise ValueError("missing, unfair or incorrectly charged search labels")
        with (folder / arm / "run/metrics.jsonl").open() as f:
            if not any(json.loads(line).get("imitation_labels", 0) for line in f):
                raise ValueError("no imitation gradient was recorded")
    return dict(
        job,
        checkpoint=info["checkpoint"],
        parent=parent["checkpoint"],
        cost=cost,
        score=ev["score"],
        labels=info["labels"],
        generation=info.get("generation"),
    )


def confirm(args, options, checkpoint, folder, seeds):
    path = folder / "confirmation.json"
    invoke(
        args,
        "eval",
        options,
        "--player",
        checkpoint,
        "--seeds",
        args.out / "confirmation.json",
        "--quiet",
        "--json",
        path,
    )
    ev = read(path)
    rows = ev["games_detail"]
    if (
        ev["errors"]
        or [r["seed"] for r in rows] != seeds
        or any(r["error"] or r["result"] < 0 or not 0 <= r["score"] <= 1 for r in rows)
    ):
        raise ValueError("incomplete confirmation panel")
    conditions = [(r["seat"], r["players"], r["settings"], r["opponent"]) for r in rows]
    return [r["score"] for r in rows], conditions


def experiment(args):
    root = args.out
    root.mkdir(parents=True, exist_ok=True)
    common = {
        "train.learner_threads": args.threads,
        "train.actor_threads": 1,
        "train.checkpoint_every": 0,
        "eval.background": False,
        "eval.greedy": True,
        "eval.use_ema": True,
        "teacher.information": "public",
        "plan.worlds": args.worlds,
        "plan.sim_steps": args.sim_steps,
        "distill.weight_final": 0.0,
        "distill.decay_updates": 0,
    }
    if args.eval_start is not None:
        common["seeds.eval_start"] = args.eval_start
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp)
        invoke(
            args,
            "schema",
            common,
            "--json",
            path / "schema",
            "--resolved",
            path / "config",
        )
        cfg, schema = read(path / "config"), read(path / "schema")
    validate(cfg, schema, args.planner)
    if args.eval_start is not None and cfg["seeds"]["eval_file"]:
        raise ValueError("--eval-start cannot override an evaluation seed file")
    panels = split_seeds(cfg, args.games)
    for seeds in panels.values():
        opening_scores(schema["game"], seeds, seeds)
    # Keep reserved evaluation seeds out of teacher games and all training.
    request = {
        "arguments": {k: str(v) for k, v in vars(args).items()},
        "config": cfg,
        "schema": schema,
        "binary": digest(BINARY),
        "source": digest(__file__),
        "panels": panels,
    }
    library = cfg["simulator"].get("library")
    if library:
        request["library"] = digest(library)
    lock = root / "experiment.json"
    if lock.exists() and read(lock) != request:
        raise ValueError("experiment changed, choose a fresh output directory")
    write(lock, request)
    for name, seeds in panels.items():
        write(root / f"{name}.json", seeds)
    common["seeds.eval_file"] = str((root / "selection.json").resolve())
    arms = ("ppo", "hybrid", "reduced") if args.ablate else ("ppo", "hybrid")
    trajectories = []
    for replica in range(args.replicas):
        seed = args.seed + replica
        base = root / f"seed-{seed}"
        stream = cfg["seeds"]["train_start"] + replica * (args.rounds + 1) * 100_000_000
        opts = common | {"train.seed": seed, "seeds.train_start": stream}
        initial = cached(base / "warmup", seed, partial(bootstrap, args, opts))
        run = {arm: [] for arm in arms}
        for i in range(args.rounds):
            # The native collector starts 50M seeds beyond train_start. Separate
            # streams also prevent the next round from replaying earlier demos.
            current = opts | {
                "seeds.train_start": stream + (i + 1) * 100_000_000,
                "teacher.seed": seed + i,
                "distill.seed": seed + i,
            }
            for arm in arms:
                parent = run[arm][-1] if i else initial
                dest = base / arm / f"round-{i + 1}"
                steps = args.steps
                if arm == "reduced":
                    steps -= int(run["hybrid"][-1]["cost"]["generation"])
                    if steps < 1:
                        raise ValueError("search consumed the full round budget")
                row = cached(
                    dest,
                    [parent["sha256"], steps],
                    partial(advance, args, current, parent, arm, steps),
                )
                run[arm].append(row)
        trajectories.append(run)

    # Confirmation never changes a continuation. Compare only the final pair.
    matrix = {arm: [] for arm in arms}
    conditions = None
    seeds = panels["confirmation"]
    for run in trajectories:
        for arm in arms:
            last = run[arm][-1]
            folder = Path(last["checkpoint"]).parent.parent
            scores, settings = confirm(args, common, last["checkpoint"], folder, seeds)
            if conditions is not None and settings != conditions:
                raise ValueError(
                    "confirmation panels differ in settings, opponents or seats"
                )
            conditions = settings
            matrix[arm].append(scores)

    def compare(control):
        def blocks(arm):
            return [
                opening_scores(schema["game"], seeds, values) for values in matrix[arm]
            ]

        return paired(
            blocks(control), blocks("hybrid"), args.minimum, looks=len(arms) - 1
        )

    evidence = compare("ppo")
    matched = all(
        abs(row["cost"]["total"] / args.steps - 1) <= 0.10
        for run in trajectories
        for arm in ("ppo", "hybrid")
        for row in run[arm]
    )
    for run in trajectories:
        costs = [sum(r["cost"]["total"] for r in run[arm]) for arm in ("ppo", "hybrid")]
        matched = matched and max(costs) <= 1.10 * min(costs)
    result = {
        "trajectories": trajectories,
        "scores": matrix,
        "evidence": evidence,
        "budget_matched": matched,
        "decision": evidence["decision"] if matched else "budget mismatch",
    }
    if args.ablate:
        reduced = compare("reduced")
        comparable = all(
            max(a, b) <= 1.10 * min(a, b)
            for run in trajectories
            for h, r in zip(run["hybrid"], run["reduced"], strict=True)
            for a, b in [(h["cost"]["training"], r["cost"]["training"])]
        )
        result["ablation"] = {
            "evidence": reduced,
            "budget_matched": comparable,
            "decision": reduced["decision"] if comparable else "budget mismatch",
        }
    write(root / "report.json", result)
    (root / "report.md").write_text(markdown(result))
    return result


def markdown(result):
    e = result["evidence"]

    def difference(e, control):
        low, high = e["interval"]
        return f"Hybrid minus {control} score {e['delta']:+.3f} ({e['confidence']:.1%} interval {low:+.3f} to {high:+.3f})."

    rows = [
        "# Iterated search distillation",
        "",
        f"**{result['decision']}** on {e['replicas']} training seeds and {e['deals']} fresh validation blocks per seed.",
        difference(e, "PPO"),
        "",
        "| Arm | Confirmation score |",
        "|---|---:|",
    ]
    for arm, panel in result["scores"].items():
        rows.append(f"| {arm} | {fmean(map(fmean, panel)):.3f} |")
    if ablation := result.get("ablation"):
        rows.extend(
            [
                "",
                "The reduced PPO control deducts each round’s search and demonstration cost.",
                f"**{ablation['decision']}**. "
                + difference(ablation["evidence"], "reduced PPO"),
                "Intervals account for both comparisons.",
            ]
        )
    rows.extend(
        [
            "",
            "## Training progress",
            "",
            "Intermediate scores use a separate validation panel. Wall time includes evaluation.",
            "",
            "| Replica | Arm | Round | Score | Labels | Search and play steps | PPO steps | Wall s |",
            "|---:|---|---:|---:|---:|---:|---:|---:|",
        ]
    )
    for n, run in enumerate(result["trajectories"], 1):
        for arm, rounds in run.items():
            for i, row in enumerate(rounds, 1):
                cost = row["cost"]
                rows.append(
                    f"| {n} | {arm} | {i} | {row['score']:.3f} | {row['labels']} | {cost['generation']:.0f} | {cost['training']:.0f} | {row['wall_s']:.2f} |"
                )
    return "\n".join(rows) + "\n"
