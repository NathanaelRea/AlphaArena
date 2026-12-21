"""Command line of the oracle evaluation harness (docs/oracles.md). Run from the repository root:

    python3 -m benchmarks.oracles build
    python3 -m benchmarks.oracles run connect_four --player runs/my-run --split validation
    python3 -m benchmarks.oracles grade tic_tac_toe --decisions moves.jsonl --split test
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from . import evaluate, policies
from .interface import SPLITS


def _percent(r: dict) -> str:
    if r["rate"] is None:
        return "n/a (0 positions)"
    lo, hi = r["ci95"]
    return f"{100 * r['rate']:.1f}% ({r['count']}/{r['of']}, 95% CI {100 * lo:.1f}-{100 * hi:.1f})"


def render(report: dict) -> str:
    m = report["metrics"]
    kind = "exact oracle" if report["oracle"]["exact"] else "expert (not exact)"
    lines = [
        f"{report['case']}: {report['player']} on {m['positions']} positions"
        f" ({m['unique_positions']} distinct, split {report.get('split') or 'any'}, {kind})",
        f"  outcome-preserving moves      {_percent(m['outcome_preserving_accuracy'])}",
        f"    where a move can go wrong   {_percent(m['outcome_preserving_accuracy_decisive'])}",
        f"  mean value loss               {m['mean_value_loss']:.4f}" if m["positions"] else "  mean value loss               n/a",
        f"  blunders                      {m['blunders'] or 'none'}",
        f"  tactical errors               {_percent(m['tactical']['error_rate'])}",
        f"    missed win in one           {_percent(m['tactical']['missed_win'])}",
        f"    allowed loss in one         {_percent(m['tactical']['allowed_loss'])}",
    ]
    v = m["value_quality"]
    if v["positions"]:
        correlation = "n/a" if v["correlation"] is None else f"{v['correlation']:.3f}"
        where = f", from {v['source']} on seeds {v['seeds']['start']}.." if "source" in v else ""
        lines += [
            f"  value estimates ({v['positions']}{where})         MAE {v['mae']:.3f}, Brier {v['brier']:.3f}, bias {v['bias']:+.3f},"
            f" correlation {correlation}",
            f"    outcome called correctly    {_percent(v['outcome_accuracy'])}",
        ]
    else:
        lines.append("  value estimates               none supplied")
    return "\n".join(lines)


def _emit(report: dict, path: str | None) -> None:
    if path == "-":
        print(json.dumps(report, indent=2))
        return
    if path:
        Path(path).parent.mkdir(parents=True, exist_ok=True)
        Path(path).write_text(json.dumps(report, indent=2) + "\n")
    print(render(report))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python3 -m benchmarks.oracles", description="Evaluate players against exact oracles.")
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("build", help="build the games' simulator, server and oracle binaries")
    p.add_argument("cases", nargs="*")

    p = sub.add_parser("positions", help="print probe positions (JSON lines)")
    p.add_argument("case")
    p.add_argument("--split", choices=SPLITS, default="validation")
    p.add_argument("--count", type=int)
    p.add_argument("--labels", action="store_true", help="include the oracle's values (never train on test labels)")
    p.add_argument("--out")

    p = sub.add_parser(
        "run",
        help="evaluate a player on held-out probe positions",
        epilog="Options after a bare -- are passed to `alphaarena eval` (for example -- --device cpu --sample).",
    )
    p.add_argument("case")
    p.add_argument("--player", required=True, help="an AlphaArena player (random, reference, CHECKPOINT, RUN_DIR, rollout:...) or py:random, py:first, py:oracle")
    p.add_argument("--split", choices=SPLITS, default="validation")
    p.add_argument("--count", type=int)
    p.add_argument("--json", help="write the report here (- for stdout)")
    p.add_argument("--records", action="store_true", help="include every graded decision in the report")
    p.add_argument("--no-values", action="store_true", help="do not collect a checkpoint's value estimates")

    p = sub.add_parser("grade", help="grade a decision log made elsewhere")
    p.add_argument("case")
    p.add_argument("--decisions", required=True, help="JSON lines: key, action or action_index, optional value (- for stdin)")
    p.add_argument("--player", default="decisions", help="a name for the report")
    p.add_argument("--split", choices=SPLITS, help="count only positions of this split")
    p.add_argument("--value-range", choices=("unit", "signed"), default="unit", help="value estimates in [0, 1] (default) or [-1, 1]")
    p.add_argument("--json")
    p.add_argument("--records", action="store_true")

    argv = list(sys.argv[1:] if argv is None else argv)
    arena_args: list[str] = []
    if "--" in argv:
        arena_args = argv[argv.index("--") + 1 :]
        argv = argv[: argv.index("--")]
    args = parser.parse_args(argv)
    try:
        if args.command == "build":
            for name in args.cases or evaluate.case_names():
                evaluate.build(evaluate.load_case(name))
            return 0
        case = evaluate.load_case(args.case)
        if args.command == "positions":
            oracle = case.make_oracle()
            count = args.count or case.default_count
            evaluate._check_request(case, args.split, count)
            lines = []
            for item in oracle.held_out(args.split, case.seed_start(args.split), count):
                row = {"game": case.game, "seed": item.position.seed, "key": item.position.key, "split": item.position.split,
                       "ply": item.position.ply, "to_move": item.position.to_move, "legal": list(item.position.legal)}  # fmt: skip
                if args.labels:
                    row |= {"value": item.verdict.value, "action_values": item.verdict.action_values,
                            "wins": sorted(item.verdict.wins), "allows_win": sorted(item.verdict.allows_win)}  # fmt: skip
                lines.append(json.dumps(row))
            text = "\n".join(lines) + "\n"
            if args.out:
                Path(args.out).write_text(text)
            else:
                sys.stdout.write(text)
            return 0
        if args.command == "run":
            count = args.count or case.default_count
            if args.player.startswith("py:"):
                if arena_args:
                    raise ValueError("options after -- apply to AlphaArena players only")
                oracle = case.make_oracle()
                result = evaluate.run_policy(case, policies.builtin(args.player, oracle), args.split, count, args.records, oracle)
            else:
                result = evaluate.run_alphaarena(
                    case, args.player, args.split, count, arena_args, args.records, values=False if args.no_values else None
                )
            _emit(result, args.json)
            return 0
        source = sys.stdin if args.decisions == "-" else open(args.decisions)
        with source:
            decisions = evaluate.read_decisions(source, args.value_range)
        _emit(evaluate.grade_decisions(case, decisions, args.player, args.split, args.records), args.json)
        return 0
    except (ValueError, RuntimeError, OSError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
