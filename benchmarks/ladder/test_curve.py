import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch
from xml.etree import ElementTree

from benchmarks.ladder.__main__ import main
from benchmarks.ladder.curve import archive


class CurveTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.run_dir = Path(directory.name)
        self.folder = self.run_dir / "checkpoints"
        self.folder.mkdir()
        (self.folder / "latest.aa").touch()
        for v in (100, 5, 20):
            self.write_checkpoint(v, v * 1.25)

    def write_checkpoint(self, version, seconds):
        meta = {
            "version": version,
            "counters": {"seconds": seconds, "env_steps": 100 * version},
        }
        if seconds is None:
            meta["counters"] = {}
        with (self.folder / f"v{version}.aa").open("wb") as stream:
            for field in (
                b"AlphaArena Mojo 1",
                b"shape",
                b"schema",
                json.dumps(meta).encode(),
            ):
                stream.write(len(field).to_bytes(8, "little") + field)

    def test_initial_snapshot(self):
        self.write_checkpoint(0, None)
        first = archive(self.run_dir, 2)[0]
        self.assertEqual(
            (first["version"], first["env_steps"], first["elapsed_s"]), (0, 0, 0)
        )
        self.write_checkpoint(5, None)
        with self.assertRaisesRegex(ValueError, "counters"):
            archive(self.run_dir, None)

    def test_archive(self):
        self.assertEqual(
            [p["version"] for p in archive(self.run_dir, None)], [5, 20, 100]
        )
        self.assertEqual([p["version"] for p in archive(self.run_dir, 2)], [5, 100])
        self.write_checkpoint(20, 0)
        with self.assertRaisesRegex(ValueError, "decreased"):
            archive(self.run_dir, None)

    def test_eval(self):
        def fake_eval(cmd, *, check):
            self.assertTrue(check)
            self.assertEqual(cmd[cmd.index("--seeds") + 1], "2")
            player = cmd[cmd.index("--player") + 1]
            version = None if player == "reference" else int(Path(player).stem[1:])
            rows = [
                {
                    "seed": s,
                    "seat": 0,
                    "score": int(version == 100),
                    "scores": [int(version == 100)],
                    "win": version == 100,
                    "result": int(version == 100),
                    "players": 1,
                    "opponent": "",
                    "settings": {},
                    "error": None,
                }
                for s in range(2)
            ]
            Path(cmd[cmd.index("--json") + 1]).write_text(
                json.dumps(
                    {
                        "schema_hash": "same",
                        "games_detail": rows,
                        "version": version,
                        "games": 2,
                        "errors": 0,
                        "wins": 2 * int(version == 100),
                        "win_rate": int(version == 100),
                        "score": int(version == 100),
                    }
                )
            )

        out = self.run_dir / "output"
        args = [
            "ladder",
            "deckbuilder",
            "--player",
            str(self.run_dir),
            "--out",
            str(out),
            "--level",
            "a0",
            "--games",
            "2",
            "--curve",
            "--points",
            "2",
        ]
        with (
            patch.object(sys, "argv", args),
            patch("subprocess.run", side_effect=fake_eval) as native,
            redirect_stdout(io.StringIO()),
        ):
            main()
        self.assertEqual(native.call_count, 3)
        report = json.loads((out / "report.json").read_text())
        self.assertEqual(report["curve"][0]["elapsed_s"], 6.25)
        self.assertEqual(report["curve"][1]["env_steps"], 10000)
        self.assertEqual(report["levels"][0]["score"]["diff"], 1)
        self.assertIn("2/2 wins", (out / "report.md").read_text())
        self.assertIn("curve.svg", (out / "report.md").read_text())
        ElementTree.parse(out / "curve.svg")
