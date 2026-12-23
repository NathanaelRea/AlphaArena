"""Retrain both sides of a screened balance change, then cross policies and rules."""

import argparse
import tomllib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from statistics import fmean

from benchmarks.audit import replay
from benchmarks.league_history.native import Native, NativeError
from optimizer.store import digest, read, write
from optimizer.validation import paired

from . import grouped, index, metrics, scalar


def plan(args):
    report = read(args.screen / "report.json")
    selection = read(args.screen / "selection.json")
    if any(report[k] != v for k, v in selection.items()):
        raise ValueError("report differs from the frozen selection")
    base, candidate = selection["base"], selection["winner"]
    rule = selection["rule"]
    if (
        candidate == base
        or report["recommendation"] != candidate
        or report["verdict"] != "confirmed_closer"
    ):
        raise ValueError("need a confirmed fixed-policy change")
    config = Path(report["config"])
    cfg = tomllib.loads(config.read_text())
    seeds = cfg["seeds"]
    start = report["confirmation"]["last_seed"] + 1
    stop = start + args.games
    size = report["block_size"]
    if (
        args.replicas < 2
        or args.steps < 1
        or args.seed < 0
        or args.games < 2 * size
        or start % size
        or args.games % size
        or seeds.get("eval_file")
        or start < seeds["eval_start"]
        or stop
        > min(
            seeds["eval_start"] + seeds["eval_count"],
            seeds["test_start"],
            seeds["train_start"],
        )
    ):
        raise ValueError(
            "need two training seeds and a fresh complete panel inside validation"
        )
    original = read(args.screen / "confirmation-0.json")
    if original["settings"] != {**cfg["settings"]["eval"], rule: scalar(base)}:
        raise ValueError("evaluation settings changed since screening")
    return {
        "config": str(config),
        "config_hash": digest(config),
        "screen_hash": digest(args.screen / "report.json"),
        "game": report["game"],
        "schema_hash": report["schema_hash"],
        "rule": rule,
        "rules": [base, candidate],
        "direction": selection["direction"],
        "players": report["players"],
        "block_size": size,
        "start": start,
        "games": args.games,
        "steps": args.steps,
        "seeds": list(range(args.seed, args.seed + args.replicas)),
    }


def train(native, folder, spec, seed, arm):
    value = spec["rules"][arm]
    checkpoint = folder / "checkpoints/latest.aa"
    receipt = folder / "receipt.json"
    if not folder.exists():
        if digest(spec["config"]) != spec["config_hash"]:
            raise ValueError("config changed before training")
        opts = [
            f"train.seed={seed}",
            "train.total_updates=0",
            "train.time_limit_minutes=0",
            f"train.total_env_steps={spec['steps']}",
            "eval.background=false",
            "hints.lookahead.enabled=false",
            f"settings.train.{spec['rule']}={value}",
            f"settings.eval.{spec['rule']}={value}",
        ]
        native.run(
            [
                "train",
                spec["config"],
                "--run-dir",
                str(folder),
                *(x for opt in opts for x in ("--set", opt)),
            ]
        )
    summary = read(folder / "summary.json")
    run = read(folder / "run.json")
    cfg = run["config"]
    if (
        run["schema_hash"] != spec["schema_hash"]
        or cfg["train"]["seed"] != seed
        or any(
            cfg["settings"][k][spec["rule"]] != scalar(value) for k in ("train", "eval")
        )
        or summary["stop_reason"] != "total_env_steps"
        or not spec["steps"] <= summary["env_steps"] <= spec["steps"] * 1.1
        or any(summary["totals"][k] for k in ("errors", "skipped", "truncated"))
    ):
        raise ValueError(f"invalid training result in {folder}")
    result = {
        "seed": seed,
        "rule": value,
        "steps": summary["env_steps"],
        "version": summary["version"],
        "checkpoint": str(checkpoint),
        "sha256": digest(checkpoint),
    }
    if receipt.exists() and read(receipt) != result:
        raise ValueError(f"checkpoint changed in {folder}")
    write(receipt, result)
    return result


def prepare(args):
    spec = plan(args)
    path = args.out / "plan.json"
    if path.exists():
        if read(path) != spec:
            raise ValueError("experiment changed, use a new output directory")
    elif args.out.exists():
        raise ValueError("output directory has no plan")
    else:
        write(path, spec)

    def pair(seed):
        pair_dir = args.out / str(seed)
        for arm in (seed % 2, 1 - seed % 2):
            train(Native(), pair_dir / str(arm), spec, seed, arm)
            print(f"Finished seed {seed}, {spec['rules'][arm]}", flush=True)

    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        list(pool.map(pair, spec["seeds"]))
    # Native training expands defaults and settings. Compare the realized recipe,
    # including anything inherited from an existing run directory.
    recipe = None
    for seed in spec["seeds"]:
        for arm in (0, 1):
            run = read(args.out / str(seed) / str(arm) / "run.json")
            cfg = run["config"]
            del cfg["train"]["seed"]
            for mode in ("train", "eval"):
                del cfg["settings"][mode][spec["rule"]]
            if recipe is not None and recipe != cfg:
                raise ValueError("training recipes differ beyond seed and rule")
            recipe = cfg
    return spec


def contrasts(control, changed, direction, fair):
    """Account for shared openings and training seeds in both no-overshoot tests."""

    def oriented(matrix, sign):
        return [[direction * sign * (score - fair) for score in row] for row in matrix]

    a = oriented(control, 1)
    b = oriented(changed, 1)
    movement = paired(b, a, 0, looks=2)
    margin = paired(oriented(changed, -1), a, 0, looks=2)
    passed = all(
        x["standard_error"] > 0 and x["interval"][0] > 0 for x in (movement, margin)
    )
    return {
        "directional_gain": movement,
        "overshoot_margin": margin,
        "verdict": "confirmed_closer" if passed else "inconclusive",
    }


def evaluate_arm(folder, spec, receipt, rule_arm):
    player = receipt["checkpoint"]
    if digest(spec["config"]) != spec["config_hash"]:
        raise ValueError("config changed before evaluation")
    if digest(player) != receipt["sha256"]:
        raise ValueError("checkpoint changed before evaluation")
    panel = range(spec["start"], spec["start"] + spec["games"])
    value = spec["rules"][rule_arm]
    path = folder / f"evaluation-{rule_arm}.json"
    native = Native()
    native.run(
        [
            "eval",
            spec["config"],
            "--player",
            player,
            "--opponent",
            player,
            "--seat",
            "0",
            "--seeds",
            str(len(panel)),
            "--settings",
            f"{spec['rule']}={value}",
            "--set",
            f"seeds.eval_start={panel.start}",
            "--set",
            f"seeds.eval_count={len(panel)}",
            "--set",
            "hints.lookahead.enabled=false",
            "--record-actions",
            "--json",
            str(path),
        ]
    )
    data = read(path)
    if (
        data["game"] != spec["game"]
        or data["schema_hash"] != spec["schema_hash"]
        or data["version"] != receipt["version"]
        or data["checkpoint"] != player
        or data["seed_split"] != "validation"
        or not data["greedy"]
        or data["assistance"]["search"]["enabled"]
    ):
        raise ValueError("unexpected model or inference mode")
    rows = index(data, panel, player, spec["rule"], value)
    expected = tomllib.loads(Path(spec["config"]).read_text())["settings"]["eval"] | {
        spec["rule"]: scalar(value)
    }
    if any(
        row["settings"] != expected or row["players"] != spec["players"] for row in rows
    ):
        raise ValueError("unexpected game settings")
    audit = replay(data, spec["config"], native.binary)
    size = spec["block_size"]
    stats = metrics(rows, size)
    stats.update(
        actions=audit["actions"],
        initial_views=audit["initial_views"],
        raw=str(path),
        scalars=outcome_means([r["scalars"] for r in rows]),
        review=audit["review"],
        assistance_mismatches=data.get("assistance_mismatches", []),
    )
    return stats, grouped([r["score"] for r in rows], size)


def outcome_means(rows):
    """Average the terminal scalars for the measured seat, with equal row weights."""
    fields = rows[0].keys()
    if any(row.keys() != fields for row in rows):
        raise ValueError("inconsistent outcome scalars")
    return {key: fmean(row[key] for row in rows) for key in sorted(fields)}


def markdown(report):
    spec = report["plan"]
    lines = [
        f"# {spec['game']} after retraining",
        "",
        f"Training seeds {spec['seeds'][0]}–{spec['seeds'][-1]}, validation seeds {spec['start']}–{spec['start'] + spec['games'] - 1}.",
        "Each model played every seat. Scores are averaged across training runs.",
        "",
        "| Trained on | Played on | Seat scores | Mean steps | Shared outcomes |",
        "|---|---|---|---:|---:|",
    ]
    for cell in report["cells"]:
        scores = ", ".join(f"{s:.1%}" for s in cell["scores"])
        lines.append(
            f"| {cell['trained']} | {cell['played']} | {scores} | {cell['mean_steps']:.2f} | {cell['shared']:.1%} |"
        )
    fields = report["cells"][0]["scalars"]
    if fields:
        lines.extend(
            [
                "",
                "## Seat zero terminal outcomes",
                "",
                "Means over all games and training seeds. Binary outcomes are fractions.",
                "",
                "| Scalar | "
                + " | ".join(f"{c['trained']} → {c['played']}" for c in report["cells"])
                + " |",
                "|---|" + "---:|" * len(report["cells"]),
            ]
        )
        for field in fields:
            lines.append(
                f"| {field} | "
                + " | ".join(f"{c['scalars'][field]:.4f}" for c in report["cells"])
                + " |"
            )
    lines += [
        "",
        "## Matched training and evaluation rules",
        "",
        "| Training seed | Control steps | Candidate steps | Control seat 0 | Candidate seat 0 |",
        "|---:|---:|---:|---:|---:|",
    ]
    for a, b in zip(
        report["cells"][0]["runs"], report["cells"][3]["runs"], strict=True
    ):
        lines.append(
            f"| {a['seed']} | {a['steps']} | {b['steps']} | {a['seat_scores'][0]:.1%} | {b['seat_scores'][0]:.1%} |"
        )
    alerts = [r for cell in report["cells"] for r in cell["runs"] if r["review"]]
    if alerts:
        lines.extend(["", "## At least 99% outright wins for seat zero", ""])
        for row in alerts:
            lines.append(
                f"- {row['first_wins']}/{row['games']} in `{row['raw']}`. Repeat with the seats swapped and independent opponents."
            )
    lines += [
        "",
        "## Paired contrasts",
        "",
        "Intervals adjusted for two comparisons.",
        "",
    ]
    for label, key in (
        ("Movement", "directional_gain"),
        ("Overshoot margin", "overshoot_margin"),
    ):
        result = report["comparison"][key]
        lo, hi = result["interval"]
        interval = (
            f"{lo:+.1%} to {hi:+.1%}"
            if result["standard_error"] > 0
            else "no observed variation"
        )
        lines.append(f"- {label} {result['delta']:+.1%} ({interval})")
    lines += [
        "",
        f"Result `{report['comparison']['verdict']}`. This tests average first-seat balance under this training recipe. Check the individual seeds, other seats and draws before adopting a rule.",
        "",
    ]
    return "\n".join(lines)


def evaluate(out, spec):
    cells = []
    panels = []
    for arm in (0, 1):
        for variant in (0, 1):
            runs = []
            scores = []
            for seed in spec["seeds"]:
                folder = out / str(seed) / str(arm)
                receipt = read(folder / "receipt.json")
                stats, row = evaluate_arm(folder, spec, receipt, variant)
                runs.append(receipt | stats)
                scores.append(row)
            panels.append(scores)
            cells.append(
                {
                    "trained": spec["rules"][arm],
                    "played": spec["rules"][variant],
                    "scores": [
                        fmean(col)
                        for col in zip(*(r["seat_scores"] for r in runs), strict=True)
                    ],
                    "mean_steps": fmean(r["mean_steps"] for r in runs),
                    "shared": fmean(r["shared_outcomes"] / spec["games"] for r in runs),
                    "scalars": outcome_means([r["scalars"] for r in runs]),
                    "runs": runs,
                }
            )
    outcome_means([cell["scalars"] for cell in cells])  # Validate shared fields.
    result = contrasts(panels[0], panels[3], spec["direction"], 1 / spec["players"])
    report = {"plan": spec, "cells": cells, "comparison": result}
    write(out / "report.json", report)
    summary = markdown(report)
    (out / "report.md").write_text(summary)
    print(summary)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("screen", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--seed", type=int, default=8000)
    p.add_argument("--replicas", type=int, default=4)
    p.add_argument("--games", type=int, default=512)
    p.add_argument("--steps", type=int, default=420000)
    p.add_argument("--jobs", type=int, default=1)
    p.add_argument("--train-only", action="store_true")
    args = p.parse_args()
    try:
        spec = prepare(args)
        if not args.train_only:
            evaluate(args.out, spec)
    except (ValueError, OSError, KeyError, NativeError) as error:
        p.error(str(error))


if __name__ == "__main__":
    main()
