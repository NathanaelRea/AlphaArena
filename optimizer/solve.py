"""One budget for recipe search, confirmation and an independent checkpoint audit."""

import shlex
from pathlib import Path
from statistics import mean

from benchmarks.audit import check

from .budget import Budget
from .runner import command
from .scheduler import optimize
from .store import digest, identity, read, write
from .validation import opening_scores, paired


def freeze(root, decision):
    winner = decision["winner"]
    if not winner:
        raise RuntimeError("no confirmed player met the constraints, see decision.md")
    deploy = root / "deploy" / winner
    recipe = read(deploy / "recipe.json")
    checkpoint = deploy / "player.aa"
    if digest(checkpoint) != recipe["checkpoint_sha256"]:
        raise ValueError("deployment checkpoint changed")
    return {
        "experiment": decision["experiment"],
        "winner": winner,
        "checkpoint": str(checkpoint),
        "sha256": recipe["checkpoint_sha256"],
        "eval": read(deploy / "eval-argv.json"),
        "replicas": len(recipe["replicas"]),
        "parameters": recipe["parameters"],
        "mode": "search" if recipe["search"] else "direct",
        "assistance": recipe["assistance"],
    }


def audit_player(root, budget, name, argv, seeds, opponent, allow_cutoffs=False):
    output = root / "audit" / f"{name}.json"
    receipt = output.with_suffix(".receipt.json")
    cmd = [
        *argv,
        "--seeds",
        str(root / "audit.json"),
        "--json",
        str(output),
        "--quiet",
        "--record-actions",
    ]
    if opponent:
        cmd += ["--opponent", opponent]
    key = identity({"command": cmd, "seeds": seeds})
    if receipt.exists():
        record = read(receipt)
        if record["key"] != key or record["sha256"] != digest(output):
            raise ValueError(f"changed audit result for {name}")
    else:
        budget.run(f"audit-{name}", cmd)
    ev = read(output)
    audit_summary = check(ev, allow_cutoffs=allow_cutoffs)
    rows = ev["games_detail"]
    if (
        [r["seed"] for r in rows] != seeds
        or any(r["result"] < 0 for r in rows if not r["error"])
    ):
        raise ValueError(f"invalid audit panel for {name}")
    if not receipt.exists():
        write(receipt, {"key": key, "sha256": digest(output)})
    scores = [r["score"] for r in rows]
    return {
        "outcomes": audit_summary,
        "score": mean(scores),
        "scores": scores,
        "p95_ms": ev.get("p95_ms"),
        "greedy": ev.get("greedy"),
        "conditions": [
            [r["seat"], r["players"], r["opponent"], r["settings"]] for r in rows
        ],
        "by_seat": {
            str(s): mean(r["score"] for r in rows if r["seat"] == s)
            for s in sorted({r["seat"] for r in rows})
        },
    }


def inspect_play(args, frozen, budget, seeds, opponent):
    """Use the frozen player's inputs. Diagnostic search cannot affect selection."""
    if frozen["mode"] != "direct":
        return {"skipped": "Mistake reports support direct players only."}
    root = args.out
    folder = root / "mistakes"
    receipt = folder / "receipt.json"
    player = read(root / "deploy" / frozen["winner"] / "recipe.json")
    options = player["recipe"]["overrides"] | {
        "seeds.eval_file": str(root / "audit.json"),
    }
    argv = command(
        args,
        "report",
        "--checkpoint",
        frozen["checkpoint"],
        "--device",
        player["device"],
        "--games",
        args.mistakes,
        "--out",
        folder,
        "--quiet",
        overrides=options,
    )
    if opponent:
        argv += ["--opponent", opponent]
    key = identity({"command": argv, "frozen": frozen, "seeds": seeds})
    files = ("report.json", "report.md", "decisions.jsonl")
    if not receipt.exists():
        budget.run("audit-mistakes", argv)
    current = {"key": key, "files": {name: digest(folder / name) for name in files}}
    if receipt.exists() and read(receipt) != current:
        raise ValueError("changed mistake report")
    report = read(folder / "report.json")
    if (
        report["checkpoint"] != frozen["checkpoint"]
        or report["games"]["count"] != args.mistakes
        or report["games"]["errors"]
        or any(item["seed"] not in seeds[: args.mistakes] for item in report["items"])
    ):
        raise ValueError("mistake report does not match the audit panel")
    if not receipt.exists():
        write(receipt, current)
    return {"games": args.mistakes, "items": len(report["items"]), "argv": argv}


def audit(args, frozen, budget, exp):
    root = args.out
    seeds = exp["deals"]["audit"]
    has_bot = "reference_bot" in exp["schema"]["capabilities"]
    opponent = None
    if exp["schema"]["players"]["max"] > 1:
        opponent = "reference" if has_bot else "random"
    allow_cutoffs = getattr(args, "playtest", False)
    panels = {
        "selected": audit_player(
            root, budget, "selected", frozen["eval"], seeds, opponent, allow_cutoffs
        )
    }
    for baseline in ["random", "reference"] if has_bot else ["random"]:
        argv = command(args, "eval", "--player", baseline, "--envs", 1)
        row = audit_player(root, budget, baseline, argv, seeds, opponent, allow_cutoffs)
        if row["conditions"] != panels["selected"]["conditions"]:
            raise ValueError(
                f"unmatched audit settings or seat assignments for {baseline}"
            )
        game = exp["schema"]["game"]
        row["difference"] = paired(
            [opening_scores(game, seeds, row["scores"])],
            [opening_scores(game, seeds, panels["selected"]["scores"])],
            0,
        )
        panels[baseline] = row
    inspection = (
        inspect_play(args, frozen, budget, seeds, opponent) if args.mistakes else None
    )
    recipe = read(root / "deploy" / frozen["winner"] / "recipe.json")
    return {
        "replica_scores": [row["score"] for row in recipe["replicas"]],
        "mistakes": inspection,
        "frozen": frozen,
        "games": len(seeds),
        "opponent": opponent,
        "players": panels,
        "spent_s": budget.summary()["spent_s"],
    }


def markdown(result):
    f = result["frozen"]
    lines = [
        "# Independent playtest",
        "",
        f"Selected **{f['winner']}** with {f['parameters']:,} parameters and {f['mode']} play.",
        f"Selection used {f['replicas']} finalist training replica(s). "
        f"The exported checkpoint played {result['games']} separate validation games "
        + (
            f"against {result['opponent']} opponents."
            if result["opponent"]
            else "alone."
        ),
        "",
        "| Player | Wins | Mean score | Selected minus baseline | Paired 95% interval |",
        "|---|---:|---:|---:|---:|",
    ]
    scores = result.get("replica_scores", [])
    if len(scores) > 1:
        values = ", ".join(f"{v:.3f}" for v in scores)
        lines[4:4] = [
            "",
            (
                f"The selected recipe scored {values} across training runs before the audit. "
                "Only the first checkpoint plays the audit games below."
            ),
        ]
    for name, row in result["players"].items():
        delta, interval = "—", "—"
        if d := row.get("difference"):
            delta = f"{d['delta']:+.3f}"
            if d["standard_error"]:
                low, high = d["interval"]
                interval = f"[{low:+.3f}, {high:+.3f}]"
        lines.append(
            f"| {name} | {row['outcomes']['wins']}/{result['games']} | {row['score']:.3f} | {delta} | {interval} |"
        )
    lines += [
        "",
        (
            "Intervals describe variation across matched games for this checkpoint, grouping both seats of a chess or skirmish opening. "
            "Constant differences have no empirical variance estimate. "
            "See [recipe selection](decision.md) for variation across training replicas and failed trials."
        ),
        "",
        f"Charged {result['spent_s']:.2f} job seconds including auditing. Reserved test games remain untouched.",
        "",
        "## Play the selected checkpoint",
        "",
        "```bash",
        shlex.join(f["eval"]),
        "```",
    ]
    flagged = {}
    for name, row in result["players"].items():
        counts = row["outcomes"]
        reasons = []
        if counts["review"]:
            reasons.append(f"{counts['wins']}/{counts['games']} overall")
        for seat, values in sorted(counts["review_seats"].items()):
            reasons.append(f"{values['wins']}/{values['games']} in {seat}")
        if reasons:
            flagged[name] = ", ".join(reasons)
    if flagged:
        lines.extend(
            [
                "",
                "## Near-perfect results to review",
                "",
                (
                    "These players won at least 99% of games overall or in a seat. Check the sample size, "
                    "difficulty and opponent. Repeat on fresh openings and rotate seats before drawing conclusions."
                ),
                "",
                *(f"- **{name}** won {reason}." for name, reason in flagged.items()),
                "",
                "Replay the flagged games with the same simulator and settings.",
                "",
                "```bash",
            ]
        )
        for name in flagged:
            lines.append(
                shlex.join(
                    [
                        "python3",
                        "-m",
                        "benchmarks.audit",
                        str(
                            Path(f["checkpoint"]).parents[2] / "audit" / f"{name}.json"
                        ),
                        "--replay",
                        f["eval"][2],
                    ]
                )
            )
        lines.append("```")
    if inspection := result.get("mistakes"):
        if "skipped" in inspection:
            lines.extend(["", inspection["skipped"]])
        else:
            lines.extend(
                [
                    "",
                    "## Review decisions",
                    "",
                    (
                        f"[Mistake report](mistakes/report.md) with {inspection['items']} ranked items "
                        f"from {inspection['games']} audit games. Lookahead can use hidden state for diagnosis. "
                        "These alternatives are hypotheses for another experiment."
                    ),
                ]
            )
    return "\n".join(lines) + "\n"


def solve_game(args):
    """Lock the selected checkpoint before scoring any audit game."""
    root = args.out
    total = args.budget_hours * 3600
    args.budget_hours *= 0.85
    path = root / "audit" / "frozen.json"
    if path.exists():
        if not args.resume:
            raise ValueError("existing solve requires --resume")
        # Verify the request and deployed artifacts without re-ranking on audit outcomes.
        from .scheduler import prepare

        exp = prepare(args, Budget(root, total, args.memory_mb))
        frozen = read(path)
        if (
            exp["id"] != frozen["experiment"]
            or freeze(root, read(root / "decision.json")) != frozen
        ):
            raise ValueError("changed selection after audit freeze")
    else:
        result = optimize(args)
        if args.dry_run:
            return result
        exp = read(root / "experiment.json")
        frozen = freeze(root, read(root / "decision.json"))
        write(path, frozen)
    result = audit(args, frozen, Budget(root, total, args.memory_mb), exp)
    write(root / "solve.json", result)
    (root / "solve.md").write_text(markdown(result))
    return {
        "winner": frozen["winner"],
        "checkpoint": frozen["checkpoint"],
        "score": result["players"]["selected"]["score"],
        "report": str(root / "solve.md"),
    }
