"""Tests for the cross-game transfer harness.

    python3 -m unittest discover -s benchmarks/transfer/tests -v

Everything except `TestSmoke` runs without the alphaarena binary. `TestSmoke` trains the built-in
toy game for a few seconds and is skipped when the binary is not built.
"""

from __future__ import annotations

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "benchmarks"))

from transfer import cli, contract, engine, explore, probe, report, stats  # noqa: E402
from transfer.contract import ContractError  # noqa: E402

DEVELOPMENT = ["tic_tac_toe", "connect_four", "kuhn_poker", "solitaire", "hextrade"]
HELD_OUT = ["checkers", "othello", "leduc_poker", "deckbuilder", "catanatron"]
ADDITIONAL = ["chess", "diagnostic_recall", "diagnostic_delay", "diagnostic_chain", "pushbox", "skirmish", "blackjack"]


def anchor(score: float, lo: float, hi: float) -> dict:
    return {"score": score, "ci95": [lo, hi]}


def track_cell(mean: float, *, se: float = 0.01, normalized: float | None = None, reached: int = 2, steps: float | None = 1000.0) -> dict:
    return {
        "status": "ok",
        "score": {"n": 2, "mean": mean, "std": se * 1.414, "se": se, "min": mean - se, "max": mean + se, "ci95": [mean - 0.1, mean + 0.1], "values": [mean - se, mean + se]},
        "normalized": {"status": "ok", "value": normalized, "clipped": normalized, "was_clipped": False, "reliable": True}
        if normalized is not None
        else {"status": "no_reference_bot", "value": None, "clipped": None},
        "reliability": {"replicas_attempted": 2, "replicas_ok": 2, "eval_errors": 0, "train_errors": 0, "span": 2 * se, "worst": mean - se, "replicas_above_random": 2},
        "threshold": {"replicas": 2, "reached": reached, "reached_fraction": reached / 2, "median_env_steps": steps if reached == 2 else None, "median_time_s": 1.0 if reached == 2 else None},
        "cost": {"charged_env_steps": 1600.0, "train_s": 1.0},
        "violations": [],
        "arms": [],
    }


def game_record(split: str, **tracks: dict) -> dict:
    return {
        "status": "ok",
        "split": split,
        "schema_hash": "h",
        "primary_opponent": None,
        "baselines": {"solo": {"random": anchor(0.1, 0.05, 0.15), "reference": anchor(0.6, 0.5, 0.7)}},
        "threshold": {"kind": "normalized", "score": 0.35},
        "budget_check": {"matched": True, "arms": []},
        "comparisons": {},
        "tracks": tracks,
    }


def transfer_summary(games: dict, *, profile: str = "quick", contract_sha: str = "a" * 64) -> dict:
    aggregates = report.aggregate(games)
    return {
        "kind": "transfer",
        "profile": profile,
        "lock": {"contract_sha256": contract_sha, "recipe_name": "ppo_default"},
        "regression_rule": {"score_tolerance": 0.03, "steps_slowdown": 1.5, "gap_tolerance": 0.10},
        "games": games,
        "unavailable": {},
        "aggregates": aggregates,
        "generalization": report.generalization_table(aggregates),
    }


def dev_summary(scores: dict[str, dict[str, float]], *, profile: str = "quick") -> dict:
    """`scores[recipe][game]` is a normalized zero-knowledge score."""
    games = sorted({g for per in scores.values() for g in per})
    return {
        "kind": "development",
        "profile": profile,
        "games_run": games,
        "unavailable": {},
        "recipes": {r: {"games": {g: {"tracks": {"zero_knowledge": track_cell(0.1 + v / 2, normalized=v)}} for g, v in per.items()}} for r, per in scores.items()},
    }


class TestManifest(unittest.TestCase):
    def setUp(self) -> None:
        self.manifest = contract.load_manifest()

    def test_splits_match_the_experiment_design(self) -> None:
        self.assertEqual(contract.games_in(self.manifest, ["development"]), DEVELOPMENT)
        self.assertEqual(contract.games_in(self.manifest, ["held_out"]), HELD_OUT)
        self.assertEqual(contract.games_in(self.manifest, ["additional"]), ADDITIONAL)
        self.assertEqual(contract.game_config(self.manifest, "othello"), "configs/othello.toml")
        self.assertEqual(set(self.manifest["tracks"]), {"zero_knowledge", "sampled", "teacher", "search"})

    def test_recipe_cannot_carry_assistance_or_budget_overrides(self) -> None:
        for override in ("distill.weight=1", "hints.lookahead.enabled=true", "train.total_env_steps=9", "seeds.eval_start=5", "plan.worlds=64", "reward.win=2"):
            manifest = copy.deepcopy(self.manifest)
            manifest["recipes"]["ppo_default"]["overrides"] = [override]
            self.assertTrue(any("not allowed in a recipe" in e for e in contract.validate_manifest(manifest)), override)

    def test_eval_game_counts_keep_seat_rotation_balanced(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        manifest["profiles"]["quick"]["eval_games"] = 20
        self.assertTrue(any("multiple of 12" in e for e in contract.validate_manifest(manifest)))

    def test_contract_hash_tracks_definitions_not_descriptions(self) -> None:
        base = contract.contract_hash(self.manifest, "quick", "ppo_default")
        described = copy.deepcopy(self.manifest)
        described["games"]["chess"]["hint"] = "something else"
        described["recipes"]["ppo_default"]["description"] = "reworded"
        described["regression"]["score_tolerance"] = 0.5
        self.assertEqual(contract.contract_hash(described, "quick", "ppo_default"), base)
        for mutate in (
            lambda m: m["profiles"]["quick"].__setitem__("env_steps", 4096),
            lambda m: m["games"]["othello"].__setitem__("budget_scale", 4.0),
            lambda m: m["games"]["othello"].__setitem__("split", "development"),
            lambda m: m["recipes"]["ppo_default"].__setitem__("overrides", ["train.lr=0.01"]),
            lambda m: m["tracks"]["teacher"].__setitem__("teacher_fraction", 0.5),
            lambda m: m["threshold"].__setitem__("normalized", 0.2),
        ):
            changed = copy.deepcopy(self.manifest)
            mutate(changed)
            self.assertNotEqual(contract.contract_hash(changed, "quick", "ppo_default"), base)
        self.assertNotEqual(contract.contract_hash(self.manifest, "full", "ppo_default"), base)


class TestFreeze(unittest.TestCase):
    def setUp(self) -> None:
        self.manifest = contract.load_manifest()
        self.flat = {g: 0.3 for g in DEVELOPMENT}

    def test_baseline_is_kept_without_enough_evidence(self) -> None:
        sel = contract.select_recipe(dev_summary({"ppo_default": self.flat, "ppo_explore": {g: 0.31 for g in DEVELOPMENT}}), self.manifest)
        self.assertEqual(sel["winner"], "ppo_default")
        self.assertTrue(sel["kept_baseline"])
        self.assertIn("below", sel["candidates"]["ppo_explore"]["rejected"])

    def test_candidate_wins_on_clear_gain(self) -> None:
        sel = contract.select_recipe(dev_summary({"ppo_default": self.flat, "ppo_explore": {g: 0.4 for g in DEVELOPMENT}}), self.manifest)
        self.assertEqual(sel["winner"], "ppo_explore")
        self.assertAlmostEqual(sel["candidates"]["ppo_explore"]["mean_delta"], 0.1)

    def test_one_regressing_game_vetoes_a_better_average(self) -> None:
        better = {g: 0.6 for g in DEVELOPMENT} | {"solitaire": 0.2}
        sel = contract.select_recipe(dev_summary({"ppo_default": self.flat, "ppo_explore": better}), self.manifest)
        self.assertEqual(sel["winner"], "ppo_default")
        self.assertIn("regresses solitaire", sel["candidates"]["ppo_explore"]["rejected"])

    def test_candidate_missing_a_game_is_rejected(self) -> None:
        partial = {g: 0.9 for g in DEVELOPMENT if g != "hextrade"}
        sel = contract.select_recipe(dev_summary({"ppo_default": self.flat, "ppo_explore": partial}), self.manifest)
        self.assertEqual(sel["winner"], "ppo_default")

    def test_uncertain_anchors_do_not_select_a_candidate(self):
        dev = dev_summary({"ppo_default": self.flat, "ppo_explore": {g: 0.8 for g in DEVELOPMENT}})
        kuhn = dev["recipes"]["ppo_explore"]["games"]["kuhn_poker"]["tracks"]["zero_knowledge"]
        kuhn["normalized"]["reliable"] = False
        self.assertTrue(contract.select_recipe(dev, self.manifest)["kept_baseline"])

    def test_incomplete_or_assisted_replica_cannot_select_a_recipe(self):
        for flag in ("failed", "teacher"):
            dev = dev_summary({"ppo_default": self.flat, "ppo_explore": {g: 0.8 for g in DEVELOPMENT}})
            cell = dev["recipes"]["ppo_explore"]["games"]["hextrade"]["tracks"]["zero_knowledge"]
            if flag == "failed":
                cell["reliability"]["replicas_ok"] = 1
            else:
                cell["violations"] = ["teacher"]
            self.assertTrue(contract.select_recipe(dev, self.manifest)["kept_baseline"])

    def test_lock_catches_config_edits(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "checkers.toml"
            path.write_text("[model]\nd_model=32\n")
            self.manifest["games"]["checkers"]["config"] = str(path)
            lock = contract.build_lock(self.manifest, "quick", dev_summary({"ppo_default": self.flat}))
            path.write_text("[model]\nd_model=64\n")
            with self.assertRaisesRegex(ContractError, "game config changed"):
                contract.verify_lock(lock, self.manifest, "quick")

    def test_freeze_rejects_held_out_evidence_and_wrong_profile(self) -> None:
        leaked = dev_summary({"ppo_default": self.flat | {"othello": 0.5}})
        with self.assertRaisesRegex(ContractError, "non-development games"):
            contract.build_lock(self.manifest, "quick", leaked)
        with self.assertRaisesRegex(ContractError, "profile"):
            contract.build_lock(self.manifest, "full", dev_summary({"ppo_default": self.flat}))
        with self.assertRaisesRegex(ContractError, "development summary"):
            contract.build_lock(self.manifest, "quick", {"kind": "transfer", "profile": "quick"})

    def test_lock_refuses_a_manifest_edited_after_the_freeze(self) -> None:
        lock = contract.build_lock(self.manifest, "quick", dev_summary({"ppo_default": self.flat}))
        contract.verify_lock(lock, self.manifest, "quick")
        edited = copy.deepcopy(self.manifest)
        edited["recipes"]["ppo_default"]["overrides"] = ["train.lr=0.003"]
        with self.assertRaisesRegex(ContractError, "changed after the recipe was frozen"):
            contract.verify_lock(lock, edited, "quick")
        with self.assertRaisesRegex(ContractError, "frozen for profile"):
            contract.verify_lock(lock, self.manifest, "full")

    def test_refreeze_after_held_out_exposure_needs_force_and_is_recorded(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            dev_path = out / "development.json"
            dev_path.write_text(json.dumps(dev_summary({"ppo_default": self.flat})), encoding="utf-8")
            argv = ["freeze", "--profile", "quick", "--out-dir", str(out)]
            self.assertEqual(cli.main(argv), 0)
            lock_path = out / "recipe.lock.json"
            lock = contract.read_lock(lock_path)
            self.assertEqual(lock["prior_exposures"], 0)
            contract.record_exposure(lock_path, lock, ["tic_tac_toe"])  # development only: not an exposure
            self.assertEqual(contract.read_lock(lock_path)["exposures"], [])
            self.assertEqual(cli.main(argv), 0)
            contract.record_exposure(lock_path, contract.read_lock(lock_path), ["tic_tac_toe", "othello"])
            self.assertEqual(contract.read_lock(lock_path)["exposures"][0]["games"], ["othello"])
            self.assertEqual(cli.main(argv), 2)
            self.assertEqual(cli.main(argv + ["--force-refreeze"]), 0)
            self.assertEqual(contract.read_lock(lock_path)["prior_exposures"], 1)

    def test_transfer_without_a_lock_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(cli.main(["transfer", "--profile", "quick", "--out-dir", tmp]), 2)

    def test_dev_refuses_held_out_games(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(cli.main(["dev", "--profile", "quick", "--out-dir", tmp, "--games", "othello"]), 2)


class TestScoring(unittest.TestCase):
    def test_normalized_score(self) -> None:
        n = stats.normalized_score(0.35, anchor(0.1, 0.05, 0.15), anchor(0.6, 0.5, 0.7), min_gap=0.05, clip=(-1.0, 2.0))
        self.assertEqual(n["status"], "ok")
        self.assertAlmostEqual(n["value"], 0.5)
        self.assertTrue(n["reliable"])
        self.assertFalse(n["was_clipped"])

    def test_normalized_score_safeguards(self) -> None:
        kw = {"min_gap": 0.05, "clip": (-1.0, 2.0)}
        rnd = anchor(0.1, 0.05, 0.15)
        self.assertEqual(stats.normalized_score(0.3, rnd, None, **kw)["status"], "no_reference_bot")
        self.assertEqual(stats.normalized_score(0.3, rnd, {"score": None, "unavailable": "reference_baseline_failed"}, **kw)["status"], "reference_baseline_failed")
        self.assertEqual(stats.normalized_score(0.3, rnd, anchor(0.1, 0.0, 0.2), **kw)["status"], "reference_not_above_random")
        self.assertEqual(stats.normalized_score(0.3, rnd, anchor(0.05, 0.0, 0.1), **kw)["status"], "reference_not_above_random")
        tiny = stats.normalized_score(0.3, rnd, anchor(0.12, 0.1, 0.14), **kw)
        self.assertEqual(tiny["status"], "reference_gap_too_small")
        self.assertIsNone(tiny["value"])
        self.assertEqual(stats.normalized_score(None, rnd, anchor(0.6, 0.5, 0.7), **kw)["status"], "no_score")
        blown = stats.normalized_score(5.0, rnd, anchor(0.6, 0.5, 0.7), **kw)
        self.assertAlmostEqual(blown["value"], 9.8)
        self.assertEqual(blown["clipped"], 2.0)
        self.assertTrue(blown["was_clipped"])
        overlapping = stats.normalized_score(0.3, anchor(0.1, 0.0, 0.3), anchor(0.4, 0.2, 0.6), **kw)
        self.assertEqual(overlapping["status"], "ok")
        self.assertFalse(overlapping["reliable"])
        # Evaluation records carry the interval as `score_ci95`.
        recorded = stats.normalized_score(0.3, {"score": 0.1, "score_ci95": [0.0, 0.3]}, {"score": 0.4, "score_ci95": [0.2, 0.6]}, **kw)
        self.assertFalse(recorded["reliable"])

    def test_aggregate_names_every_excluded_game(self) -> None:
        agg = stats.aggregate_normalized(
            {
                "a": {"status": "ok", "value": 0.5, "clipped": 0.5, "reliable": True},
                "b": {"status": "ok", "value": 7.0, "clipped": 2.0, "was_clipped": True, "reliable": False},
                "c": {"status": "no_reference_bot", "value": None, "clipped": None},
                "d": {"status": "track_unavailable"},
            }
        )
        self.assertEqual(agg["n"], 1)
        self.assertAlmostEqual(agg["mean"], 0.5)
        self.assertEqual(agg["excluded"], {"b": "unreliable_anchors", "c": "no_reference_bot", "d": "track_unavailable"})
        self.assertEqual(agg["clipped_games"], [])
        self.assertEqual(agg["unreliable_anchors"], ["b"])

    def test_threshold_and_fallback(self) -> None:
        kw = {"normalized": 0.5, "fallback_gain": 0.1, "min_gap": 0.05}
        rnd = anchor(0.1, 0.05, 0.15)
        t = stats.threshold_score(rnd, anchor(0.6, 0.5, 0.7), **kw)
        self.assertEqual((t["kind"], round(t["score"], 6)), ("normalized", 0.35))
        fallback = stats.threshold_score(rnd, None, **kw)
        self.assertEqual((fallback["kind"], round(fallback["score"], 6), fallback["reason"]), ("gain_over_random", 0.2, "no_reference_bot"))
        self.assertEqual(stats.threshold_score(rnd, anchor(0.11, 0.1, 0.12), **kw)["reason"], "reference_gap_too_small")
        self.assertEqual(stats.threshold_score(None, None, **kw)["kind"], "unavailable")

    def test_first_crossing_confirmation_and_censoring(self) -> None:
        curve = [{"env_steps": 100 * (i + 1), "time_s": float(i + 1), "score": s} for i, s in enumerate([0.1, 0.4, 0.2, 0.5, 0.6])]
        self.assertEqual(stats.first_crossing(curve, 0.35)["env_steps"], 200)
        confirmed = stats.first_crossing(curve, 0.35, confirm=2)
        self.assertEqual((confirmed["env_steps"], confirmed["time_s"]), (400, 4.0))
        missed = stats.first_crossing(curve, 0.9)
        self.assertEqual((missed["reached"], missed["censored_at_env_steps"]), (False, 500))
        self.assertIsNone(stats.first_crossing([], 0.5)["reached"])
        self.assertIsNone(stats.first_crossing(curve, None)["reached"])

    def test_crossing_summary_counts_unreached_replicas_as_latest(self) -> None:
        hit = lambda s: {"reached": True, "env_steps": s, "time_s": s / 100}  # noqa: E731
        miss = {"reached": False, "censored_at_env_steps": 900, "censored_at_time_s": 9.0}
        majority = stats.crossing_summary([hit(200), hit(400), miss])
        self.assertEqual((majority["reached"], majority["median_env_steps"]), (2, 400.0))
        minority = stats.crossing_summary([hit(200), miss, miss])
        self.assertIsNone(minority["median_env_steps"])
        self.assertAlmostEqual(minority["reached_fraction"], 1 / 3)
        self.assertEqual(minority["censored_at_env_steps"], 900)
        self.assertIsNone(stats.crossing_summary([hit(200), miss])["median_env_steps"])
        self.assertEqual(stats.crossing_summary([])["replicas"], 0)

    def test_budget_check(self) -> None:
        arm = lambda name, charged, updates=6, stop="total_env_steps": {  # noqa: E731
            "arm": name, "charged_env_steps": charged, "ppo_env_steps": charged, "updates": updates, "stop_reason": stop, "wall_s": 1.0,
        }
        ok = stats.budget_check([arm("zk/r0", 1700), arm("teacher/r0", 1600)], target_env_steps=1536, time_limit_s=120)
        self.assertTrue(ok["matched"])
        self.assertAlmostEqual(ok["max_ratio"], 1700 / 1600)
        short = stats.budget_check([arm("zk/r0", 1700), arm("teacher/r0", 900)], target_env_steps=1536, time_limit_s=120)
        self.assertFalse(short["matched"])
        self.assertIn("spent 900 of 1536", short["arms"][1]["reason"])
        timed = stats.budget_check([arm("zk/r0", 1700, stop="time_limit")], target_env_steps=1536, time_limit_s=120)
        self.assertIn("time limit", timed["arms"][0]["reason"])
        over = stats.budget_check([arm("zk/r0", 4000)], target_env_steps=1536, time_limit_s=120)
        self.assertIn("overshot", over["arms"][0]["reason"])
        self.assertFalse(stats.budget_check([], target_env_steps=1536, time_limit_s=120)["matched"])
        # Each arm is within one large update of the target, but one spent twice the other.
        lopsided = stats.budget_check([arm("zk/r0", 3200, updates=2), arm("teacher/r0", 1600, updates=2)], target_env_steps=1536, time_limit_s=120)
        self.assertTrue(all(a["ok"] for a in lopsided["arms"]))
        self.assertFalse(lopsided["matched"])
        self.assertIn("factor of 2.00", lopsided["reason"])

    def test_reliability(self) -> None:
        arms = [
            {"replica": 0, "status": "ok", "score": 0.5, "score_ci95": [0.4, 0.6], "errors": 0, "train_errors": 1},
            {"replica": 1, "status": "ok", "score": 0.2, "score_ci95": [0.05, 0.35], "errors": 2},
            {"replica": 2, "status": "failed", "reason": "training: exit 1"},
        ]
        rel = stats.reliability(arms, random_score=0.1)
        self.assertEqual((rel["replicas_attempted"], rel["replicas_ok"]), (3, 2))
        self.assertAlmostEqual(rel["completion_rate"], 2 / 3)
        self.assertEqual((rel["eval_errors"], rel["train_errors"]), (2, 1))
        self.assertAlmostEqual(rel["worst"], 0.2)
        self.assertAlmostEqual(rel["span"], 0.3)
        self.assertEqual(rel["replicas_above_random"], 1)
        self.assertEqual(rel["failures"], [{"replica": 2, "reason": "training: exit 1"}])

    def test_replica_summary_interval(self) -> None:
        s = stats.replica_summary([0.4, 0.5, 0.6])
        self.assertAlmostEqual(s["mean"], 0.5)
        self.assertAlmostEqual(s["ci95"][1] - s["mean"], 4.3027 * 0.1 / 3**0.5, places=4)
        self.assertEqual(stats.replica_summary([0.4])["ci95"], [None, None])
        self.assertIsNone(stats.replica_summary([])["mean"])

    def test_generalization_gap(self) -> None:
        games = {
            "d1": game_record("development", zero_knowledge=track_cell(0.4, normalized=0.6)),
            "d2": game_record("development", zero_knowledge=track_cell(0.4, normalized=0.4)),
            "h1": game_record("held_out", zero_knowledge=track_cell(0.2, normalized=0.2)),
            "h2": game_record("held_out", zero_knowledge=track_cell(0.2), teacher={"status": "unavailable", "reason": "capability_unavailable"}),
        }
        agg = report.aggregate(games)
        held = agg["zero_knowledge"]["held_out"]["normalized"]
        self.assertEqual((held["n"], held["excluded"]), (1, {"h2": "no_reference_bot"}))
        gen = report.generalization_table(agg)["zero_knowledge"]["held_out"]
        self.assertAlmostEqual(gen["gap"], 0.2 - 0.5)
        self.assertEqual(gen["worst_game"], "h1")
        self.assertTrue(gen["warnings"])
        self.assertEqual(agg["teacher"]["held_out"]["reliability"]["not_ok"], {"h1": "not_run", "h2": "unavailable"})
        empty = stats.generalization({"n": 0}, held)
        self.assertEqual(empty["status"], "unavailable")

    def test_gap_withheld_when_clipped_game_reverses_direction(self):
        dev = {"n": 1, "games": {"one": 0.5}, "mean": 0.5}
        other = {"n": 2, "games": {"two": 0.0, "three": 2.0}, "mean": 1.0, "clipped_games": ["three"]}
        result = stats.generalization(dev, other)
        self.assertIsNone(result["gap"])
        self.assertEqual(result["gap_including_clipped"], 0.5)
        self.assertEqual(result["gap_excluding_clipped"], -0.5)

    def test_unmatched_budgets_excluded_from_split_mean(self):
        game = game_record("held_out", zero_knowledge=track_cell(0.2, normalized=0.1))
        game["budget_check"]["matched"] = False
        split = report.aggregate({"game": game})["zero_knowledge"]["held_out"]
        self.assertEqual(split["normalized"]["excluded"], {"game": "budget_unmatched"})


class TestCompare(unittest.TestCase):
    def games(self, **override: dict) -> dict:
        base = {
            "tic_tac_toe": game_record("development", zero_knowledge=track_cell(0.40, normalized=0.6), teacher=track_cell(0.45, normalized=0.7)),
            "othello": game_record("held_out", zero_knowledge=track_cell(0.30, normalized=0.4)),
            "chess": game_record("additional", zero_knowledge=track_cell(0.20, normalized=0.2)),
        }
        return base | override

    def test_identical_summaries_pass(self) -> None:
        s = transfer_summary(self.games())
        result = report.compare_summaries(s, copy.deepcopy(s))
        self.assertTrue(result["passed"])
        self.assertEqual((result["regressions"], result["warnings"]), ([], []))

    def test_one_game_regression_is_not_hidden_by_gains_elsewhere(self) -> None:
        candidate = self.games(
            tic_tac_toe=game_record("development", zero_knowledge=track_cell(0.90, normalized=1.6), teacher=track_cell(0.95, normalized=1.7)),
            othello=game_record("held_out", zero_knowledge=track_cell(0.20, normalized=0.2)),
        )
        result = report.compare_summaries(transfer_summary(self.games()), transfer_summary(candidate))
        self.assertFalse(result["passed"])
        self.assertEqual([(r["game"], r["track"], r["kind"]) for r in result["regressions"]], [("othello", "zero_knowledge", "score")])
        self.assertEqual(len(result["improvements"]), 2)

    def test_drop_inside_replica_noise_is_a_warning(self) -> None:
        candidate = self.games(othello=game_record("held_out", zero_knowledge=track_cell(0.25, se=0.05, normalized=0.3)))
        result = report.compare_summaries(transfer_summary(self.games()), transfer_summary(candidate))
        self.assertTrue(result["passed"])
        self.assertEqual(result["warnings"][0]["kind"], "score_within_noise")

    def test_lost_game_track_threshold_and_errors_are_regressions(self) -> None:
        broken = track_cell(0.40, normalized=0.6, reached=0)
        broken["reliability"] |= {"replicas_ok": 1, "eval_errors": 3}
        broken["violations"] = ["teacher"]
        candidate = self.games(tic_tac_toe=game_record("development", zero_knowledge=broken, teacher={"status": "failed", "reason": "teacher-collect: exit 1"}))
        del candidate["chess"]
        cand = transfer_summary(candidate)
        cand["unavailable"] = {"chess": {"reason": "schema_probe_failed", "optional": True}}
        result = report.compare_summaries(transfer_summary(self.games()), cand)
        kinds = {(r["game"], r["track"], r["kind"]) for r in result["regressions"]}
        self.assertEqual(
            kinds,
            {
                ("chess", "", "game_lost"),
                ("tic_tac_toe", "teacher", "track_lost"),
                ("tic_tac_toe", "zero_knowledge", "threshold_lost"),
                ("tic_tac_toe", "zero_knowledge", "replicas_failed"),
                ("tic_tac_toe", "zero_knowledge", "errors"),
                ("tic_tac_toe", "zero_knowledge", "assistance"),
            },
        )
        self.assertIn("schema_probe_failed", next(r["message"] for r in result["regressions"] if r["kind"] == "game_lost"))

    def test_slower_threshold_unmatched_budget_and_gap(self) -> None:
        slow = game_record("held_out", zero_knowledge=track_cell(0.29, normalized=0.25, steps=2000.0))
        matched = report.compare_summaries(transfer_summary(self.games()), transfer_summary(self.games(othello=slow)))
        self.assertEqual({w["kind"] for w in matched["warnings"]}, {"slower", "generalization_gap"})
        slow["budget_check"]["matched"] = False
        result = report.compare_summaries(transfer_summary(self.games()), transfer_summary(self.games(othello=slow)))
        self.assertEqual([r["kind"] for r in result["regressions"]], ["budget_unmatched"])
        self.assertEqual({w["kind"] for w in result["warnings"]}, {"slower"})

    def test_incompatible_contracts_and_schemas_are_not_comparable(self) -> None:
        base = transfer_summary(self.games())
        self.assertFalse(report.compare_summaries(base, transfer_summary(self.games(), profile="full"))["comparable"])
        noted = report.compare_summaries(base, transfer_summary(self.games(), contract_sha="b" * 64))
        self.assertFalse(noted["comparable"])
        self.assertIn("frozen contract changed", noted["notes"][0])
        changed = copy.deepcopy(base)
        changed["games"]["chess"]["schema_hash"] = "changed"
        self.assertFalse(report.compare_summaries(base, changed)["comparable"])

    def test_single_or_identical_replicas_do_not_prove_regression(self):
        for n, se in [(1, None), (2, 0.0)]:
            cell = track_cell(0.1, normalized=0.2)
            cell["score"].update(n=n, se=se)
            other = self.games(othello=game_record("held_out", zero_knowledge=cell))
            result = report.compare_summaries(transfer_summary(self.games()), transfer_summary(other))
            self.assertEqual(result["regressions"], [])
            self.assertEqual(result["warnings"][0]["kind"], "score_not_assessable")

    def test_similar_scores_with_changed_anchors_get_a_warning(self):
        candidate = self.games()
        candidate["chess"]["baselines"]["solo"]["reference"]["score"] = 0.2
        result = report.compare_summaries(transfer_summary(self.games()), transfer_summary(candidate))
        self.assertEqual(result["warnings"][0]["kind"], "anchor_shift")

    def test_changed_primary_opponent_is_not_comparable(self):
        games = self.games()
        games["chess"]["primary_opponent"] = "random"
        games["chess"]["baselines"] = {"random": {}}
        self.assertFalse(report.compare_summaries(transfer_summary(self.games()), transfer_summary(games))["comparable"])

    def test_cli_exit_codes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base, cand, other = (Path(tmp) / n for n in ("base.json", "cand.json", "other.json"))
            base.write_text(json.dumps(transfer_summary(self.games())), encoding="utf-8")
            cand.write_text(json.dumps(transfer_summary(self.games(othello=game_record("held_out", zero_knowledge=track_cell(0.1, normalized=0.0))))), encoding="utf-8")
            other.write_text(json.dumps(transfer_summary(self.games(), profile="full")), encoding="utf-8")
            self.assertEqual(cli.main(["compare", str(base), str(base), "--fail-on-regression"]), 0)
            self.assertEqual(cli.main(["compare", str(base), str(cand)]), 0)
            self.assertEqual(cli.main(["compare", str(base), str(cand), "--fail-on-regression"]), 1)
            self.assertEqual(cli.main(["compare", str(base), str(other), "--fail-on-regression"]), 2)


class TestAvailability(unittest.TestCase):
    def test_flag_wins_by_opponent_not_scalar_score(self):
        cell = track_cell(1.0)
        cell["arms"] = [{"arm": "teacher/r0", "by_opponent": {
            "random": {"win_rate": 0.99, "games": 100},
            "reference": {"win_rate": 0.1, "games": 100},
        }}]
        summary = {"games": {"toy": game_record("additional", teacher=cell)}}
        notices = [w for w in report.collect_warnings(summary) if "wins over" in w]
        self.assertEqual(len(notices), 1)
        self.assertIn("teacher/r0 against random", notices[0])

    def test_catanatron_reference_disclosure(self):
        summary = {"budget": {"replicas": 3}, "games": {"catanatron": {"status": "ok", "budget_check": {"matched": True}}}}
        self.assertTrue(any("full game state" in w for w in report.collect_warnings(summary)))
        summary["games"] = {"hextrade": summary["games"]["catanatron"]}
        self.assertFalse(any("full game state" in w for w in report.collect_warnings(summary)))

    def setUp(self) -> None:
        self.manifest = contract.load_manifest()

    def test_missing_config_library_and_command_are_named(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "configs").mkdir()
            (root / "configs" / "othello.toml").write_text('[simulator]\nkind = "capi"\nlibrary = "target/release/libaa_nothing.so"\n', encoding="utf-8")
            (root / "configs" / "chess.toml").write_text('[simulator]\nkind = "pipe"\ncommand = ["{config_dir}/../games/chess/run-adapter", "--stdio"]\n', encoding="utf-8")
            (root / "configs" / "checkers.toml").write_text("[simulator\n", encoding="utf-8")
            probes = probe.probe_all("/bin/false", self.manifest, ["catanatron", "othello", "chess", "checkers"], cwd=root)
        self.assertEqual({g: p["reason"] for g, p in probes.items()}, {
            "catanatron": "config_missing", "othello": "simulator_library_missing", "chess": "simulator_command_missing", "checkers": "config_invalid",
        })
        self.assertFalse(any(p["available"] for p in probes.values()))
        self.assertTrue(probes["catanatron"]["optional"])
        self.assertIn("catanatron", probes["catanatron"]["hint"])

    def test_track_needs_its_capabilities(self) -> None:
        p = {"capabilities": ["snapshot_restore", "deterministic_seed"]}
        self.assertTrue(probe.track_availability(self.manifest, p, "zero_knowledge")["available"])
        self.assertEqual(probe.track_availability(self.manifest, p, "teacher")["missing_capabilities"], ["reference_bot"])
        self.assertEqual(probe.track_availability(self.manifest, p, "search")["missing_capabilities"], ["sample_hidden"])

    def test_unavailable_games_reach_the_report(self) -> None:
        lock = contract.build_lock(self.manifest, "quick", dev_summary({"ppo_default": {"tic_tac_toe": 0.3}}))
        unavailable = {"catanatron": {"split": "held_out", "optional": True, "config": "configs/catanatron.toml", "reason": "schema_probe_failed", "detail": "exit 1: No module named catanatron", "hint": "uv sync"}}
        games = {"tic_tac_toe": game_record("development", zero_knowledge=track_cell(0.4, normalized=0.6), search={"status": "unavailable", "reason": "capability_unavailable", "missing_capabilities": ["sample_hidden"]})}
        summary = report.build_summary(self.manifest, "quick", lock, games, unavailable, tracks=["zero_knowledge", "search"])
        self.assertTrue(any("catanatron (held_out, optional dependency) did not run: schema_probe_failed" in w for w in summary["warnings"]))
        self.assertTrue(any("selected without these development games" in w for w in summary["warnings"]))
        text = report.render_markdown(summary)
        self.assertIn("No module named catanatron", text)
        self.assertIn("capability_unavailable: sample_hidden", text)


class TestCommands(unittest.TestCase):
    def setUp(self) -> None:
        self.manifest = contract.load_manifest()
        self.prof = self.manifest["profiles"]["quick"]
        self.recipe = self.manifest["recipes"]["ppo_explore"]

    def test_training_command_pins_budget_seed_and_no_lookahead(self) -> None:
        argv = engine.cmd_train("./alphaarena", "configs/othello.toml", "RUN", self.prof, self.recipe, seed=2001, env_steps=1536, time_limit_minutes=2.0, curve_opponent="reference")
        sets = [argv[i + 1] for i, a in enumerate(argv) if a == "--set"]
        for expected in ("train.seed=2001", "train.total_env_steps=1536", "train.total_updates=0", "train.time_limit_minutes=2.0",
                         "train.entropy_coef=0.03", "hints.lookahead.enabled=false", 'eval.opponents=["reference"]', "eval.background=true"):
            self.assertIn(expected, sets)
        self.assertFalse(any(s.startswith(("distill.", "plan.")) for s in sets))
        self.assertNotIn("--resume", argv)

    def test_every_track_trains_with_the_same_recipe_overrides(self) -> None:
        zero = engine.train_overrides(self.prof, self.recipe)
        clone = engine.cmd_clone("./alphaarena", "c.toml", self.prof, self.recipe, data="d.jsonl", run_dir="RUN", seed=7)
        for override in zero:
            self.assertIn(override, clone)

    def test_training_excludes_game_hints_and_external_bots_but_keeps_chip_objective(self):
        game = engine.game_recipe(self.recipe, "return", ["previews"])
        settings = dict(v.split("=", 1) for v in engine.train_overrides(self.prof, game))
        self.assertEqual(settings["selfplay.reference"], "0.0")
        self.assertEqual(settings["model.privileged_critic"], "false")
        self.assertEqual(settings["reward.win"], "0.0")
        self.assertEqual(json.loads(settings["reward.shaping"]), [{"scalar": "return", "weight": 1.0}])
        for overrides in [engine.direct_overrides, engine.plan_overrides]:
            self.assertIn('hints.disable_groups=["previews"]', overrides(self.prof, game))

    def test_search_baseline_only_uses_search_seeds(self):
        anchors = {"random": {"metric": "score", "score": 0.5, "_seed_scores": {1: 0, 2: 0, 3: 1, 4: 1}}}
        subset = engine.search_anchors(anchors, {2: 1, 1: 0})
        self.assertEqual(subset["random"]["score"], 0.0)
        self.assertGreater(subset["random"]["score_ci95"][1], 0)
        self.assertEqual(anchors["random"]["score"], 0.5)
        self.assertEqual(subset["random"], engine.seed_summary([0, 0], "score"))
        self.assertEqual(engine.seed_summary([0.5, 1.0], "score")["score"], 0.75)

    def test_require_all_detects_failed_tracks(self):
        game = game_record("development", zero_knowledge={"status": "failed"})
        self.assertEqual(cli._missing_required({"unavailable": {}, "games": {"toy": game}}), ["toy"])

    def test_search_evaluation_never_enables_lookahead(self) -> None:
        overrides = engine.plan_overrides(self.prof, self.recipe)
        self.assertIn("hints.lookahead.enabled=false", overrides)
        self.assertIn("plan.worlds=4", overrides)
        argv = engine.cmd_eval("./alphaarena", "c.toml", "rollout:RUN", games=12, opponent="random", overrides=overrides)
        self.assertEqual(argv[argv.index("--opponent") + 1], "random")

    def test_budget_scale_and_opponents(self) -> None:
        manifest = copy.deepcopy(self.manifest)
        manifest["games"]["chess"]["budget_scale"] = 2.0
        budget = engine.game_budget(manifest, "quick", "chess")
        self.assertEqual((budget["env_steps"], budget["time_limit_minutes"]), (3072, 4.0))
        self.assertEqual(engine.game_opponents({"players": {"min": 1, "max": 1}, "capabilities": ["reference_bot"]}), [None])
        self.assertEqual(engine.game_opponents({"players": {"min": 2, "max": 2}, "capabilities": ["reference_bot"]}), ["reference", "random"])
        self.assertEqual(engine.game_opponents({"players": {"min": 2, "max": 4}, "capabilities": []}), ["random"])

    def test_metric_scores_read_an_outcome_scalar(self) -> None:
        data = {"games_detail": [
            {"seed": 0, "result": 1, "players": 2, "score": 1.0, "scalars": {"return": 2.0}},
            {"seed": 1, "result": 0, "players": 2, "score": 0.0, "scalars": {"return": -1.0}},
            {"seed": 2, "result": -1, "players": 2, "score": 0.0, "scalars": {"return": 0.0}},
        ]}
        self.assertEqual(engine.metric_scores(data, "return"), {0: 2.0, 1: -1.0})
        self.assertEqual(engine.metric_scores(data, "score"), {0: 1.0, 1: 0.0, 2: 0.0})

    def test_zero_knowledge_audit(self) -> None:
        clean = engine.training_assistance({"resumed_from": "", "config": {"distill": {"data": [], "weight": 0.0}, "hints": {"lookahead": {"enabled": False}}}})
        self.assertEqual(engine.zero_knowledge_violations({"assistance": clean}), [])
        assisted = engine.training_assistance({"resumed_from": "clone", "config": {"distill": {"data": ["d.jsonl"], "weight": 0.5}, "hints": {"lookahead": {"enabled": True}}}})
        self.assertEqual(engine.zero_knowledge_violations({"assistance": assisted}), ["teacher", "pretrained", "lookahead"])
        self.assertEqual(engine.zero_knowledge_violations({"assistance": {}}), ["training config not recorded"])

    def test_plan_prints_every_game(self) -> None:
        import contextlib
        import io

        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            self.assertEqual(cli.main(["plan", "--profile", "quick"]), 0)
        text = buffer.getvalue()
        for game in DEVELOPMENT + HELD_OUT + ADDITIONAL:
            self.assertIn(f"configs/{game}.toml", text)
        self.assertIn("teacher-collect", text)
        self.assertIn("rollout:RUN/zero_knowledge/r0", text)


class TestExplore(unittest.TestCase):
    """`explore.py` must train exactly like the zero-knowledge track, so its recipes can be frozen."""

    spec = {
        "budget": {"env_steps": 1000, "minutes": 5},
        "game_budget": {"hextrade": {"minutes": 9}},
        "threads": 4,
        "train": ["train.actor_threads=2"],
        "arms": {"base": [], "wide": ["train.epochs=4", "model.d_model=64"]},
        "binary": {"wide": "target/other/alphaarena"},
    }
    facts = {"metric": "return", "disabled_hints": ["previews"]}

    def test_training_uses_the_zero_knowledge_overrides_and_the_game_budget(self) -> None:
        argv = explore.train_argv(self.spec, "hextrade", "wide", 3, self.facts, Path("RUN"))
        sets = [argv[i + 1] for i, a in enumerate(argv) if a == "--set"]
        recipe = engine.game_recipe({"overrides": ["train.actor_threads=2", "train.epochs=4", "model.d_model=64"]}, "return", ["previews"])
        self.assertEqual(sets[: len(engine.train_overrides({}, recipe))], engine.train_overrides({}, recipe))
        for expected in ("train.seed=3", "train.total_env_steps=1000", "train.time_limit_minutes=9.0", "train.learner_threads=4", "selfplay.reference=0.0"):
            self.assertIn(expected, sets)
        self.assertEqual(argv[0], str(REPO_ROOT / "target" / "other" / "alphaarena"))
        self.assertEqual(explore.binary_for(self.spec, "base"), str(REPO_ROOT / "alphaarena"))

    def test_evaluation_rebuilds_inputs_without_training_settings(self) -> None:
        inputs = explore.eval_inputs(self.spec, "othello", "wide", self.facts)
        self.assertIn("model.d_model=64", inputs)
        self.assertIn('hints.disable_groups=["previews"]', inputs)
        self.assertIn("hints.lookahead.enabled=false", inputs)
        self.assertFalse(any(o.startswith(("train.", "selfplay.", "reward.")) for o in inputs))


@unittest.skipUnless((REPO_ROOT / "target" / "release" / "alphaarena").is_file(), "alphaarena is not built (uv run aa build)")
class TestSmoke(unittest.TestCase):
    """The whole pipeline on the built-in toy game, standing in for a development and a held-out game."""

    def test_kept_checkpoints_belong_to_separate_stages(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            manifest = contract.DEFAULT_MANIFEST.read_text(encoding="utf-8")
            manifest = manifest.replace("[games.tic_tac_toe]", '[games.toy]\nconfig = "configs/toy.toml"')
            path = out / "manifest.toml"
            path.write_text(manifest, encoding="utf-8")
            common = ["--manifest", str(path), "--profile", "quick", "--out-dir", tmp,
                      "--games", "toy", "--tracks", "zero_knowledge", "--keep-runs"]
            self.assertEqual(cli.main(["run", *common, "--recipes", "ppo_default"]), 0)
            self.assertEqual(cli.main(["transfer", *common]), 0)
            for stage, count, seed in [("development", 1, 1000), ("transfer", 2, 2000)]:
                runs = list((out / "work").glob(f"{stage}-*/ppo_default/toy/zero_knowledge/r0"))
                self.assertEqual(len(runs), count)
                for run in runs:
                    self.assertTrue((run / "checkpoints/latest.aa").is_file())
                    self.assertEqual(json.loads((run / "run.json").read_text())["config"]["train"]["seed"], seed)

    def test_dev_freeze_transfer_compare(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            manifest = contract.DEFAULT_MANIFEST.read_text(encoding="utf-8")
            start, end = manifest.index("[games.tic_tac_toe]"), manifest.index("# Candidate recipes")
            end = manifest.rindex("# ----", 0, end)
            games = (
                '[games.toy]\nsplit = "development"\n\n'
                '[games.toy_again]\nsplit = "held_out"\nconfig = "configs/toy.toml"\n\n'
                '[games.absent]\nsplit = "held_out"\noptional = true\nhint = "install the absent game"\n\n'
            )
            path = out / "manifest.toml"
            path.write_text(manifest[:start] + games + manifest[end:], encoding="utf-8")
            common = ["--manifest", str(path), "--profile", "quick", "--out-dir", str(out)]
            self.assertEqual(cli.main(["run", *common]), 0)

            dev = json.loads((out / "development.json").read_text(encoding="utf-8"))
            self.assertEqual(dev["games_run"], ["toy"])
            self.assertEqual(set(dev["recipes"]), {"ppo_default", "ppo_explore"})
            lock = contract.read_lock(out / "recipe.lock.json")
            self.assertEqual([e["games"] for e in lock["exposures"]], [["toy_again"]])

            summary = json.loads((out / "transfer.json").read_text(encoding="utf-8"))
            self.assertEqual(set(summary["games"]), {"toy", "toy_again"})
            self.assertEqual(summary["unavailable"]["absent"]["reason"], "config_missing")
            for game in summary["games"].values():
                self.assertEqual(game["status"], "ok")
                self.assertTrue(game["budget_check"]["matched"], game["budget_check"])
                self.assertEqual(set(game["tracks"]), {"zero_knowledge", "sampled", "teacher", "search"})
                for name, cell in game["tracks"].items():
                    self.assertEqual(cell["status"], "ok", (name, cell.get("reason")))
                    self.assertEqual(cell["reliability"]["replicas_ok"], 2)
                    self.assertEqual(cell["normalized"]["status"], "ok")
                zero, teacher = game["tracks"]["zero_knowledge"], game["tracks"]["teacher"]
                self.assertEqual(zero["violations"], [])
                self.assertEqual([a["train_seed"] for a in zero["arms"]], [2000, 2001])
                self.assertTrue(all(a["curve"] for a in zero["arms"]))
                self.assertTrue(all(a["curve"][-1]["env_steps"] == a["charged_env_steps"] for a in zero["arms"] + teacher["arms"]))
                self.assertTrue(all(a["assistance"]["teacher"] and a["teacher_env_steps"] > 0 for a in teacher["arms"]))
                self.assertTrue(all(a["charged_env_steps"] >= game["budget"]["env_steps"] for a in zero["arms"] + teacher["arms"]))
                self.assertEqual(set(game["comparisons"]), {"sampled_vs_zero_knowledge", "teacher_vs_zero_knowledge", "search_vs_zero_knowledge"})
            self.assertEqual(summary["generalization"]["zero_knowledge"]["held_out"]["status"], "ok")
            self.assertIn("absent", (out / "transfer.md").read_text(encoding="utf-8"))
            self.assertFalse((out / "work" / "ppo_default").exists() and any((out / "work" / "ppo_default").iterdir()))

            self.assertEqual(cli.main(["compare", str(out / "transfer.json"), str(out / "transfer.json"), "--fail-on-regression"]), 0)
            # A second freeze after the held-out game was seen is refused, and so is a second `run`.
            self.assertEqual(cli.main(["freeze", *common]), 2)
            self.assertEqual(cli.main(["run", *common]), 2)
            # Editing the frozen recipe is caught before any game runs.
            path.write_text(path.read_text(encoding="utf-8").replace('overrides = []', 'overrides = ["train.lr=0.01"]'), encoding="utf-8")
            self.assertEqual(cli.main(["transfer", *common, "--games", "toy_again"]), 2)


if __name__ == "__main__":
    unittest.main()
