"""Matched substitutions for independently trained Hextrade players."""

from itertools import combinations, permutations
from math import isclose
from statistics import fmean

from optimizer.validation import paired

PEERS = ("A", "B", "C")
ROSTER = (*PEERS, "R", "D")


def cycles(roster):
    """One native cyclic schedule per equivalence class under rotation."""
    for seats in (3, 4):
        for table in combinations(roster, seats):
            for tail in permutations(table[1:]):
                yield (table[0], *tail)


def validate(board, seeds, roster):
    for n in (3, 4):
        for order in permutations(roster, n):
            panel = board[order]
            if set(panel) != set(seeds):
                raise ValueError("seed coverage mismatch")
            for scores in panel.values():
                if (
                    len(scores) != n
                    or not all(0 <= x <= 1 for x in scores)
                    or not isclose(sum(scores), 1, abs_tol=1e-6)
                ):
                    raise ValueError("invalid seat scores")


def contrast(board, seeds, replacing, context):
    """Within each seed, average all substitutions before computing uncertainty."""
    samples = {}
    for peer in PEERS:
        options = [p for p in PEERS if p != peer]
        rivals = {
            "two peers": [tuple(options)],
            "peer and D": [(p, "D") for p in options],
            "peer and R": [(p, "R") for p in options],
            "two peers and D": [(*options, "D")],
            "two peers and R": [(*options, "R")],
        }[context]
        a, b = [], []
        for seed in seeds:
            baseline, challenger = [], []
            for table in rivals:
                for order in permutations((peer, *table)):
                    seat = order.index(peer)
                    alternative = order[:seat] + (replacing,) + order[seat + 1 :]
                    baseline.append(board[alternative][seed][seat])
                    challenger.append(board[order][seed][seat])
            a.append(fmean(baseline))
            b.append(fmean(challenger))
        samples[peer] = (a, b)

    def average(i):
        return [
            fmean(row) for row in zip(*(x[i] for x in samples.values()), strict=True)
        ]

    a, b = average(0), average(1)
    result = paired([a], [b], 0, looks=len(TESTS))
    if result["standard_error"] == 0:
        result["decision"] = "inconclusive"
        result["interval"] = None
    return {
        "replacement": replacing,
        "opponents": context,
        "baseline": fmean(a),
        "challenger": fmean(b),
        "comparison": result,
        "per_peer": {
            p: {"baseline": fmean(x), "challenger": fmean(y)}
            for p, (x, y) in samples.items()
        },
    }


TESTS = (
    ("R", "two peers"),
    ("R", "peer and D"),
    ("R", "two peers and D"),
    ("D", "two peers"),
    ("D", "peer and R"),
    ("D", "two peers and R"),
)


def summarize(board, seeds):
    validate(board, seeds, ROSTER)
    contrasts = [contrast(board, seeds, p, opp) for p, opp in TESTS]
    cells = []
    for n in (3, 4):
        for table in combinations(ROSTER, n):
            scores = {p: [] for p in table}
            for order in permutations(table):
                for result in board[order].values():
                    for p, x in zip(order, result, strict=True):
                        scores[p].append(x)
            cells.append(
                {"players": table, "scores": {p: fmean(v) for p, v in scores.items()}}
            )
    return {
        "games": sum(len(panel) for panel in board.values()),
        "boards": len(seeds),
        "tables": cells,
        "contrasts": contrasts,
    }


def markdown(report):
    lines = [
        "# Hextrade substitutions",
        "",
        f"{report['games']:,} games on {report['boards']} boards starting at seed {report['start']}.",
        "A, B and C are the focal models. R is reference. D is the additional model.",
        "Every listed table plays all seat permutations. Scores give losers zero and split tied wins.",
        "",
        "| Opponents fixed | Baseline | Baseline score | A–C score | Change | Adjusted interval |",
        "|---|---|---:|---:|---:|---:|",
    ]
    for row in report["contrasts"]:
        comparison = row["comparison"]
        interval = comparison["interval"]
        bounds = (
            "no variation"
            if interval is None
            else f"{interval[0]:+.1%} to {interval[1]:+.1%}"
        )
        lines.append(
            f"| {row['opponents']} | {row['replacement']} | {row['baseline']:.1%} | {row['challenger']:.1%} | {comparison['delta']:+.1%} | {bounds} |"
        )
    lines.extend(
        [
            "",
            "Each comparison averages substitutions within a board before pairing. The intervals adjust for six comparisons. They measure board variation for this fixed roster.",
            "",
            "## Table scores",
            "",
            "| Lineup | A | B | C | R | D |",
            "|---|---:|---:|---:|---:|---:|",
        ]
    )
    for row in report["tables"]:
        scores = row["scores"]
        values = [f"{scores[p]:.1%}" if p in scores else "—" for p in ROSTER]
        lines.append("| " + "".join(row["players"]) + " | " + " | ".join(values) + " |")
    lines.extend(["", "## Checkpoints", ""])
    for name, entry in report["players"].items():
        if name != "R":
            lines.append(
                f"- {name} trained on seed {entry['seed']} for {entry['steps']:,} decisions, checkpoint `{entry['path']}`"
            )
    return "\n".join(lines) + "\n"
