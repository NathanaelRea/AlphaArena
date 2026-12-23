"""Budgeted playtesting after the checkpoint and its independent audit are frozen."""

import json
import shlex
import signal
import sys
from collections import defaultdict
from pathlib import Path

from benchmarks.audit.branches import (
    branch,
    diagnostic_branches,
    review,
    simulator_options,
)
from benchmarks.audit.worlds import worlds

from .budget import Budget
from .runner import BINARY
from .solve import solve_game
from .store import digest, identity, read, write


def stability(root):
    groups = defaultdict(list)
    for path in sorted(root.glob("confirm/*/*/manifest.json")):
        m = read(path)
        groups[m["name"]].append(
            {
                "seed": m["seeds"]["training"],
                "status": m["status"],
                "score": m.get("score"),
                "error": m.get("error"),
                "path": str(path),
            }
        )
    result = {}
    for name, rows in groups.items():
        scores = [r["score"] for r in rows if r["status"] == "complete"]
        low = min(scores, default=None)
        high = max(scores, default=None)
        result[name] = {
            "runs": rows,
            "minimum": low,
            "maximum": high,
            "failure_rate": 1 - len(scores) / len(rows),
            "possible_collapse": len(scores) > 1 and high - low >= 0.5 and low <= 0.1,
        }
    return result


def inspect(root, seconds):
    data = read(root / "audit/selected.json")
    exp = read(root / "experiment.json")
    args = exp["request"]
    selected = read(root / "solve.json")
    argv = selected["frozen"]["eval"].copy()
    if selected["opponent"]:
        argv += ["--opponent", selected["opponent"]]
    result = review(data, args["config"], limit=args["branches"], overrides=args["set"])
    decisions = result.pop("decisions")
    write(root / "inspection.json", result)
    budget = Budget(root / "replay", seconds, args["memory_mb"])
    changes = branch(root / "replay", budget, argv, data, decisions)
    if steps := result["diagnostic_steps"]:
        diagnosis = diagnostic_branches(
            root / "replay/cutoffs", budget, argv, data, steps
        )
        result["diagnosis"] = {k: v for k, v in diagnosis.items() if k != "traces"}
    result["branches"] = {k: v for k, v in changes.items() if k != "traces"}
    caps = set(exp["schema"]["capabilities"])
    if {"observation_key", "state_key", "sample_hidden"} <= caps:
        result["privacy"] = worlds(
            data, args["config"], BINARY, 2, overrides=args["set"]
        )
    write(root / "inspection.json", result)


def phase(root, budget, name, module, output):
    path = root / output
    receipt = root / (name + ".receipt.json")
    if receipt.exists():
        files = read(receipt)
        if not files or any(digest(root / f) != sha for f, sha in files.items()):
            raise ValueError(f"changed {name} evidence")
    else:
        # Includes Python orchestration and all child processes in the parent charge.
        # The parent already paid for prior attempts. The child ledger includes
        # those same attempts, so its ceiling is prior spend plus the new allowance.
        child = root / ("replay" if name == "inspect" else "rules")
        spent = Budget(child, 0).summary()["spent_s"]
        budget.run(
            name,
            [sys.executable, "-m", module, str(root), str(spent + budget.remaining)],
        )
        artifacts = [path]
        if name == "inspect":
            artifacts += list((root / "replay").rglob("*.json"))
        else:
            artifacts += list((root / "rules").rglob("*.json")) + list(
                (root / "rules").rglob("latest.aa")
            )
        write(receipt, {str(f.relative_to(root)): digest(f) for f in artifacts})
    return read(path)


def classify(audit, runs, design):
    findings = []

    def add(kind, evidence):
        findings.append({"category": kind, "evidence": evidence})

    if audit.get("privacy", {}).get("failures"):
        add(
            "simulator defect",
            "Matched views differ in planning or bot behavior. Check randomized bots and declared reveals.",
        )
    if audit.get("audit", {}).get("cutoffs"):
        add("misleading measurement", "Decision limits censored outcomes.")
    if any(r["possible_collapse"] for r in runs.values()):
        add(
            "misleading measurement",
            "Training replicas diverged from near zero by at least 50 points.",
        )
    if audit.get("branches", {}).get("effects", {}).get("gained"):
        add(
            "strategy failure",
            "An alternative move turned a loss into a win under the same continuation policy.",
        )
    if audit.get("diagnosis", {}).get("effects", {}).get("gained"):
        add(
            "strategy failure",
            "Changing a move at the start of a repeated cutoff rescued at least one game in hindsight.",
        )
    if any(d.get("survived") for d in [design, *design.get("other_candidates", [])]):
        add(
            "rule exploit",
            "A rule change reduced the measured problem on frozen and retrained players.",
        )
    if audit.get("cycles"):
        add(
            "rule exploit",
            "The same simulator state recurred. See the shortest recorded cycles in inspection.json.",
        )
    return findings


def render(root, report):
    frozen = report["player"]
    review = report["inspection"]
    lines = [
        "# Playtest",
        "",
        f"Selected **{frozen['winner']}**. Charged {report['spent_s']:.2f} seconds. Reserved test games were excluded.",
        "",
        "~~~sh",
        shlex.join(frozen["eval"]),
        "~~~",
        "",
        "[Strength and baselines](solve.md) · [Selection and failures](decision.md) · [Machine-readable report](playtest.json)",
        "",
        "## Findings to reproduce",
        "",
    ]
    for f in report["findings"]:
        lines.append(f"- **{f['category']}** — {f['evidence']}")
    if not report["findings"]:
        lines.append(
            "No alert crossed the screening thresholds. This does not establish balance."
        )
    for name, error in report["incomplete"].items():
        lines.append(f"- **Incomplete {name}** — {error}")
    lines += [
        "",
        "## Training replicas",
        "",
        "| Recipe | Scores | Failed | Collapse alert |",
        "|---|---|---:|---|",
    ]
    for name, r in report["stability"].items():
        scores = ", ".join(
            str(round(m["score"], 3)) if m["status"] == "complete" else m["status"]
            for m in r["runs"]
        )
        lines.append(
            f"| {name} | {scores} | {r['failure_rate']:.0%} | {r['possible_collapse']} |"
        )
    if review:
        lines += [
            "",
            "## Strategies",
            "",
            "| Choice | Taken | Offered |",
            "|---|---:|---:|",
        ]
        for r in review["choices"][:20]:
            lines.append(f"| {r['move']} | {r['chosen']} | {r['offers']} |")
        for label, threshold in [
            ("Frequently chosen", lambda v: v >= 0.9),
            ("Rarely chosen", lambda v: v <= 0.05),
        ]:
            moves = [
                r["move"]
                for r in review["choices"]
                if r["offers"] >= 4 and threshold(r["rate"])
            ]
            if moves:
                lines += [
                    "",
                    f"{label} with at least four opportunities — {', '.join(moves[:10])}.",
                ]
        lines += [
            "",
            "## Failures by opening and seat",
            "",
            "| Seed | Seat | First choice | Score | Decisions |",
            "|---:|---:|---|---:|---:|",
        ]
        losses = sorted(
            (r for r in review["openings"] if r["score"] < 1), key=lambda r: r["steps"]
        )
        for r in losses[:30]:
            lines.append(
                f"| {r['seed']} | {r['seat']} | {r['opening']} | {r['score']:.3f} | {r['steps']} |"
            )
        lines += ["", "[All openings and repetition evidence](inspection.json)"]
        if p := review.get("privacy"):
            lines += [
                "",
                f"Privacy probe **{p['status']}** across {p['midgame_pairs']} matched midgame pairs and {p['matched_draws']} matched draws.",
            ]
        if e := review.get("branches", {}).get("effects"):
            lines += [
                "",
                f"[Reproduction traces](replay/traces.json) cover {e['games']} openings. Gained {len(e['gained'])} wins and sacrificed {len(e['sacrificed'])}. The initial alternative is the next legal action, selected before seeing the outcome.",
            ]
            command = [
                "python3",
                "-m",
                "benchmarks.audit.reproduce",
                str(root / "replay/traces.json"),
                frozen["eval"][2],
                *(v for s in simulator_options(frozen["eval"]) for v in ("--set", s)),
            ]
            lines += ["", "~~~sh", shlex.join(command), "~~~"]
        if d := review.get("diagnosis", {}).get("effects"):
            lines += [
                "",
                f"[Cutoff diagnoses](replay/cutoffs/traces.json) rescued {len(d['gained'])} of {d['games']} selected games in hindsight. These outcomes cannot estimate a prospective benefit.",
            ]
    lines += ["", "## Rule experiments", ""]
    d = report["rules"]
    lines.append(d.get("status", "Incomplete"))
    if d.get("candidate"):
        lines += [
            "",
            f"Screened candidate `{json.dumps(d['candidate'])}`. [Opening, seat, strategy and retraining results](rules.json).",
        ]
        for stage in ("unchanged", "adapted", "ordinary"):
            if stage in d:
                row = d[stage]
                lines.append(
                    f"- {stage.capitalize()} players gained {row['gained']} wins and sacrificed {row['sacrificed']}. Mean length changed by {row['length_change']:+.2f} decisions."
                )
        if "adapted" in d:
            evidence = d["adapted"]["score_change"]
            lo, hi = evidence["interval"]
            lines.append(
                f"- The paired score change was {evidence['delta']:+.3f} over {evidence['replicas']} retraining seeds and {evidence['deals']} opening groups ({evidence['confidence']:.1%} interval {lo:+.3f} to {hi:+.3f})."
            )
            replacements = sorted(
                {m for r in d["adaptations"] for m in r["replacements"]}
            )
            if replacements:
                lines.append(
                    f"- Newly concentrated moves after retraining include {', '.join(replacements[:10])}."
                )
        for other in d.get("other_candidates", []):
            lines.append(
                f"- Additional candidate `{json.dumps(other['candidate'])}` — {other.get('verdict', 'incomplete')}"
            )
        if d["failures"]:
            lines.append(
                f"- {len(d['failures'])} candidates failed during screening. Details are in the results file."
            )
        lines += ["", "Human playtesting is still required before adoption."]
    return "\n".join(lines) + "\n"


def playtest_game(args):
    root = args.out
    total = args.budget_hours * 3600
    budget = Budget(root, total, args.memory_mb)
    args.budget_hours *= 0.62 if args.rules != "off" else 0.85
    try:
        selected = solve_game(args)
    except (ValueError, RuntimeError, OSError) as error:
        write(
            root / "incomplete.json",
            {
                "error": str(error),
                "stability": stability(root),
                "spent_s": budget.summary()["spent_s"],
            },
        )
        raise
    if args.dry_run:
        return selected
    (root / "incomplete.json").unlink(missing_ok=True)
    frozen = read(root / "solve.json")["frozen"]
    report = {
        "player": frozen,
        "stability": stability(root),
        "failures": read(root / "decision.json")["failures"],
        "inspection": {},
        "rules": {"status": "Rule experiments disabled."},
        "incomplete": {},
    }
    for name, module, output, key in [
        ("inspect", "optimizer.playtest", "inspection.json", "inspection"),
        ("design", "optimizer.design", "rules.json", "rules"),
    ]:
        if name == "design" and args.rules == "off":
            continue
        try:
            report[key] = phase(root, budget, name, module, output)
        except RuntimeError as error:
            report["incomplete"][name] = str(error)
            if (root / output).exists():
                report[key] = read(root / output)
            elif key == "rules":
                report[key] = {"status": "Rule experiment interrupted."}
    report["findings"] = classify(
        report["inspection"], report["stability"], report["rules"]
    )
    report["spent_s"] = budget.summary()["spent_s"]
    report["experiment"] = identity(read(root / "experiment.json"))
    write(root / "playtest.json", report)
    (root / "playtest.md").write_text(render(root, report))
    return dict(
        **{k: v for k, v in selected.items() if k != "report"},
        report=str(root / "playtest.md"),
        incomplete=report["incomplete"],
    )


if __name__ == "__main__":
    # Let the inner Budget reap its native process group on a parent timeout.
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    inspect(Path(sys.argv[1]), float(sys.argv[2]))
