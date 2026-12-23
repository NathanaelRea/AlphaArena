import contextlib
import io
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from benchmarks.scaling.__main__ import (
    BINARY,
    arguments,
    point,
    train_settings,
    validate,
)
from benchmarks.scaling.compare import compare
from optimizer.store import read

BASE = ["configs/diagnostic_delay.toml", "--out", "unused"]


class ScalingTest(unittest.TestCase):
    def test_report_keeps_seed_pairs_and_cutoffs(self):
        from unittest.mock import patch

        from benchmarks.scaling.deckreport import CONFIRM, panel

        def fake(root, arm, seed, level, start):
            good = arm == "slow" or seed == 2
            return {"cutoffs": [] if good else [900], "training_truncations": 0}, [
                int(good),
                1,
            ]

        with patch("benchmarks.scaling.deckreport.trial", side_effect=fake):
            result = panel(None, CONFIRM, [1, 2], 0, 100)
        self.assertEqual(result["arms"]["full"]["mean"], 0.75)
        self.assertEqual(result["arms"]["full"]["cutoffs"], 1)
        self.assertEqual(result["lower_rate_minus_original"]["change"], 0.25)

    def test_paired_archives(self):
        def trial(seed, size, score, start=100):
            data = {
                "game": "sample",
                "schema_hash": "hash",
                "ema": True,
                "temperature": 1,
                "assistance": {},
                "parameters": size,
                "games_detail": [
                    {
                        "seed": s,
                        "seat": 0,
                        "players": 2,
                        "settings": {},
                        "opponent": "reference",
                        "score": score,
                    }
                    for s in (10, 11)
                ],
            }
            cfg = {
                "model": {
                    "d_model": size,
                    "n_heads": 2,
                    "n_layers": 1,
                    "head_hidden": 2 * size,
                },
                "train": {"seed": seed, "learner_threads": 2},
                "seeds": {"train_start": start},
            }
            return data, cfg, 100

        control = [trial(1, 32, 0), trial(2, 32, 1)]
        candidate = [trial(2, 48, 1), trial(1, 48, 1)]
        stats = compare(control, candidate, 2)
        self.assertEqual(stats["comparison"]["delta"], 0.5)
        self.assertEqual(stats["comparison"]["looks"], 2)
        self.assertEqual(
            compare(control, control, 1)["comparison"]["decision"], "inconclusive"
        )
        low = [trial(1, 32, 1), trial(2, 32, 1)]
        for group, rate in ((control, 0.001), (low, 0.0003)):
            for _, cfg, _ in group:
                cfg["train"]["lr"] = rate
        self.assertEqual(
            compare(control, low, 1, "lr")["candidate"]["learning_rate"], 0.0003
        )
        with self.assertRaises(ValueError):
            compare(control, low, 1)
        low[1][1]["train"]["lr"] = 0.002
        with self.assertRaises(ValueError):
            compare(control, low, 1, "lr")
        for _, cfg, _ in control:
            del cfg["train"]["lr"]
        for bad in (
            trial(2, 48, 0),
            trial(1, 48, 1, 105),
            trial(1, 64, 1),
            (*candidate[1][:2], 110),
        ):
            with self.assertRaises(ValueError):
                compare(control, [candidate[0], bad], 2)
        candidate[1][0]["games_detail"][0]["opponent"] = "random"
        with self.assertRaises(ValueError):
            compare(control, candidate, 2)

        off = [trial(1, 32, 1), trial(2, 32, 1)]
        for group, disabled in ((control, []), (off, ["race"])):
            for data, cfg, _ in group:
                data["assistance"]["hints"] = {"disabled": disabled, "lookahead": False}
                cfg["hints"] = {"disable_groups": disabled}
        with self.assertRaises(ValueError):
            compare(control, off, 1)
        self.assertEqual(compare(control, off, 1, "hints")["comparison"]["delta"], 0.5)
        off[0][1]["model"]["d_model"] = 64
        with self.assertRaises(ValueError):
            compare(control, off, 1, "hints")

    def test_cli(self):
        for extra in (
            ["--steps", "0"],
            ["--seconds", "nan"],
            ["--steps", "10", "--seconds", "1"],
            ["--steps", "100", "--seeds", "2,2"],
            ["--steps", "100", "--sizes", "micro,micro"],
        ):
            with (
                self.subTest(extra=extra),
                contextlib.redirect_stderr(io.StringIO()),
                self.assertRaises(SystemExit),
            ):
                arguments(BASE + extra)

    def test_controlled_overrides(self):
        for extra in (["--steps", "1000"], ["--seconds", "30"]):
            args = arguments(BASE + extra)
            a, b = [
                train_settings(args, size, 8, 100000) for size in ("micro", "standard")
            ]
            self.assertEqual(
                {k for k in a if a[k] != b[k]},
                {
                    "model.d_model",
                    "model.n_layers",
                    "model.n_heads",
                    "model.head_hidden",
                },
            )
            self.assertEqual(a["train.seed"], 8)
            self.assertEqual(a["train.total_env_steps"], args.steps or 0)
            self.assertEqual(a["train.time_limit_minutes"], (args.seconds or 0) / 60)

    def test_efficiency(self):
        info = {"steps": 500, "seconds": 2, "version": 3}
        row = point(info, 0.75, 0.5)
        self.assertEqual(row["gain_per_second"], 0.125)
        self.assertEqual(row["gain_per_1000_steps"], 0.5)
        with self.assertRaises(ValueError):
            point(info | {"steps": 0}, 1, 0)

    def test_panel_rejects_duplicates_and_test(self):
        game = {
            "seed": 0,
            "result": 0,
            "score": 0,
            "error": None,
            "seat": 0,
            "players": 1,
            "opponent": "",
            "settings": {},
        }
        report = {"games_detail": [game, game], "seed_split": "validation", "errors": 0}
        with self.assertRaises(ValueError):
            validate(report, range(2))
        report["games_detail"] = [game, game | {"seed": 1}]
        self.assertEqual(len(validate(report, range(2))), 2)
        with self.assertRaises(ValueError):
            validate(report | {"seed_split": "test"}, range(2))

    @unittest.skipUnless(
        BINARY.exists() and Path("target/release/libaa_diagnostics.so").exists(),
        "requires native build",
    )
    def test_curves(self):
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp) / "scale"
            command = [
                sys.executable,
                "-m",
                "benchmarks.scaling",
                BASE[0],
                "--out",
                out,
                "--sizes",
                "micro,compact",
                "--steps",
                "3000",
                "--seeds",
                "1",
                "--every",
                "1",
                "--games",
                "8",
            ]
            subprocess.run(command, check=True, capture_output=True)
            report = read(out / "report.json")
            self.assertEqual(set(report["final"]), {"micro", "compact"})
            self.assertEqual([len(r["curve"]) for r in report["runs"]], [2, 2])
            self.assertTrue(
                all(r["curve"][-1]["steps"] >= 3000 for r in report["runs"])
            )

            # Simulate interruption in the second arm. Keep the first arm intact.
            original = (out / "micro/1/training.json").read_bytes()
            (out / "compact/1/training.json").unlink()
            subprocess.run([*command, "--resume"], check=True, capture_output=True)
            self.assertEqual((out / "micro/1/training.json").read_bytes(), original)
            self.assertEqual(len(list(out.glob("interrupted-compact-1-*/run"))), 1)
            self.assertTrue((out / "compact/1/training.json").is_file())
            changed = subprocess.run(
                [*command, "--resume", "--games", "10"],
                check=False,
                capture_output=True,
            )
            self.assertNotEqual(changed.returncode, 0)
            self.assertIn(b"resume needs identical", changed.stderr)
            (out / "micro/1/summary.json").write_text("{}")
            invalid = subprocess.run(
                [*command, "--resume"], check=False, capture_output=True
            )
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn(b"changed training artifacts", invalid.stderr)
