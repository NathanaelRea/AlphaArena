"""Tests for optimizer/validation.py. Run from the repository root:

    python3 -m unittest tests/test_validation.py
"""

import random
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from optimizer.validation import _t_quantile, paired, rank  # noqa: E402


def scores(rng, replicas, deals, effect, seed_sd=0.0, deal_sd=0.0, noise=0.1):
    """Control and candidate scores whose difference has a seed effect, a deal effect and noise."""
    seed = [rng.gauss(0, seed_sd) for _ in range(replicas)]
    deal = [rng.gauss(0, deal_sd) for _ in range(deals)]
    control = [[rng.gauss(0.5, 0.1) for _ in range(deals)] for _ in range(replicas)]
    candidate = [
        [control[r][d] + effect + seed[r] + deal[d] + rng.gauss(0, noise) for d in range(deals)]
        for r in range(replicas)
    ]
    return control, candidate


class Paired(unittest.TestCase):
    def test_null_is_inconclusive(self):
        result = paired(*scores(random.Random(1), 4, 200, 0.0), minimum=0.01)
        self.assertEqual(result["decision"], "inconclusive")
        self.assertLess(result["interval"][0], 0)
        self.assertGreater(result["interval"][1], 0)
        self.assertEqual(result["scope"], "recipe")

    def test_positive_is_improved(self):
        result = paired(*scores(random.Random(2), 4, 200, 0.05), minimum=0.01)
        self.assertEqual(result["decision"], "improved")
        self.assertGreater(result["interval"][0], 0)
        self.assertAlmostEqual(result["delta"], 0.05, delta=0.02)

    def test_reversed_is_regressed(self):
        control, candidate = scores(random.Random(2), 4, 200, 0.05)
        forward = paired(control, candidate, minimum=0.01)
        backward = paired(candidate, control, minimum=0.01)
        self.assertEqual(backward["decision"], "regressed")
        self.assertAlmostEqual(backward["delta"], -forward["delta"])
        self.assertAlmostEqual(backward["interval"][0], -forward["interval"][1])
        self.assertAlmostEqual(backward["interval"][1], -forward["interval"][0])

    def test_noisy_is_inconclusive(self):
        result = paired(*scores(random.Random(3), 3, 30, 0.05, noise=1.0), minimum=0.01)
        self.assertEqual(result["decision"], "inconclusive")

    def test_clear_gain_below_the_minimum_is_inconclusive(self):
        control, candidate = scores(random.Random(4), 4, 400, 0.02, noise=0.02)
        self.assertEqual(paired(control, candidate, minimum=0.0)["decision"], "improved")
        result = paired(control, candidate, minimum=0.05)
        self.assertGreater(result["interval"][0], 0)
        self.assertEqual(result["decision"], "inconclusive")

    def test_disagreeing_training_seeds_widen_the_interval(self):
        # Each seed is certain about its own deals, but the seeds disagree with each other.
        control = [[0.5] * 500 for _ in range(3)]
        candidate = [[0.5 + gain] * 500 for gain in (0.30, -0.10, 0.01)]
        result = paired(control, candidate, minimum=0.01)
        self.assertEqual(result["decision"], "inconclusive")
        self.assertAlmostEqual(result["freedom"], 2)
        # One of those seeds alone is a statement about that checkpoint only.
        single = paired(control[:1], [[0.8 + 0.001 * (d % 2) for d in range(500)]], minimum=0.01)
        self.assertEqual(single["decision"], "improved")
        self.assertEqual(single["scope"], "checkpoint")

    def test_shared_deal_effects_count(self):
        # Every seed agrees, but the gain comes from a few deals: more seeds do not make it certain.
        deals = [1.0, -0.9, 0.0, 0.0, 0.0, 0.1]
        control = [[0.0] * len(deals) for _ in range(50)]
        candidate = [list(deals) for _ in range(50)]
        self.assertEqual(paired(control, candidate, minimum=0.0)["decision"], "inconclusive")

    def test_more_looks_widen_the_interval(self):
        control, candidate = scores(random.Random(5), 4, 100, 0.02)
        once, often = paired(control, candidate, 0.0), paired(control, candidate, 0.0, looks=20)
        self.assertEqual(once["delta"], often["delta"])
        self.assertLess(often["interval"][0], once["interval"][0])
        self.assertGreater(often["interval"][1], once["interval"][1])
        self.assertAlmostEqual(often["confidence"], 1 - 0.05 / 20)

    def test_false_positive_rate_under_the_null(self):
        rng = random.Random(6)
        trials = 600
        wrong = sum(
            paired(*scores(rng, 4, 40, 0.0, seed_sd=0.05, deal_sd=0.05), minimum=0.0)["decision"] != "inconclusive"
            for _ in range(trials)
        )
        self.assertLess(wrong / trials, 0.08)

    def test_peeking_without_looks_inflates_errors_and_looks_corrects_it(self):
        rng = random.Random(7)
        trials, looks = 300, 5
        naive = corrected = 0
        for _ in range(trials):
            control, candidate = scores(rng, 4, 20 * looks, 0.0, seed_sd=0.03)
            prefixes = [([row[: 20 * k] for row in control], [row[: 20 * k] for row in candidate]) for k in range(1, looks + 1)]
            naive += any(paired(a, b, 0.0)["decision"] != "inconclusive" for a, b in prefixes)
            corrected += any(paired(a, b, 0.0, looks=looks)["decision"] != "inconclusive" for a, b in prefixes)
        self.assertLess(corrected / trials, 0.07)
        self.assertLess(corrected, naive)

    def test_identical_scores(self):
        result = paired([[0.5, 0.6], [0.4, 0.7]], [[0.5, 0.6], [0.4, 0.7]], minimum=0.0)
        self.assertEqual((result["decision"], result["delta"], result["interval"]), ("inconclusive", 0.0, [0.0, 0.0]))

    def test_t_quantile(self):
        for freedom, expected in ((1, 12.7062), (2, 4.30265), (10, 2.22814), (1000, 1.96234)):
            self.assertAlmostEqual(_t_quantile(0.975, freedom), expected, places=4)

    def test_bad_input(self):
        good = [[0.1, 0.2], [0.3, 0.4]]
        for control, candidate, minimum, looks in (
            ([], [], 0.0, 1),
            (good, good[:1], 0.0, 1),
            (good, [[0.1, 0.2], [0.3]], 0.0, 1),
            (good, [[0.1, 0.2], [0.3, float("nan")]], 0.0, 1),
            ([[0.1]], [[0.2]], 0.0, 1),
            ([[]], [[]], 0.0, 1),
            (good, good, -0.1, 1),
            (good, good, 0.0, 0),
        ):
            with self.assertRaises(ValueError):
                paired(control, candidate, minimum, looks)


def option(name, score, decision="improved", **changes):
    return {
        "name": name,
        "score": score,
        "wall_s": 100.0,
        "peak_mb": 500,
        "latency_ms": 2.0,
        "p95_ms": 3.0,
        "device": "cpu",
        "batch": 1,
        "assistance": {},
        "search": False,
        "decision": decision,
        "checkpoint": f"runs/{name}/best.aa",
        "recipe": f"runs/{name}/recipe.toml",
    } | changes


class Rank(unittest.TestCase):
    def rank(self, options, objective="win-rate", inference_ms=None, memory_mb=None, device="cpu"):
        result = rank(options, objective, inference_ms, memory_mb, device)
        self.assertEqual(sorted(result), ["frontier", "rejected", "winner"])
        # Every option is either retained or rejected with a reason, never both.
        self.assertEqual(sorted(result["frontier"] + list(result["rejected"])), sorted(o["name"] for o in options))
        self.assertTrue(all(result["rejected"].values()))
        return result

    def test_win_rate_takes_the_highest_score(self):
        result = self.rank([option("base", 0.50, "baseline"), option("a", 0.60), option("b", 0.55)])
        self.assertEqual((result["winner"], result["frontier"]), ("a", ["a"]))
        self.assertEqual(result["rejected"], {"base": "dominated by a", "b": "dominated by a"})

    def test_dominated_options_leave_the_frontier(self):
        options = [
            option("base", 0.50, "baseline", wall_s=100),
            option("fast", 0.52, wall_s=60),
            option("strong", 0.60, wall_s=300),
            option("slow", 0.55, wall_s=400),
        ]
        result = self.rank(options, "training-efficiency")
        self.assertEqual(result["frontier"], ["fast", "strong"])
        self.assertEqual(result["winner"], "fast")
        self.assertEqual(result["rejected"], {"base": "dominated by fast", "slow": "dominated by strong"})
        self.assertEqual(self.rank(options, "win-rate")["winner"], "strong")

    def test_ties_stay_on_the_frontier_without_a_winner(self):
        result = self.rank([option("a", 0.6), option("b", 0.6)], "strongest")
        self.assertEqual((result["winner"], result["frontier"], result["rejected"]), (None, ["a", "b"], {}))
        # A cost breaks a tie in score.
        result = self.rank([option("a", 0.6), option("b", 0.6, latency_ms=1.0)], "strongest")
        self.assertEqual((result["winner"], result["frontier"]), ("b", ["b"]))
        # The baseline keeps its place in an exact tie.
        result = self.rank([option("a", 0.6), option("base", 0.6, "baseline")])
        self.assertEqual((result["winner"], result["frontier"]), ("base", ["a", "base"]))

    def test_uncertain_gain_counts_as_no_gain(self):
        base = option("base", 0.50, "baseline", wall_s=100)
        # A higher measured score that was not confirmed does not displace the baseline.
        result = self.rank([base, option("maybe", 0.58, "inconclusive", wall_s=100)])
        self.assertEqual((result["winner"], result["frontier"]), ("base", ["base", "maybe"]))
        # Not confirmed and costlier: dominated by the baseline.
        result = self.rank([base, option("maybe", 0.58, "inconclusive", wall_s=200)], "training-efficiency")
        self.assertEqual((result["winner"], result["rejected"]), ("base", {"maybe": "dominated by base"}))
        # Not confirmed but cheaper: retained and visible, yet it cannot win.
        result = self.rank([base, option("maybe", 0.49, "inconclusive", wall_s=50)], "training-efficiency")
        self.assertEqual((result["winner"], result["frontier"], result["rejected"]), ("base", ["base", "maybe"], {}))
        result = self.rank([base, option("worse", 0.70, "regressed")])
        self.assertEqual(result["rejected"], {"worse": "regressed against the baseline"})

    def test_missing_measurements_are_rejected(self):
        options = [
            option("base", 0.5, "baseline"),
            option("no-score", None),
            option("nan-score", float("nan")),
            option("no-decision", 0.9, None),
            option("odd-decision", 0.9, "great"),
            option("no-checkpoint", 0.9, checkpoint=None),
            option("no-recipe", 0.9, recipe=""),
            option("no-device", 0.9, device=None),
            option("no-batch", 0.9, batch=None),
            option("no-latency", 0.9, latency_ms=None),
            option("no-memory", 0.9, peak_mb=None),
            option("no-p95", 0.9, p95_ms=None),
            option("no-search", 0.9, search=None),
            option("no-assistance", 0.9, assistance=None),
        ]
        del options[1]["score"]
        result = self.rank(options, "single-pass", inference_ms=10)
        self.assertEqual((result["winner"], result["frontier"]), ("base", ["base"]))
        self.assertEqual(
            result["rejected"],
            {
                "no-score": "missing score",
                "nan-score": "missing score",
                "no-decision": "missing decision",
                "odd-decision": "unknown decision 'great'",
                "no-checkpoint": "missing checkpoint",
                "no-recipe": "missing recipe",
                "no-device": "missing device",
                "no-batch": "missing batch",
                "no-latency": "missing latency_ms",
                "no-memory": "missing peak_mb",
                "no-p95": "missing p95_ms",
                "no-search": "missing search",
                "no-assistance": "missing assistance",
            },
        )
        # Only what the objective and the limits use is required.
        loose = [option("a", 0.6, wall_s=None, latency_ms=None, p95_ms=None, peak_mb=None, search=None, assistance=None)]
        self.assertEqual(self.rank(loose)["winner"], "a")
        self.assertEqual(self.rank(loose, "training-efficiency")["rejected"], {"a": "missing wall_s"})
        self.assertEqual(self.rank(loose, memory_mb=100)["rejected"], {"a": "missing peak_mb"})

    def test_single_pass_excludes_search_and_assistance(self):
        options = [
            option("base", 0.50, "baseline"),
            option("searcher", 0.90, search=True),
            option("hinted", 0.80, assistance={"lookahead": 2, "mask": False}),
            option("plain", 0.60, assistance={"lookahead": 0}),
        ]
        result = self.rank(options, "single-pass")
        self.assertEqual((result["winner"], result["frontier"]), ("plain", ["plain"]))
        self.assertEqual(result["rejected"]["searcher"], "uses search, not a single pass")
        self.assertEqual(result["rejected"]["hinted"], "uses assistance (lookahead), not a single pass")
        self.assertEqual(self.rank(options, "strongest")["winner"], "searcher")

    def test_limits_apply_before_ranking(self):
        options = [
            option("base", 0.50, "baseline"),
            option("searcher", 0.90, search=True, latency_ms=40.0, p95_ms=80.0),
            option("big", 0.80, peak_mb=4000),
            option("ok", 0.60, latency_ms=4.0, p95_ms=9.0),
        ]
        result = self.rank(options, "strongest", inference_ms=10, memory_mb=1024)
        self.assertEqual((result["winner"], result["frontier"]), ("ok", ["base", "ok"]))
        self.assertEqual(result["rejected"]["searcher"], "p95 latency 80 ms is over the 10 ms limit")
        self.assertEqual(result["rejected"]["big"], "peak memory 4000 MB is over the 1024 MB limit")
        # Without the limits both are retained as different trade-offs.
        self.assertEqual(self.rank(options, "strongest")["frontier"], ["base", "searcher", "big", "ok"])

    def test_device_and_batch_must_match(self):
        options = [
            option("base", 0.50, "baseline"),
            option("gpu", 0.90, device="cuda"),
            option("batched", 0.80, batch=64),
            option("ok", 0.60),
        ]
        result = self.rank(options, "strongest")
        self.assertEqual(result["winner"], "ok")
        self.assertEqual(result["rejected"]["gpu"], "measured on cuda, not cpu")
        self.assertEqual(result["rejected"]["batched"], "measured at batch 64, not 1 as base")
        # The baseline sets the batch wherever it is listed; without one the first option does.
        result = self.rank([option("a", 0.6, batch=64), option("base", 0.5, "baseline"), option("b", 0.7)])
        self.assertEqual(result["rejected"]["a"], "measured at batch 64, not 1 as base")
        result = self.rank([option("a", 0.6, batch=64), option("b", 0.7)])
        self.assertEqual((result["winner"], result["rejected"]), ("a", {"b": "measured at batch 1, not 64 as a"}))

    def test_nothing_eligible(self):
        self.assertEqual(self.rank([]), {"winner": None, "frontier": [], "rejected": {}})
        result = self.rank([option("a", 0.6, device="cuda")])
        self.assertEqual((result["winner"], result["frontier"]), (None, []))

    def test_bad_input(self):
        for options, objective, inference_ms, memory_mb in (
            ([option("a", 0.5)], "fastest", None, None),
            ([option("a", 0.5), option("a", 0.6)], "win-rate", None, None),
            ([{"score": 0.5}], "win-rate", None, None),
            ([option("a", 0.5)], "win-rate", 0, None),
            ([option("a", 0.5)], "win-rate", None, -1),
        ):
            with self.assertRaises(ValueError):
                rank(options, objective, inference_ms, memory_mb, "cpu")


if __name__ == "__main__":
    unittest.main()
