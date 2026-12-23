"""Black-box checks of automated playtests, deployment and audit isolation."""

import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from optimizer.__main__ import duration
from optimizer.runner import BINARY
from optimizer.store import digest, read


class Solve(unittest.TestCase):
    def test_budget(self):
        for spec in ["1h", "60m", "3600s"]:
            self.assertEqual(duration(spec), 1)

    @unittest.skipUnless(BINARY.is_file(), "build AlphaArena first")
    def test_disjoint_audit_and_resume(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            command = [
                "./alphaarena",
                "solve",
                "configs/toy_mp.toml",
                "--budget",
                "2m",
                "--out",
                tmp,
                "--strategies",
                "sampling",
                "--games",
                "12",
                "--mistakes",
                "4",
                "--updates",
                "1",
                "--replicas",
                "2",
                "--set",
                "train.steps_per_update=32",
                "--set",
                "train.minibatch=16",
            ]

            def run(*extra, success=True):
                step = subprocess.run(
                    [*command, *extra], text=True, check=False, capture_output=True
                )
                self.assertEqual(step.returncode == 0, success, step.stderr)
                if success:
                    return json.loads(step.stdout)

            first = run()
            panels = read(out / "experiment.json")["deals"]
            self.assertEqual(len(set().union(*panels.values())), 36)
            self.assertEqual(set(panels), {"selection", "confirmation", "audit"})
            self.assertEqual(read(out / "audit.json"), panels["audit"])
            result = read(out / "solve.json")
            self.assertEqual(
                set(result["players"]), {"reference", "random", "selected"}
            )
            self.assertEqual(result["frozen"]["sha256"], digest(first["checkpoint"]))
            self.assertEqual(result["mistakes"]["games"], 4)
            traces = (out / "mistakes" / "decisions.jsonl").read_text().splitlines()
            self.assertTrue(traces)
            self.assertLessEqual(
                {json.loads(t)["seed"] for t in traces}, set(panels["audit"][:4])
            )
            for name in result["players"]:
                rows = read(out / "audit" / f"{name}.json")["games_detail"]
                self.assertEqual([g["seed"] for g in rows], panels["audit"])
            for i in (1, 2):
                trial = read(out / "confirm" / "sampled" / str(i) / "manifest.json")
                control = read(out / "confirm" / "control" / str(i) / "manifest.json")
                self.assertEqual(trial["shared_training"], control["id"])
                self.assertEqual(
                    trial["checkpoint_sha256"], control["checkpoint_sha256"]
                )
                self.assertFalse(
                    read(out / "confirm" / "sampled" / str(i) / "eval-0.json")["greedy"]
                )
            ledger = digest(out / "ledger.jsonl")
            self.assertEqual(run("--resume"), first)
            self.assertEqual(digest(out / "ledger.jsonl"), ledger)
            run("--resume", "--games", "6", success=False)
            (out / "audit" / "random.json").write_text("{}")
            run("--resume", success=False)

    def test_report_flags_seats_and_baselines(self):
        from optimizer.solve import markdown

        seat = {"seat 0 of 2": {"games": 8, "wins": 8}}
        result = {
            "frozen": {
                "winner": "control",
                "parameters": 100,
                "mode": "direct",
                "replicas": 2,
                "eval": ["aa", "eval", "configs/skirmish.toml"],
                "checkpoint": "trial/deploy/control/player.aa",
            },
            "games": 16,
            "opponent": "reference",
            "spent_s": 2,
            "replica_scores": [0, 1],
            "players": {
                "selected": {
                    "score": 0.5,
                    "outcomes": {
                        "games": 16,
                        "wins": 8,
                        "review": False,
                        "review_seats": seat,
                    },
                },
                "reference": {
                    "score": 1,
                    "outcomes": {
                        "games": 16,
                        "wins": 16,
                        "review": True,
                        "review_seats": {},
                    },
                },
            },
        }
        report = markdown(result)
        self.assertIn("8/8 in seat 0 of 2", report)
        self.assertIn("16/16 overall", report)
        self.assertIn("0.000, 1.000", report)
        for name in result["players"]:
            self.assertIn(
                f"trial/audit/{name}.json --replay configs/skirmish.toml", report
            )

    def test_paired_openings(self):
        from optimizer.validation import opening_scores

        for game in ["chess", "skirmish"]:
            self.assertEqual(opening_scores(game, [3, 1, 2, 0], [1, 0, 0, 0]), [0, 0.5])
            with self.assertRaises(ValueError):
                opening_scores(game, [1, 2, 3, 4], [1, 0, 0, 0])

    @unittest.skipUnless(BINARY.is_file(), "build AlphaArena first")
    def test_mixed_screen_completes_both_memory_controls(self):
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run(
                [
                    "./alphaarena",
                    "solve",
                    "configs/diagnostic_recall.toml",
                    "--strategies",
                    "ppo,memory",
                    "--games",
                    "8",
                    "--out",
                    tmp,
                    "--updates",
                    "2",
                    "--budget",
                    "2m",
                    "--replicas",
                    "2",
                    "--set",
                    "train.steps_per_update=64",
                    "--set",
                    "train.minibatch=32",
                    "--set",
                    "train.learner_threads=1",
                ],
                capture_output=True,
                check=True,
            )
            scores = read(Path(tmp) / "selection-plan.json")["scores"]
            self.assertTrue({"history", "long-history"} <= scores.keys())
