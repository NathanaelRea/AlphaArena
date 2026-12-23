import copy
import subprocess
import tempfile
import unittest
from pathlib import Path

from games.commitment.audit import ROLES
from optimizer.runner import BINARY
from optimizer.store import read, write

from . import draw, evaluate, plan, summary
from .mist import intervene, oracle
from .replicas import analyze


class MixtureTests(unittest.TestCase):
    def test_draw_schedule(self):
        self.assertEqual(
            [draw(835, i, 7) for i in range(10)], [2, 1, 1, 3, 0, 6, 4, 5, 6, 2]
        )
        self.assertEqual(draw(10, 1, 1), 0)
        for args in [(-1, 2, 3), (1, -1, 3), (1, 0, 0)]:
            with self.assertRaises(ValueError):
                draw(*args)

    def test_best_response_sees_distribution(self):
        optimal = oracle({role: [1 / 7, 2 / 7, 4 / 7] for role in ROLES})
        self.assertAlmostEqual(optimal["expectation"], 0.5)
        naive = oracle({"inspector": [0.1, 0.6, 0.3], "courier": [0.2, 0.6, 0.2]})
        self.assertEqual(naive["lane_against_seat"], [2, 1])
        self.assertAlmostEqual(naive["expectation"], (0.075 + 0.7) / 2)

    def test_enforce_paired_rows(self):
        spec = {
            "start": 0,
            "games": 4,
            "game": "example",
            "pool": [{}, {}],
            "assignments": [0, 1, 1, 0],
        }
        rows = [
            {
                "seed": s,
                "settings": {},
                "seat": s % 2,
                "players": 2,
                "opponent": "reference",
                "score": 0,
                "steps": 1,
                "win": False,
            }
            for s in range(4)
        ]
        result = summary(spec, rows, rows)
        self.assertEqual(result["usage"], [2, 2])
        self.assertEqual(result["comparison"]["decision"], "inconclusive")
        for i, key, value in [
            (1, "steps", 2),
            (3, "seed", 5),
            (0, "settings", {"bot": 1}),
            (0, "opponent", "random"),
        ]:
            other = copy.deepcopy(rows)
            other[i][key] = value
            with self.assertRaises(ValueError):
                summary(spec, rows, other)

    @unittest.skipUnless(
        BINARY.exists() and Path("target/release/libaa_commitment.so").exists(),
        "build engine and simulator first",
    )
    def test_native_reproduction(self):
        config = Path("configs/commitment.toml")
        with tempfile.TemporaryDirectory() as tmp:
            run = Path(tmp) / "train"
            out = Path(tmp) / "out"
            subprocess.run(
                [
                    str(BINARY),
                    "train",
                    str(config),
                    "--run-dir",
                    str(run),
                    "--set",
                    "train.total_updates=4",
                    "--set",
                    "train.checkpoint_every=2",
                ],
                check=True,
                stdout=subprocess.DEVNULL,
            )

            def make(start):
                return plan(config, run, start, 32, 45, 0, "reference")

            with self.assertRaises(ValueError):
                make(89990)
            spec = make(400)
            self.assertEqual(make(500)["assignments"], spec["assignments"])
            result, base, mixed = evaluate(spec, out)
            self.assertEqual(len(intervene(mixed, [0, 1])), 32)
            self.assertEqual(evaluate(spec, out, True), (result, base, mixed))
            with self.assertRaises(ValueError):
                analyze([out, out], 1)
            with self.assertRaises(ValueError):
                evaluate(make(500), out, True)
            data = read(out / "member-0.json")
            data["games_detail"][0]["actions"][0] = 99
            write(out / "member-0.json", data)
            with self.assertRaisesRegex(ValueError, "reproduction mismatch"):
                evaluate(spec, out, True)
