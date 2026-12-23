import json
import tempfile
import unittest
from argparse import Namespace
from pathlib import Path
from unittest.mock import patch

from benchmarks.rules import compare, index, screen, verdict
from benchmarks.rules.__main__ import experiment


def rows(value, scores, start=0):
    return [
        {
            "seed": i,
            "players": 2,
            "scores": [s, 1 - s],
            "seat": 0,
            "opponent": "reference",
            "error": None,
            "settings": {"opening": value},
            "steps": 12,
        }
        for i, s in enumerate(scores, start)
    ]


class RuleTests(unittest.TestCase):
    def test_crossing_and_uncertainty(self):
        base = rows("base", [1] * 90 + [0] * 30)
        over = rows("over", [0] * 120)
        balanced = rows("balanced", [0.5] * 120)
        bad = compare(base, over, 2, "opening", 1)
        self.assertEqual(bad["directional_gain"]["n"], 60)
        self.assertTrue(bad["crossed_fair_share"])
        self.assertEqual(bad["absolute_gap_reduction"], -0.25)
        self.assertEqual(verdict(bad), "inconclusive")
        self.assertEqual(
            verdict(compare(base, balanced, 2, "opening", 1)), "confirmed_closer"
        )
        self.assertEqual(
            verdict(compare(over, balanced, 2, "opening", -1)), "confirmed_closer"
        )
        self.assertEqual(
            verdict(compare(base[:2], balanced[:2], 2, "opening", 1)), "inconclusive"
        )
        self.assertEqual(
            verdict(compare(base, balanced, 2, "opening", -1)), "inconclusive"
        )

    def test_retain_control_on_tie(self):
        self.assertEqual(
            screen(
                "base",
                {"base": {"first_advantage": 0.2}, "flip": {"first_advantage": -0.2}},
            ),
            "base",
        )
        self.assertEqual(verdict(None), "no_screening_improvement")

    def test_unpaired(self):
        sample = rows("base", [1, 0])
        with self.assertRaisesRegex(ValueError, "mismatched"):
            compare(sample, rows("next", [1, 1], 1), 1, "opening", 1)
        report = {
            "opponent": {"label": "reference", "player": "reference"},
            "player": "reference",
            "games_detail": sample,
        }
        for key, value in [
            ("seed", 1),
            ("error", "timeout"),
            ("scores", [0, 0]),
            ("opponent", "random"),
        ]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                report["games_detail"] = [{**sample[0], key: value}, sample[1]]
                index(report, range(2), "reference", "opening", "base")

    def test_freeze_before_confirmation(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "out"
            config = Path(tmp) / "skirmish.toml"
            config.write_text(
                "[seeds]\neval_start=0\neval_count=256\ntest_start=300\ntrain_start=500\n"
            )
            args = Namespace(
                config=config,
                player="reference",
                offset=0,
                rule="opening",
                base="base",
                variants=["guard", "slow"],
                games=256,
                out=out,
            )
            calls = []

            def run(argv):
                value = argv[argv.index("--settings") + 1].split("=")[1]
                seed = int(
                    next(v for v in argv if v.startswith("seeds.eval_start=")).split(
                        "="
                    )[1]
                )
                if seed:
                    frozen = json.loads((out / "selection.json").read_text())
                    self.assertEqual(frozen["winner"], "guard")
                    self.assertNotIn("confirmation", frozen)
                calls.append((seed, value))
                scores = {"base": 1, "guard": 0.5, "slow": 0}[value]
                detail = rows(value, [scores] * 128, seed)
                Path(argv[argv.index("--json") + 1]).write_text(
                    json.dumps(
                        {
                            "game": "skirmish",
                            "schema_hash": "game",
                            "player": "reference",
                            "opponent": {"player": "reference", "label": "reference"},
                            "games_detail": detail,
                        }
                    )
                )

            with patch("benchmarks.rules.__main__.Native.run", side_effect=run):
                report = experiment(args)
                self.assertEqual(report["recommendation"], "guard")
                self.assertEqual(
                    calls,
                    [
                        (0, "base"),
                        (0, "guard"),
                        (0, "slow"),
                        (128, "base"),
                        (128, "guard"),
                    ],
                )
                args.offset = 4
                with self.assertRaisesRegex(ValueError, "validation seeds"):
                    experiment(args)


class AdaptationTests(unittest.TestCase):
    def test_outcome_means(self):
        from benchmarks.rules.adapt import outcome_means

        self.assertEqual(
            outcome_means([{"capture": 1, "hp": 4}, {"hp": 2, "capture": 0}]),
            {"hp": 3, "capture": 0.5},
        )
        self.assertEqual(outcome_means([{}, {}]), {})
        with self.assertRaises(ValueError):
            outcome_means([{"capture": 1}, {"knockout": 1}])

    def test_direction_and_overshoot(self):
        from benchmarks.rules.adapt import contrasts

        control = [[0.8, 0.9] * 64, [0.79, 0.9] * 64, [0.81, 0.89] * 64]
        candidate = [[0.49, 0.51] * 64 for _ in control]
        self.assertEqual(
            contrasts(control, candidate, 1, 0.5)["verdict"], "confirmed_closer"
        )
        self.assertEqual(
            contrasts(control, candidate, -1, 0.5)["verdict"], "inconclusive"
        )
        near_zero = [[0.0] * 128 for _ in control]
        self.assertEqual(
            contrasts(control, near_zero, 1, 0.5)["verdict"], "inconclusive"
        )
        self.assertEqual(
            contrasts(near_zero, near_zero, 1, 0.5)["verdict"], "inconclusive"
        )
        self.assertEqual(
            contrasts(near_zero, candidate, -1, 0.5)["verdict"], "confirmed_closer"
        )

    def test_plan_is_frozen_and_disjoint(self):
        from benchmarks.rules.adapt import plan
        from optimizer.store import write

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cfg = root / "skirmish.toml"
            cfg.write_text(
                "[settings.eval]\nopening='standard'\n[seeds]\neval_start=0\neval_count=80\ntest_start=72\ntrain_start=100\n"
            )
            selection = {
                "config": str(cfg),
                "game": "skirmish",
                "base": "standard",
                "winner": "slow",
                "direction": 1,
                "rule": "opening",
                "block_size": 2,
                "players": 2,
                "schema_hash": "s",
            }
            report = selection | {
                "confirmation": {"last_seed": 63},
                "verdict": "confirmed_closer",
                "recommendation": "slow",
            }
            write(root / "selection.json", selection)
            write(root / "report.json", report)
            write(root / "confirmation-0.json", {"settings": {"opening": "standard"}})
            args = Namespace(screen=root, replicas=3, seed=9, games=8, steps=128)
            spec = plan(args)
            self.assertEqual(spec["start"], 64)
            self.assertEqual(spec["seeds"], [9, 10, 11])
            for count in [1, 5, 10]:
                args.games = count
                with self.assertRaises(ValueError):
                    plan(args)
            args.games = 8
            for override in (
                {"winner": "guard"},
                {"verdict": "inconclusive"},
                {"recommendation": "standard"},
            ):
                write(root / "report.json", report | override)
                with self.assertRaises(ValueError):
                    plan(args)

    def test_receipt_prevents_substitution(self):
        from benchmarks.league_history.native import Native
        from benchmarks.rules.adapt import train
        from optimizer.store import write

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "checkpoints").mkdir()
            checkpoint = root / "checkpoints/latest.aa"
            checkpoint.write_bytes(b"frozen")
            settings = {"opening": "slow"}
            cfg = {
                "settings": {"train": settings, "eval": settings},
                "train": {"seed": 9},
            }
            write(root / "run.json", {"schema_hash": "s", "config": cfg})
            summary = {
                "stop_reason": "total_env_steps",
                "version": 2,
                "env_steps": 100,
                "totals": {"errors": 0, "truncated": 0, "skipped": 0},
            }
            write(root / "summary.json", summary)
            spec = {
                "schema_hash": "s",
                "rule": "opening",
                "rules": ["standard", "slow"],
                "steps": 100,
            }
            train(Native(), root, spec, 9, 1)
            checkpoint.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "checkpoint changed"):
                train(Native(), root, spec, 9, 1)
            write(root / "summary.json", summary | {"env_steps": 111})
            with self.assertRaisesRegex(ValueError, "invalid training"):
                train(Native(), root, spec, 9, 1)


class SkirmishLayouts(unittest.TestCase):
    def test_one_representative_per_layout(self):
        from benchmarks.rules.layouts import representatives
        from optimizer.discovery import SimulatorClient
        from optimizer.runner import BINARY

        if not BINARY.exists() or not Path("target/release/libaa_skirmish.so").exists():
            self.skipTest("build the engine and Skirmish first")
        with SimulatorClient(
            [str(BINARY), "serve", "configs/skirmish.toml", "--stdio"]
        ) as client:
            with self.assertRaisesRegex(ValueError, "expected 2400"):
                representatives(client, 0, 8)
            seeds = representatives(client, 0, 90000)
        self.assertEqual(len(set(seeds)), 2400)
        self.assertTrue(all(s % 2 == 0 and 0 <= s < 90000 for s in seeds))


class ConstrainedSearch(unittest.TestCase):
    def setUp(self):
        self.spec = {
            "limits": {"capture": [0.25, 0.8], "shared": [0, 0.25]},
            "rules": ["base", "broken", "better"],
            "seeds": [1, 2],
            "players": 2,
            "games": 100,
        }
        self.rows = [
            {
                "rule": rule,
                "seed": seed,
                "games": 100,
                "shared_outcomes": 10,
                "mean_steps": 12,
                "scalars": {"capture": 0.05 if rule == "broken" else 0.4},
                "seat_scores": [score, 1 - score],
                "review": False,
            }
            for rule, scores in zip(
                self.spec["rules"], [[0.1, 0.9], [0.5, 0.5], [0.55, 0.65]], strict=True
            )
            for seed, score in enumerate(scores, 1)
        ]

    def test_averaging_can_hide_imbalance(self):
        from benchmarks.rules.selection import select

        report = select(self.spec, self.rows)
        self.assertEqual(report["winner"], "better")
        self.assertEqual(report["candidates"][1]["failed"], ["capture"])
        self.assertAlmostEqual(report["candidates"][0]["mean_absolute_gap"], 0.4)

    def test_no_admissible_rule(self):
        from benchmarks.rules.selection import select

        for row in self.rows:
            row["shared_outcomes"] = 99
        self.assertIsNone(select(self.spec, self.rows)["winner"])

    def test_refuse_invalid_comparisons(self):
        from benchmarks.rules.selection import select

        for rows in [self.rows[:-1], self.rows + self.rows[:1]]:
            with self.assertRaises(ValueError):
                select(self.spec, rows)
        for limits in [
            {},
            {"capture": [2, 1]},
            {"wrong": [0, 1]},
            {"capture": [0, float("nan")]},
        ]:
            with self.assertRaises(ValueError):
                select(self.spec | {"limits": limits}, self.rows)
