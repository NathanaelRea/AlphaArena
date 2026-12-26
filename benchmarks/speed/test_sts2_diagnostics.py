"""Offline dashboard probes using tiny, synthetic game and teacher panels."""

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

if importlib.util.find_spec("numpy"):
    from . import sts2_diagnostics as diagnostics


def games(version):
    request = {
        "pairs": 3,
        "verified_prefix": 3,
        "run": "/private/run",
        "library": "sim",
        "schema_hash": "schema",
        "created": 1,
        "settings": {"character": ["DEFECT", "SILENT"], "ascension": [0, 1]},
    }
    rows = []
    # First matching unused validation seeds for these settings and training seeds.
    for i, fresh in enumerate((72001, 72005, 72007)):
        settings = {"character": "DEFECT" if i else "SILENT", "ascension": int(i == 0)}
        for split, seed in (("seen", 100000 + i), ("validation", fresh)):
            floor = 3 + i * 6 + 4 * version + 2 * (split == "seen")
            rows.append(
                {
                    "pair": i,
                    "split": split,
                    "seed": seed,
                    "settings": settings,
                    "win": False,
                    "result": 0,
                    "error": None,
                    "scalars": {"floor": floor},
                }
            )
    if version:
        rows[-1].update(error="cutoff", result=-1, scalars={})
    return {
        "version": version,
        "request": request,
        "games": rows,
        "errors": int(bool(version)),
    }


def probe():
    metrics = diagnostics.METRICS + diagnostics.TEACHER
    for split, start, counts in (
        ("train", 100000, (1, 9)),
        ("validation", 83000, (5, 5)),
    ):
        for chunk, ppo in ((0, 0), (1, 0), (1, 10)):
            seeds = [
                {
                    "seed": start + i,
                    "decisions": n,
                    "character": "SILENT",
                    "ascension": 1,
                    **{m + "_sum": i * n for m in metrics},
                }
                for i, n in enumerate(counts)
            ]
            yield {
                "split": split,
                "start_seed": start,
                "next_seed": start + 2,
                "cursors": [start + 2],
                "teacher_version": 7,
                "completed": 1,
                "decisions": 10,
                "unique_seeds": 2,
                "seeds": seeds,
                "clone_chunks": chunk,
                "ppo_version": ppo,
                "ema": bool(chunk),
                "checkpoint": f"/private/clone-{ppo}" if chunk else "initial",
                **{m: counts[1] / 10 for m in metrics},
            }


@unittest.skipUnless(importlib.util.find_spec("numpy"), "requires the research extra")
class DiagnosticsTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.log = self.root / "teacher.log"
        self.output = self.root / "diagnostics.json"
        for version in (0, 1):
            (self.root / f"v{version:06d}.json").write_text(json.dumps(games(version)))

    def write_probe(self, rows):
        self.log.write_text(
            "wrapper header\n" + "\n".join(map(json.dumps, rows)) + "\n"
        )

    def test_matched_games_and_complete_case_intervals(self):
        panel = diagnostics.seen_panel(self.root)
        self.assertEqual((panel["pairs"], panel["excluded"]), (2, 1))
        first, last = panel["series"]
        self.assertEqual(first["validation"]["floor"], [6, 3, 9])
        self.assertEqual(first["validation"]["win"], [0, 0, 65.762805])
        self.assertEqual(first["gain"], [0, 0, 0])
        self.assertEqual(last["gain"], [4, 4, 4])
        self.assertEqual(last["gap"], [2, 2, 2])

    def test_reject_changed_pair_or_run(self):
        for field, value in (
            ("seed", 100000),
            ("seed", 72005),
            ("pair", 1),
            ("settings", {}),
        ):
            with (
                self.subTest(field=field, value=value),
                self.assertRaisesRegex(ValueError, "pair 0"),
            ):
                data = games(1)
                data["games"][1][field] = value
                (self.root / "v000001.json").write_text(json.dumps(data))
                diagnostics.seen_panel(self.root)
        data = games(1)
        data["request"]["library"] = "another simulator"
        (self.root / "v000001.json").write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "request changed"):
            diagnostics.seen_panel(self.root)

    def test_transfer_weights_decisions_and_resamples_whole_seeds(self):
        self.write_probe(probe())
        panel = diagnostics.transfer_panel(self.log)
        first, clone, ppo = panel["series"]
        self.assertEqual(
            (first["clone_chunks"], clone["clone_chunks"], ppo["ppo_version"]),
            (0, 1, 10),
        )
        self.assertEqual(clone["kl"]["train"], [0.9, 0, 1])
        self.assertEqual(clone["kl"]["validation"], [0.5, 0, 1])
        self.assertEqual(clone["kl"]["gap"], [-0.4, -1, 1])

    def test_reject_changed_transfer_panel(self):
        for field, value in (
            ("seed", 100000),
            ("seed", 83001),
            ("ascension", 2),
            ("kl_sum", 1),
            ("value_mse_sum", float("nan")),
        ):
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                rows = list(probe())
                rows[-1]["seeds"][0][field] = value
                self.write_probe(rows)
                diagnostics.transfer_panel(self.log)
        rows = list(probe())
        rows[-1]["seeds"][0]["teacher_nll_sum"] = 1
        rows[-1]["teacher_nll"] = 0.6  # Consistent aggregate, different teacher.
        self.write_probe(rows)
        with self.assertRaisesRegex(ValueError, "changed seed panel or teacher"):
            diagnostics.transfer_panel(self.log)

    def test_publication_keeps_last_good_file(self):
        argv = [
            "export",
            "--seen",
            "Play",
            str(self.root),
            "--transfer",
            "Clone",
            str(self.log),
            "--output",
            str(self.output),
        ]
        self.write_probe(probe())
        with patch("sys.argv", argv):
            diagnostics.main()
            previous = self.output.read_text()
            self.assertNotIn("/private", previous)
            self.assertNotIn('"seeds"', previous)
            self.assertNotIn('"games"', previous)
            self.write_probe(list(probe())[:-1])
            with patch("sys.stderr"), self.assertRaises(SystemExit):
                diagnostics.main()
            self.assertEqual(self.output.read_text(), previous)
        with (
            patch.object(Path, "replace", side_effect=OSError),
            self.assertRaises(OSError),
        ):
            diagnostics.publish(self.output, {"schema": 2})
        self.assertEqual(self.output.read_text(), previous)
