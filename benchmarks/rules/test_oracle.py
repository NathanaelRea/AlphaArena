import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from .budget import sample
from .correct import label, pairs
from .defense import DEFENSES, first_scores
from .defense import summarize as compare_defenses
from .factorial import contrasts
from .grid import summarize
from .regret import analyze
from .roundrobin import summarize as tournament
from .strata import describe


class OracleTests(unittest.TestCase):
    def test_mistake_accounting(self):
        game = {"seat": 1, "score": 0.5, "seed": 1}
        trace = {
            "steps": [
                {"seat": 0, "before": 1, "after": 0},
                {"seat": 1, "before": 1, "after": 0.5},
            ]
        }
        row = analyze([game], [trace])[0]
        self.assertEqual(row["initial"], 0)
        self.assertEqual(row["lost"], 0.5)
        self.assertEqual(row["gained"], 1)
        self.assertEqual(row["mistakes"][0]["step"], 2)
        with self.assertRaises(ValueError):
            analyze([game | {"score": 1}], [trace])

    def test_label(self):
        game = {
            "seat": 0,
            "frame": {
                "actions": [
                    {"type": name, "id": 0, "slots": [5]} for name in ("dash", "step")
                ]
            },
            "target": {"action": 1},
        }
        step = {"seat": 0, "action": 1, "before": 1, "after": 0, "alternative": 0}
        [(base, corrected)] = list(pairs([game], {"steps": [step]}))
        self.assertEqual(base["target"]["action_key"], "step:0:5")
        self.assertEqual(corrected["target"]["action_key"], "dash:0:5")
        self.assertEqual(game["target"], {"action": 1})
        self.assertEqual(
            list(pairs([game], {"steps": [step | {"before": 0, "alternative": None}]})),
            [],
        )
        with self.assertRaises(ValueError):
            label(game, -1)
        with self.assertRaises(ValueError):
            list(pairs([game], {"steps": [step | {"alternative": None}]}))

    def test_all_optimal(self):
        row = {
            "seat": 0,
            "frame": {
                "actions": [{"type": "step", "id": 0, "slots": [i]} for i in range(3)]
            },
            "target": {"action": 1},
        }
        step = {
            "seat": 0,
            "before": 1,
            "after": 0,
            "action": 1,
            "alternative": 0,
            "optimal": [0, 2],
        }
        [(base, exact)] = list(pairs([row], {"steps": [step]}))
        self.assertIsNone(base["target"]["policy"])
        self.assertEqual(exact["target"]["policy"], [0.5, 0, 0.5])
        for choices in ([], [0, 0], [0, 3], [0, 1], [2]):
            with self.assertRaises(ValueError):
                list(pairs([row], {"steps": [step | {"optimal": choices}]}))

    def test_best_response_bound_uses_one_defense_per_layout(self):
        rows = [
            {
                "seat": 0,
                "seed": 10,
                "score": 0.5,
                "initial": 1,
                "lost": 0.5,
                "gained": 0,
            },
            {"seat": 1, "seed": 11, "score": 0, "initial": 0, "lost": 0, "gained": 0},
        ]
        self.assertEqual(first_scores(rows, [10]), [0.5])
        with self.assertRaises(ValueError):
            first_scores([rows[0], rows[1] | {"gained": 1, "score": 1}], [10])
        with self.assertRaises(ValueError):
            first_scores(rows[::-1], [10])
        control = {d: [[1, 0], [0, 1]] for d in DEFENSES}
        control["optimal"] = [[0, 1], [1, 0]]
        candidate = {d: [[1, 1], [1, 1]] for d in DEFENSES}
        result = compare_defenses({"duplicate": control, "other": candidate})
        self.assertEqual(result["first_seat"]["duplicate"]["worst"], 0)
        self.assertEqual(result["worst_changes"]["other"]["delta"], 1)

    def test_round_robin_separates_mirrors_and_flags_sweeps(self):
        keys = {8: (1, 5), 10: (2, 5)}
        solved = {8: 1, 10: 0}
        table = {
            "scores": [1, 0],
            "capture": 1,
            "knockout": 0,
            "limit": 0,
            "actions": 16,
        }
        matches = {
            (1, 1): table,
            (2, 2): table,
            (1, 2): table | {"scores": [1, 1]},
            (2, 1): table | {"scores": [0, 0]},
        }
        result = tournament(matches, [1, 2], solved, keys)
        self.assertEqual(result["mirror"]["matches_perfect_outcome"], 1)
        self.assertEqual(result["cross"]["matches_perfect_outcome"], 0.5)
        self.assertEqual(result["cross_by_seed"], {"1": 1.0, "2": 0.0})
        self.assertEqual(result["review_lineups"], [[1, 2]])
        matches.pop((2, 1))
        with self.assertRaises(ValueError):
            tournament(matches, [1, 2], solved, keys)

    def test_interaction(self):
        standard = [[1.0, 1.0], [1.0, 1.0]]
        single = [[0.75, 0.75], [0.75, 0.75]]
        together = [[0.5, 0.5], [0.5, 0.5]]
        self.assertEqual(
            contrasts(standard, single, single, together)["interaction"]["delta"], 0
        )
        result = contrasts(standard, single, single, single)
        self.assertEqual(result["interaction"]["delta"], 0.25)
        self.assertIsNone(result["interaction"]["interval"])

    def test_equal_budget(self):
        draw = sample([1, 2, 3], 8, 9)
        self.assertEqual(len(draw), 8)
        self.assertEqual(draw, sample([1, 2, 3], 8, 9))
        self.assertEqual(sorted(draw[:6]), [1, 1, 2, 2, 3, 3])

    def test_grid(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "results.jsonl"
            settings = {"opening": "standard", "scoring": "grounded"}
            path.write_text(
                "".join(
                    json.dumps(
                        {
                            "seed": seed,
                            "settings": settings,
                            "deadline": 32,
                            "result": result,
                            "expanded": 1,
                        }
                    )
                    + "\n"
                    for seed, result in enumerate(["first", "draw"])
                )
            )
            self.assertEqual(summarize(path, settings, [0, 1])["score"], 0.75)
            with self.assertRaises(ValueError):
                summarize(path, settings, [1, 0])
            with self.assertRaises(ValueError):
                summarize(path, settings, [0])

    def test_local_imbalance(self):
        keys = {0: (0, 6), 1: (1, 5)}
        report = describe({0: 0, 1: 1}, keys)
        self.assertEqual(report["score"], 0.5)
        self.assertEqual(report["one_sided"], 2)
        self.assertEqual(report["mean_local_gap"], 0.5)
        with self.assertRaises(ValueError):
            describe({0: 0}, keys)
