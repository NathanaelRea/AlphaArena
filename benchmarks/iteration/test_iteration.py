"""End-to-end checks of the two training lineages and the confirmation split."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from optimizer.runner import BINARY
from optimizer.store import read

from . import validate


class TestIteration(unittest.TestCase):
    def test_capabilities_and_leaks(self):
        cfg = {
            "history": {"enabled": False},
            "hints": {"lookahead": {"enabled": False}},
            "plan": {"diagnostic_true_deal": False},
            "distill": {"weight": 0, "data": []},
        }
        schema = {"capabilities": ["snapshot_restore", "sample_hidden"]}
        validate(cfg, schema, "rollout")
        for planner in ("mcts", "beam"):
            with self.assertRaisesRegex(ValueError, "needs"):
                validate(cfg, schema, planner)
        for change in (
            {"history": {"enabled": True}},
            {"plan": {"diagnostic_true_deal": True}},
            {"hints": {"lookahead": {"enabled": True}}},
            {"distill": {"weight": 0, "data": ["prior"]}},
        ):
            with self.assertRaises(ValueError):
                validate(cfg | change, schema, "rollout")

    @unittest.skipUnless(BINARY.is_file(), "build AlphaArena first")
    def test_roundtrip(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            args = [
                sys.executable,
                "-m",
                "benchmarks.iteration",
                "configs/toy.toml",
                "--out",
                directory,
                "--ablate",
                "--eval-start",
                "1000",
                "--steps",
                "4096",
                "--warmup",
                "1",
                "--replicas",
                "2",
                "--games",
                "4",
                "--worlds",
                "1",
            ]
            subprocess.run(args, check=True, capture_output=True)
            self.assertFalse(
                set(read(root / "selection.json"))
                & set(read(root / "confirmation.json"))
            )
            data = read(root / "report.json")
            self.assertEqual(data["evidence"]["replicas"], 2)
            self.assertEqual(data["ablation"]["evidence"]["looks"], 2)
            self.assertGreaterEqual(min(read(root / "confirmation.json")), 1000)
            for run in data["trajectories"]:
                for h, r in zip(run["hybrid"], run["reduced"], strict=True):
                    self.assertEqual(r["cost"]["generation"], 0)
                    self.assertEqual(
                        r["cost"]["budget"] + h["cost"]["generation"], 4096
                    )
                self.assertEqual(run["ppo"][0]["parent"], run["hybrid"][0]["parent"])
                for arm in ("ppo", "hybrid", "reduced"):
                    first, second = run[arm]
                    self.assertEqual(first["checkpoint"], second["parent"])
                    self.assertEqual(arm == "hybrid", second["labels"] > 0)
                    self.assertEqual(arm == "hybrid", second["cost"]["generation"] > 0)
            subprocess.run(args, check=True, capture_output=True)
            self.assertEqual(read(root / "report.json"), data)
            self.assertNotEqual(
                subprocess.run(
                    [*args, "--share", "0.4"], check=False, capture_output=True
                ).returncode,
                0,
            )
            Path(data["trajectories"][0]["ppo"][0]["checkpoint"]).write_bytes(
                b"tampered"
            )
            self.assertNotEqual(
                subprocess.run(args, check=False, capture_output=True).returncode, 0
            )
