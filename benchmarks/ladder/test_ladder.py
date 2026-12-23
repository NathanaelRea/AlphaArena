import io
import sys
import unittest
from contextlib import redirect_stderr, redirect_stdout
from unittest.mock import patch

from benchmarks.ladder import LEVELS, compare
from benchmarks.ladder.__main__ import main


def report(scores):
    return {
        "schema_hash": "same",
        "games_detail": [
            {
                "seed": seed,
                "seat": seed % 2,
                "players": 2,
                "score": score,
                "settings": {"opening": "heldout"},
                "error": None,
                "opponent": "reference",
            }
            for seed, score in enumerate(scores)
        ],
    }


class LadderTest(unittest.TestCase):
    def test_color_pairs(self):
        player = report([1, 0, 1, 1])
        player["games_detail"].reverse()
        row = compare(
            LEVELS["chess"][0], player, report([0, 1, 0, 0]), range(4), paired_openings=True
        )
        self.assertEqual(row["score"]["n"], 2)
        self.assertEqual(row["score"]["diff"], 0.5)
        self.assertEqual(row["by_seat"]["0"]["diff"], 1)
        self.assertEqual(row["by_seat"]["1"]["diff"], 0)
        self.assertEqual(row["by_seat"]["0"]["ci95"], [None, None])

    def test_offset(self):
        cmd = self.plan("skirmish", "--offset", "128", "--games", "64")
        self.assertIn("seeds.eval_start=128", cmd)
        for offset in ("-1", "3", "510"):
            with self.assertRaises(SystemExit):
                self.plan("skirmish", "--offset", offset, "--games", "64")

    def test_bad_games(self):
        for key, value in [
            ("seed", 1),
            ("seat", 1),
            ("score", float("nan")),
            ("error", "cutoff"),
            ("players", 3),
            ("settings", {}),
            ("opponent", "random"),
        ]:
            with self.subTest(key=key):
                player = report([0, 1])
                player["games_detail"][0][key] = value
                with self.assertRaises(ValueError):
                    compare(
                        LEVELS["chess"][0], player, report([0, 1]), range(2), paired_openings=True
                    )

    def plan(self, game, *args):
        out = io.StringIO()
        argv = ["ladder", game, "--player", "run", "--plan", "--out", "unused", *args]
        with (
            patch.object(sys, "argv", argv),
            redirect_stdout(out),
            redirect_stderr(io.StringIO()),
        ):
            main()
        return out.getvalue()

    def test_commands(self):
        for game, levels in LEVELS.items():
            lines = self.plan(game, "--sample").splitlines()
            self.assertEqual(
                len(lines), 2 * sum(not level.optional for level in levels)
            )
            for line in lines[::2]:
                self.assertIn("--sample", line)
            for line in lines[1::2]:
                self.assertNotIn("--sample", line)
        self.assertNotIn("alphabeta", self.plan("catanatron"))
        self.assertIn(
            "simulator.options.bot=alphabeta",
            self.plan("catanatron", "--level", "alphabeta"),
        )

    def test_reject_incomplete_rotation_or_unknown_level(self):
        for args in [("--games", "4"), ("--level", "bogus"), ("--games", "1200")]:
            with self.assertRaises(SystemExit):
                self.plan("hextrade", *args)
