"""Native integration of the optional chess adapter (games/chess, docs/chess.md): the compiled
AlphaArena binary drives the adapter over a pipe. Run from the repository root:

    python3 -m unittest tests/test_chess.py

Skipped when the binary or the adapter's environment (`uv sync --project games/chess`) is missing,
so `make test` does not need python-chess. Stockfish cases are skipped without a Stockfish binary.
"""

import json
from csv import DictReader as csv_rows
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONFIG = "configs/chess.toml"
ADAPTER = ROOT / "games/chess/run-adapter"
PYTHON = ROOT / "games/chess/.venv/bin/python"
BINARY = ROOT / "target/release/alphaarena"
GREEDY = ["--set", "settings.train.reference=greedy", "--set", "settings.eval.reference=greedy"]


def stockfish():
    for path in (os.environ.get("AA_CHESS_STOCKFISH", ""), str(ROOT / "target/stockfish/stockfish")):
        if path and os.access(path, os.X_OK):
            return path
    return shutil.which("stockfish")


def arena(*args, check=True):
    return subprocess.run([str(ROOT / "alphaarena"), *args], cwd=ROOT, capture_output=True, text=True, check=check)


def arena_json(*args):
    return json.loads(arena(*args, "--json", "-").stdout)


@unittest.skipUnless(BINARY.exists(), "build AlphaArena first (make build)")
@unittest.skipUnless(PYTHON.exists(), "optional chess adapter: uv sync --project games/chess")
class ChessIntegration(unittest.TestCase):
    def test_adapter_unit_tests(self):
        result = subprocess.run(
            [str(PYTHON), "-m", "unittest", "discover", "-s", "tests"],
            cwd=ROOT / "games/chess", capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr[-4000:])

    def test_schema(self):
        schema = arena_json("schema", CONFIG)
        self.assertEqual(schema["game"], "chess")
        self.assertEqual(len(schema["hash"]), 64)

    def test_check_with_the_builtin_bot(self):
        report = arena_json("check", CONFIG, "--games", "6", "--snapshot-tests", "6", *GREEDY)
        self.assertTrue(report["ok"], report["failures"])
        self.assertEqual(report["error_path"], "ok")
        self.assertEqual(report["determinism"]["games"], 6)
        self.assertEqual(report["snapshot"]["tests"], 6)
        self.assertEqual(report["random_play"]["json_parity_frames"], report["random_play"]["frames_validated"])
        self.assertGreater(report["reference_bot"]["vs_random"]["win_rate"], 0.8)

    def test_opening_pairs_give_both_colours(self):
        with tempfile.TemporaryDirectory() as directory:
            csv = Path(directory) / "eval.csv"
            arena("eval", CONFIG, "--player", "random", "--seeds", "8", "--csv", str(csv), "--quiet", *GREEDY)
            with csv.open(newline="") as handle:
                rows = list(csv_rows(handle))
        self.assertEqual([(row["seed"], row["seat"]) for row in rows], [(str(s), str(s % 2)) for s in range(8)])
        listing = subprocess.run(
            [str(ADAPTER), "openings", "--book", "heldout", "--seeds", "0", "8", "--random-plies", "2"],
            capture_output=True, text=True, check=True,
        )
        games = [json.loads(line) for line in listing.stdout.splitlines()]
        for white, black in zip(games[::2], games[1::2]):
            self.assertEqual(white["fen"], black["fen"])
            self.assertEqual((white["evaluated_colour"], black["evaluated_colour"]), ("white", "black"))

    def test_training_and_fair_planning_run(self):
        with tempfile.TemporaryDirectory() as directory:
            small = [
                "--set", "train.steps_per_update=64", "--set", "train.minibatch=32", "--set", "train.epochs=1",
                "--set", "train.checkpoint_every=1", "--set", "train.total_updates=1", "--set", "train.n_actors=1",
                "--set", "train.envs_per_actor=4", "--set", "train.device=cpu", "--set", "train.actor_device=cpu",
                "--set", "eval.device=cpu", "--set", "eval.background=false", "--set", "model.d_model=32",
                "--set", "model.n_layers=1", "--set", "model.head_hidden=32",
                "--set", "settings.train.max_plies=40", "--set", "settings.eval.max_plies=40", *GREEDY,
            ]
            run = str(Path(directory) / "run")
            arena("train", CONFIG, "--run-dir", run, *small)
            direct = arena_json("eval", CONFIG, "--player", run, "--seeds", "4", *small)
            self.assertEqual((direct["games"], direct["errors"]), (4, 0))
            self.assertGreater(direct["scalars"]["plies"], 0)
            planned = arena_json(
                "eval", CONFIG, "--player", f"rollout:{run}", "--seeds", "2", "--set", "plan.worlds=1", *small
            )
            self.assertTrue(planned["fair"])
            self.assertEqual((planned["games"], planned["errors"]), (2, 0))

    @unittest.skipUnless(stockfish(), "optional Stockfish: games/chess/tools/fetch-stockfish.sh")
    def test_stockfish_reference_and_move_analysis(self):
        report = arena_json("check", CONFIG, "--games", "4", "--snapshot-tests", "2")
        self.assertTrue(report["ok"], report["failures"])
        result = arena_json(
            "eval", CONFIG, "--player", "random", "--seeds", "4",
            "--set", "settings.eval.reference_random_pct=0", "--set", "settings.eval.analysis_nodes=100",
        )
        self.assertEqual((result["games"], result["errors"]), (4, 0))
        self.assertEqual(result["score"], 0.0)
        self.assertGreater(result["scalars"]["acpl"], 50)  # the random seat's average centipawn loss


if __name__ == "__main__":
    unittest.main()
