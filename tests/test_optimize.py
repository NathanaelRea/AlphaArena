"""CPU acceptance tests. Run from the repository root after uv run aa build."""

import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from optimizer.recipes import combine, neighboring_sizes, split_seeds
from optimizer.scheduler import promote
from optimizer.store import digest, identity, index, query, read, write


class Contracts(unittest.TestCase):
    def test_size_neighbors(self):
        for width, depth, expected in (
            (32, 1, ["compact", "light"]),
            (64, 2, ["compact", "tiny"]),
            (128, 3, ["base", "small"]),
            (128, 4, ["standard", "small"]),
            (768, 12, ["large", "medium"]),
        ):
            self.assertEqual(neighboring_sizes({"d_model": width, "n_layers": depth}), expected)

    def test_validation_isolation(self):
        seeds = {
            "eval_file": None,
            "eval_count": 20,
            "eval_start": 0,
            "train_start": 50,
            "test_start": 20,
            "test_count": 10,
        }
        parts = split_seeds({"seeds": seeds}, 10)
        self.assertFalse(set(parts["selection"]) & set(parts["confirmation"]))
        for change in ({"test_start": 19}, {"test_start": 45}, {"train_start": 19}, {"eval_count": 19}):
            with self.assertRaises(ValueError):
                split_seeds({"seeds": seeds | change}, 10)

    def test_history_is_rebuildable_and_excludes_test(self):
        self.assertEqual(identity({"a": 2, "b": 1}), identity({"b": 1, "a": 2}))
        with tempfile.TemporaryDirectory() as root:
            for split in ("selection", "confirmation", "test"):
                write(
                    Path(root) / split / "manifest.json",
                    {
                        "split": split,
                        "game": "duel",
                        "status": "failed",
                        "schema": "v1",
                        "wall_s": 5,
                        "assistance": {"history": True},
                    },
                )
            write(Path(root) / "legacy/run.json", {"game": "legacy"})
            for _ in range(2):
                db = index(root, rebuild=True)
                self.assertEqual(len(list(query(db, "duel", "v1", 6, "history"))), 2)
                self.assertFalse(list(query(db, max_seconds=4)))
                self.assertIsNone(next(query(db, "legacy"))["score"])
                db.close()

    def test_grace_preserves_slow_starter(self):
        rows = [{"score": i, "recipe": {"strategy": s}} for i, s in enumerate(["size", "ppo", "reward"])]
        self.assertEqual(promote(rows, 1), [rows[2], rows[0]])


class Optimize(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def optimize(self, *extra, game="toy", ok=True):
        argv = [
            "./alphaarena",
            "optimize",
            f"configs/{game}.toml",
            "--out",
            str(self.root),
            "--budget-hours",
            ".05",
            "--updates",
            "1",
            "--games",
            "4",
            "--replicas",
            "2",
            "--set",
            "train.steps_per_update=32",
            "--set",
            "train.minibatch=16",
            *extra,
        ]
        result = subprocess.run(argv, check=False, capture_output=True, text=True)
        if ok:
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(result.stdout)
        self.assertNotEqual(result.returncode, 0)

    def test_memory_screen_compares_both_directions(self):
        self.optimize(
            "--strategies", "memory", "--updates", "2", "--minimum", "2",
            game="diagnostic_recall",
        )
        report = read(self.root / "decision.json")
        self.assertFalse(report["failures"])
        finalists = {r["name"]: r["overrides"] for r in report["selection"]["finalists"]}
        self.assertEqual(finalists["history"], {"history.enabled": False})
        self.assertEqual(finalists["long-history"], {"history.length": 16})
        self.assertIsNone(combine(report["selection"]["finalists"]))

    def test_auto_size_screen_and_retention(self):
        result = self.optimize(
            "--strategies", "size", "--sizes", "auto", "--updates", "2", "--minimum", "2"
        )
        self.assertEqual(result["winner"], "control")
        report = read(self.root / "decision.json")
        self.assertFalse(report["failures"])
        screen = report["selection"]["size_screen"]
        self.assertEqual(set(screen), {"control", "compact", "tiny"})
        self.assertLess(screen["compact"]["parameters"], screen["control"]["parameters"])
        self.assertLess(screen["control"]["parameters"], screen["tiny"]["parameters"])
        self.assertEqual(len(report["options"]), 3)
        self.assertEqual(read(self.root / "patch.json"), {})
        self.optimize("--strategies", "ppo", "--sizes", "auto", ok=False)
        self.optimize("--sizes", "auto,tiny", ok=False)

    def test_end_to_end_and_resume(self):
        before = digest("configs/toy.toml")
        args = ["--strategies", "size,selfplay"]
        result = self.optimize(*args)
        self.assertTrue(Path(result["checkpoint"]).exists())
        report = read(self.root / "decision.json")
        self.assertIn("pool", report["selection"]["skipped"])
        self.assertFalse(report["failures"])
        self.assertEqual(len(report["options"]), 2)
        self.assertNotEqual(*[r["parameters"] for r in report["options"]])
        self.assertEqual(report["options"][1]["evidence"]["scope"], "recipe")
        ledger = digest(self.root / "ledger.jsonl")
        self.assertEqual(result, self.optimize(*args, "--resume"))
        self.assertEqual(ledger, digest(self.root / "ledger.jsonl"))
        self.optimize(*args, "--resume", "--games", "5", ok=False)
        self.assertEqual(before, digest("configs/toy.toml"))

    def test_failed_branch_is_charged_and_preserved_on_resume(self):
        args = ["--strategies", "reward", "--potential", "missing.field"]
        result = self.optimize(*args)
        self.assertIsNotNone(result["winner"])
        report = read(self.root / "decision.json")
        failed = read(self.root / "screen/potential/0/manifest.json")
        self.assertEqual(failed["status"], "failed")
        self.assertGreater(failed["wall_s"], 0)
        self.assertIn("win-only", report["selection"]["scores"])
        self.assertIn(failed["artifacts"], report["failures"])
        ledger = digest(self.root / "ledger.jsonl")
        self.assertEqual(self.optimize(*args, "--resume"), result)
        self.assertEqual(digest(self.root / "ledger.jsonl"), ledger)
        self.assertEqual(read(self.root / "decision.json")["failures"], report["failures"])

    def test_mp_no_improvement(self):
        self.assertEqual(self.optimize("--strategies", "none", game="toy_mp")["winner"], "control")
        row = read(self.root / "confirm/control/1/manifest.json")
        self.assertEqual(row["opponents"], ["reference", "random"])
        self.assertEqual(read(self.root / "patch.json"), {})

    def test_search_charges_simulation_and_never_retrains(self):
        self.optimize(
            "--strategies",
            "search",
            "--set",
            "plan.worlds=1",
            "--set",
            "plan.depth=2",
            "--set",
            "plan.sim_steps=64",
            "--finalists",
            "3",
        )
        report = read(self.root / "decision.json")
        self.assertFalse(report["failures"])
        self.assertGreater(report["cost"]["search_steps"], 0)
        self.assertEqual(len(report["options"]), 4)
        for item in report["options"][1:]:
            self.assertEqual(item["checkpoint"], report["options"][0]["checkpoint"])
            self.assertTrue(item["assistance"]["search"])
            self.assertFalse((Path(item["artifacts"]) / "train.cost.json").exists())

    def test_dry_run_and_incompatible_start(self):
        self.optimize("--dry-run", "--start", "warm", ok=False)
        self.assertFalse((self.root / "screen").exists())

    def test_interruption_after_screen(self):
        args = ["--strategies", "none"]
        self.optimize(*args)
        old = digest(self.root / "screen/control/0/manifest.json")
        # Simulate losing the scheduler between completion of the jobs and publication.
        (self.root / "decision.json").unlink()
        (self.root / "confirm/control/2/manifest.json").unlink()
        self.assertEqual(self.optimize(*args, "--resume")["winner"], "control")
        self.assertEqual(old, digest(self.root / "screen/control/0/manifest.json"))

    def test_minimal_protocol(self):
        import sys

        from tests.test_discovery import MINIMAL_PIPE_SIM_CODE

        # The discovery fixture permits unbounded repetition. Give every policy a finite horizon.
        sim = self.root / "minimal.py"
        sim.write_text(MINIMAL_PIPE_SIM_CODE.replace('if env["pos"] > 0:', 'if not env["done"]:'))
        game = self.root / "game.toml"
        game.write_text('[simulator]\nkind="pipe"\ncommand=' + json.dumps([sys.executable, str(sim)]))
        proc = subprocess.run(
            [
                "./alphaarena",
                "optimize",
                str(game),
                "--out",
                str(self.root),
                "--budget-hours",
                ".05",
                "--updates",
                "1",
                "--games",
                "4",
                "--replicas",
                "2",
                "--strategies",
                "teacher,search",
                "--set",
                "train.steps_per_update=16",
                "--set",
                "train.n_actors=1",
                "--set",
                "train.minibatch=16",
                "--set",
                "model.d_model=16",
            ],
            capture_output=True,
            check=False,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        report = read(self.root / "decision.json")
        self.assertEqual(report["winner"], "control")
        for name in ("teacher", "rollout", "beam", "mcts"):
            self.assertIn(name, report["selection"]["skipped"])

    def test_reserved_boundary_and_latency(self):
        self.optimize("--set", "seeds.test_count=0", ok=False)
        self.optimize("--set", " seeds.test_count =0", ok=False)
        result = self.optimize("--strategies", "none", "--inference-budget-ms", ".0000001")
        self.assertIsNone(result["winner"])
        self.assertIsNone(result["checkpoint"])

    def test_teacher_screen_and_student(self):
        self.optimize("--strategies", "teacher", "--games", "16", "--set", "teacher.label_budget=32")
        report = read(self.root / "decision.json")
        trial = read(self.root / "teachers/teachers.json")
        self.assertFalse(report["failures"])
        if trial["ranking"][0]["status"] == "strong":
            self.assertGreater(report["cost"]["teacher_steps"], 0)
            self.assertEqual(report["options"][1]["name"], "hybrid")
        else:
            self.assertIn("teacher", report["selection"]["skipped"])


class PlanningProtocol(unittest.TestCase):
    def test_sample_roundtrip(self):
        from optimizer.discovery import SimulatorClient

        with SimulatorClient(["./alphaarena", "serve", "configs/solitaire.toml", "--stdio"]) as client:
            client.new(1)
            client.reset_many([0], [123456], {"draw": 3})
            public, state = client.observation_key(0), client.state_key(0)
            handle = client.snapshot_many([0])
            self.assertTrue(client.sample_hidden(0, 91))
            self.assertEqual(client.observation_key(0), public)
            self.assertNotEqual(client.state_key(0), state)
            self.assertIsNone(client.terminal_proof(0))
            self.assertEqual(len(client.heuristic_value(0)), 1)
            client.restore_many([0], handle)
            client.release_many(handle)
            self.assertEqual(client.state_key(0), state)


class AdaptiveScreening(unittest.TestCase):
    def test_first_place_on_selection_reverses_in_confirmation(self):
        from types import SimpleNamespace
        from unittest.mock import Mock, patch

        from optimizer.recipes import recipe
        from optimizer.scheduler import confirm, screen
        from optimizer.validation import rank

        clock = [0]

        def play(arm, stage, replica=0, **kwargs):
            clock[0] += 1
            candidate = arm["name"] != "control"
            score = (1 if stage == "screen" else 0) if candidate else 0.5
            return {
                "name": arm["name"],
                "score": score,
                "scores": [score] * 4,
                "seeds": {"training": replica},
                "recipe": arm,
                "artifacts": "fixture",
                "checkpoint": "fixture/player.aa",
                "device": "cpu",
                "batch": 1,
                "wall_s": 1,
                "training_s": 1,
                "evaluation_s": 0.1,
                "latency_ms": 1,
                "p95_ms": 1,
                "peak_mb": 10,
            }

        with tempfile.TemporaryDirectory() as tmp:
            args = SimpleNamespace(
                out=Path(tmp),
                steps=None,
                seconds=None,
                grace=1,
                updates=1,
                automatic=False,
                inference_budget_ms=5,
                finalists=1,
                replicas=2,
                minimum=0.01,
            )
            run = SimpleNamespace(
                args=args, failures={}, reserve=4, branch=play, save=Mock(),
                schema={"game": "toy"}, exp={"deals": {"confirmation": [4, 5, 6, 7]}},
            )
            with (
                patch("optimizer.scheduler.diagnostics", return_value={}),
                patch(
                    "optimizer.scheduler.prioritize", side_effect=lambda run, choices, report: choices
                ),
                patch("optimizer.scheduler.screen_teacher", return_value=[]),
            ):
                frozen = screen(run, [recipe("fast", "ppo", {"train.gamma": 1.0}, "test")], {})
            self.assertEqual(frozen["scores"], {"fast": 1, "control": 0.5})
            options = confirm(run, frozen)
            self.assertEqual(clock[0], 6)
            self.assertEqual(options[1]["decision"], "regressed")
            self.assertEqual(rank(options, "win-rate", 5, None, "cpu")["winner"], "control")
