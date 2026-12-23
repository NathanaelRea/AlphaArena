import unittest
from itertools import permutations

from . import ROSTER, contrast, cycles, summarize, validate


def fixture():
    # Seat 0 always wins in otherwise equal matches.
    return {
        order: {seed: (1.0,) + (0.0,) * (n - 1) for seed in range(4)}
        for n in (3, 4)
        for order in permutations(ROSTER, n)
    }


class Hexleague(unittest.TestCase):
    def test_style_rotation_and_player_identity(self):
        from .styles import effect

        panel: dict = {
            "game": "hextrade",
            "schema_hash": "hex",
            "player": "reference",
            "config": "configs/hextrade.toml",
            "seed_split": "validation",
            "games": 1200,
            "wins": 0,
            "errors": 0,
            "win_rate": 0,
            "score": 0,
            "games_detail": [
                {
                    "seed": s,
                    "seat": s % 3,
                    "players": 3,
                    "scores": [int(i == (s + 1) % 3) for i in range(3)],
                    "score": 0,
                    "win": False,
                    "result": 0,
                    "error": None,
                    "opponent": "reference",
                    "settings": {"players": 3},
                }
                for s in range(72000, 73200)
            ],
        }
        pair = (panel, panel | {"config": "runs/scarcity.toml"})
        self.assertIsNone(effect([pair], 3, 6)["interval"])
        with self.assertRaises(ValueError):
            effect([pair, pair], 3, 6)
        with self.assertRaises(ValueError):
            effect([(panel, panel)], 3, 6)
        panel["games_detail"][0]["seat"] = 2
        with self.assertRaisesRegex(ValueError, "seat rotation"):
            effect([pair], 3, 6)

    def test_schedule(self):
        orders = [
            table[i:] + table[:i] for table in cycles(ROSTER) for i in range(len(table))
        ]
        self.assertCountEqual(orders, fixture())
        result = summarize(fixture(), range(4))
        self.assertEqual(result["games"], 720)
        for row in result["contrasts"]:
            self.assertEqual(row["comparison"]["decision"], "inconclusive")
            self.assertEqual(row["comparison"]["delta"], 0)
            self.assertIsNone(row["comparison"]["interval"])

    def test_fixed_replacement(self):
        panel = fixture()
        # Reference wins any seat on the first two boards and loses to a peer otherwise.
        for order, games in panel.items():
            if "R" in order:
                for seed in games:
                    winner = "R" if seed < 2 else next(p for p in order if p != "R")
                    games[seed] = tuple(float(p == winner) for p in order)
        row = contrast(panel, range(4), "R", "two peers")
        self.assertEqual(row["baseline"], 0.5)
        self.assertEqual(row["challenger"], 1 / 3)
        self.assertAlmostEqual(row["comparison"]["delta"], -1 / 6)
        self.assertEqual(row["comparison"]["looks"], 6)
        self.assertEqual(row["comparison"]["deals"], 4)
        self.assertEqual(row["comparison"]["replicas"], 1)

    def test_integrity(self):
        panel = fixture()
        first = next(iter(panel.values()))
        first.pop(3)
        with self.assertRaisesRegex(ValueError, "coverage"):
            validate(panel, range(4), ROSTER)
        first[3] = (1, 1, 0)
        with self.assertRaisesRegex(ValueError, "scores"):
            validate(panel, range(4), ROSTER)


class Receipt(unittest.TestCase):
    def test_reuse_and_tamper(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch

        from optimizer.store import digest, write

        from .__main__ import play

        with TemporaryDirectory() as tmp:
            out = Path(tmp)
            specs = {"R": {"path": "reference"}}
            players = [{"player": "reference", "spec": "reference", "label": "R"}]
            for name in ("A", "B"):
                path = out / name
                path.write_text(name)
                specs[name] = {"path": str(path), "version": 5, "digest": digest(path)}
                players.append(
                    {
                        "player": "model",
                        "label": name,
                        "checkpoint": str(path),
                        "spec": str(path),
                        "version": 5,
                        "greedy": True,
                        "ema": True,
                    }
                )
            directory = out / "RAB"
            directory.mkdir()
            write(
                directory / "league.json",
                {
                    "game": "hextrade",
                    "games": 6,
                    "errors": 0,
                    "players": players,
                    "seats": 3,
                    "settings": {"players": 3},
                },
            )
            csv = directory / "games.csv"
            csv.write_text(
                "seed,settings,player_0,player_1,player_2,score_0,score_1,score_2,steps,error\n"
                + "".join(
                    f'{i},{{"players":3}},{",".join(order)},0,0,1,12,\n'
                    for i in range(2)
                    for order in ("RAB", "BRA", "ABR")
                )
            )

            def evaluate():
                return play(out, tuple("RAB"), specs, range(2), "cfg", {})

            with patch("benchmarks.hexleague.__main__.Native.run") as native:
                self.assertEqual(evaluate(), evaluate())
                self.assertEqual(native.call_count, 1)
                csv.write_text(csv.read_text() + "\n")
                with self.assertRaisesRegex(ValueError, "changed run"):
                    evaluate()
