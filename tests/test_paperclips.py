"""Time ranking tests using small synthetic panels and native eval output conventions."""

import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from benchmarks.paperclips import (
    compare_humans,
    html_report,
    main,
    markdown,
    rank,
    refresh_leaders,
    seed_plan,
    snapshot,
)


def panel(player, times, *, wall=1):
    settings = {"difficulty": 1}
    return {
        "player": player,
        "game": "paperclips",
        "seed_split": "test",
        "schema_hash": "v1",
        "games": len(times),
        "errors": 0,
        "settings": settings,
        "wall_s": wall,
        "games_detail": [
            {
                "win": t is not None,
                "seed": seed,
                "error": None,
                "settings": settings,
                # A policy that gives up immediately must still pay the entire deadline.
                "scalars": {"elapsed": t if t is not None else 0, "deadline": 100},
            }
            for seed, t in enumerate(times, 90)
        ],
    }


class TestPaperclips(unittest.TestCase):
    def test_html_embeds_only_safe_summary(self):
        name = "</script><script>bad()</script>"
        data = rank({name: panel("random", [None, 5, 2])}, range(90, 93), "test")
        html = html_report(data, data)
        self.assertNotIn(name, html)
        payload = json.loads(html.split('id="panel">')[1].split("</script>")[0])
        self.assertEqual(payload["ranking"], payload["additional"][0]["ranking"])
        row = payload["ranking"][0]
        self.assertEqual(row["name"], name)
        self.assertEqual(row["best"]["elapsed"], 2)
        self.assertNotIn("games", row)

    def test_rank_cost_and_wall_time(self):
        results = {
            "fast": panel("fast", [1, None, None]),
            "ref": panel("reference", [21, 41, 61], wall=99),
            "none": panel("random", [None, None, None]),
        }
        report = rank(results, range(90, 93), "test")
        a, b, c = report["ranking"]
        self.assertEqual(report["baseline"], "ref")
        self.assertEqual((a["name"], a["mean_capped_s"]), ("ref", 41))
        self.assertEqual((a["median_finish_s"], a["p90_finish_s"]), (41, 61))
        self.assertEqual((b["mean_capped_s"], b["delta_s"]), (67, 26))
        self.assertEqual((b["median_finish_s"], b["finish_rate"]), (1, 1 / 3))
        self.assertIsNone(c["median_finish_s"])
        self.assertIsNone(c["p90_finish_s"])
        self.assertIn("0/3", markdown(report))

    def test_pairs_follow_seed_not_row_order(self):
        results = {"a": panel("a", [10, 20, 30]), "b": panel("b", [5, 15, 25])}
        results["b"]["games_detail"].reverse()
        row = rank(results, range(90, 93), "test")["ranking"][0]
        self.assertEqual(row["delta_ci95_s"], [-5, -5])

    def test_one_seed_and_tie_break(self):
        results = {"a": panel("a", [None]), "b": panel("b", [100])}
        row = rank(results, range(90, 91), "test")["ranking"][0]
        self.assertEqual(row["name"], "b")
        self.assertEqual(row["delta_ci95_s"], [None, None])

    def test_invalid_panels(self):
        for key, value in [
            ("schema_hash", "v2"),
            ("seed_split", "validation"),
            ("game", "other"),
            ("settings", {}),
            ("games", 3),
            ("errors", 1),
            ("games_detail", []),
            ("seed", 91),
            ("seed", 89),
            ("error", "timeout"),
            ("deadline", 99),
            ("elapsed", 101),
            ("elapsed", -1),
            ("elapsed", float("nan")),
        ]:
            with self.subTest(key=key, value=value):
                data = panel("b", [15, 20])
                row = data["games_detail"][0]
                target = (
                    data if key in data else (row if key in row else row["scalars"])
                )
                target[key] = value
                with self.assertRaises(ValueError):
                    rank({"a": panel("a", [1, 2]), "b": data}, range(90, 92), "test")

    def test_seed_bounds(self):
        config = {
            "seeds": {
                "test_count": 4,
                "test_start": 90,
                "eval_count": 2,
                "eval_start": 0,
            }
        }
        self.assertEqual(seed_plan(config, "held-out", None)[0], range(2))
        self.assertEqual(seed_plan(config, "test", 3)[0], range(90, 93))
        for count in [0, -1, 5]:
            with self.assertRaises(ValueError):
                seed_plan(config, "test", count)

    def test_cli_keeps_test_split_and_writes_both_reports(self):
        def fake_eval(cmd, **kwargs):
            self.assertEqual(cmd[cmd.index("--seeds") + 1], "test")
            self.assertIn("seeds.test_count=2", cmd)
            player = cmd[cmd.index("--player") + 1]
            data = panel(player, [1, 2] if player == "runs/foo" else [10, 20])
            data["settings"]["finish"] = "exploration"
            Path(cmd[cmd.index("--json") + 1]).write_text(json.dumps(data))

        with tempfile.TemporaryDirectory() as tmp:
            config = Path(tmp, "game.toml")
            config.write_text("[seeds]\ntest_count=4\ntest_start=90\n")
            md = Path(tmp, "rank.md")
            out = Path(tmp, "rank.json")
            argv = [
                "paperclips.py",
                "--config",
                str(config),
                "--games",
                "2",
                "--player",
                "reference",
                "--player",
                "foo=runs/foo",
                "--out-json",
                str(out),
                "--out-md",
                str(md),
            ]
            with (
                patch("sys.argv", argv),
                patch("subprocess.run", fake_eval),
                patch("builtins.print"),
                patch(
                    "urllib.request.urlopen",
                    side_effect=AssertionError("unexpected network request"),
                ),
            ):
                main()
            result = json.loads(out.read_text())
            self.assertEqual(result["ranking"][0]["name"], "foo")
            self.assertIn("speedrun_com", result)
            self.assertEqual(md.read_text(), markdown(result))


class TestLeaderboard(unittest.TestCase):
    def board(self, igt):
        return {
            "game": "46w334q1",
            "category": "jdz8wx6d",
            "timing": "realtime",
            "weblink": "https://www.speedrun.com/upc",
            "players": {"data": [{"id": "first", "names": {"international": "First"}}]},
            "runs": [
                {
                    "place": i,
                    "run": {
                        "status": {"status": "verified"},
                        "players": [
                            {"rel": "guest", "name": f"Guest {i}"}
                            if i > 1
                            else {"rel": "user", "id": "first"}
                        ],
                        "times": {"realtime_t": i * 20, "ingame_t": time},
                        "weblink": f"https://www.speedrun.com/upc/runs/{i}",
                    },
                }
                for i, time in enumerate(igt, 1)
            ],
        }

    def test_compare_complete_only_and_use_all_listed_igts(self):
        board = self.board([18, None, 20, 14])
        leaders = snapshot(board, "2026-12-01")
        self.assertEqual([r["place"] for r in leaders["podium"]], [1, 2, 3])
        self.assertEqual(leaders["best_igt"]["runner"], "Guest 4")
        report = rank(
            {
                "ppo": panel("ppo", [None, 24, 16]),
                "random": panel("random", [None, None, None]),
            },
            range(90, 93),
            "test",
        )
        report["settings"]["finish"] = "exploration"
        compare_humans(report, leaders)
        best = report["ranking"][0]["fastest"]
        self.assertEqual(best["seed"], 92)
        self.assertEqual(best["delta_vs_goal_s"], 16 - 4500)
        self.assertEqual(report["ranking"][1]["goal_finishes"], 0)
        self.assertEqual(best["delta_vs_leader_igt_s"], -2)
        self.assertEqual(best["delta_vs_best_igt_s"], 2)
        self.assertAlmostEqual(best["ratio_vs_best_igt"], 16 / 14)
        self.assertIsNone(report["ranking"][1]["fastest"])
        output = markdown(report)
        self.assertIn("Guest 4", output)
        self.assertIn("DNF", output)
        self.assertIn("prohibit automation", output)

    def test_missing_igt_is_not_replaced_by_real_time(self):
        leaders = snapshot(self.board([0, None]), "2026-12-01")
        self.assertIsNone(leaders["best_igt"])
        report = rank({"ppo": panel("ppo", [5])}, range(90, 91), "test")
        report["settings"]["finish"] = "exploration"
        compare_humans(report, leaders)
        best = report["ranking"][0]["fastest"]
        self.assertIsNone(best["delta_vs_leader_igt_s"])
        self.assertIsNone(best["ratio_vs_best_igt"])
        self.assertIn("No listed run has recorded IGT", markdown(report))

    def test_no_comparison_for_dismantling(self):
        report = rank({"ppo": panel("ppo", [5])}, range(90, 91), "test")
        report["settings"]["finish"] = "ending"
        compare_humans(report, snapshot(self.board([17]), "2026-12-01"))
        self.assertNotIn("speedrun_com", report)
        self.assertNotIn("Speedrun.com", markdown(report))

    def test_refresh_validates_category_before_replacing_snapshot(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch("benchmarks.paperclips.LEADERS", Path(tmp, "leaders.json")) as dest,
            patch("urllib.request.urlopen") as get,
        ):
            board = self.board([17])
            get.return_value.__enter__.return_value.read.return_value = json.dumps(
                {"data": board}
            )
            refresh_leaders()
            original = dest.read_bytes()
            self.assertEqual(json.loads(original)["podium"][0]["runner"], "First")
            board["category"] = "other"
            get.return_value.__enter__.return_value.read.return_value = json.dumps(
                {"data": board}
            )
            with self.assertRaises(ValueError):
                refresh_leaders()
            self.assertEqual(original, dest.read_bytes())


@unittest.skipUnless(
    Path("target/release/alphaarena").exists()
    and Path("target/release/libaa_paperclips.so").exists(),
    "needs the release simulator and CLI",
)
class TestForestPlayer(unittest.TestCase):
    def test_legal_id_mask_and_schema_validation(self):
        with tempfile.TemporaryDirectory() as tmp:
            model = Path(tmp, "forest.json")
            result = Path(tmp, "result.json")
            cmd = [
                "./alphaarena",
                "eval",
                "configs/paperclips.toml",
                "--seeds",
                "1",
                "--settings",
                "deadline=60",
                "--record-actions",
                "--json",
                str(result),
                "--player",
            ]
            subprocess.run([*cmd, "reference"], capture_output=True, check=True)
            schema_hash = json.loads(result.read_text())["schema_hash"]
            # Control 0 (wait) is absent on the first frame and available
            # thereafter. Feature 50 is its mask bit.
            nodes = [[50, 0.5, 1, 2, 0], [-1, 0, -1, -1, 85], [-1, 0, -1, -1, 0]]
            tree = {
                "format": "aa-tabular-1",
                "schema_hash": schema_hash,
                "trees": [nodes],
            }
            model.write_text(json.dumps(tree))
            run = [*cmd, "forest:" + str(model)]
            subprocess.run(run, capture_output=True, check=True)
            game = json.loads(result.read_text())["games_detail"][0]
            self.assertEqual(game["actions"], [1] + [0] * 12)
            for broken in [
                dict(tree, schema_hash="wrong"),
                dict(tree, trees=[[[50, 0, 0, 0, 0]]]),
            ]:
                model.write_text(json.dumps(broken))
                self.assertNotEqual(
                    subprocess.run(run, check=False, capture_output=True).returncode, 0
                )
