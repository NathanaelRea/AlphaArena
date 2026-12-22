"""Tests of the oracle evaluation harness. From the repository root:

    python3 -m unittest benchmarks.oracles.tests.test_oracles -v

Tests that need the Rust oracles or the `alphaarena` binary are skipped when those are not built
(`python3 -m benchmarks.oracles build`, `uv run aa build`).
"""

from __future__ import annotations

import dataclasses
import io
import json
import subprocess
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

from benchmarks.oracles import (
    Decision, Labelled, Oracle, OraclePolicy, Policy, Position, RandomPolicy, TicTacToeOracle, Verdict, grade,
    grade_decisions, load_case, read_decisions, run_alphaarena, run_policy, summarize,
)  # fmt: skip
from benchmarks.oracles.__main__ import main
from benchmarks.oracles.evaluate import case_names
from benchmarks.oracles.metrics import wilson
from benchmarks.oracles.oracles import REPO_ROOT, labelled

C4 = load_case("connect_four")
# Later positions solve in about a millisecond; the tests that need many positions use them.
C4_LATE = dataclasses.replace(C4, min_plies=16)
TTT = load_case("tic_tac_toe")
HAVE_ORACLES = C4.make_oracle().available() and TTT.make_oracle().available()
HAVE_ARENA = (
    HAVE_ORACLES
    and (REPO_ROOT / "target/release/alphaarena").exists()
    and all((REPO_ROOT / f"games/{g}/target/release/libaa_{g}.so").exists() for g in ("connect_four", "tic_tac_toe"))
)
needs_oracles = unittest.skipUnless(HAVE_ORACLES, "Rust oracles are not built")
needs_arena = unittest.skipUnless(HAVE_ARENA, "alphaarena or the game libraries are not built")


class NimExpert:
    """A third game, to show the interface is not about board games: take 1 or 2 from a pile, taking
    the last one wins. This judge is declared an expert (`exact = False`) although it is right."""

    game = "nim"
    exact = False

    def solve(self, keys):
        out = []
        for key in keys:
            pile = int(key)
            if pile < 1:
                raise ValueError(f"nim {key!r}: the game is over, there is no decision")
            legal = tuple(str(k) for k in (1, 2) if k <= pile)
            values = {a: 1.0 if (pile - int(a)) % 3 == 0 else 0.0 for a in legal}
            wins = frozenset(a for a in legal if int(a) == pile)
            allows = frozenset(a for a in legal if 1 <= pile - int(a) <= 2)
            position = Position("nim", key, legal, split="test" if pile % 2 else "train")
            out.append(Labelled(position, Verdict(max(values.values()), values, wins, allows, self.exact)))
        return out

    def held_out(self, split, start, count):
        return [x for x in self.solve([str(n) for n in range(start + 1, start + 1 + 4 * count)]) if x.position.split == split][:count]


class Metrics(unittest.TestCase):
    def test_protocols_are_satisfied(self):
        self.assertIsInstance(NimExpert(), Oracle)
        self.assertIsInstance(TicTacToeOracle(), Oracle)
        self.assertIsInstance(C4.make_oracle(), Oracle)
        self.assertIsInstance(RandomPolicy(), Policy)
        self.assertIsInstance(OraclePolicy(NimExpert()), Policy)

    def test_grades(self):
        four, two, three = NimExpert().solve(["4", "2", "3"])
        good = grade(four, Decision("1", 0.9))
        self.assertTrue(good.optimal and not good.missed_win and not good.allowed_loss)
        bad = grade(four, Decision("2"))  # leaves 2: the opponent takes both
        self.assertEqual((bad.optimal, bad.value_loss, bad.allowed_loss, bad.missed_win), (False, 1.0, True, False))
        missed = grade(two, Decision("1"))
        self.assertEqual((missed.optimal, missed.missed_win, missed.allowed_loss), (False, True, True))
        # From 3 every move leaves a win in one: lost whatever is played, so no tactical error.
        self.assertFalse(three.verdict.tactical or three.verdict.decisive)
        lost = grade(three, Decision("2"))
        self.assertTrue(lost.optimal and not lost.allowed_loss)
        with self.assertRaisesRegex(ValueError, "not a legal action"):
            grade(two, Decision("3"))
        with self.assertRaisesRegex(ValueError, "outside"):
            grade(two, Decision("2", 1.5))

    def test_summary_counts(self):
        oracle = NimExpert()
        items = oracle.solve(["4", "4", "2", "3", "5"])
        moves = [Decision("1", 1.0), Decision("2", 0.2), Decision("1", 0.6), Decision("1", 0.0), Decision("1")]
        s = summarize(grade(i, d) for i, d in zip(items, moves))
        self.assertEqual((s["positions"], s["unique_positions"], s["exact"]), (5, 4, False))
        self.assertEqual(s["outcome_preserving_accuracy"]["count"], 2)  # 4->1 and the lost 3
        self.assertEqual(s["outcome_preserving_accuracy_decisive"]["of"], 4)
        self.assertEqual(s["blunders"], {"win_to_loss": 3})
        self.assertAlmostEqual(s["mean_value_loss"], 3 / 5)
        self.assertEqual(s["accuracy_by_position_outcome"]["loss"]["rate"], 1.0)
        tactical = s["tactical"]
        self.assertEqual((tactical["positions"], tactical["error_rate"]["count"]), (3, 2))  # 4, 4, 2 (5 and 3 are not tactical)
        self.assertEqual((tactical["missed_win"]["count"], tactical["missed_win"]["of"]), (1, 1))
        self.assertEqual((tactical["allowed_loss"]["count"], tactical["allowed_loss"]["of"]), (2, 3))
        v = s["value_quality"]
        self.assertEqual(v["positions"], 4)
        self.assertAlmostEqual(v["mae"], (0 + 0.8 + 0.4 + 0) / 4)
        self.assertAlmostEqual(v["brier"], (0.64 + 0.16) / 4)
        self.assertAlmostEqual(v["bias"], -1.2 / 4)
        self.assertEqual(v["outcome_accuracy"]["count"], 2)
        self.assertEqual(v["mean_estimate_by_outcome"], {"loss": 0.0, "win": 0.6})
        self.assertGreater(v["correlation"], 0.5)
        self.assertEqual(summarize([])["outcome_preserving_accuracy"]["rate"], None)

    def test_wilson(self):
        lo, hi = wilson(50, 100)
        self.assertAlmostEqual(lo, 0.4038, places=3)
        self.assertAlmostEqual(hi, 0.5962, places=3)
        self.assertEqual(wilson(0, 0), [None, None])
        self.assertAlmostEqual(wilson(10, 10)[1], 1.0)

    def test_records_are_checked(self):
        record = {"game": "g", "key": "k", "legal": ["a", "b"], "value": 1.0, "action_values": {"a": 1.0, "b": 0.0}}
        self.assertEqual(labelled(record).verdict.exact, False)
        with self.assertRaisesRegex(ValueError, "best move"):
            labelled(record | {"value": 0.5})
        with self.assertRaisesRegex(ValueError, "legal moves"):
            labelled(record | {"legal": ["a"]})
        with self.assertRaisesRegex(ValueError, "over"):
            labelled(record | {"terminal": True})

    def test_any_oracle_drives_the_routes(self):
        oracle = NimExpert()
        perfect = run_policy(TTT, OraclePolicy(oracle), "test", 20, oracle=oracle)
        self.assertEqual(perfect["metrics"]["outcome_preserving_accuracy"]["rate"], 1.0)
        self.assertFalse(perfect["oracle"]["exact"])
        log = read_decisions(['{"key": "4", "action_index": 1}', "", '{"key": "5", "action": "2", "value": -1}'], "signed")
        graded = grade_decisions(TTT, log, split="test", records=True, oracle=oracle)
        self.assertEqual((graded["dropped_other_split"], graded["positions_by_split"]), (1, {"test": 1, "train": 1}))
        self.assertEqual(graded["records"][0]["value_estimate"], 0.0)
        self.assertEqual(graded["metrics"]["positions"], 1)
        for bad in ('{"key": "4"}', '{"key": "4", "action": "1", "action_index": 0}', "nonsense", '{"action": "1"}'):
            with self.assertRaises(ValueError):
                read_decisions([bad])
        with self.assertRaisesRegex(ValueError, "out of range"):
            grade_decisions(TTT, read_decisions(['{"key": "1", "action_index": 1}']), oracle=oracle)


class PythonTicTacToe(unittest.TestCase):
    def test_known_results(self):
        oracle = TicTacToeOracle()
        empty, block, win = oracle.solve([".........", "x.o.x....", "xx.oo...."])
        self.assertEqual(empty.verdict.value, 0.5)
        self.assertEqual(set(empty.verdict.action_values.values()), {0.5})
        self.assertEqual((block.verdict.value, block.verdict.action_values["8"], block.verdict.action_values["1"]), (0.5, 0.5, 0.0))
        self.assertEqual(block.verdict.allows_win, frozenset("13567"))
        self.assertEqual((win.verdict.value, win.verdict.wins), (1.0, frozenset("2")))
        self.assertEqual(empty.position.split, "train")
        for bad in ("xxxoo....", "o........", "xxxooo...", "xx", "x.q......", "xoxoxoxox"[:8] + "o"):
            with self.assertRaises(ValueError):
                oracle.solve([bad])

    @needs_oracles
    def test_python_and_rust_agree_on_every_position(self):
        seen, stack = set(), ["." * 9]
        while stack:
            cells = stack.pop()
            if cells in seen:
                continue
            seen.add(cells)
            side = "x" if cells.count("x") == cells.count("o") else "o"
            if not any(TicTacToeOracle._won(cells, s) for s in "xo"):
                stack += [cells[:i] + side + cells[i + 1 :] for i in range(9) if cells[i] == "."]
        open_positions = sorted(c for c in seen if "." in c and not any(TicTacToeOracle._won(c, s) for s in "xo"))
        self.assertEqual((len(seen), len(open_positions)), (5478, 4520))
        self.assertEqual(TicTacToeOracle().solve(open_positions), TTT.make_oracle().solve(open_positions))


@needs_oracles
class CommandOracles(unittest.TestCase):
    def test_connect_four_answers(self):
        oracle = C4.make_oracle()
        win, block = oracle.solve(["112233", "17273"])
        self.assertEqual((win.verdict.value, win.verdict.wins, win.position.to_move), (1.0, frozenset("4"), "x"))
        self.assertEqual(block.verdict.allows_win, frozenset("123567"))
        self.assertEqual(block.verdict.action_values["1"], 0.0)
        self.assertTrue(block.verdict.exact and block.verdict.tactical)
        with self.assertRaisesRegex(ValueError, "full"):
            oracle.solve(["1111111"])
        with self.assertRaisesRegex(ValueError, "over"):
            oracle.solve(["1212121"])

    def test_held_out_positions_are_seeded_and_disjoint(self):
        early = C4.make_oracle().held_out("test", 90000, 12)
        self.assertTrue(all(C4.min_plies <= i.position.ply <= C4.max_plies for i in early))
        self.assertLess(min(i.position.ply for i in early), 16)
        for case in (C4_LATE, TTT):
            oracle = case.make_oracle()
            keys = {}
            for split in ("train", "validation", "test"):
                start = case.seed_start(split)
                items = oracle.held_out(split, start, 150)
                self.assertEqual(items, oracle.held_out(split, start, 150))
                self.assertEqual([i.position.seed for i in items], list(range(start, start + 150)))
                self.assertTrue(all(i.position.split == split for i in items))
                self.assertTrue(all(case.min_plies <= i.position.ply <= case.max_plies for i in items))
                keys[split] = {i.position.key for i in items}
            self.assertEqual(case.seed_start("test"), 90000)
            self.assertFalse(keys["test"] & keys["validation"] or keys["test"] & keys["train"] or keys["validation"] & keys["train"])

    def test_policies_span_the_scale(self):
        for case in (C4_LATE, TTT):
            oracle = case.make_oracle()
            best = run_policy(case, OraclePolicy(oracle), "validation", 200)["metrics"]
            noisy = run_policy(case, OraclePolicy(oracle, 0.5, seed=1), "validation", 200)["metrics"]
            worst = run_policy(case, RandomPolicy(), "validation", 200)["metrics"]
            self.assertEqual(best["outcome_preserving_accuracy"]["rate"], 1.0)
            self.assertEqual(best["tactical"]["error_rate"]["count"], 0)
            self.assertEqual((best["value_quality"]["mae"], best["value_quality"]["outcome_accuracy"]["rate"]), (0.0, 1.0))
            self.assertEqual(best["blunders"], {})
            rates = [m["outcome_preserving_accuracy_decisive"]["rate"] for m in (worst, noisy, best)]
            self.assertTrue(rates[0] < rates[1] < rates[2], rates)
            self.assertGreater(worst["tactical"]["error_rate"]["rate"], 0.3)
            self.assertGreater(worst["value_quality"]["brier"], 0.1)
            self.assertTrue(best["exact"])

    def test_decision_logs(self):
        oracle = TTT.make_oracle()
        items = oracle.held_out("test", 90000, 40) + oracle.held_out("validation", 0, 10)
        log = [json.dumps({"key": i.position.key, "action_index": 0, "value": 0.5}) for i in items]
        report = grade_decisions(TTT, read_decisions(log), split="test")
        self.assertEqual((report["metrics"]["positions"], report["dropped_other_split"]), (40, 10))
        self.assertEqual(report["metrics"]["value_quality"]["positions"], 40)
        everything = grade_decisions(TTT, read_decisions(log))
        self.assertEqual(everything["metrics"]["positions"], 50)
        with self.assertRaisesRegex(ValueError, "not a legal action"):
            grade_decisions(TTT, read_decisions(['{"key": "x.o.x....", "action": "0"}']))

    def test_command_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            out, log = Path(tmp) / "report.json", Path(tmp) / "moves.jsonl"
            with redirect_stdout(io.StringIO()) as text:
                self.assertEqual(main(["run", "tic_tac_toe", "--player", "py:oracle", "--count", "50", "--json", str(out), "--records"]), 0)
            self.assertIn("outcome-preserving moves      100.0%", text.getvalue())
            report = json.loads(out.read_text())
            self.assertEqual((report["schema_version"], report["split"], len(report["records"])), (1, "validation", 50))
            self.assertEqual(report["seeds"], {"start": 0, "count": 50})

            with redirect_stdout(io.StringIO()) as text:
                self.assertEqual(main(["positions", "connect_four", "--split", "test", "--count", "5"]), 0)
            rows = [json.loads(line) for line in text.getvalue().splitlines()]
            self.assertEqual([r["seed"] for r in rows], list(range(90000, 90005)))
            self.assertNotIn("value", rows[0])
            log.write_text("".join(json.dumps({"key": r["key"], "action": r["legal"][0]}) + "\n" for r in rows))
            with redirect_stdout(io.StringIO()) as text:
                self.assertEqual(main(["grade", "connect_four", "--decisions", str(log), "--split", "test", "--json", "-"]), 0)
            self.assertEqual(json.loads(text.getvalue())["metrics"]["positions"], 5)
            with redirect_stdout(io.StringIO()) as text:
                self.assertEqual(main(["positions", "tic_tac_toe", "--count", "3", "--labels"]), 0)
            self.assertIn("action_values", json.loads(text.getvalue().splitlines()[0]))
            with redirect_stderr(io.StringIO()) as errors:
                self.assertEqual(main(["run", "checkers", "--player", "py:random"]), 1)
                self.assertEqual(main(["run", "tic_tac_toe", "--player", "py:random", "--split", "test", "--count", "99999"]), 1)
                self.assertEqual(main(["run", "tic_tac_toe", "--player", "py:random", "--", "--device", "cpu"]), 1)
            self.assertIn("unknown case", errors.getvalue())

    def test_cases_are_complete(self):
        self.assertEqual(case_names(), ["connect_four", "tic_tac_toe"])
        for case in (C4, TTT):
            self.assertTrue((REPO_ROOT / case.config).exists() and (REPO_ROOT / case.manifest).exists())
            self.assertLess(case.seeds["test_start"] + case.seeds["test_count"], case.seeds["train_start"] + 1)


@needs_arena
class AlphaArenaPlayers(unittest.TestCase):
    def test_tic_tac_toe_reference_is_perfect_and_random_is_not(self):
        reference = run_alphaarena(TTT, "reference", "test", 300, records=True)
        m = reference["metrics"]
        self.assertEqual((m["positions"], m["outcome_preserving_accuracy"]["rate"]), (300, 1.0))
        self.assertEqual(m["tactical"]["error_rate"]["count"], 0)
        self.assertEqual(reference["seeds"], {"start": 90000, "count": 300})
        self.assertEqual(reference["source"], "alphaarena")
        self.assertIn("schema_hash", reference["alphaarena"])
        self.assertEqual({r["split"] for r in reference["records"]}, {"test"})
        random = run_alphaarena(TTT, "random", "validation", 300)["metrics"]
        self.assertLess(random["outcome_preserving_accuracy"]["rate"], 0.8)
        self.assertGreater(random["tactical"]["missed_win"]["rate"], 0.3)
        self.assertEqual(random["value_quality"], {"positions": 0})

    def test_connect_four_reference_has_tactics_but_not_strategy(self):
        self.assertEqual(run_alphaarena(C4, "reference", "test", 12)["metrics"]["positions"], 12)
        m = run_alphaarena(C4_LATE, "reference", "validation", 200)["metrics"]
        self.assertEqual(m["tactical"]["error_rate"]["count"], 0)
        self.assertLess(m["outcome_preserving_accuracy_decisive"]["rate"], 0.98)
        random = run_alphaarena(C4_LATE, "random", "validation", 200)["metrics"]
        self.assertLess(random["outcome_preserving_accuracy"]["rate"], m["outcome_preserving_accuracy"]["rate"])

    def test_checkpoints_are_graded_on_moves_and_values(self):
        with tempfile.TemporaryDirectory() as tmp:
            train = [
                str(REPO_ROOT / "alphaarena"), "train", TTT.config, "--run-dir", f"{tmp}/run",
                "--set", "train.steps_per_update=256", "--set", "train.minibatch=64", "--set", "train.n_actors=1",
                "--set", "train.envs_per_actor=8", "--set", "train.time_limit_minutes=0.02", "--set", "eval.every=0",
                "--set", "train.checkpoint_every=1", "--set", "train.device=cpu", "--set", "train.actor_device=cpu",
                "--set", "model.d_model=32", "--set", "model.n_layers=1", "--set", "model.privileged_critic=false",
            ]  # fmt: skip
            subprocess.run(train, cwd=REPO_ROOT, check=True, capture_output=True)
            validation = run_alphaarena(TTT, f"{tmp}/run", "validation", 120, ["--device", "cpu"], records=True)
            m = validation["metrics"]
            self.assertEqual(m["positions"], 120)
            v = m["value_quality"]
            self.assertEqual((v["positions"], v["source"], v["seeds"]), (120, "alphaarena report", {"start": 0, "count": 120}))
            self.assertTrue(0.0 <= v["brier"] <= 1.0 and 0.0 <= v["mae"] <= 1.0)
            # Same seeds for moves and values: every record carries its estimate.
            estimates = [r["value_estimate"] for r in validation["records"]]
            self.assertTrue(all(e is not None and 0.0 <= e <= 1.0 for e in estimates))
            self.assertAlmostEqual(v["mae"], sum(abs(r["value_estimate"] - r["oracle_value"]) for r in validation["records"]) / 120)
            self.assertTrue(validation["alphaarena"]["checkpoint"].endswith(".aa"))

            # Test-split moves come from the reserved test seeds, values from test-split positions of the evaluation seeds.
            test = run_alphaarena(TTT, f"{tmp}/run/checkpoints/latest.aa", "test", 60, ["--device=cpu"], records=True)
            self.assertEqual(test["seeds"], {"start": 90000, "count": 60})
            self.assertEqual(test["metrics"]["value_quality"]["seeds"], {"start": 0, "count": 60})
            self.assertTrue(all(r["value_estimate"] is None for r in test["records"]))
            without = run_alphaarena(TTT, f"{tmp}/run", "validation", 20, ["--device", "cpu"], values=False)
            self.assertEqual(without["metrics"]["value_quality"], {"positions": 0})
            raw = run_alphaarena(TTT, f"{tmp}/run", "validation", 20, ["--device", "cpu", "--no-ema"])
            self.assertEqual(raw["metrics"]["value_quality"], {"positions": 0})
        with self.assertRaisesRegex(ValueError, "no value estimates"):
            run_alphaarena(TTT, "reference", "validation", 10, values=True)

    def test_misuse_is_reported(self):
        with self.assertRaisesRegex(ValueError, "--seat"):
            run_alphaarena(TTT, "random", "validation", 10, ["--seat", "0"])
        with self.assertRaisesRegex(RuntimeError, "alphaarena eval failed"):
            run_alphaarena(TTT, "no-such-checkpoint", "validation", 10)
        with self.assertRaisesRegex(ValueError, "--count"):
            run_alphaarena(TTT, "random", "test", 5000)


if __name__ == "__main__":
    unittest.main()
