"""Offline verifier checks and seeded v0.111.1 regressions. Run after a release build."""

import io
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import verify
from cases import PlayCards, policy, variations

EXAM = verify.RUNS / "sts2-data/boss3_exam.json"
BINARY = verify.HERE / "target/release/aa-sts2"


class InputTests(unittest.TestCase):
    def test_offline_setup_only_reuses_verified_regular_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            script = root / "benchmarks/sts2/prepare.sh"
            script.parent.mkdir(parents=True)
            shutil.copy2(verify.HERE / "prepare.sh", script)
            data = root / "runs/sts2-data"
            data.mkdir(parents=True)
            for name in (
                "vocab.txt",
                "no_downside_relics.txt",
                "tables.json",
                EXAM.name,
            ):
                shutil.copyfile(EXAM.parent / name, data / name)

            # A missing local source makes any attempt to fetch fresh data fail.
            cmd = [script, root / "missing"]
            subprocess.run(cmd, check=True, capture_output=True)
            vocab = data / "vocab.txt"
            vocab.write_text("wrong version")
            self.assertNotEqual(
                subprocess.run(cmd, check=False, capture_output=True).returncode, 0
            )
            vocab.unlink()
            vocab.symlink_to(EXAM.parent / "vocab.txt")
            self.assertNotEqual(
                subprocess.run(cmd, check=False, capture_output=True).returncode, 0
            )
            self.assertTrue(vocab.is_symlink())

    def test_probe_bounds_unterminated_requests(self):
        reply = subprocess.check_output(
            [BINARY, "--probe"], input=b" " * (8 * 1024 * 1024 + 1), timeout=10
        )
        self.assertEqual(
            json.loads(reply), {"ok": False, "error": "probe request too large"}
        )


class CaseTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.items = json.loads(EXAM.read_text())["items"]

    def test_regressions_are_reproducible_subsets(self):
        fresh = list(variations(self.items, "fresh"))
        stress = list(variations(self.items, "stress"))
        self.assertEqual((len(fresh), len(stress)), (175, 36))
        known = list(variations(self.items, "regression"))
        self.assertEqual(len(known), 7)
        for spec in known:
            self.assertIn(spec, fresh + stress)
        self.assertEqual(
            len({(s["encounter"], s["next_encounter"]) for s in stress}), 6
        )

    def test_matrix_covers_each_snapshot_without_mutating_the_exam(self):
        matrix = list(variations(self.items, "matrix"))
        self.assertEqual(len({s["seed"] for s in matrix}), 1050)
        for i, item in enumerate(self.items):
            original = item["spec"]
            same, reverse, last, high, high_reverse, low = matrix[6 * i : 6 * i + 6]
            self.assertEqual(dict(same, seed=original["seed"]), original)
            for rev in (reverse, high_reverse):
                self.assertEqual(
                    rev["encounter"], same["next_encounter"].removeprefix("ENCOUNTER.")
                )
                self.assertEqual(
                    rev["next_encounter"], same["encounter"].removeprefix("ENCOUNTER.")
                )
            self.assertEqual(last["prev_encounter"], reverse["next_encounter"])
            self.assertEqual(last["encounter"], reverse["encounter"])
            self.assertFalse(last["next_encounter"])
            for spec in (high, high_reverse):
                self.assertEqual((spec["hp"], spec["max_hp"]), (600, 600))
            self.assertEqual(low["hp"], 1)
        self.assertEqual(self.items, json.loads(EXAM.read_text())["items"])

    def test_shards_keep_the_original_action_stream(self):
        def stream(i):
            rng = policy("matrix", i, 42)
            return [rng.randrange(n) for n in (12, 3, 1, 8)]

        whole = {i: stream(i) for i in range(24)}
        shards = {i: stream(i) for shard in range(5) for i in range(shard, 24, 5)}
        self.assertEqual(whole, shards)
        self.assertNotEqual(whole[0], whole[1])

    def test_policy_prefers_cards_and_potions_and_still_answers_pickers(self):
        rng = PlayCards(16)
        combat = [["end_turn"], ["play", 1, 0], ["potion", "STRENGTH", None]]
        self.assertEqual({rng.choose(combat) for _ in range(40)}, {1, 2})
        self.assertEqual(rng.choose([["select", "WOUND", 0, 0]]), 0)


class VerifierTests(unittest.TestCase):
    def test_form_token_stride_and_owner(self):
        for width in (20, 22):
            ti = [15, 0, 1, 0, 0, 15, 0, 2, 0, 0]
            values = [1, 2, 0, 0, 1]
            tf = [1] * width + values + [0] * (width - 5)
            self.assertEqual(verify.forms(ti, tf, width), [values])

    def test_form_hp_is_read_from_critic_columns(self):
        ti = [15, 0, 1, 0, 0, 15, 0, 2, 0, 0]
        tf = [0] * 26 + [1, 1, 1] + [0] * 23
        self.assertEqual(verify.forms(ti, tf, 26, [0, 0, 90, 101]), [[1, 1, 1, 90, 101]])

    def test_truncated_packet_fails(self):
        proc = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(b"\x08\0\0\0abc"))
        with self.assertRaisesRegex(RuntimeError, "truncated"):
            verify.host(proc, op="state")

    def test_same_actions_in_different_order_are_a_failure(self):
        header = [28] + [0] * 33
        first = [["play", 1, 0], ["end_turn"]]
        reply = json.dumps({"ok": True}).encode()
        rust = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(reply))
        with (
            patch.object(
                verify, "host", side_effect=[verify.HEADER.pack(*header), b"{}"]
            ),
            patch.object(
                verify,
                "canonical_pair",
                return_value=({"choices": first}, {"choices": first[::-1]}),
            ),
        ):
            step, diff = verify.compare(None, rust, {}, 2, False, False, None, {})
        self.assertEqual((step, diff[0]), (0, "action order"))

    def test_full_run_terminal_cannot_hide_an_unfinished_decision(self):
        a, b = verify.canonical_pair(
            {"decision": "GameOver"}, {"state": {"decision": "Map"}}, True
        )
        self.assertEqual(verify.diff.first_diff(a, b), ("decision", "GameOver", "Map"))


class BossTraces(unittest.TestCase):
    """Use public inputs and seeded decisions with checkpoints measured in the game."""

    @classmethod
    def setUpClass(cls):
        cls.matrix = list(variations(json.loads(EXAM.read_text())["items"], "matrix"))

    def replay(self, i, steps, hp):
        rng = policy("matrix", i, None)
        request = {"op": "reset", "spec": self.matrix[i]}
        trace = []
        with verify.process(BINARY, "--probe") as sim:
            for j in range(steps + 1):
                verify.send(sim, **request)
                result = json.loads(sim.stdout.readline())
                self.assertTrue(result["ok"], result.get("error"))
                h = result["header"]
                self.assertEqual(h[4], int(j == steps), (i, j))
                state = verify.diff.canon_rs(result)
                trace.append((state, result["belt"]))
                if j < steps:
                    action = rng.choose(state["choices"]) if rng else 0
                    request = {"op": "step", "action": action}
        self.assertEqual((h[5], h[8], h[12]), (int(hp > 0), hp, 2 if hp else 0))
        return trace

    def test_pen_nib_ignores_queued_mayhem_attacks(self):
        trace = self.replay(645, 113, 342)
        self.assertEqual(trace[35][0]["enemies"][0]["hp"], 148)

    def test_fairy_leaves_damage_allowance_for_second_hit(self):
        trace = self.replay(775, 58, 0)
        self.assertEqual(trace[55][1], [None, "FAIRY_IN_A_BOTTLE"])
        self.assertEqual(trace[56][1], [None, None])
        self.assertEqual(trace[56][0]["player"]["hp"], 5)

    def test_echoed_hologram_prompts_for_an_independent_second_card(self):
        trace = self.replay(997, 148, 3)
        self.assertEqual(trace[110][0]["hand"][-1], ["NULL", 1, 2])
        self.assertEqual(
            trace[110][0]["choices"][:2],
            [["select", "DAZED", 0, 0], ["select", "DAZED", 0, 1]],
        )

    def test_scrape_keeps_nested_draws_and_echoed_scavenge_waits_for_a_pick(self):
        trace = self.replay(1000, 197, 414)
        self.assertEqual(trace[103][0]["hand"][4:6], [["NULL", 1, 2], ["WOUND", 0, -1]])
        pick = trace[138][0]
        self.assertIn(["ENERGYNEXTTURN", 2], pick["player"]["powers"])
        self.assertEqual(pick["choices"][0], ["select", "WOUND", 0, 0])


if __name__ == "__main__":
    unittest.main()
