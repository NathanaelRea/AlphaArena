"""Exercise the STS2 snapshot without a service, trainer or HTTP listener."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from benchmarks.sts2 import dashboard


class TestDashboard(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.metrics = self.root / "metrics.jsonl"
        self.reader = dashboard.Run(self.root, "trainer")
        self.enterContext(patch.object(dashboard.subprocess, "run")).return_value.stdout = "active\n"

    def append(self, *rows):
        with self.metrics.open("a") as f:
            for row in rows:
                f.write(json.dumps(row) + "\n")

    def test_weighted_ppo_and_throughput(self):
        self.append(
            {"version": 1, "minibatches": 3, **dict.fromkeys(dashboard.WEIGHTED, 1),
             "explained_variance": -1, "fresh_steps": 9, "update_s": 1, "lr": 0.01,
             "discarded_steps": 8, "stale_steps": 4, "skipped": 1, "errors": 0},
            {"version": 2, "minibatches": 1, **dict.fromkeys(dashboard.WEIGHTED, 3),
             "explained_variance": 1, "fresh_steps": 6, "update_s": 4, "lr": 0.02,
             "discarded_steps": 1, "stale_steps": 3, "skipped": 0, "errors": 2},
            {"version": 3, "minibatches": 0, "loss_v": 0, "loss_pi": 0, "skipped": 2},
        )
        result = self.reader.snapshot()
        self.assertEqual(result["bins"], [])
        learning = result["learning"]
        self.assertEqual(learning["updates"], 3)
        for key in dashboard.WEIGHTED:
            self.assertEqual(learning[key], 1.5)
        self.assertEqual(learning["lr"], 0.02)
        self.assertEqual(learning["explained_variance"], 0)
        self.assertEqual(learning["steps_per_s"], 3)
        totals = {"fresh_steps": 15, "discarded_steps": 9, "stale_steps": 7, "skipped": 3, "errors": 2}
        self.assertEqual(learning["totals"], totals)
        for key, count in totals.items():
            self.assertEqual(learning[key], count)

    def test_full_bins_and_distinct_live_windows(self):
        self.append(*(
            {"version": v, "time": v, "games": 1, "games_total": v, "scalars": {"floor": v},
             "by_settings": {'ascension=2,character="SILENT"': {"n": 1, "win_rate": int(v > 101)}},
             "trained_steps_per_s": v, "minibatches": 2, "loss_v": v, "fresh_steps": 2, "errors": 1}
            for v in range(1, 1102)
        ))
        snapshot = self.reader.snapshot()
        bins = snapshot["bins"]
        self.assertEqual(len(bins), 11)
        self.assertEqual([b["decisions"] for b in bins], list(range(200, 2201, 200)))
        self.assertEqual(bins[0]["floor"], 50.5)
        self.assertEqual(bins[0]["n"][2], 100)
        self.assertEqual(bins[1]["rates"][2], 0.99)
        self.assertEqual(bins[-1]["loss_v"], 1050.5)
        self.assertEqual(snapshot["learning"]["loss_v"], 1051.5)
        self.assertEqual(snapshot["learning"]["floor"], 1051.5)
        self.assertEqual(snapshot["learning"]["errors"], 100)
        self.assertEqual(snapshot["learning"]["totals"]["errors"], 1101)
        self.assertEqual(snapshot["current"][2], {"n": 1000, "rate": 1})
        self.assertEqual(snapshot["characters"]["SILENT"], snapshot["current"][2])
        self.assertEqual(snapshot["steps_per_s"], 1091.5)
        self.assertEqual(snapshot["games_per_hour"], 3600)
        self.assertEqual(snapshot["last_update"], 1101)
        self.assertEqual(self.reader.snapshot()["bins"], bins)

    def test_missing_measurements_are_gaps(self):
        self.append(
            None, {}, {"version": 1, "scalars": None, "by_settings": None, "update_s": 50},
            {"version": 2, "minibatches": 2, "loss_pi": None, "entropy": float("inf"),
             "fresh_steps": 50, "lr": False, "explained_variance": float("nan"),
             "by_settings": {"bad": None, "ascension=3": {"n": 1, "win_rate": None}}},
        )
        learning = self.reader.snapshot()["learning"]
        for key in ("steps_per_s", "loss_pi", "entropy", "explained_variance", "lr", "errors"):
            self.assertIsNone(learning[key])
        self.append({"version": 3, "minibatches": 1, "loss_pi": 0.25, "fresh_steps": 7, "update_s": 1})
        snapshot = self.reader.snapshot()
        self.assertEqual(snapshot["learning"]["loss_pi"], 0.25)
        self.assertEqual(snapshot["learning"]["steps_per_s"], 7)
        self.assertEqual(snapshot["learning"]["totals"]["fresh_steps"], 57)
        json.dumps(snapshot, allow_nan=False)

    def test_partial_append_truncate_replace_and_remove(self):
        self.assertTrue(self.reader.snapshot()["empty"])
        self.metrics.write_text('malformed\n{"version": 1')
        self.assertTrue(self.reader.snapshot()["empty"])
        with self.metrics.open("a") as f:
            f.write(', "fresh_steps": 7}\n')
        self.assertEqual(self.reader.snapshot()["learning"]["fresh_steps"], 7)
        self.append(*({"version": v, "fresh_steps": 2} for v in range(2, 101)))
        self.assertEqual(self.reader.snapshot()["bins"][0]["decisions"], 205)
        self.metrics.write_text('{"version": 3}\n')
        self.assertEqual(self.reader.snapshot()["bins"], [])
        self.metrics.write_text('{"version": 4, "lr": 2}\n{"version": 5}\n')
        self.assertEqual(self.reader.snapshot()["learning"]["updates"], 2)
        replacement = self.root / "new"
        replacement.write_text('{"version": 6, "lr": 1}\n{"version": 5}\n')
        replacement.replace(self.metrics)
        self.assertEqual(self.reader.snapshot()["learning"]["lr"], 1)
        self.metrics.unlink()
        self.assertTrue(self.reader.snapshot()["empty"])

    def test_run_metadata_and_optional_studies(self):
        config = self.root / "run.json"
        throttle = self.root / "throttle"
        study = self.root / "diagnostics.json"
        config.write_text('{"config":{"model":{"d_model":256,"n_layers":6}}}')
        throttle.write_text("25\n")
        self.append({"version": 1})
        snapshot = self.reader.snapshot()
        self.assertEqual(snapshot["learning"]["width"], 256)
        self.assertEqual(snapshot["learning"]["throttle"], 25)
        self.assertIsNone(snapshot["diagnostics"])
        config.write_text('{"sessions":[{},{"config":{"model":{"d_model":64,"n_layers":2}}}]}')
        throttle.write_text("off")
        study.write_text('{"seen": [], "transfer": []}')
        snapshot = self.reader.snapshot()
        self.assertEqual(snapshot["learning"]["layers"], 2)
        self.assertIsNone(snapshot["learning"]["throttle"])
        self.assertEqual(snapshot["diagnostics"], {"seen": [], "transfer": []})
        for invalid in ["[]", '{"study":', '{"value":1e999}', "{}" + " " * dashboard.MAX_DIAGNOSTICS_BYTES]:
            study.write_text(invalid)
            self.assertIsNone(self.reader.snapshot()["diagnostics"])
        study.unlink()
        study.symlink_to(config)
        self.assertIsNone(self.reader.snapshot()["diagnostics"])

    def test_partial_parity_history_preserves_coverage(self):
        self.reader.parity_dir = self.root
        self.append({"version": 1})
        (self.root / "history.jsonl").write_text(
            '{"tag":"p001","matched_grid":{"0":{"won":2,"bad":7},"11":{}}}\n'
            '{"tag":"p002","groups":null,"matched_grid":null}\n'
            '{"tag":"p003","time":NaN}\n{"tag":'
        )
        (self.root / "p002").mkdir()
        (self.root / "p002" / "summary.json").write_text("null")
        parity = self.reader.snapshot()["parity"]
        self.assertEqual(parity["coverage"][0]["won"], 2)
        self.assertEqual(parity["latest"]["tag"], "p002")
        self.assertEqual(parity["latest"]["groups"], [])
        self.assertEqual(len(parity["history"]), 2)

    def test_escaped_inline_snapshot_and_restricted_routes(self):
        study = {"label": "</script><script>alert(42)</script>"}
        body = dashboard._page(study)
        self.assertNotIn(study["label"].encode(), body)
        self.assertIn(rb"\u003c/script>\u003cscript>alert(42)\u003c/script>", body)
        self.assertNotIn(b"/*INIT*/null", body)
        with patch.object(dashboard, "ThreadingHTTPServer") as server, patch(
            "sys.argv", ["dashboard.py", str(self.root)]
        ):
            dashboard.main()
        handler = server.call_args.args[1]
        request = Mock(path="/diagnostics.json")
        handler.do_GET(request)
        request.send_error.assert_called_once_with(404)
        request.path = "/data.json?fresh"
        handler.do_GET(request)
        self.assertTrue(json.loads(request.wfile.write.call_args.args[0])["empty"])
