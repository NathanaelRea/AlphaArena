import unittest

from games.commitment.audit import measure


class ExactScores(unittest.TestCase):
    def test_minimax(self):
        both = [1 / 7, 2 / 7, 4 / 7]
        score = measure({"inspector": both, "courier": both})
        self.assertAlmostEqual(score["versus_best_response"], 0.5)
        self.assertAlmostEqual(score["inspector_floor"], 1 / 7)
        self.assertAlmostEqual(score["courier_floor"], 6 / 7)
        self.assertAlmostEqual(score["exploitability"], 0)

    def test_exploiting_uniform_player(self):
        score = measure({"inspector": [1, 0, 0], "courier": [0, 0, 1]})
        self.assertAlmostEqual(score["versus_uniform"], 0.625)
        self.assertAlmostEqual(score["versus_best_response"], 0.375)
        self.assertAlmostEqual(score["exploitability"], 0.125)

    def test_reject_bad_probabilities(self):
        for p in ([1.0], [-0.5, 1, 0.5], [0, 0, 0], [0, 1, float("nan")]):
            with self.assertRaises(ValueError):
                measure({"inspector": [1, 0, 0], "courier": p})
