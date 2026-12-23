"""Screen on validation deals, freeze finalists, then confirm on independent replicas."""

import shutil
from pathlib import Path
from statistics import mean

from .budget import Budget
from .evidence import diagnostics, prioritize, profile, screen_teacher
from .recipes import CONTROL, candidates, combine, split_seeds
from .runner import BINARY, Runner, command, cost_report
from .store import ancestry, digest, environment, identity, read, write
from .validation import opening_scores, paired, rank


def simulator_digest(cfg):
    library = cfg["simulator"].get("library")
    if cfg["simulator"]["kind"] == "pipe":
        files = [Path(x) for x in cfg["simulator"].get("command", []) if Path(x).is_file()]
        return identity({str(p): digest(p) for p in files}) if files else None
    return digest(library) if cfg["simulator"]["kind"] == "capi" and library else None


def prepare(a, budget):
    root = a.out
    spec = {
        k: str(v) if isinstance(v, Path) else v
        for k, v in vars(a).items()
        if k not in ("out", "resume", "dry_run", "budget_hours")
    }
    spec.update(config_sha256=digest(a.config), environment=environment(BINARY))
    if getattr(a, "playtest", False):
        # Include the replay and privacy probes in the resume identity.
        directory = Path(__file__).resolve().parents[1] / "benchmarks" / "audit"
        spec["audit_source"] = identity(
            {p.name: digest(p) for p in directory.glob("*.py") if not p.name.startswith("test_")}
        )
    path = root / "experiment.json"
    if path.exists():
        exp = read(path)
        if not a.resume or spec != exp["request"]:
            raise ValueError("existing experiment requires --resume and identical inputs")
        if simulator_digest(exp["config"]) != exp["simulator_sha256"]:
            raise ValueError("simulator library changed")
        if exp["parent"] and digest(exp["parent"]["path"]) != exp["parent"]["sha256"]:
            raise ValueError("parent checkpoint changed")
        if exp["id"] != identity({k: v for k, v in exp.items() if k != "id"}):
            raise ValueError("experiment manifest changed")
        for split, seeds in exp["deals"].items():
            if read(root / (split + ".json")) != seeds:
                raise ValueError("saved seed split changed")
        if split_seeds(exp["config"], a.games, audit=getattr(a, "solve", False)) != exp["deals"]:
            raise ValueError("validation seed pool changed")
        return exp
    if a.resume and not (root / "request.json").exists():
        raise ValueError("no experiment to resume")
    request = root / "request.json"
    if request.exists() and read(request) != spec:
        raise ValueError("output directory belongs to a different request")
    write(request, spec)
    budget.run(
        "schema",
        command(
            a,
            "schema",
            "--json",
            root / "schema.json",
            "--raw",
            root / "raw.json",
            "--resolved",
            root / "config.json",
        ),
    )
    schema, cfg = read(root / "schema.json"), read(root / "config.json")
    if cfg.get("plan", {}).get("diagnostic_true_deal") or cfg["hints"]["lookahead"]["enabled"]:
        raise ValueError("optimizer excludes true-deal diagnostics and exact-snapshot lookahead")
    deals = split_seeds(cfg, a.games, audit=getattr(a, "solve", False))
    for key, seeds in deals.items():
        opening_scores(schema["game"], seeds, seeds)
        write(root / (key + ".json"), seeds)
    parent = ancestry(a.checkpoint, a.start, schema, cfg)
    choices, skipped = candidates(cfg, schema, read(root / "raw.json"), a)
    limits = {
        "hours": a.budget_hours,
        "seconds": a.seconds,
        "steps": a.steps,
        "updates": None if a.automatic or a.seconds or a.steps else a.updates,
        "memory_mb": a.memory_mb,
        "inference_ms": a.inference_budget_ms,
    }
    exp = {
        "version": 1,
        "config": cfg,
        "simulator_sha256": simulator_digest(cfg),
        "control": CONTROL,
        "teacher_screen": (
            a.teacher or (["reference"] if "reference_bot" in schema["capabilities"] else [])
        )
        if "teacher" in a.strategies
        else [],
        "request": spec,
        "environment": spec["environment"],
        "schema": schema,
        "parent": parent,
        "deals": deals,
        "limits": limits,
        "recipes": choices,
        "skipped": skipped,
    }
    exp["id"] = identity(exp)
    write(root / ("plan.json" if a.dry_run else "experiment.json"), exp)
    return exp


def promote(rows, count):
    """Keep a capacity trial alive through the grace period even on a slow start."""
    ordered = sorted(rows, key=lambda r: -r["score"])
    keep = ordered[:count]
    slow = next((r for r in ordered if r["recipe"]["strategy"] in ("size", "architecture")), None)
    if slow and slow not in keep:
        keep.append(slow)
    return keep


def screen(run, choices, skipped):
    a = run.args
    grace = not (a.steps or a.seconds) and a.grace < a.updates
    stage = "grace" if grace else "screen"
    baseline = run.branch(CONTROL, stage)
    if not baseline:
        raise RuntimeError("control failed: " + str(run.failures))
    if a.automatic:
        path = run.root / "allocation.json"
        if not path.exists():
            # Price full training from a measured pilot. Leave room for evaluation,
            # slower policies, and a second control before trying combinations.
            per_update = baseline["training_s"] / a.grace
            arms = 2 + len(choices) + a.replicas * (1 + a.finalists)
            target = max(a.grace + 1, int(0.65 * run.budget.remaining / (per_update * arms)))
            write(path, {"updates": target, "pilot_s": per_update, "priced_arms": arms})
        a.updates = read(path)["updates"]
        for candidate in choices:
            if candidate["name"] == "decay":
                candidate["overrides"]["train.entropy_decay_end"] = a.updates
    if grace:
        pilot = baseline
        baseline = run.branch(CONTROL, "screen", previous=pilot)
        if not baseline:
            raise RuntimeError("control continuation failed: " + str(run.failures))
    evidence = diagnostics(run, baseline)
    choices = prioritize(run, choices, evidence)
    choices += screen_teacher(run, baseline, skipped)
    rows = []
    for recipe in choices:
        if recipe.get("shared") or recipe.get("planner") or recipe.get("multiplier") or recipe.get("teacher"):
            continue
        row = run.branch(recipe, stage)
        if row:
            rows.append(row)
    if grace:
        # Both neighboring sizes need a full screen. With only two alternatives,
        # eliminating one on the first update would make the second finalist useless.
        promoted = promote(rows, (len(rows) + 1) // 2)
        # A recall policy can look indistinguishable from guessing before
        # the first successful update. Give both memory controls a full trial.
        protected = {"memory"}
        if a.sizes == ["auto"]:
            protected.add("size")
        promoted.extend(
            r for r in rows if r["recipe"]["strategy"] in protected and r not in promoted
        )
        for row in rows:
            if row not in promoted:
                skipped[row["name"]] = "below successive-halving cutoff after grace"
        rows = [r for old in promoted if (r := run.branch(old["recipe"], "screen", previous=old))]
    for recipe in choices:
        if recipe.get("shared") or recipe.get("planner") or recipe.get("multiplier") or recipe.get("teacher"):
            row = run.branch(recipe, "screen", reuse=baseline if recipe.get("planner") or recipe.get("shared") else None)
            if row:
                rows.append(row)
    rows.sort(key=lambda r: -r["score"])
    combo = combine([r["recipe"] for r in rows if r["score"] > baseline["score"]])
    if combo:
        row = run.branch(combo, "screen")
        if row:
            rows.append(row)
            rows.sort(key=lambda r: -r["score"])
    finalists = []
    for row in rows:
        if a.inference_budget_ms and row["p95_ms"] > a.inference_budget_ms:
            skipped[row["name"]] = "screening p95 exceeds inference limit"
        elif len(finalists) >= a.finalists:
            skipped[row["name"]] = "outside finalist cutoff"
        else:
            finalists.append(row["recipe"])
    frozen = {
        "failures": run.failures.copy(),
        "finalists": finalists,
        "skipped": skipped,
        "scores": {r["name"]: r["score"] for r in [baseline, *rows]},
        "size_screen": {
            r["name"]: {key: r.get(key) for key in ("parameters", "score", "training_s", "p95_ms")}
            for r in [baseline, *rows]
            if r is baseline or r["recipe"]["strategy"] == "size"
        },
    }
    write(a.out / "selection-plan.json", frozen)
    return frozen


def aggregate(rows, decision):
    # Export the predetermined first replica. Never pick a seed by confirmation score.
    item = rows[0].copy()
    item.update(
        decision=decision,
        score=mean(r["score"] for r in rows),
        replicas=[
            {"seed": r["seeds"]["training"], "score": r["score"], "manifest": r["artifacts"]}
            for r in rows
        ],
        wall_s=mean(r["wall_s"] for r in rows),
        training_s=mean(r["training_s"] for r in rows),
        evaluation_s=mean(r["evaluation_s"] for r in rows),
        latency_ms=mean(r["latency_ms"] for r in rows),
        p95_ms=max(r["p95_ms"] for r in rows),
    )
    if all(r["peak_mb"] is not None for r in rows):
        item["peak_mb"] = max(r["peak_mb"] for r in rows)
    else:
        item["peak_mb"] = None
    return item


def confirm(run, frozen):
    run.reserve = 0
    a = run.args
    seeds = range(1, a.replicas + 1)
    base = [run.branch(CONTROL, "confirm", i) for i in seeds]
    if not all(base):
        fallback = read(a.out / "screen/control/0/manifest.json")
        return [aggregate([fallback], "baseline")]
    options = [aggregate(base, "baseline")]
    for candidate in frozen["finalists"]:
        rows = [
            run.branch(candidate, "confirm", i, reuse=base[i - 1] if candidate.get("planner") or candidate.get("shared") else None)
            for i in seeds
        ]
        if not all(rows):
            continue
        game = run.schema["game"]
        panel = run.exp["deals"]["confirmation"]
        evidence = paired(
            [opening_scores(game, panel, r["scores"]) for r in base],
            [opening_scores(game, panel, r["scores"]) for r in rows],
            a.minimum,
            looks=max(1, len(frozen["scores"]) - 1),
        )
        option = aggregate(rows, evidence["decision"])
        option["evidence"] = evidence
        for row in rows:
            row.update(decision=evidence["decision"], evidence=evidence)
            run.save(Path(row["artifacts"]), row)
        options.append(option)
    return options


def publish(run, frozen, options):
    a = run.args
    ranking = rank(options, a.objective, a.inference_budget_ms, a.memory_mb, run.device)
    winner = ranking["winner"]
    chosen = next((r for r in options if r["name"] == winner), None)
    for row in options:
        if row["name"] in ranking["frontier"]:
            folder = a.out / "deploy" / row["name"]
            checkpoint = folder / "player.aa"
            write(folder / "recipe.json", row)
            if not checkpoint.exists() or digest(checkpoint) != row["checkpoint_sha256"]:
                shutil.copy2(row["checkpoint"], checkpoint)
            player = str(checkpoint)
            if row["search"]:
                player = row["recipe"]["planner"] + ":" + player
            write(
                folder / "eval-argv.json",
                command(
                    a,
                    "eval",
                    "--player",
                    player,
                    "--envs",
                    1,
                    "--device",
                    run.device,
                    overrides=row["recipe"]["overrides"],
                ),
            )
    patch = chosen["recipe"]["overrides"] if chosen else {}
    if chosen and chosen["recipe"].get("teacher"):
        patch = patch | {"distill." + key: value for key, value in chosen["resolved"]["distill"].items()}
    write(a.out / "patch.json", patch)
    report = dict(
        **ranking,
        objective=a.objective,
        options=options,
        checkpoint=chosen["checkpoint"] if chosen else None,
        selection=frozen,
        failures=run.failures,
        cost=cost_report(run),
        experiment=run.exp["id"],
    )
    lines = [
        "# Optimization decision",
        "",
        f"Selected **{winner or 'no eligible player'}** for {a.objective}.",
        "",
        "Only independent confirmation can replace the control. Test deals remain reserved.",
        "",
        "| Player | Score | Decision | Paired interval | p95 ms | Training s | Evaluation s | Peak MB |",
        "|---|---:|---|---|---:|---:|---:|---:|",
    ]
    for r in options:
        interval = ", ".join(f"{x:.4f}" for x in r.get("evidence", {}).get("interval", []))
        lines.append(
            f"| {r['name']} | {r['score']:.4f} | {r['decision']} | {interval} | "
            f"{r['p95_ms']:.3f} | {r['training_s']:.2f} | {r['evaluation_s']:.2f} | {r['peak_mb']} |"
        )
    if len(frozen.get("size_screen", {})) > 1:
        lines += [
            "",
            "## Network sizes on selection deals",
            "",
            "| Player | Parameters | Score | Training s | p95 ms |",
            "|---|---:|---:|---:|---:|",
        ]
        for name, trial in frozen["size_screen"].items():
            lines.append(
                f"| {name} | {trial['parameters']} | {trial['score']:.4f} | "
                f"{trial['training_s']:.2f} | {trial['p95_ms']:.3f} |"
            )
    lines += ["", "## Evidence"]
    for r in options:
        scores = ", ".join(f"{v['score']:.3f}" for v in r["replicas"])
        enabled = ", ".join(k for k, v in r["assistance"].items() if v) or "none"
        lines += [
            "",
            f"**{r['name']}** — {r['recipe']['reason']}.",
            "",
            f"Replica scores {scores}. Active assistance groups include {enabled}.",
            f"Measured on {r['device']} at batch {r['batch']}. Parameters {r['parameters']}.",
        ]
    for title, items in [
        ("Screening", frozen["scores"]),
        ("Skipped", frozen["skipped"]),
        ("Rejected", ranking["rejected"]),
        ("Failures", run.failures),
    ]:
        lines += ["", "## " + title, ""] + [f"- {k} — {v}" for k, v in items.items()]
    lines += [
        "",
        f"Charged {report['cost']['spent_s']:.2f} seconds including failed work.",
        "Review patch.json before applying changes. The source configuration is unchanged.",
    ]
    (a.out / "decision.md").write_text("\n".join(lines) + "\n")
    write(a.out / "decision.json", report)
    return {"winner": winner, "checkpoint": report["checkpoint"], "report": str(a.out / "decision.md")}


def optimize(a):
    budget = Budget(a.out, a.budget_hours * 3600, a.memory_mb)
    exp = prepare(a, budget)
    if a.dry_run:
        return {"plan": str(a.out / "plan.json"), "recipes": exp["recipes"], "skipped": exp["skipped"]}
    run = Runner(a, budget, exp)
    path = a.out / "selection-plan.json"
    if path.exists():
        frozen = read(path)
        run.failures.update(frozen["failures"])
        if a.automatic:
            a.updates = read(a.out / "allocation.json")["updates"]
    else:
        profile(run)
        frozen = screen(run, exp["recipes"], exp["skipped"].copy())
    options = confirm(run, frozen)
    return publish(run, frozen, options)
