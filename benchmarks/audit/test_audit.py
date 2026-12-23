import copy
import json
import subprocess
import unittest

from optimizer.runner import BINARY

from . import _longest_repeat, _repeated_tail, check, replay


def panel():
    return {
        "games": 2,
        "wins": 2,
        "errors": 0,
        "win_rate": 1,
        "score": 1,
        "games_detail": [
            {
                "seed": i,
                "players": 2,
                "seat": i,
                "scores": [1 - i, i],
                "score": 1,
                "result": 1,
                "win": True,
                "error": None,
                "opponent": "reference",
            }
            for i in range(2)
        ],
    }


class Audit(unittest.TestCase):
    def test_public_choices_compare_only_unforced_greedy_moves(self):
        from types import SimpleNamespace

        from .choices import Choices

        manifest = {
            "search": {"enabled": False},
            "hints": {"lookahead": False},
            "history": {"enabled": False},
            "inference": {"repeat_penalty": 0},
        }
        data: dict = {"player": "model", "greedy": True, "assistance": manifest}
        probe = Choices(data)
        frame = SimpleNamespace(
            public_obs_hash="a", raw_bytes=b"visible+private-one", n_actions=1
        )
        probe.observe(frame, 0, 42, 1)
        self.assertEqual(probe.result()["decisions"], 0)
        frame.n_actions = 2
        probe.observe(frame, 0, 42, 2)
        probe.observe(frame, 0, 43, 2)
        self.assertEqual(probe.result()["status"], "inconclusive")
        frame.raw_bytes = b"visible+private-two"
        probe.observe(frame, 0, 44, 2)
        self.assertEqual(probe.result()["status"], "consistent")
        self.assertEqual(probe.result()["different_private_and_seed"], 1)
        probe.observe(frame, 1, 45, 3)
        self.assertEqual(probe.result()["status"], "review")
        self.assertEqual(probe.result()["examples"][0]["seeds"], [42, 45])
        with self.assertRaises(ValueError):
            Choices(data | {"greedy": False})
        for group, field in (
            ("search", "enabled"),
            ("hints", "lookahead"),
            ("history", "enabled"),
            ("inference", "repeat_penalty"),
        ):
            invalid = copy.deepcopy(data)
            invalid["assistance"][group][field] = True
            with self.assertRaises(ValueError):
                Choices(invalid)

    def test_alternating_tail(self):
        moves = [(label, i % 2) for i, label in enumerate("xabababa")]
        self.assertEqual(
            _repeated_tail(moves),
            {"cycle": ["a", "b"], "first_decision": 2, "count": 7, "distinct_views": 2},
        )
        self.assertEqual(_repeated_tail(moves[:3])["count"], 1)

    def test_repeat_that_ends_before_the_game(self):
        moves = [(label, i) for i, label in enumerate("xabababazzz")]
        self.assertEqual(
            _longest_repeat(moves, 7),
            {"cycle": ["a", "b"], "first_decision": 2, "count": 7, "distinct_views": 7},
        )
        self.assertEqual(_repeated_tail(moves)["count"], 3)
        self.assertIsNone(_longest_repeat(moves, 8))
        self.assertIsNone(_longest_repeat(moves[:4], 2))
        self.assertEqual(_longest_repeat([("a", 0)] * 58, 17)["cycle"], ["a"])

    def test_ceiling(self):
        result = check(panel())
        self.assertTrue(result["review"])
        self.assertLess(result["wilson95"][0], 0.5)
        self.assertEqual(result["seats"], {0: 1, 1: 1})

    def test_seat_sweep_in_an_even_match(self):
        data = panel()
        data.update(wins=1, score=0.5, win_rate=0.5, near_perfect=False)
        data["games_detail"][1].update(win=False, score=0, result=0, scores=[1, 0])
        flagged = {"seat 0 of 2": {"wins": 1, "games": 1}}
        stats = check(data)
        self.assertFalse(stats["review"])
        self.assertEqual(stats["review_seats"], flagged)
        self.assertEqual(check(data | {"near_perfect_seats": flagged}), stats)
        with self.assertRaises(ValueError):
            check(data | {"near_perfect_seats": {}})
        with self.assertRaises(ValueError):
            check(data | {"by_seat": flagged})

    def test_corruption(self):
        for key, value in (
            ("near_perfect", False),
            ("games", 3),
            ("wins", 1),
            ("errors", 1),
            ("score", 0.5),
            ("win_rate", 0.5),
        ):
            with self.assertRaises(ValueError):
                check(panel() | {key: value})
        for key, value in (
            ("seat", 1),
            ("seed", 1),
            ("players", 1),
            ("result", -1),
            ("win", False),
            ("error", "cutoff"),
            ("score", 0),
        ):
            data = panel()
            data["games_detail"][0][key] = value
            with self.assertRaises(ValueError):
                check(data)

    @unittest.skipUnless(BINARY.is_file(), "build AlphaArena first")
    def test_cutoffs_are_diagnostic_only(self):
        cfg = "configs/skirmish.toml"
        data = json.loads(
            subprocess.check_output(
                [
                    str(BINARY),
                    "eval",
                    cfg,
                    "--player",
                    "reference",
                    "--opponent",
                    "reference",
                    "--record-actions",
                    "--seeds",
                    "4",
                    "--set",
                    "eval.max_steps=1",
                    "--json",
                    "-",
                    "--quiet",
                ]
            )
        )
        with self.assertRaises(ValueError):
            replay(data, cfg, BINARY)
        stats = replay(data, cfg, BINARY, allow_cutoffs=True)
        self.assertEqual(stats["cutoffs"], [0, 1, 2, 3])
        with self.assertRaisesRegex(ValueError, "decision limit"):
            check(data | {"max_steps": 2}, allow_cutoffs=True)
        for key in ("score", "win_rate"):
            wrong = copy.deepcopy(data)
            wrong["by_seat"]["seat 0 of 2"][key] = 0.5
            with self.assertRaisesRegex(ValueError, "seat totals"):
                check(wrong, allow_cutoffs=True)
        self.assertEqual(stats["reference_actions"], 4)
        self.assertEqual(stats["cutoff_tails"][0]["count"], 1)
        from .compare import compare

        complete = json.loads(
            subprocess.check_output(
                [
                    str(BINARY),
                    "eval",
                    cfg,
                    "--player",
                    "reference",
                    "--opponent",
                    "reference",
                    "--record-actions",
                    "--seeds",
                    "4",
                    "--json",
                    "-",
                    "--quiet",
                ]
            )
        )
        self.assertEqual(
            compare(data, complete, cutoff_replay=(cfg, cfg))["cutoff_review"][
                "resolved"
            ],
            [0, 1, 2, 3],
        )
        self.assertEqual(
            compare(complete, data, cutoff_replay=(cfg, cfg))["cutoff_review"][
                "introduced"
            ],
            [0, 1, 2, 3],
        )
        with self.assertRaises(ValueError):
            compare(data, complete)
        # A real terminal result cannot be disguised as a decision cutoff.
        bad = copy.deepcopy(data)
        row = bad["games_detail"][0]
        row["actions"] = complete["games_detail"][0]["actions"]
        row["steps"] = len(row["actions"])
        row["error"] = f"cut off after {row['steps']} steps"
        bad.pop("max_steps", None)
        with self.assertRaisesRegex(ValueError, "termination mismatch"):
            replay(bad, cfg, BINARY, allow_cutoffs=True)
        for field, value in (
            ("error", "simulator failure"),
            ("steps", 2),
            ("win", True),
            ("result", 0),
            ("scores", [0, 1]),
        ):
            bad = copy.deepcopy(data)
            bad["games_detail"][0][field] = value
            with self.assertRaises(ValueError):
                replay(bad, cfg, BINARY, allow_cutoffs=True)

    @unittest.skipUnless(BINARY.is_file(), "build AlphaArena first")
    def test_native_replay(self):
        cfg = "configs/skirmish.toml"
        data = json.loads(
            subprocess.check_output(
                [
                    str(BINARY),
                    "eval",
                    cfg,
                    "--player",
                    "reference",
                    "--opponent",
                    "reference",
                    "--record-actions",
                    "--seeds",
                    "6",
                    "--json",
                    "-",
                    "--quiet",
                ]
            )
        )
        result = replay(data, cfg, BINARY, 4)
        with self.assertRaisesRegex(ValueError, "schema mismatch"):
            replay(data | {"schema_hash": "stale"}, cfg, BINARY, 4)
        self.assertNotIn("repetitions", result)
        self.assertEqual(replay(data, cfg, BINARY, repetitions=9999)["repetitions"], {})
        with self.assertRaisesRegex(ValueError, "two decisions"):
            replay(data, cfg, BINARY, repetitions=1)
        self.assertEqual(result["reference_actions"], result["actions"])
        self.assertGreater(result["actions"], 6)
        for kind in ("illegal", "truncated", "altered", "reference", "scalar"):
            bad = copy.deepcopy(data)
            row = bad["games_detail"][0]
            if kind == "illegal":
                row["actions"][0] = -1
            elif kind == "truncated":
                row["actions"].pop()
                row["steps"] -= 1
            elif kind == "altered":
                row["scores"][1] = 0.125
            elif kind == "reference":
                row["actions"][0] = int(not row["actions"][0])
            else:
                row["scalars"]["hp"] = 999
            with self.assertRaises(ValueError, msg=kind):
                replay(bad, cfg, BINARY, 4)

    @unittest.skipUnless(BINARY.is_file(), "build AlphaArena first")
    def test_replay_finds_forced_waits_in_completed_games(self):
        cfg = "configs/diagnostic_recall.toml"
        data = json.loads(
            subprocess.check_output(
                [
                    str(BINARY),
                    "eval",
                    cfg,
                    "--player",
                    "reference",
                    "--record-actions",
                    "--seeds",
                    "2",
                    "--json",
                    "-",
                    "--quiet",
                ]
            )
        )
        result = replay(data, cfg, BINARY, batch=1, repetitions=4)
        self.assertEqual(set(result["repetitions"]), {0, 1})
        for run in result["repetitions"].values():
            self.assertEqual(run["first_decision"], 2)
            self.assertEqual(run["count"], 4)
            self.assertEqual(run["cycle"], ["0 wait 0"])
            self.assertEqual(run["final_description"], "game over at turn 6")

    @unittest.skipUnless(BINARY.is_file(), "build AlphaArena first")
    def test_hidden_encounter_pair(self):
        from .worlds import worlds

        data = {
            "game": "deckbuilder",
            "games_detail": [
                {"seed": seed, "settings": {"ascension": 0}}
                for seed in (5033, 5246, 60736, 61700)
            ],
        }
        result = worlds(data, "configs/deckbuilder.toml", BINARY, 4)
        self.assertEqual(result["matched_pairs"], 2)
        self.assertEqual(result["matched_draws"], 8)
        self.assertEqual(result["status"], "consistent")
        data["games_detail"] = data["games_detail"][:1]
        self.assertEqual(
            worlds(data, "configs/deckbuilder.toml", BINARY, 1)["status"],
            "inconclusive",
        )


class ReplicaAudit(unittest.TestCase):
    def test_crossed_panel(self):
        from .replicas import summarize

        base = panel() | {
            "player": "reference",
            "seed_split": "validation",
            "game": "toy",
            "assistance": {},
            "schema_hash": "s",
        }
        for row in base["games_detail"]:
            row["settings"] = {}
        candidate = copy.deepcopy(base) | {
            "player": "model",
            "greedy": True,
            "ema": True,
            "version": 10,
        }
        run: dict = {"schema_hash": "s", "config": {"train": {"seed": 5}}}
        other = copy.deepcopy(run)
        other["config"]["train"]["seed"] = 6
        summary = {
            "version": 10,
            "env_steps": 5000,
            "totals": {"errors": 0, "skipped": 0, "truncated": 0},
        }
        a = (candidate, run, summary)
        b = (candidate, other, summary)
        result = summarize(base, [a, b], 2)
        self.assertEqual(result["comparison"]["looks"], 2)
        self.assertEqual(result["comparison"]["decision"], "inconclusive")
        with self.assertRaises(ValueError):
            summarize(base, [a, a])
        with self.assertRaises(ValueError):
            summarize(base, [a, (candidate, other, summary | {"env_steps": 6000})])
        with self.assertRaises(ValueError):
            summarize(base | {"assistance": {"search": True}}, [a, b])
        candidate["games_detail"][1]["settings"]["bot"] = "weak"
        with self.assertRaises(ValueError):
            summarize(base, [a, b])


class Comparison(unittest.TestCase):
    def test_only_hint_groups_may_change(self):
        from .compare import compare

        a = panel() | {
            "game": "toy",
            "schema_hash": "s",
            "player": "model",
            "checkpoint": "x",
            "greedy": True,
            "seed_split": "validation",
            "assistance": {
                "search": {"enabled": False},
                "hints": {
                    "enabled": True,
                    "groups": ["race"],
                    "disabled": [],
                    "lookahead": False,
                },
            },
        }
        for r in a["games_detail"]:
            r["settings"] = {}
        b = copy.deepcopy(a)
        b["assistance"]["hints"].update(enabled=False, groups=[], disabled=["race"])
        with self.assertRaises(ValueError):
            compare(a, b)
        self.assertEqual(
            compare(a, b, hint_change=True)["disabled_groups"], [[], ["race"]]
        )
        for key, value in (("lookahead", True), ("disabled", ["other"])):
            mismatch = copy.deepcopy(b)
            mismatch["assistance"]["hints"][key] = value
            with self.assertRaises(ValueError):
                compare(a, mismatch, hint_change=True)
        b["assistance"]["teacher"] = {"enabled": True}
        with self.assertRaises(ValueError):
            compare(a, b, hint_change=True)

    def test_equal_rates_can_hide_flips(self):
        from .compare import compare

        a = panel() | {
            "game": "toy",
            "schema_hash": "s",
            "player": "reference",
            "seed_split": "validation",
            "wins": 1,
            "score": 0.5,
            "win_rate": 0.5,
        }
        for row in a["games_detail"]:
            row.update(settings={}, steps=2, actions=[0, 1])
        b = copy.deepcopy(a)
        for data, index in ((a, 0), (b, 1)):
            data["games_detail"][index].update(
                win=False, score=0, result=0, scores=[index, 1 - index], actions=[0, 2]
            )
        report = compare(a, b)
        self.assertEqual(report["win_flips"], 2)
        self.assertEqual(report["lost_wins"], [1])
        self.assertEqual(report["gained_wins"], [0])
        self.assertEqual(report["changed_traces"], 2)
        self.assertEqual(report["divergences"][0]["first_different_step"], 2)
        self.assertEqual(compare(a, a)["changed_rows"], 0)
        with self.assertRaises(ValueError):
            compare(a, b | {"checkpoint": "different"})
        b["games_detail"][0].pop("actions")
        with self.assertRaises(ValueError):
            compare(a, b)
