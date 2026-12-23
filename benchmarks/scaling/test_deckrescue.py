import json
import subprocess
import unittest
from types import SimpleNamespace

from .deckrescue import BINARY, CONFIG, Fights, branches, study


class RescueTest(unittest.TestCase):
    def test_first_trigger_and_final_fight_are_distinct(self):
        client = SimpleNamespace(
            layout={"entity_field_index": {"player.turn": (0, 0)}},
            describe=lambda i: "Game over: LOST. HP 37/65",
        )
        fights = Fights(2)
        turns = [1, 2, 2, 0, *range(1, 40)]
        for step, turn in enumerate(turns, 1):
            fights.observe(
                client,
                0,
                {"seed": 7, "win": False},
                step,
                SimpleNamespace(entity_fields=[[turn]]),
                {"done": step == len(turns)},
            )
        self.assertEqual(fights.first[7], 1)
        self.assertEqual(fights.starts[7][2], 5)
        self.assertEqual(fights.timeouts[7], 37)

    def test_prefix_and_budget_even_when_original_cut_off(self):
        moves = []

        def step(ids, actions):
            moves.append(actions)
            return [
                {"status": 0, "done": a == 9, "scores": [1], "scalars": [3]}
                for a in actions
            ]

        client = SimpleNamespace(
            layout={"scalar_names": ["fights_won"]},
            reset_many=lambda *args: None,
            reference_actions=lambda ids: [9] * len(ids),
            step_many=step,
        )
        row = {
            "seed": 7,
            "settings": {},
            "actions": [5, 6, 7],
            "error": "cut off",
            "scalars": {},
        }
        self.assertEqual(
            branches(client, row, [0, 1, 2], 2),
            [
                {"decision": 1, "result": "won"},
                {"decision": 2, "result": "won"},
                {"decision": 3, "result": "cutoff"},
            ],
        )
        self.assertEqual(moves, [[9, 5, 5], [9, 6]])

    @unittest.skipUnless(BINARY.is_file(), "build AlphaArena first")
    def test_reference_from_first_decision_reproduces_itself(self):
        data = json.loads(
            subprocess.check_output(
                [
                    str(BINARY),
                    "eval",
                    CONFIG,
                    "--player",
                    "reference",
                    "--record-actions",
                    "--seeds",
                    "8",
                    "--quiet",
                    "--json",
                    "-",
                ]
            )
        )
        report = study(data, trigger=1)
        self.assertEqual(len(report["takeovers"]), 8)
        for entry in report["takeovers"]:
            self.assertEqual(entry["decision"], 1)
            self.assertEqual(entry["won"], entry["original_win"])
            self.assertFalse(entry["cutoff"])
        del data["max_steps"]
        with self.assertRaisesRegex(ValueError, "legacy-limit"):
            study(data)
