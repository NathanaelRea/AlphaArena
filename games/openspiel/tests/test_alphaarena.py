"""The real thing: AlphaArena's own binary drives the adapter through the configs in configs/.
Skipped when AlphaArena is not built (`uv run aa build`)."""

import json
import os
import subprocess
import tempfile
import tomllib
import unittest

from aa_openspiel import exploit, load
from helpers import GAMES, ROOT

ALPHAARENA = os.path.join(ROOT, "alphaarena")
BUILT = os.path.exists(os.path.join(ROOT, "target", "release", "alphaarena"))


def alphaarena(*args: str) -> dict:
    """Runs an AlphaArena command from the repository root and returns its `--json -` summary."""
    done = subprocess.run([ALPHAARENA, *args, "--json", "-"], cwd=ROOT, capture_output=True, text=True)
    lines = [line for line in done.stdout.splitlines() if line.startswith("{")]
    if not lines:
        raise AssertionError(f"alphaarena {' '.join(args)}:\n{done.stdout}{done.stderr}")
    return json.loads(lines[-1])


class Configs(unittest.TestCase):
    def test_every_config_keeps_its_seed_ranges_apart_and_names_its_game(self):
        for name in GAMES:
            with self.subTest(name):
                path = os.path.join(ROOT, "configs", name + ".toml")
                with open(path, "rb") as f:
                    config = tomllib.load(f)
                self.assertEqual(exploit.game_of(path)[0], name)
                self.assertEqual(config["simulator"]["kind"], "pipe")
                seeds = config["seeds"]
                eval_end = seeds["eval_start"] + seeds["eval_count"]
                test_end = seeds["test_start"] + seeds["test_count"]
                self.assertLessEqual(eval_end, seeds["test_start"])
                self.assertLessEqual(test_end, seeds["train_start"])
                for term in config["reward"].get("shaping", []):  # chips, not wins, are the reward
                    self.assertEqual(term, {"scalar": "return", "weight": term["weight"]})
                    self.assertEqual((config["reward"]["win"], config["reward"]["loss"]), (0.0, 0.0))


@unittest.skipUnless(BUILT, "AlphaArena is not built: run `uv run aa build`")
class AlphaArena(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cwd = os.getcwd()
        os.chdir(ROOT)  # the configs name the adapter relative to the repository root
        cls.addClassCleanup(os.chdir, cwd)

    def test_check_passes_for_every_game(self):
        """Frames, JSON/binary parity, determinism, snapshots, error isolation and the bot."""
        for name in GAMES:
            with self.subTest(name):
                report = alphaarena("check", f"configs/{name}.toml", "--games", "12")
                self.assertEqual((report["ok"], report["failures"]), (True, []))
                self.assertEqual(report["game"], "openspiel_" + name)
                self.assertEqual(report["random_play"]["finished"], 12)
                self.assertGreater(report["determinism"]["games"], 0)
                self.assertGreater(report["snapshot"]["tests"] + (name in ("kuhn_poker", "blackjack")), 0)
                self.assertGreater(report["random_play"]["json_parity_frames"], 0)

    def test_planning_capabilities_are_declared_to_alphaarena(self):
        for name in GAMES:
            with self.subTest(name):
                schema = alphaarena("schema", f"configs/{name}.toml")
                text = json.dumps(schema)
                for capability in ("sample_hidden", "observation_key", "state_key", "reference_bot"):
                    self.assertIn(capability, text)

    def test_evaluation_reports_chips(self):
        report = alphaarena("eval", "configs/kuhn_poker.toml", "--player", "reference", "--opponent", "random",
                            "--seeds", "600", "--quiet")
        self.assertEqual((report["games"], report["errors"]), (600, 0))
        self.assertGreater(report["scalars"]["return"], 0.1)  # the equilibrium bot wins chips from random play
        self.assertEqual(report["by_seat"].keys(), {"seat 0 of 2", "seat 1 of 2"})
        blackjack = alphaarena("eval", "configs/blackjack.toml", "--player", "reference", "--seeds", "1500", "--quiet")
        random_play = alphaarena("eval", "configs/blackjack.toml", "--player", "random", "--seeds", "1500", "--quiet")
        self.assertGreater(blackjack["scalars"]["return"], -0.12)
        self.assertLess(random_play["scalars"]["return"], -0.25)

    def test_probe_reads_a_player_out_of_alphaarena(self):
        """AlphaArena's random player, probed 300 times per information set, measures as uniform."""
        spec = load("kuhn_poker")
        found, coverage = exploit.probe(spec, "configs/kuhn_poker.toml", "random", 300, 1.0, ALPHAARENA, [])
        self.assertEqual((coverage["probed"], coverage["unprobed_uniform"], coverage["mixed"]), (12, 0, 12))
        for probs in found.values():
            self.assertAlmostEqual(probs[0], 0.5, delta=0.12)
        self.assertAlmostEqual(exploit.measure(spec, found)["exploitability"], 11 / 24, delta=0.08)

    def test_probe_runs_past_the_reserved_seed_ranges(self):
        """8000 samples per information set need seeds up to 95999, into the config's test seeds."""
        spec = load("kuhn_poker")
        found, coverage = exploit.probe(spec, "configs/kuhn_poker.toml", "random", 8000, 1.0, ALPHAARENA, [])
        self.assertEqual(coverage["probed"], 12)
        self.assertAlmostEqual(exploit.measure(spec, found)["exploitability"], 11 / 24, delta=0.02)

    def test_train_then_measure_exploitability(self):
        """A short self-play run on Kuhn poker, then the exploitability of its checkpoint."""
        with tempfile.TemporaryDirectory() as tmp:
            run = os.path.join(tmp, "run")
            done = subprocess.run([ALPHAARENA, "train", "configs/kuhn_poker.toml", "--run-dir", run,
                                   "--set", "train.total_updates=6", "--set", "eval.every=1000",
                                   "--set", "train.checkpoint_every=3"], cwd=ROOT, capture_output=True, text=True)
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            out = os.path.join(tmp, "exploit.json")
            exploit.main([os.path.join(ROOT, "configs", "kuhn_poker.toml"), "--player", run,
                          "--alphaarena", ALPHAARENA, "--json", out])
            with open(out) as f:
                result = json.load(f)
            self.assertEqual((result["method"], result["probed"], result["information_sets"]), ("greedy", 12, 12))
            self.assertGreaterEqual(result["exploitability"], 0.0)
            self.assertLessEqual(result["exploitability"], 1.0)  # no Kuhn policy is worse than 1 chip per game
            report = alphaarena("eval", "configs/kuhn_poker.toml", "--player", run, "--seeds", "200", "--quiet")
            self.assertEqual((report["games"], report["errors"]), (200, 0))


if __name__ == "__main__":
    unittest.main()
