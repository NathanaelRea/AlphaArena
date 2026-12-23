import csv
import tempfile
import unittest
from itertools import combinations, permutations
from pathlib import Path

from benchmarks.matchups import analyze
from benchmarks.matchups.__main__ import markdown


class MatchupTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "games.csv"

    def schedule(self, players, seats, seeds, result):
        league = {
            "game": "fake",
            "players": [{"label": p} for p in players],
            "seats": seats,
            "errors": 0,
            "pairwise": [
                {"a": a, "b": b, "expected": 0.5, "games": 0, "score": 0.0}
                for a, b in permutations(players, 2)
            ],
        }
        with self.path.open("w", newline="") as stream:
            writer = csv.writer(stream)
            writer.writerow(
                [
                    "seed",
                    "settings",
                    "error",
                    *(f"player_{n}" for n in range(seats)),
                    *(f"score_{n}" for n in range(seats)),
                ]
            )
            for group in combinations(players, seats):
                for r in range(seats):
                    lineup = group[-r:] + group[:-r]
                    for seed in seeds:
                        scores = result(lineup)
                        writer.writerow([seed, "{}", "", *lineup, *scores])
                        for pair in league["pairwise"]:
                            if pair["a"] in lineup and pair["b"] in lineup:
                                a, b = (
                                    scores[lineup.index(pair[k])] for k in ("a", "b")
                                )
                                pair["games"] += 1
                                pair["score"] += (a > b) + 0.5 * (a == b)
        for pair in league["pairwise"]:
            pair["score"] /= pair["games"]
        return league

    def test_nontransitive_and_substitution(self):
        seeds = range(120)

        def rps(lineup):
            win = "".join(lineup) in ("AB", "BC", "CA")
            return (int(win), int(not win))

        league = self.schedule("ABC", 2, seeds, rps)
        report = analyze(league, self.path, seeds)
        self.assertEqual(
            report["cycles"],
            [{"players": ["A", "B", "C"], "weakest_edge": 1.0, "clears_margin": True}],
        )
        self.assertEqual(len(report["blind_spots"]), 3)
        swap = next(x for x in report["swaps"] if x["player"] == "A")
        self.assertEqual(
            (swap["before"], swap["after"], swap["change"]["mean"]), ("B", "C", -1)
        )
        self.assertEqual(swap["change"]["n"], 120)
        self.assertTrue(
            all(x["versus_other_seats"]["mean"] == 0 for x in report["by_seat"])
        )
        self.assertIn("P1 → P2 → P3 → P1", markdown(report))

    def test_seat_bias_and_fixed_lineups(self):
        seeds = range(4)
        league = self.schedule("ABCD", 3, seeds, lambda _: (1, 0, 0))
        report = analyze(league, self.path, seeds)
        self.assertEqual(report["games"], 48)
        self.assertEqual(report["cycles"], [])
        self.assertTrue(all(p["relative"]["mean"] == 0.5 for p in report["pairs"]))
        self.assertEqual(report["by_seat"][0]["versus_other_seats"]["mean"], 1)
        self.assertEqual(
            len(report["swaps"]), 8
        )  # only cyclically compatible substitutions
        self.assertTrue(all(x["change"]["mean"] == 0 for x in report["swaps"]))

    def test_chess_clustering(self):
        seeds = range(4)
        league = self.schedule("AB", 2, seeds, lambda _: (0.5, 0.5))
        for game in ("chess", "skirmish"):
            league["game"] = game
            report = analyze(league, self.path, seeds)
            self.assertEqual(report["blocks"], 2)
        self.assertEqual(report["swaps"], [])

    def test_outcome_counts_crosscheck(self):
        seeds = range(128)
        league = self.schedule("AB", 2, seeds, lambda _: (0.5, 0.5))
        league["game"] = "skirmish"
        stats = analyze(league, self.path, seeds)["pairs"][0]["relative"]
        self.assertEqual(
            (
                stats["games"],
                stats["n"],
                stats["higher"],
                stats["tied"],
                stats["lower"],
            ),
            (256, 64, 0, 256, 0),
        )
        for field, value in [("games", 255), ("score", 0.99)]:
            with self.subTest(field=field):
                old = league["pairwise"][0][field]
                league["pairwise"][0][field] = value
                with self.assertRaisesRegex(ValueError, "pair totals"):
                    analyze(league, self.path, seeds)
                league["pairwise"][0][field] = old
        league["pairwise"].pop()
        with self.assertRaisesRegex(ValueError, "pair roster"):
            analyze(league, self.path, seeds)

    def test_bad_schedules(self):
        seeds = range(2)
        league = self.schedule("AB", 2, seeds, lambda _: (1, 0))
        original = self.path.read_text().splitlines(keepends=True)
        for rows in [
            original[:-1],
            original + [original[1]],
            [*original[:-1], original[-1].replace("{}", '{"x":1}')],
        ]:
            self.path.write_text("".join(rows))
            with self.assertRaises(ValueError):
                analyze(league, self.path, seeds)
