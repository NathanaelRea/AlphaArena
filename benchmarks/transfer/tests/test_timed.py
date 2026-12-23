"""Timed budgets and durable training replicas."""

import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "benchmarks"))

from transfer import cli, contract, engine, stats


class Timed(unittest.TestCase):
    def test_profiles(self):
        manifest = contract.load_manifest()
        for profile, minutes in [("5m", 5), ("1h", 60), ("8h", 480), ("24h", 1440)]:
            budget = engine.game_budget(manifest, profile, "hextrade")
            self.assertEqual(budget["time_limit_minutes"], minutes)
            self.assertEqual(budget["env_steps"], 0)
            self.assertEqual(budget["replicas"], 3)
            prof = manifest["profiles"][profile]
            self.assertGreater(
                engine.teacher_labels(prof, budget, manifest["tracks"]["teacher"]), 0
            )
            self.assertGreater(prof["timeout_s"], minutes * 60)
        del manifest["profiles"]["5m"]["teacher_labels"]
        self.assertTrue(contract.validate_manifest(manifest))

    def test_timed_match_uses_duration_not_step_ratio(self):
        def matched(*rows):
            return stats.budget_check(list(rows), target_env_steps=0, time_limit_s=300)[
                "matched"
            ]

        arm = {
            "stop_reason": "time_limit",
            "train_s": 302,
            "updates": 25,
            "charged_env_steps": 20000,
        }
        self.assertTrue(matched(arm, arm | {"charged_env_steps": 100000}))
        for bad in [
            {"train_s": 290},
            {"train_s": 316},
            {"updates": 0},
            {"stop_reason": "total_updates"},
        ]:
            self.assertFalse(matched(arm | bad))

    @unittest.skipUnless(
        (ROOT / "target/release/alphaarena").is_file(), "build the engine first"
    )
    def test_recover_completed_with_shared_sampled_checkpoint(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            manifest = contract.DEFAULT_MANIFEST.read_text().replace(
                "[games.tic_tac_toe]", '[games.toy]\nconfig = "configs/toy.toml"'
            )
            path = out / "manifest.toml"
            path.write_text(manifest)
            args = [
                "run",
                "--profile",
                "integration",
                "--manifest",
                str(path),
                "--games",
                "toy",
                "--recipes",
                "ppo_default",
                "--out-dir",
                directory,
                "--tracks",
                "sampled,teacher",
                "--recover",
                "--require-all",
            ]
            self.assertEqual(cli.main(args), 0)
            first = json.loads((out / "transfer.json").read_text())["games"]["toy"]
            tracks = first["tracks"]
            self.assertIn(
                "eval.greedy=false", tracks["sampled"]["arms"][0]["commands"][0]
            )
            self.assertEqual(
                tracks["sampled"]["arms"][0]["source_arm"], "zero_knowledge/r0"
            )
            self.assertEqual(tracks["sampled"]["arms"][0]["vs_reference"]["n"], 12)
            self.assertEqual(cli.main(args), 0)
            second = json.loads((out / "transfer.json").read_text())["games"]["toy"]
            for name in ["zero_knowledge", "teacher"]:
                self.assertEqual(tracks[name], second["tracks"][name])
            retained = list(
                (out / "work").glob(
                    "transfer-*/ppo_default/toy/zero_knowledge/r0/checkpoints/latest.aa"
                )
            )
            self.assertEqual(len(retained), 1)
            retained[0].write_bytes(b"changed")
            self.assertEqual(cli.main(args), 2)
