#!/usr/bin/env python3
"""Automated tests for versioned benchmark suite (#7) and cross-game harness (#25)."""

from __future__ import annotations

import copy
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "benchmarks"))

import cross_game  # noqa: E402
import lib  # noqa: E402
import run_benchmarks  # noqa: E402


class TestSuiteValidation(unittest.TestCase):
    def test_shipped_suite_manifest_valid(self) -> None:
        bundle = lib.load_suite(repo_root=REPO_ROOT)
        errors = lib.validate_suite(bundle, repo_root=REPO_ROOT, check_live_schema=False)
        self.assertEqual(errors, [])
        active = {c["case_id"] for c in bundle["cases"] if c["status"] == "active"}
        self.assertEqual(
            active,
            {"toy", "toy_mp", "solitaire_draw1", "solitaire_draw3", "deckbuilder", "hextrade", "idle_factory", "paperclips"},
        )
        sts2 = bundle["cases_by_id"]["sts2"]
        self.assertEqual(sts2["status"], "external_placeholder")
        self.assertFalse(sts2["enabled"])

    def test_detects_overlapping_seed_partitions(self) -> None:
        bundle = copy.deepcopy(lib.load_suite(repo_root=REPO_ROOT))
        bundle["cases_by_id"]["toy"]["seeds"]["test_start"] = 100
        errors = lib.validate_suite(bundle, repo_root=REPO_ROOT, check_live_schema=False)
        self.assertTrue(any("overlap" in e for e in errors), errors)

    def test_detects_unbalanced_multiplayer_rotation(self) -> None:
        bundle = copy.deepcopy(lib.load_suite(repo_root=REPO_ROOT))
        bundle["cases_by_id"]["toy_mp"]["budgets"]["quick"]["eval_games"] = 10
        errors = lib.validate_suite(bundle, repo_root=REPO_ROOT, check_live_schema=False)
        self.assertTrue(any("divisible by eval_players" in e for e in errors), errors)

    def test_forbids_exact_snapshot_lookahead_in_planning(self) -> None:
        bundle = copy.deepcopy(lib.load_suite(repo_root=REPO_ROOT))
        bundle["cases_by_id"]["deckbuilder"]["policies"]["planning"]["set_overrides"] = [
            "hints.lookahead.enabled=true"
        ]
        errors = lib.validate_suite(bundle, repo_root=REPO_ROOT, check_live_schema=False)
        self.assertTrue(any("hints.lookahead.enabled=true" in e for e in errors), errors)


class TestStatisticsAndRegressions(unittest.TestCase):
    def test_paired_interval_and_replica_variability(self) -> None:
        a = {0: 1.0, 1: 1.0, 2: 1.0, 3: 0.0, 4: 1.0, 5: 1.0}
        b = {0: 0.0, 1: 0.0, 2: 1.0, 3: 0.0, 4: 0.0, 5: 0.0}
        p = lib.paired_from_maps(a, b)
        self.assertEqual(p["n"], 6)
        self.assertEqual(p["gains"], 4)
        self.assertEqual(p["losses"], 0)
        self.assertEqual(p["ties"], 2)
        self.assertAlmostEqual(p["diff"], 4.0 / 6.0)
        self.assertGreater(p["ci95"][0], 0.0)

        rv = lib.replica_variability([0.2, 0.4, 0.6])
        self.assertEqual(rv["n"], 3)
        self.assertAlmostEqual(rv["mean"], 0.4)
        self.assertAlmostEqual(rv["std"], 0.2)
        self.assertAlmostEqual(rv["span"], 0.4)

    def test_primary_scalar_can_distinguish_two_winning_policies(self) -> None:
        entry = {"win_rate": 1.0, "score": 1.0, "scalars": {"speed": 0.6}}
        self.assertEqual(lib._extract_primary_metric(entry, "speed"), 0.6)

    def test_per_game_regression_not_hidden_by_other_game_improvement(self) -> None:
        baseline = {
            "cases": {
                "toy": {
                    "status": "active",
                    "primary_metric": "win_rate",
                    "regression_tolerance": 0.05,
                    "schema_hash": "abc",
                    "baselines": {"reference": {"status": "ok", "win_rate": 0.70, "errors": 0}},
                    "policies": {"greedy": {"status": "ok", "win_rate": 0.50, "errors": 0}},
                },
                "deckbuilder": {
                    "status": "active",
                    "primary_metric": "win_rate",
                    "regression_tolerance": 0.04,
                    "schema_hash": "def",
                    "baselines": {"reference": {"status": "ok", "win_rate": 0.30, "errors": 0}},
                    "policies": {"greedy": {"status": "ok", "win_rate": 0.25, "errors": 0}},
                },
                "sts2": {"status": "external_placeholder"},
            }
        }
        candidate = copy.deepcopy(baseline)
        # toy improves hugely (+0.40), deckbuilder regresses (-0.10): must STILL fail!
        candidate["cases"]["toy"]["policies"]["greedy"]["win_rate"] = 0.90
        candidate["cases"]["deckbuilder"]["policies"]["greedy"]["win_rate"] = 0.15

        report = lib.compare_benchmark_summaries(baseline, candidate)
        self.assertFalse(report["passed"])
        self.assertEqual(report["regression_count"], 1)
        self.assertEqual(report["regressions"][0]["case_id"], "deckbuilder")
        self.assertEqual(report["per_game"]["toy"]["status"], "pass")
        self.assertEqual(report["per_game"]["deckbuilder"]["status"], "regressed")
        self.assertEqual(report["per_game"]["sts2"]["status"], "external_placeholder")

    def test_summarize_decision_json(self) -> None:
        sample = {
            "experiment": "exp1",
            "objective": "win-rate",
            "winner": "control",
            "frontier": ["control", "tiny"],
            "cost": {"spent_s": 1.5, "cpu_s": 0.9, "budget_s": 180.0, "peak_mb": 64.0, "attempts": 4, "ok": 4, "failed": 0},
            "options": [
                {
                    "name": "control",
                    "decision": "baseline",
                    "score": 0.5,
                    "replicas": [{"seed": 1, "score": 0.6}, {"seed": 2, "score": 0.4}],
                    "recipe": {"name": "control", "strategy": "control", "overrides": {}},
                    "assistance": {"search": False, "teacher": False, "lookahead": False, "history": False, "shaping": False},
                    "summary": {"totals": {"env_steps": 64}},
                },
                {
                    "name": "tiny",
                    "decision": "inconclusive",
                    "score": 0.55,
                    "replicas": [{"seed": 1, "score": 0.7}, {"seed": 2, "score": 0.4}],
                    "recipe": {"name": "tiny", "strategy": "size", "overrides": {"model.d_model": 80}},
                    "evidence": {"decision": "inconclusive", "delta": 0.05, "interval": [-0.5, 0.6], "replicas": 2, "deals": 6},
                    "assistance": {"search": False, "teacher": False, "lookahead": False, "history": False, "shaping": False},
                    "summary": {"totals": {"env_steps": 64}},
                },
            ],
            "selection": {"scores": {"control": 0.5, "tiny": 0.55}, "skipped": {}},
            "failures": {},
            "rejected": {},
        }
        s = lib.summarize_decision_json(sample)
        self.assertTrue(s["retained_baseline"])
        self.assertEqual(s["winner"], "control")
        self.assertAlmostEqual(s["options"][0]["replica_variability"]["mean"], 0.5)
        self.assertAlmostEqual(s["options"][1]["evidence"]["delta"], 0.05)

    def test_select_transfer_strategies(self) -> None:
        dev = {
            "toy": {"optimizer": {"decision_summary": {"winner": "tiny", "winner_strategy": "size"}}},
            "toy_mp": {"optimizer": {"decision_summary": {"winner": "control", "winner_strategy": "control"}}},
        }
        sel = cross_game.select_transfer_strategies(dev, ["size", "ppo"])
        self.assertEqual(sel["frozen_strategies"], ["size"])

        dev_all_ctrl = {
            "toy": {"optimizer": {"decision_summary": {"winner": "control", "winner_strategy": "control"}}},
        }
        sel2 = cross_game.select_transfer_strategies(dev_all_ctrl, ["size", "ppo"])
        self.assertEqual(sel2["frozen_strategies"], ["size", "ppo"])


class TestLiveCLIAndHarness(unittest.TestCase):
    def test_benchmark_runner_quick_toy_and_toy_mp(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            out_json = Path(td) / "summary.json"
            out_md = Path(td) / "summary.md"
            rc = run_benchmarks.main(
                [
                    "run",
                    "--profile",
                    "quick",
                    "--cases",
                    "toy,toy_mp,sts2",
                    "--out-json",
                    str(out_json),
                    "--out-md",
                    str(out_md),
                    "--quiet",
                ]
            )
            self.assertEqual(rc, 0)
            data = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertEqual(set(data["cases"]), {"toy", "toy_mp", "sts2"})
            # Greedy, sampled, and planning policies are separated.
            toy_pols = data["cases"]["toy"]["policies"]
            self.assertIn("greedy", toy_pols)
            self.assertIn("sampled", toy_pols)
            self.assertIn("planning", toy_pols)
            self.assertEqual(toy_pols["greedy"]["policy_kind"], "direct_greedy")
            self.assertEqual(toy_pols["sampled"]["policy_kind"], "direct_sampled")
            self.assertEqual(toy_pols["planning"]["policy_kind"], "planning")
            self.assertFalse(toy_pols["planning"]["assistance"].get("lookahead", True))
            # Multiplayer per-seat breakdown recorded.
            mp_ref = data["cases"]["toy_mp"]["baselines"]["reference_vs_reference"]
            self.assertEqual(len(mp_ref["by_seat"]), 3)
            # No binary checkpoints created inside output summary dir.
            self.assertEqual(list(Path(td).glob("*.aa")), [])
            # Self-comparison passes with 0 regressions.
            cmp_rep = lib.compare_benchmark_summaries(data, data)
            self.assertTrue(cmp_rep["passed"])

    def test_cross_game_plan_and_live_run_with_baseline_retention(self) -> None:
        # 1) Plan subcommand
        proc = subprocess.run(
            [sys.executable, str(REPO_ROOT / "benchmarks" / "cross_game.py"), "plan", "--profile", "quick"],
            cwd=str(REPO_ROOT),
            capture_output=True,
            text=True,
            check=True,
        )
        plan = json.loads(proc.stdout)
        self.assertTrue(any(p["role"] == "baseline_retention_check" for p in plan["plan"]))
        toy_plan = next(p for p in plan["plan"] if p["case_id"] == "toy" and p["role"] == "development")
        self.assertIn("--set plan.sim_steps=24", toy_plan["optimizer"])
        self.assertIn("--set plan.depth=2", toy_plan["optimizer"])
        self.assertIn("--set plan.sim_steps=24", toy_plan["online_planning_eval"])
        self.assertIn("--set plan.depth=2", toy_plan["online_planning_eval"])

        # 2) Live quick run on toy (development) + toy_mp (held-out transfer) using real `./alphaarena optimize`
        with tempfile.TemporaryDirectory() as td:
            out_json = Path(td) / "xgame.json"
            out_md = Path(td) / "xgame.md"
            rc = cross_game.main(
                [
                    "run",
                    "--profile",
                    "quick",
                    "--dev-cases",
                    "toy",
                    "--held-out-cases",
                    "toy_mp",
                    "--out-json",
                    str(out_json),
                    "--out-md",
                    str(out_md),
                    "--quiet",
                ]
            )
            self.assertEqual(rc, 0)
            rep = json.loads(out_json.read_text(encoding="utf-8"))
            # Baseline retention check (`--minimum 0.99`) MUST retain control!
            self.assertTrue(rep["baseline_retention"]["passed"])
            self.assertEqual(rep["baseline_retention"]["winner"], "control")
            self.assertTrue(rep["baseline_retention"]["retained_baseline"])
            # Development & held-out transfer results present with teacher screening, replica variability, costs & assistance.
            toy_res = rep["development"]["toy"]
            self.assertIn("gate_passed", toy_res["teacher_screening"])
            self.assertIn("direct_greedy", toy_res["optimizer"]["winner_policies"])
            self.assertIn("direct_sampled", toy_res["optimizer"]["winner_policies"])
            self.assertIn("online_planning", toy_res["optimizer"]["winner_policies"])
            self.assertIn("cost", toy_res["optimizer"]["decision_summary"])
            self.assertIn("toy_mp", rep["held_out_transfer"]["results"])
            self.assertIn("sts2", rep["external_optional_cases"])


if __name__ == "__main__":
    unittest.main()
