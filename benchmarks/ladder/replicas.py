"""Compare two sets of final checkpoint ladders paired by training seed and games."""

import argparse
import json
from pathlib import Path
from statistics import fmean

from optimizer.validation import opening_scores, paired

from . import LEVELS, compare


def read(path):
    return json.loads(path.read_text())


def load_panel(folder):
    report = read(folder / "report.json")
    game = report["game"]
    seeds = range(report["first"], report["last"] + 1)
    levels = {level.name: level for level in LEVELS[game]}
    if "curve" in report:
        raise ValueError("supply final checkpoint ladders without --curve")
    samples = {}
    identity = None
    for entry in report["levels"]:
        name = entry["level"]
        if name not in levels or name in samples:
            raise ValueError("unknown or repeated level")
        data = read(folder / f"{name}-player.json")
        if (
            data["game"] != game
            or data["errors"]
            or data["seed_split"] != "validation"
            or data["version"] != report["versions"]["player"]
            or data["player"] != "model"
        ):
            raise ValueError(f"expected model validation games in {folder}")
        current = (data["checkpoint"], data["schema_hash"], data["greedy"], data["ema"])
        if identity and identity != current:
            raise ValueError(f"checkpoint or evaluation mode changed within {folder}")
        identity = current
        # Recheck the original rows instead of trusting an aggregate or rounded table.
        compare(
            levels[name],
            data,
            data,
            seeds,
            paired_openings=game in ("chess", "skirmish"),
        )
        rows = sorted(data["games_detail"], key=lambda r: r["seed"])
        if any(row["result"] < 0 for row in rows):
            raise ValueError(f"unfinished game in {folder}")
        samples[name] = {
            "conditions": [row["settings"] for row in rows],
            "scores": opening_scores(game, seeds, [row["score"] for row in rows]),
        }
    if not identity:
        raise ValueError("empty ladder")
    run = Path(identity[0]).parent.parent
    meta, summary = read(run / "run.json"), read(run / "summary.json")
    if (
        meta["schema_hash"] != identity[1]
        or summary["version"] != report["versions"]["player"]
        or any(summary["totals"][key] for key in ("errors", "truncated", "skipped"))
    ):
        raise ValueError(
            f"need clean final checkpoints and matching game schemas in {run}"
        )
    return {
        "game": game,
        "schema": identity[1],
        "mode": identity[2:],
        "range": seeds,
        "samples": samples,
        "seed": meta["seeds"]["train_seed"],
        "steps": summary["env_steps"],
        "checkpoint": identity[0],
    }


def analyze(pairs):
    if len(pairs) < 2:
        raise ValueError("need at least two pairs of training runs")
    first = pairs[0][0]
    names = list(first["samples"])
    seeds = set()
    trials = []
    for control, candidate in pairs:
        if control["seed"] != candidate["seed"] or control["seed"] in seeds:
            raise ValueError("use matching training seeds, each pair distinct")
        seeds.add(control["seed"])
        for panel in (control, candidate):
            if any(panel[k] != first[k] for k in ("game", "schema", "range", "mode")):
                raise ValueError(
                    "mismatched game, schema, validation range or evaluation mode"
                )
            if panel["samples"].keys() != first["samples"].keys() or any(
                panel["samples"][n]["conditions"] != first["samples"][n]["conditions"]
                for n in names
            ):
                raise ValueError("mismatched levels or evaluation settings")
        steps = [control["steps"], candidate["steps"]]
        trials.append(
            {
                "seed": control["seed"],
                "steps": steps,
                "matched": min(steps) > 0 and max(steps) <= 1.1 * min(steps),
                "checkpoints": [control["checkpoint"], candidate["checkpoint"]],
            }
        )
    matched = all(t["matched"] for t in trials)
    levels = {}
    for name in names:
        a, b = [[pair[i]["samples"][name]["scores"] for pair in pairs] for i in (0, 1)]
        evidence = paired(a, b, 0, looks=len(names))
        # With constant observed changes the variance estimate collapses.
        decision = (
            evidence["decision"] if evidence["standard_error"] else "inconclusive"
        )
        levels[name] = {
            "control": fmean(map(fmean, a)),
            "candidate": fmean(map(fmean, b)),
            "evidence": evidence,
            "decision": decision if matched else "budget mismatch",
            "deltas": [fmean(y) - fmean(x) for x, y in zip(a, b, strict=True)],
        }
    return {
        "game": first["game"],
        "first": first["range"].start,
        "last": first["range"].stop - 1,
        "trials": trials,
        "levels": levels,
    }


def markdown(result):
    lines = [
        f"# {result['game']} across training runs",
        "",
        f"{len(result['trials'])} paired training seeds, validation seeds {result['first']}–{result['last']}.",
        "Intervals account for shared games, training seeds and the number of levels.",
        "An em dash means no observed variation. Each pair must match training steps within 10%.",
        "",
        "| Level | Control | Candidate | Change | Adjusted interval | Decision |",
        "|---|---:|---:|---:|---|---|",
    ]
    for name, row in result["levels"].items():
        ev = row["evidence"]
        lo, hi = ev["interval"]
        ci = f"[{lo:+.3f}, {hi:+.3f}]" if ev["standard_error"] else "—"
        lines.append(
            f"| {name} | {row['control']:.3f} | {row['candidate']:.3f} | {ev['delta']:+.3f} | {ci} | {row['decision']} |"
        )
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--pair",
        action="append",
        type=Path,
        required=True,
        nargs=2,
        metavar=("CONTROL", "CANDIDATE"),
    )
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    try:
        report = analyze([(load_panel(a), load_panel(b)) for a, b in args.pair])
        args.out.mkdir(parents=True)
        (args.out / "report.json").write_text(
            json.dumps(report, indent=2, allow_nan=False) + "\n"
        )
        (args.out / "report.md").write_text(markdown(report))
    except (KeyError, ValueError, OSError) as error:
        parser.error(str(error))
    print(markdown(report))


if __name__ == "__main__":
    main()
