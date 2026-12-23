"""Seat-balanced playtest diagnostics from native league tables."""

import csv
import json
import math
from collections import defaultdict
from itertools import combinations
from statistics import fmean

from benchmarks.league_history.stats import mean_ci


def tables(league, games_path, seeds):
    """Return every ordered lineup mapped to its per-seed scores. Require a full schedule."""
    seats = league["seats"]
    players = [p["label"] for p in league["players"]]
    if (
        league["errors"]
        or seats < 2
        or len(set(players)) != len(players)
        or len(players) < seats
    ):
        raise ValueError(
            "need a successful multiplayer league with distinct players filling every seat"
        )
    lineups = {}
    for table in combinations(players, seats):
        for r in range(seats):
            lineups[table[-r:] + table[:-r]] = {}
    settings = {}
    with games_path.open(newline="") as stream:
        for row in csv.DictReader(stream):
            seed = int(row["seed"])
            lineup = tuple(row[f"player_{i}"] for i in range(seats))
            if (
                row["error"]
                or lineup not in lineups
                or seed not in seeds
                or seed in lineups[lineup]
            ):
                raise ValueError(f"invalid or repeated lineup at seed {seed}")
            rule = json.loads(row["settings"])
            if settings.setdefault(seed, rule) != rule:
                raise ValueError(f"inconsistent settings at seed {seed}")
            scores = tuple(float(row[f"score_{i}"]) for i in range(seats))
            if not all(0 <= s <= 1 for s in scores):
                raise ValueError(f"invalid score at seed {seed}")
            lineups[lineup][seed] = scores
    if any(len(games) != len(seeds) for games in lineups.values()):
        raise ValueError("incomplete seat rotation or missing validation seed")
    return lineups


def summarize(samples, paired_openings):
    # A seed recurs across rotations and tables. Cluster all of those observations.
    # Chess additionally reuses an opening for seeds 2k and 2k+1.
    blocks = defaultdict(list)
    for seed, values in samples.items():
        blocks[seed // 2 if paired_openings else seed].append(fmean(values))
    stats = mean_ci([fmean(group) for group in blocks.values()])
    if stats["se"] == 0:
        stats["ci95"] = [None, None]
    return stats


def analyze(league, games_path, seeds):
    lineups = tables(league, games_path, seeds)
    seats = league["seats"]
    players = [p["label"] for p in league["players"]]
    paired_openings = league["game"] in ("chess", "skirmish")
    if paired_openings and (seeds.start % 2 or len(seeds) % 2):
        raise ValueError("use complete opening pairs")

    relative = defaultdict(lambda: defaultdict(list))
    by_seat = defaultdict(lambda: defaultdict(list))
    for lineup, games in lineups.items():
        for seed, scores in games.items():
            for i, player in enumerate(lineup):
                by_seat[player, i][seed].append(scores[i])
                for j, opponent in enumerate(lineup):
                    if i != j:
                        relative[player, opponent][seed].append(
                            1.0
                            if scores[i] > scores[j]
                            else 0.5
                            if scores[i] == scores[j]
                            else 0.0
                        )

    pairs = {
        key: summarize(values, paired_openings) for key, values in relative.items()
    }
    # Check the native aggregate independently. Retain exact counts because a
    # relative score of .5 may mean every game was a tie, or no ties at all.
    native = {(p["a"], p["b"]): p for p in league["pairwise"]}
    if native.keys() != pairs.keys() or len(native) != len(league["pairwise"]):
        raise ValueError("pair roster disagrees with league")
    for key, samples in relative.items():
        outcomes = [x for seed_values in samples.values() for x in seed_values]
        if native[key]["games"] != len(outcomes) or not math.isclose(
            native[key]["score"], pairs[key]["mean"], abs_tol=1e-8
        ):
            raise ValueError(f"pair totals disagree with league for {key}")
        pairs[key].update(
            games=len(outcomes),
            higher=outcomes.count(1),
            tied=outcomes.count(0.5),
            lower=outcomes.count(0),
        )
    # Descriptive residuals only. The native Bradley-Terry model uses these same games.
    expected = {k: p["expected"] for k, p in native.items()}
    blind_spots = []
    if len(players) > 2:
        for player in players:
            opponent = min(
                (p for p in players if p != player),
                key=lambda p: pairs[player, p]["mean"] - expected[player, p],
            )
            actual = pairs[player, opponent]["mean"]
            prediction = expected[player, opponent]
            if actual < prediction:
                blind_spots.append(
                    {
                        "player": player,
                        "opponent": opponent,
                        "relative_score": actual,
                        "expected": prediction,
                        "gap": actual - prediction,
                    }
                )
    cycles = []
    for a, b, c in combinations(players, 3):
        for left, right in [(b, c), (c, b)]:
            edges = [pairs[a, left], pairs[left, right], pairs[right, a]]
            if all(edge["mean"] > 0.5 for edge in edges):
                cycles.append(
                    {
                        "players": [a, left, right],
                        "weakest_edge": min(edge["mean"] for edge in edges),
                    }
                )

    # Pair only actual reruns where one opponent changed and all other seats stayed fixed.
    # Require all rotations of each matched pair of tables.
    swaps = defaultdict(lambda: defaultdict(list))
    contexts = defaultdict(int)
    for lineup, games in lineups.items():
        for slot, before in enumerate(lineup):
            for after in players:
                if after <= before or after in lineup:
                    continue
                other = lineup[:slot] + (after,) + lineup[slot + 1 :]
                if other not in lineups:
                    continue
                for i, focal in enumerate(lineup):
                    if i == slot:
                        continue
                    key = focal, before, after
                    contexts[key] += 1
                    for seed, scores in games.items():
                        swaps[key][seed].append(lineups[other][seed][i] - scores[i])

    changes = []
    for (focal, a, b), samples in swaps.items():
        stats = summarize(samples, paired_openings)
        changes.append(
            {
                "player": focal,
                "before": a,
                "after": b,
                "table_pairs": contexts[focal, a, b] // seats,
                "change": stats,
            }
        )
    changes.sort(key=lambda row: -abs(row["change"]["mean"]))

    seat_rows: list[dict] = []
    for player in [*players, None]:
        subjects = [player] if player is not None else players
        for seat in range(seats):
            raw = {}
            delta = {}
            for seed in seeds:
                means = [
                    fmean(fmean(by_seat[p, i][seed]) for p in subjects)
                    for i in range(seats)
                ]
                raw[seed] = [means[seat]]
                delta[seed] = [means[seat] - fmean(means[:seat] + means[seat + 1 :])]
            seat_rows.append(
                {
                    "player": player,
                    "seat": seat,
                    "score": summarize(raw, paired_openings),
                    "versus_other_seats": summarize(delta, paired_openings),
                }
            )

    # Familywise conservative bounds across this whole exploratory screen.
    # Hoeffding's inequality covers constant samples as well as nonzero variance.
    tests = len(pairs) // 2 + len(seat_rows) + len(changes)

    def bound(stats, span):
        return span * math.sqrt(math.log(2 * tests / 0.05) / (2 * stats["n"]))

    for stat in pairs.values():
        stat["margin"] = bound(stat, 1)
    for row in changes:
        row["change"]["margin"] = bound(row["change"], 2)
    for row in seat_rows:
        row["versus_other_seats"]["margin"] = bound(row["versus_other_seats"], 2)
    for cycle in cycles:
        cycle["clears_margin"] = (
            cycle["weakest_edge"] > 0.5 + next(iter(pairs.values()))["margin"]
        )
    return {
        "game": league["game"],
        "seats": seats,
        "players": players,
        "games": len(lineups) * len(seeds),
        "seeds": len(seeds),
        "blocks": next(iter(pairs.values()))["n"],
        "comparisons": tests,
        "pairs": [
            {"player": a, "opponent": b, "relative": stats}
            for (a, b), stats in pairs.items()
        ],
        "cycles": cycles,
        "blind_spots": blind_spots,
        "swaps": changes,
        "by_seat": seat_rows,
    }
