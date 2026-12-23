"""End-to-end contracts for playtest artifacts, independent of policy strength."""

import copy
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from benchmarks.audit.branches import effects, review
from benchmarks.audit.reproduce import verify
from benchmarks.audit.worlds import worlds
from benchmarks.defects.__main__ import benchmark
from benchmarks.human import game, paired
from benchmarks.transfer.blind import execute, freeze
from benchmarks.trials.native import choose, uncertainty
from optimizer.design import proposals
from optimizer.discovery import SimulatorClient
from optimizer.playtest import classify, stability
from optimizer.runner import BINARY
from optimizer.store import read, write

ROOT = Path("target/release")


class Controls(unittest.TestCase):
    def test_blind_pairs(self):
        result = benchmark(98, 2)
        self.assertEqual(result["pairs"], 16)
        for key in (
            "detected",
            "explanation_accuracy",
            "reproducibility",
            "fix_success",
        ):
            self.assertEqual(result[key], 1)
        self.assertEqual(result["false_positive"], 0)
        self.assertEqual(result["recurrence"], 0)
        for case in result["cases"]:
            for f in case["result"]["findings"]:
                self.assertGreater(f["calls"], 0)
                self.assertEqual(f["site"], case["site"])
                self.assertGreaterEqual(f["seconds"], 0)

    def test_side_effects(self):
        def run(wins):
            return {
                "max_steps": 5,
                "schema_hash": "a",
                "game": "b",
                "games_detail": [
                    {
                        "seed": i,
                        "settings": {},
                        "seat": i % 2,
                        "players": 2,
                        "opponent": "foo",
                        "score": float(win),
                        "win": win,
                        "steps": i + 1,
                        "scalars": {},
                        "error": None,
                    }
                    for i, win in enumerate(wins)
                ],
            }

        a = run([True, False, True])
        b = run([False, True, True])
        self.assertEqual(effects(a, b)["sacrificed"], [0])
        self.assertEqual(effects(a, b)["gained"], [1])
        b["games_detail"][0]["seat"] = 1
        with self.assertRaises(ValueError):
            effects(a, b)

    def test_human_ratings(self):
        self.assertIsNone(paired([])["mean_rating_change"])
        rows = [
            {
                "participant": "p",
                "games": [
                    {"arm": "candidate", "rating": 4},
                    {"arm": "control", "rating": 2},
                ],
            }
        ]
        self.assertEqual(paired(rows)["mean_rating_change"], 2)
        rows.append(
            {
                "participant": "p",
                "games": [
                    {"arm": "control", "rating": 4},
                    {"arm": "candidate", "rating": 2},
                ],
            }
        )
        self.assertEqual(paired(rows)["tied"], 1)
        self.assertEqual(paired(rows)["participants"], 1)

    def test_collapse_with_failed_replica(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            for i, v in enumerate([0.02, None, 0.99]):
                write(
                    path / f"confirm/x/{i}/manifest.json",
                    {
                        "name": "x",
                        "status": "failed" if v is None else "complete",
                        "seeds": {"training": i},
                        "score": v,
                    },
                )
            result = stability(path)
            self.assertTrue(result["x"]["possible_collapse"])
            self.assertAlmostEqual(result["x"]["failure_rate"], 1 / 3)
            self.assertEqual(len(result["x"]["runs"]), 3)
            self.assertEqual(
                classify({}, result, {})[0]["category"], "misleading measurement"
            )

    def test_generates_interactions_excludes_seat_count(self):
        axes = [
            {"name": k, "kind": "int", "min": 0, "max": 8, "default": 1}
            for k in ["a", "b", "players"]
        ]
        candidates = proposals(axes, {"a": 0}, 6)
        self.assertIn({"a": 1, "b": 0}, candidates)
        self.assertTrue(
            all("players" not in p and p.get("a", 1) > 0 for p in candidates)
        )

    def test_hardware_choice_and_uncertainty(self):
        rows = [
            {"parameters": n, "minimum": q, "p95_ms": t, "failure_rate": r}
            for n, q, t, r in (
                (1, 0.2, 1, 0),
                (2, 0.9, 2, 0.5),
                (3, 0.7, 3, 0),
                (4, 0.9, 2, 0),
            )
        ]
        self.assertEqual(choose(rows, 0.5, 3)["parameters"], 3)
        self.assertIsNone(choose(rows, 0.8, 1))
        result = uncertainty([[0, 0], [1, 1]])
        self.assertEqual(result["boards"]["se"], 0)
        self.assertGreater(result["replicas"]["se"], 0)


@unittest.skipUnless(
    BINARY.exists() and (ROOT / "auction-server").is_file(), "uv run aa build"
)
class Playtest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)

    def test_command_and_reproduction(self):
        config = "configs/auction.toml"
        path = self.path
        cmd = [
            "./alphaarena",
            "playtest",
            config,
            "--budget",
            "120s",
            "--out",
            str(path),
            "--games",
            "4",
            "--updates",
            "1",
            "--max-changes",
            "1",
            "--strategies",
            "none",
            "--replicas",
            "2",
        ]
        result = json.loads(subprocess.check_output(cmd))
        self.assertEqual(result["incomplete"], {})
        self.assertTrue(Path(result["checkpoint"]).is_file())
        traces = read(path / "replay/traces.json")
        self.assertEqual(verify(traces, config), 8)
        changed = copy.deepcopy(traces)
        changed["traces"][0]["information"]["actor"] = 7
        with self.assertRaisesRegex(ValueError, "information"):
            verify(changed, config)
        rules = read(path / "rules.json")
        self.assertEqual(len(rules["adaptations"]), 2)
        for seeds in read(path / "experiment.json")["deals"].values():
            self.assertFalse(set(seeds) & set(rules["held_out"]))
        self.assertEqual(len(rules["ordinary"]["before"]["openings"]), 8)
        self.assertEqual(
            json.loads(subprocess.check_output([*cmd, "--resume"])), result
        )
        write(path / "replay/traces.json", changed)
        bad = subprocess.run([*cmd, "--resume"], check=False, capture_output=True)
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn(b"changed inspect evidence", bad.stderr)

    def test_cutoff_diagnosis(self):
        out = self.path
        cmd = [
            "./alphaarena",
            "playtest",
            "configs/auction.toml",
            "--budget",
            "60s",
            "--out",
            str(out),
            "--games",
            "4",
            "--updates",
            "1",
            "--rules",
            "off",
            "--strategies",
            "none",
            "--replicas",
            "2",
            "--set",
            "eval.max_steps=2",
        ]
        result = json.loads(subprocess.check_output(cmd))
        self.assertEqual(result["incomplete"], {})
        report = read(out / "playtest.json")
        self.assertEqual(len(report["inspection"]["audit"]["cutoffs"]), 4)
        self.assertIn(
            "misleading measurement", [r["category"] for r in report["findings"]]
        )

    def test_study_session_uses_named_public_fields(self):
        lines = []
        answers = iter(["bad", "2", "2", "4", "test input"])
        with SimulatorClient(
            [str(BINARY), "serve", "configs/auction.toml", "--stdio"]
        ) as client:
            schema = client.schema()
            client.new(1)
            result = game(
                client,
                schema,
                2,
                {"rounds": 2},
                1,
                8,
                lambda _: next(answers),
                lines.append,
            )
        self.assertEqual(result["rating"], 4)
        self.assertEqual(len(result["actions"]), 4)
        self.assertIn("value=", lines[0])
        self.assertIn("rival_bid=-1", lines[0])
        self.assertNotIn("sealed", lines[0])
        self.assertIn("bid_two", lines[3])

    def test_midgame_reveal(self):
        def row(actions):
            return {"seed": 42, "settings": {"rounds": 2}, "actions": actions}

        data = {"game": "auction", "games_detail": []}
        before = {"left": row([0]), "right": row([2])}
        after = {"left": row([0, 1]), "right": row([2, 1]), "reveal": True}
        result = worlds(data, "configs/auction.toml", BINARY, 3, [before, after])
        self.assertEqual(result["status"], "consistent")
        self.assertEqual(result["midgame_pairs"], 1)
        self.assertEqual(result["matched_draws"], 3)
        self.assertEqual(result["reveals"], 1)
        after["reveal"] = False
        self.assertEqual(
            worlds(data, "configs/auction.toml", BINARY, 1, [after])["status"], "review"
        )

    def test_recorded_cutoff_and_rescue(self):
        evidence = read("benchmarks/audit/fixtures/recall-cutoff.json")
        self.assertEqual(verify(evidence, "configs/deckbuilder.toml"), 2)
        self.assertEqual(evidence["effects"]["gained"], [63187])

    def test_deck_intervention(self):
        out = self.path / "deck"
        subprocess.run(
            [
                "python3",
                "-m",
                "benchmarks.audit.branches",
                "configs/deckbuilder.toml",
                "--games",
                "12",
                "--deck",
                "1",
                "2",
                "--out",
                str(out),
                "--player",
                "random",
            ],
            check=True,
            capture_output=True,
        )
        frozen = read(out / "frozen.json")
        self.assertFalse(set(frozen["development"]) & set(frozen["held_out"]))
        self.assertEqual(
            read(out / "permanent.json")["intervention"],
            {"mode": "permanent", "turn": 10},
        )
        self.assertEqual(read(out / "temporary.json")["intervention"], frozen["plan"])
        changed = read(out / "development-1.json")["games_detail"]
        self.assertTrue(
            any(
                "intervention" in r
                and r["intervention"]["moves"] + r["intervention"]["first_step"]
                < r["steps"]
                for r in changed
            )
        )
        d = read(out / "development.json")
        for value in review(d, "configs/deckbuilder.toml")["decisions"].values():
            for ent in value["information"]["entities"]:
                if ent["name"] == "card":
                    self.assertTrue(all(len(row) == 13 for row in ent["fields"]))

    def test_blind_lock(self):
        path = self.path / "frozen"
        key = freeze(path, ["held", "absent"], 128, 60, 1, 4)
        with self.assertRaises(ValueError):
            execute(path, "bad", {})
        report = execute(path, key, {"held": "configs/auction.toml"})
        self.assertEqual(report["results"]["held"]["status"], "complete")
        self.assertEqual(report["results"]["absent"]["status"], "missing")
        with self.assertRaises(FileExistsError):
            execute(path, key, {})


if __name__ == "__main__":
    unittest.main()
