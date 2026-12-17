"""Collect native diagnostics on training and selection seeds only."""

import json
import sys
from pathlib import Path

from .discovery import diagnose, proposals
from .runner import BINARY, command
from .store import read, write


def profile(run):
    run.task(run.root, "profile", [sys.executable, "-m", "optimizer.probe", str(run.root)])
    return read(run.root / "profile.json")


def diagnostics(run, baseline):
    folder = run.root / "diagnostics"
    folder.mkdir(exist_ok=True)
    records = []
    for stage in ("grace", "screen"):
        path = run.root / stage / "control/0/eval-0.json"
        if path.exists():
            records.append(read(path))
    (folder / "eval.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))
    run.task(
        folder, "plateau", [str(BINARY), "plateau", str(folder), "--json", str(folder / "plateau.json")]
    )
    report = {
        "plateau": read(folder / "plateau.json"),
        "eval_history": records,
        "run_dir": str(folder),
        "metrics": [json.loads(line) for line in Path(baseline["curve"]).read_text().splitlines()],
    }
    try:
        run.task(
            folder,
            "report",
            command(
                run.args,
                "report",
                "--checkpoint",
                baseline["checkpoint"],
                "--games",
                min(run.args.games, 2),
                "--top",
                3,
                "--rollouts",
                1,
                "--out",
                folder,
                "--quiet",
            ),
        )
        report["mistake_report"] = read(folder / "report.json")
    except RuntimeError as error:
        report["unavailable"] = str(error)
    write(folder / "evidence.json", report)
    return report


def history_rows(run):
    """Only local confirmation outcomes with a matching selection-independent control."""
    source = run.args.history
    if not source or run.args.no_history:
        return []
    if not source.is_dir():
        raise ValueError("--history must name a directory containing optimizer runs")
    rows = []
    for path in sorted(source.rglob("decision.json")):
        if path.parent.resolve() == run.root or not (path.parent / "profile.json").exists():
            continue
        decision = read(path)
        for option in decision.get("options", []):
            if option.get("split") != "confirmation" or "evidence" not in option:
                continue
            rows.append(
                {
                    "run_id": option["id"],
                    "profile": read(path.parent / "profile.json"),
                    "game": option["game"],
                    "game_version": option["game_version"],
                    "objective": option["objective"],
                    "assistance": option["assistance"],
                    "budget": option["budget"],
                    "split": "confirmation",
                    "strategy": option["name"],
                    "overrides": option["recipe"]["overrides"],
                    "delta": option["evidence"]["delta"],
                }
            )
    return rows


def prioritize(run, choices, evidence):
    path = run.root / "proposals.json"
    if path.exists():
        return read(path)["ordered"]
    prof = read(run.root / "profile.json")
    history = history_rows(run)
    suggestions = proposals(
        run.cfg,
        prof,
        evidence,
        objective=run.args.objective,
        budget=run.exp["limits"],
        history=history,
        use_history=bool(history),
    )
    # A history row can influence order only. Never execute a stored command or
    # allow historical edits to bypass the current strategy or size filters.
    scores = {}
    for recipe in choices:
        best = 0
        for hint in suggestions:
            edits = hint["overrides"]
            match = recipe["overrides"] and edits == recipe["overrides"]
            overlap = edits.keys() & recipe["overrides"].keys()
            if recipe.get("multiplier") and "train.total_updates" in edits:
                overlap = True
            if match or overlap:
                priority = hint["priority"] * (2 if match else 1)
                if priority > best:
                    recipe["proposal"] = hint
                    best = priority
        scores[recipe["name"]] = best
    ordered = sorted(choices, key=lambda r: -scores[r["name"]])
    write(
        path,
        {"diagnosis": diagnose(run.cfg, prof, evidence), "suggestions": suggestions, "ordered": ordered},
    )
    return ordered


def screen_teacher(run, baseline, skipped):
    """Use only selection deals and require positive paired evidence before collecting labels."""
    if "teacher" not in run.args.strategies:
        skipped["teacher"] = "excluded by strategy filter"
        return []
    teachers = run.args.teacher or (
        ["reference"] if "reference_bot" in run.schema["capabilities"] else []
    )
    if not teachers:
        skipped["teacher"] = "no reference bot or explicit teacher"
        return []
    folder = run.root / "teachers"
    folder.mkdir(exist_ok=True)
    options = [v for spec in teachers for v in ("--teacher", spec)]
    edits = {
        "teacher.games": run.args.games,
        "teacher.min_gain": run.args.minimum,
        "seeds.eval_file": str(run.root / "selection.json"),
    }
    try:
        run.task(
            folder,
            "rank",
            command(
                run.args,
                "teacher-rank",
                "--student",
                baseline["checkpoint"],
                *options,
                "--out",
                folder,
                overrides=edits,
            ),
        )
        trial = read(folder / "teachers.json")
    except RuntimeError as e:
        skipped["teacher"] = str(e)
        return []
    if trial["decision"] != "use" or trial["ranking"][0]["status"] != "strong":
        skipped["teacher"] = trial["reason"]
        return []
    from .recipes import recipe

    return [
        recipe(
            "hybrid",
            "teacher",
            {},
            trial["reason"],
            teacher=trial["recommended"],
            information=trial["ranking"][0]["observation"],
        )
    ]
