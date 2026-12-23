import unittest
from copy import deepcopy

from benchmarks.ladder.replicas import analyze, markdown


def sample(seed, scores):
    return {
        "game": "skirmish",
        "seed": seed,
        "range": range(4),
        "schema": "fixture",
        "mode": (True, True),
        "steps": 100,
        "checkpoint": f"{seed}.aa",
        "samples": {
            k: {"scores": scores, "conditions": [{"bot": k}] * 4}
            for k in ("reply", "tactical")
        },
    }


class Replicas(unittest.TestCase):
    def setUp(self):
        self.pairs = [(sample(i, [0, 0.5]), sample(i, [1, 1])) for i in range(3)]

    def test_openings_and_levels(self):
        result = analyze(self.pairs)
        gain = result["levels"]["reply"]["evidence"]
        self.assertEqual(gain["looks"], 2)
        self.assertEqual(gain["delta"], 0.75)
        self.assertEqual(gain["deals"], 2)
        self.assertIn("3 paired training seeds", markdown(result))

    def test_unequal_budget(self):
        self.pairs[0][0]["steps"] = 112
        self.assertEqual(
            analyze(self.pairs)["levels"]["reply"]["decision"], "budget mismatch"
        )

    def test_mismatched_pairs(self):
        for change in (
            {"seed": 9},
            {"schema": "other"},
            {"mode": (False, True)},
            {"range": range(1, 5)},
        ):
            pairs = deepcopy(self.pairs)
            pairs[1][1].update(change)
            with self.assertRaises(ValueError):
                analyze(pairs)
        with self.assertRaises(ValueError):
            analyze(self.pairs + self.pairs)
        self.pairs[1][0]["samples"]["reply"]["conditions"][0] = {}
        with self.assertRaises(ValueError):
            analyze(self.pairs)
