"""Fixed checkpoint evaluation at multiple game difficulties and opponent strengths."""

from dataclasses import dataclass
from statistics import fmean

from benchmarks.lib import paired_interval


@dataclass(frozen=True)
class Level:
    name: str
    players: int
    overrides: tuple[str, ...]
    optional: bool = False


LEVELS = {
    "skirmish": [
        Level(bot, 2, (f"settings.eval.bot={bot}",))
        for bot in ("greedy", "reply", "tactical")
    ],
    "pushbox": [
        Level(f"d{d}", 1, (f"settings.eval.distance={d}",)) for d in (1, 3, 6, 9, 12)
    ],
    "solitaire": [Level(f"draw{d}", 1, (f"settings.eval.draw={d}",)) for d in (1, 3)],
    "deckbuilder": [
        Level(f"a{i}", 1, (f"settings.eval.ascension={i}",)) for i in range(6)
    ],
    "hextrade": [Level(f"{n}p", n, (f"settings.eval.players={n}",)) for n in (3, 4)],
    "catanatron": [
        Level(bot, 4, (f"simulator.options.bot={bot}",), bot == "alphabeta")
        for bot in ("random", "weighted", "victory_point", "value", "alphabeta")
    ],
    "chess": [
        Level(
            "greedy",
            2,
            ("settings.eval.reference=greedy", "settings.eval.reference_random_pct=0"),
        ),
        *[
            Level(
                f"sf{nodes}-r{pct}",
                2,
                (
                    "settings.eval.reference=stockfish",
                    f"settings.eval.reference_nodes={nodes}",
                    f"settings.eval.reference_random_pct={pct}",
                ),
            )
            for nodes, pct in [
                (100, 90),
                (100, 75),
                (100, 50),
                (100, 25),
                (100, 0),
                (1000, 0),
            ]
        ],
    ],
}


def compare(
    level: Level, candidate: dict, baseline: dict, seeds: range, *, paired_openings: bool
) -> dict:
    """Pair by seed. Treat both seats from one opening as a single sample."""
    if candidate["schema_hash"] != baseline["schema_hash"]:
        raise ValueError("schema mismatch")
    if len(seeds) % level.players or not seeds or (paired_openings and seeds.start % 2):
        raise ValueError("need complete seat rotations and opening pairs")

    def index(report):
        rows = {}
        for row in report["games_detail"]:
            seed = row["seed"]
            if seed in rows or seed not in seeds:
                raise ValueError(f"duplicate or unexpected seed {seed}")
            if row["error"] or not 0 <= row["score"] <= 1:
                raise ValueError(f"invalid game at seed {seed}: {row['error']}")
            if row["players"] != level.players or row["seat"] != seed % level.players:
                raise ValueError(f"wrong seat rotation at seed {seed}")
            if row["opponent"] != ("reference" if level.players > 1 else ""):
                raise ValueError(f"unexpected opponent at seed {seed}")
            rows[seed] = row
        if len(rows) != len(seeds):
            raise ValueError("incomplete games")
        return rows

    a, b = index(candidate), index(baseline)
    if any(a[s]["settings"] != b[s]["settings"] for s in seeds):
        raise ValueError("settings mismatch")

    def paired(subset, block=1):
        def scores(rows):
            values = [rows[s]["score"] for s in subset]
            return [fmean(values[i : i + block]) for i in range(0, len(values), block)]

        stats = paired_interval(scores(a), scores(b))
        # A constant difference carries no empirical variance estimate.
        if stats["se"] == 0:
            stats["ci95"] = [None, None]
        return stats

    return {
        "level": level.name,
        "games": len(seeds),
        "players": level.players,
        "score": paired(seeds, 2 if paired_openings else 1),
        "by_seat": {
            str(seat): paired([s for s in seeds if a[s]["seat"] == seat])
            for seat in range(level.players)
        },
        "latency_ms": candidate.get("latency_ms"),
        "p95_ms": candidate.get("p95_ms"),
    }
