"""Tests for the persistent benchmark league.

Run from the repository root:
    python3 -m unittest discover -s benchmarks/league_history/tests -t .

Unit tests replace the native CLI with a deterministic fake. `TestNative` drives the real
`./alphaarena` binary on a freshly trained toy run and is skipped when the binary is not built.
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import random
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

from benchmarks.league_history import cli, dashboard, stats
from benchmarks.league_history.engine import BenchmarkChanged, Engine
from benchmarks.league_history.history import History
from benchmarks.league_history.manifest import REPO_ROOT, ManifestError, load_manifest, overrides_from_run, scaffold
from benchmarks.league_history.native import Native, NativeError
from benchmarks.league_history.schedule import Checkpoint, discover_run, due, training_cost
from benchmarks.league_history.store import Store, StoreError

SEATS = 3


class FakeNative:
    """Stands in for `subprocess.run`. A checkpoint file holds `version strength`; bots have fixed
    strengths. A player scores 1 on a seed when its strength beats a per-seed threshold, so two
    players are compared on common random numbers, as the real commands do with common seeds."""

    BOTS = {"reference": 0.6, "random": 0.2}

    def __init__(self) -> None:
        self.calls: list[list[str]] = []
        self.schema_hash = "schema-1"

    def strength(self, spec: str) -> float:
        if spec in self.BOTS:
            return self.BOTS[spec]
        return float(Path(spec).read_text().split()[1])

    def version(self, spec: str) -> int:
        return int(Path(spec).read_text().split()[0])

    def score(self, spec: str, seed: int, opponent: str | None) -> float:
        threshold = random.Random(seed * 7919 + sum(map(ord, opponent or ""))).random()
        return 1.0 if self.strength(spec) + (0.15 if opponent == "random" else 0.0) > threshold else 0.0

    @staticmethod
    def option(argv: list[str], name: str, default: str | None = None) -> str | None:
        return argv[argv.index(name) + 1] if name in argv else default

    def write_csv(self, path: Path, spec: str, seeds: list[int], opponent: str | None) -> list[float]:
        scores = [self.score(spec, seed, opponent) for seed in seeds]
        lines = ["seed,settings,seat,players,opponent,win,result,score,steps,error"]
        lines += [f'{seed},"{{}}",{seed % SEATS},{SEATS},"{opponent or ""}",{int(s)},{int(s)},{s},10,""'
                  for seed, s in zip(seeds, scores)]  # fmt: skip
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(lines) + "\n")
        return scores

    def __call__(self, command: list[str], **_kwargs):
        argv = command[1:]
        self.calls.append(argv)
        out = ""
        if argv[0] == "eval":
            spec, opponent = self.option(argv, "--player"), self.option(argv, "--opponent")
            seeds = list(range(int(self.option(argv, "--seeds"))))
            scores = self.write_csv(Path(self.option(argv, "--csv")), spec, seeds, opponent)
            mean = sum(scores) / len(scores)
            model = spec not in self.BOTS
            by_seat = {}
            for seat in range(SEATS):
                part = [s for seed, s in zip(seeds, scores) if seed % SEATS == seat]
                by_seat[f"seat {seat} of {SEATS}"] = {"games": len(part), "score": sum(part) / max(1, len(part))}
            Path(self.option(argv, "--json")).write_text(json.dumps({
                "score": mean, "score_ci95": [mean - 0.1, mean + 0.1], "win_rate": mean, "ci95": [mean - 0.1, mean + 0.1],
                "wins": int(sum(scores)), "games": len(seeds), "errors": 0, "fair_share": 1 / SEATS, "by_seat": by_seat,
                "latency_ms": 1.5 if model else 0.001, "p95_ms": 2.0 if model else 0.002, "parameters": 1000 if model else None,
                "mean_steps": 10.0, "elapsed_s": 0.5, "version": self.version(spec) if model else None,
                "schema_hash": self.schema_hash, "game": "fake_game", "games_detail": [{"big": 1}],
            }))  # fmt: skip
        elif argv[0] == "league":
            first = argv.index("--players") + 1
            specs = argv[first : argv.index("--games")]
            anchor = self.option(argv, "--anchor")
            base = self.strength(anchor) if anchor not in ("auto", "mean") else 0.0
            order = sorted(specs, key=self.strength, reverse=True)
            labels = {spec: spec if spec in self.BOTS else "/".join(Path(spec).parts[-2:]) for spec in specs}
            ratings = [{
                "label": labels[spec], "spec": spec, "rank": rank + 1, "elo": 1000 * (self.strength(spec) - base),
                "se": 20.0, "ci95": [1000 * (self.strength(spec) - base) - 40, 1000 * (self.strength(spec) - base) + 40],
                "games": 30, "score": self.strength(spec), "fair_share": 1 / SEATS, "wins": 1, "draws": 0, "losses": 1,
                "played": True, "by_seat": {f"seat {s} of {SEATS}": {"games": 10, "score": self.strength(spec)} for s in range(SEATS)},
                "exploitability": {"worst_opponent": labels[order[0]], "score": 0.1, "games": 30},
            } for rank, spec in enumerate(order)]  # fmt: skip
            out_dir = Path(self.option(argv, "--out"))
            out_dir.mkdir(parents=True, exist_ok=True)
            (out_dir / "league.json").write_text(json.dumps({
                "ratings": ratings, "players": [{"label": labels[s], "spec": s} for s in specs],
                "pairwise": [{"a": labels[specs[0]], "b": labels[specs[1]], "games": 30, "score": 0.5, "expected": 0.5}],
                "forgetting": [], "anchor": labels.get(anchor, "mean"), "seats": SEATS, "tables": 1, "games": 90,
                "errors": 0, "bootstrap": 5, "elapsed_s": 0.1,
            }))  # fmt: skip
        elif argv[0] == "compare":
            seeds = json.loads(Path(self.option(argv, "--seeds")).read_text())
            out_dir = Path(self.option(argv, "--out"))
            opponent = self.option(argv, "--opponent")
            a = self.write_csv(out_dir / "a.csv", self.option(argv, "--a"), seeds, opponent)
            b = self.write_csv(out_dir / "b.csv", self.option(argv, "--b"), seeds, opponent)
            diff = (sum(a) - sum(b)) / len(seeds)
            verdict = "H1" if diff > 0.05 else "H0" if diff < 0.01 else "undecided"
            (out_dir / "summary.json").write_text(json.dumps({
                "verdict": verdict, "stopped": verdict if verdict != "undecided" else "max_games",
                "result": {"n": len(seeds), "llr": 3.0 if verdict == "H1" else -3.0, "diff": diff, "ci95": [diff - 0.05, diff + 0.05],
                           "score_a": sum(a) / len(a), "score_b": sum(b) / len(b), "delta": 0.03, "bounds": [-2.9, 2.9]},
                "seeds": {"first": seeds[0], "last": seeds[-1], "planned": len(seeds), "played": len(seeds), "split": "custom"},
            }))  # fmt: skip
        elif argv[0] == "checkpoint":
            out = f"{self.version(self.option(argv, '--checkpoint'))}\n"
        else:
            return SimpleNamespace(returncode=2, stdout="", stderr="unknown command")
        return SimpleNamespace(returncode=0, stdout=out, stderr="")


class Sandbox(unittest.TestCase):
    """A temporary root with a config, a run directory and a manifest."""

    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="league-history-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        (self.tmp / "config.toml").write_text("[seeds]\neval_start = 0\ntest_start = 90000\ntest_count = 2400\n")
        self.run_dir = self.tmp / "runs" / "a"
        (self.run_dir / "checkpoints").mkdir(parents=True)
        self.fake = FakeNative()
        self.logs: list[str] = []

    def checkpoint(self, version: int, strength: float, run: Path | None = None, name: str | None = None) -> Path:
        run = run or self.run_dir
        path = run / "checkpoints" / (name or f"v{version:06d}.aa")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"{version} {strength}")
        with (run / "metrics.jsonl").open("a") as handle:
            handle.write(json.dumps({"version": version, "env_steps": 1000 * version, "elapsed_s": 10.0 * version,
                                     "games_total": 5 * version}) + "\n")  # fmt: skip
        return path

    def manifest_text(self, extra: str = "", roster: str = "", promotion: str = "") -> str:
        return f"""schema_version = 1
league_id = "unit"
config = "config.toml"
set = ["model.d_model=32"]
{extra}
[schedule]
every_updates = 2

[evaluation]
games = 60
opponents = ["reference", "random"]

[league]
games = 30
bootstrap = 5
anchor = "reference"
max_players = 6

[promotion]
max_games = 200
batch = 100
{promotion}
[[roster]]
label = "reference"
spec = "reference"

[[roster]]
label = "random"
spec = "random"
{roster}
[[run]]
label = "a"
path = "runs/a"
"""

    def engine(self, text: str | None = None) -> Engine:
        path = self.tmp / "league.toml"
        path.write_text(text if text is not None else self.manifest_text())
        manifest = load_manifest(path, self.tmp)
        binary = self.tmp / "alphaarena"
        binary.write_text("#!/bin/sh\n")
        binary.chmod(0o755)
        native = Native(str(binary), self.tmp, runner=self.fake)
        return Engine(manifest, Store.for_manifest(manifest), native, self.logs.append)


class TestStats(unittest.TestCase):
    def test_intervals(self) -> None:
        self.assertAlmostEqual(stats.t_crit_95(1), 12.7062)
        self.assertAlmostEqual(stats.t_crit_95(1000), stats.Z95)
        self.assertTrue(2.0003 < stats.t_crit_95(50) < 2.0211)
        low, high = stats.wilson_ci(5, 10)
        self.assertTrue(0.2 < low < 0.5 < high < 0.8)
        self.assertEqual(stats.wilson_ci(0, 0), [None, None])
        self.assertEqual(stats.mean_ci([])["mean"], None)
        self.assertEqual(stats.mean_ci([1.0])["ci95"], [None, None])
        out = stats.mean_ci([0.0, 1.0, 0.0, 1.0])
        self.assertAlmostEqual(out["mean"], 0.5)
        self.assertLess(out["ci95"][0], 0.0)

    def test_paired_difference_uses_common_seeds(self) -> None:
        a = {seed: 1.0 for seed in range(10)}
        b = {seed: float(seed % 2) for seed in range(5, 20)}
        out = stats.paired_diff(a, b)
        self.assertEqual(out["n"], 5)
        self.assertAlmostEqual(out["diff"], 0.4)
        self.assertEqual((out["better"], out["worse"]), (2, 0))

    def test_regression_status(self) -> None:
        self.assertEqual(stats.regression_status({"diff": -0.2, "ci95": [-0.3, -0.1]}, 0.05), "regressed")
        self.assertEqual(stats.regression_status({"diff": -0.2, "ci95": [-0.5, 0.1]}, 0.05), "suspect")
        self.assertEqual(stats.regression_status({"diff": -0.02, "ci95": [-0.1, 0.06]}, 0.05), "ok")
        self.assertEqual(stats.regression_status({"diff": 0.3, "ci95": [0.1, 0.5]}, 0.05), "ok")
        self.assertEqual(stats.regression_status({"diff": None, "ci95": [None, None]}, 0.05), "unknown")
        self.assertEqual(stats.regression_status({"diff": 0.0, "ci95": [None, None]}, 0.05), "unknown")


class TestManifest(Sandbox):
    def test_loads_and_fingerprints(self) -> None:
        engine = self.engine()
        m = engine.manifest
        self.assertEqual((m.league_id, m.every_updates, m.eval_games), ("unit", 2, 60))
        self.assertEqual(m.eval_opponents(), ["reference", "random"])
        self.assertEqual(m.primary_opponent(), "reference")
        self.assertEqual(m.promotion_seeds()[0], 60)  # after the scheduled seeds
        self.assertEqual(len(m.promotion_seeds()), 200)
        one = m.fingerprint([])["hash"]
        (self.tmp / "config.toml").write_text("[seeds]\neval_start = 1\n")
        self.assertNotEqual(one, m.fingerprint([])["hash"])

    def test_rejects_bad_manifests(self) -> None:
        cases = {
            "unknown key": self.manifest_text(extra="surprise = 1"),
            "bad anchor": self.manifest_text().replace('anchor = "reference"', 'anchor = "nobody"'),
            "duplicate label": self.manifest_text(roster='[[roster]]\nlabel = "a"\nspec = "random"\n'),
            "test seeds": self.manifest_text().replace("max_games = 200", "max_games = 95000"),
            "bad block_on": self.manifest_text(promotion='block_on = "sometimes"\n'),
            "roster fills league": self.manifest_text().replace("max_players = 6", "max_players = 2"),
            "missing config": self.manifest_text().replace("config.toml", "nope.toml"),
        }
        for name, text in cases.items():
            with self.subTest(name), self.assertRaises(ManifestError):
                self.engine(text)

    def test_shipped_manifests_load(self) -> None:
        shipped = sorted((REPO_ROOT / "benchmarks/league_history/leagues").glob("*.toml"))
        self.assertEqual([p.stem for p in shipped], ["hextrade", "solitaire", "toy_mp"])
        for path in shipped:
            with self.subTest(path.name):
                manifest = load_manifest(path)
                seeds = manifest.seeds()
                self.assertLessEqual(manifest.promotion_seeds()[-1], seeds["eval_start"] + seeds["eval_count"] - 1)
                self.assertEqual(manifest.eval_games % 3 if manifest.opponents else 0, 0)  # equal games per seat

    def test_single_player_has_one_unnamed_opponent(self) -> None:
        engine = self.engine(self.manifest_text().replace('opponents = ["reference", "random"]', "opponents = []"))
        self.assertEqual(engine.manifest.eval_opponents(), [None])
        self.assertIsNone(engine.manifest.primary_opponent())

    def test_scaffold_reads_model_shape_from_run(self) -> None:
        (self.run_dir / "run.json").write_text(json.dumps({"config": {
            "model": {"d_model": 32, "n_layers": 1, "privileged_critic": True}, "history": {"enabled": False}}}))  # fmt: skip
        self.assertEqual(overrides_from_run(self.run_dir),
                         ["model.d_model=32", "model.n_layers=1", "model.privileged_critic=true"])  # fmt: skip
        text = scaffold("demo", "config.toml", ["runs/a"], self.tmp, ["reference"], ["reference"])
        path = self.tmp / "scaffold.toml"
        path.write_text(text)
        manifest = load_manifest(path, self.tmp)
        self.assertEqual(manifest.set, ("model.d_model=32", "model.n_layers=1", "model.privileged_critic=true"))
        self.assertEqual(manifest.runs[0].path, "runs/a")
        other = self.tmp / "runs" / "b"
        other.mkdir()
        (other / "run.json").write_text(json.dumps({"config": {"model": {"d_model": 64}}}))
        with self.assertRaises(ManifestError):
            scaffold("demo", "config.toml", ["runs/a", "runs/b"], self.tmp, [], [])


class TestSchedule(Sandbox):
    def test_due_by_update(self) -> None:
        items = [Checkpoint("a", v, Path("x"), "checkpoints") for v in (0, 1, 2, 3, 4, 5)]
        self.assertEqual([c.version for c in due(items, set(), 2, True)], [0, 2, 4, 5])
        self.assertEqual([c.version for c in due(items, set(), 2, False)], [0, 2, 4])
        self.assertEqual([c.version for c in due(items, {"a@v0", "a@v5"}, 2, True)], [2, 4])
        self.assertEqual([c.version for c in due(items, set(), 1, True, limit=2)], [0, 1])

    def test_discovers_numbered_pool_and_latest(self) -> None:
        engine = self.engine()
        self.checkpoint(2, 0.3)
        numbered = self.checkpoint(4, 0.4)
        (self.run_dir / "pool").mkdir()
        (self.run_dir / "pool" / "v000000.aa").write_text("0 0.1")
        (self.run_dir / "checkpoints" / "notes.txt").write_text("ignored")
        run = engine.manifest.runs[0]
        os.link(numbered, self.run_dir / "checkpoints" / "latest.aa")  # the trainer hard-links latest
        found = discover_run(run, engine.manifest, engine._version_of)
        self.assertEqual([(c.version, c.source) for c in found], [(0, "pool"), (2, "checkpoints"), (4, "checkpoints")])
        (self.run_dir / "checkpoints" / "latest.aa").unlink()
        self.checkpoint(5, 0.5, name="latest.aa")  # newer than any numbered file: version asked from the CLI
        found = discover_run(run, engine.manifest, engine._version_of)
        self.assertEqual((found[-1].version, found[-1].source), (5, "latest"))
        self.assertEqual(self.fake.calls[-1][0], "checkpoint")

    def test_training_cost_with_offsets(self) -> None:
        text = self.manifest_text().replace('path = "runs/a"', 'path = "runs/a"\nsteps_offset = 500\nseconds_offset = 2.5')
        engine = self.engine(text)
        self.checkpoint(4, 0.4)
        run = engine.manifest.runs[0]
        cost = training_cost(run, engine.manifest, 4)
        self.assertEqual((cost["env_steps"], cost["train_seconds"], cost["update"]), (4500, 42.5, 4))
        self.assertEqual(training_cost(run, engine.manifest, 0)["env_steps"], 500)
        self.assertIsNone(training_cost(run, engine.manifest, 9)["env_steps"])


class TestEngine(Sandbox):
    def test_tick_evaluates_rates_and_seeds_champion(self) -> None:
        self.checkpoint(1, 0.25)
        self.checkpoint(2, 0.3)
        self.checkpoint(4, 0.4)
        engine = self.engine()
        result = engine.tick()
        self.assertEqual(result["evaluated"], ["a@v2", "a@v4"])  # v1 is off schedule
        self.assertEqual(result["champion"], "a@v4")  # best scheduled score seeds the champion
        history = engine.history()
        self.assertEqual(sorted(history.roster_evals()), ["roster:random", "roster:reference"])
        event = history.evaluated()["a@v4"]
        self.assertEqual(event["cost"]["env_steps"], 4000)
        self.assertEqual(set(event["evals"]), {"reference", "random"})
        self.assertNotIn("games_detail", event["evals"]["reference"])
        self.assertEqual(event["evals"]["reference"]["latency_ms"], 1.5)
        self.assertTrue((engine.store.dir / event["checkpoint"]["path"]).is_file())
        league = history.latest_league()
        self.assertEqual(league["players"], ["roster:reference", "roster:random", "a@v2", "a@v4"])
        ratings = history.ratings()
        self.assertEqual(ratings["roster:reference"]["elo"], 0.0)  # anchor
        self.assertLess(ratings["a@v2"]["elo"], ratings["a@v4"]["elo"])
        self.assertEqual(league["pairwise"][0]["a"], "roster:reference")  # native labels mapped back to ids
        # Every native call carried the manifest's overrides.
        self.assertTrue(all("model.d_model=32" in call for call in self.fake.calls if call[0] != "checkpoint"))
        # A second pass has nothing to do and plays no games.
        calls = len(self.fake.calls)
        again = engine.tick()
        self.assertEqual((again["evaluated"], again["league"], len(self.fake.calls)), ([], None, calls))

    def test_promotion_uses_held_back_seeds_and_installs_better_checkpoint(self) -> None:
        self.checkpoint(2, 0.3)
        engine = self.engine()
        engine.tick()
        self.checkpoint(4, 0.6)
        result = engine.tick()
        promotion = result["promotion"]
        self.assertEqual((promotion["decision"], promotion["champion_before"]), ("promoted", "a@v2"))
        self.assertEqual(result["champion"], "a@v4")
        self.assertGreater(promotion["paired"]["ci95"][0], 0.0)
        self.assertEqual(set(promotion["by_seat"]), {"0", "1", "2"})
        seeds = json.loads((engine.store.dir / promotion["native"] / "seeds.json").read_text())
        self.assertEqual((seeds[0], len(seeds)), (60, 200))
        compare = next(call for call in self.fake.calls if call[0] == "compare")
        self.assertIn("sprt.max_games=200", compare)
        self.assertEqual(FakeNative.option(compare, "--opponent"), "reference")
        self.assertIn("archive/a/v000004.aa", FakeNative.option(compare, "--a"))

    def test_worse_checkpoint_is_flagged_and_not_promoted(self) -> None:
        self.checkpoint(2, 0.6)
        engine = self.engine()
        engine.tick()
        self.checkpoint(4, 0.2)
        result = engine.tick()
        self.assertEqual(result["regressions"], {"a@v4": "regressed"})
        self.assertEqual(result["promotion"]["decision"], "skipped")
        self.assertEqual(result["champion"], "a@v2")
        self.assertFalse(any(call[0] == "compare" for call in self.fake.calls))
        checks = engine.history().regressions()["a@v4"]["checks"]
        overall = [c for c in checks if c["seat"] is None]
        self.assertEqual({c["opponent"] for c in overall}, {"reference", "random"})
        self.assertTrue(all(c["kind"] == "champion" and c["ci95"][1] < 0 for c in overall))
        self.assertEqual({c["seat"] for c in checks if c["seat"] is not None}, {0, 1, 2})
        # `check` exits 1 on the newest checkpoint of a run; `--force` can still run the paired test.
        with contextlib.redirect_stdout(io.StringIO()) as out:
            code = cli.main(["check", str(self.tmp / "league.toml"), "--root", str(self.tmp)])
        self.assertEqual(code, 1)
        self.assertIn("FAIL a@v4", out.getvalue())
        forced = engine.promote("a@v4", force=True)
        self.assertEqual(forced["decision"], "rejected")
        self.assertEqual(engine.history().champion_id(), "a@v2")

    def test_regression_against_secondary_opponent_blocks_promotion(self) -> None:
        self.checkpoint(2, 0.3)
        engine = self.engine()
        engine.tick()
        self.checkpoint(4, 0.6)
        original = self.fake.score
        # Better against the reference bot, clearly worse against random play.
        self.fake.score = lambda spec, seed, opp: (
            float(seed % 10 == 0) if opp == "random" and "v000004" in spec else original(spec, seed, opp)
        )
        result = engine.tick()
        self.assertEqual(result["promotion"]["decision"], "blocked")
        self.assertIn("random", result["promotion"]["reason"])
        self.assertEqual(result["champion"], "a@v2")
        # A candidate is not retried against the same champion.
        self.assertIsNone(engine.promote("a@v4"))

    def test_equal_checkpoint_is_rejected(self) -> None:
        self.checkpoint(2, 0.4)
        engine = self.engine()
        engine.tick()
        self.checkpoint(4, 0.4)
        result = engine.tick()
        self.assertEqual(result["promotion"]["decision"], "rejected")
        self.assertEqual(result["regressions"], {"a@v4": "ok"})

    def test_benchmark_change_needs_new_epoch_and_archive_survives_run(self) -> None:
        self.checkpoint(2, 0.3)
        self.checkpoint(4, 0.5)
        engine = self.engine()
        engine.tick()
        changed = self.engine(self.manifest_text().replace("games = 60", "games = 90"))
        with self.assertRaises(BenchmarkChanged) as raised:
            changed.tick()
        self.assertIn("eval_games", str(raised.exception))
        shutil.rmtree(self.run_dir)  # history must not depend on the run directory
        result = changed.tick(new_epoch=True)
        self.assertEqual(result["evaluated"], ["a@v2", "a@v4"])
        history = changed.history()
        self.assertEqual((history.epoch, history.epochs), (2, 2))
        self.assertEqual(history.evaluated()["a@v4"]["cost"]["env_steps"], 4000)  # carried over from epoch 1
        self.assertEqual(history.evaluated()["a@v4"]["source"], "archive")
        self.assertEqual(history.champion_id(), "a@v4")  # the champion carries over
        self.assertEqual(len(History(changed.store.events()).of("league")), 1)

    def test_schema_change_is_refused(self) -> None:
        self.checkpoint(2, 0.3)
        engine = self.engine()
        engine.tick()
        self.fake.schema_hash = "schema-2"
        self.checkpoint(4, 0.5)
        with self.assertRaises(BenchmarkChanged):
            engine.tick()

    def test_frozen_roster_checkpoint(self) -> None:
        source = self.tmp / "frozen.aa"
        source.write_text("7 0.45")
        roster = '[[roster]]\nlabel = "old-best"\nspec = "frozen.aa"\n'
        self.checkpoint(2, 0.3)
        engine = self.engine(self.manifest_text(roster=roster))
        engine.tick()
        copy = engine.store.dir / "roster" / "old-best.aa"
        self.assertEqual(copy.read_text(), "7 0.45")
        self.assertIn("roster:old-best", engine.history().ratings())
        # The original may change or vanish: the frozen copy is what plays.
        source.write_text("7 0.99")
        self.checkpoint(4, 0.35)
        engine.tick()
        source.unlink()
        self.assertEqual(engine.ensure_epoch().epoch, 1)
        # Tampering with the frozen copy is detected.
        copy.write_text("7 0.99")
        with self.assertRaises(StoreError):
            engine.tick()
        # A wrong sha256 pin is refused before anything is frozen.
        (self.tmp / "frozen.aa").write_text("7 0.45")
        pinned = self.manifest_text(roster=roster + 'sha256 = "00"\n').replace('"unit"', '"pinned"')
        with self.assertRaises(ManifestError):
            self.engine(pinned).tick()

    def test_reused_run_directory_is_refused(self) -> None:
        path = self.checkpoint(2, 0.3)
        engine = self.engine()
        engine.tick()
        path.write_text("2 0.9")
        with self.assertRaises(StoreError):
            engine.store.archive("a", 2, path)

    def test_league_selection_is_capped_and_keeps_champion_and_newest(self) -> None:
        for version in range(0, 22, 2):
            self.checkpoint(version, 0.2 + 0.01 * version)
        engine = self.engine()
        engine.tick()
        history = engine.history()
        players = history.latest_league()["players"]
        self.assertEqual(len(players), 6)
        self.assertEqual(players[:2], ["roster:reference", "roster:random"])
        self.assertIn("a@v20", players)
        self.assertIn(history.champion_id(), players)
        self.assertIn("a@v0", players)  # the spread reaches back to the start

    def test_max_per_tick_and_lock(self) -> None:
        for version in (2, 4, 6):
            self.checkpoint(version, 0.3)
        engine = self.engine()
        result = engine.tick(limit=1)
        self.assertEqual((result["evaluated"], result["remaining"]), (["a@v2"], 2))
        with engine.store.lock(), self.assertRaises(StoreError):
            engine.tick()

    def test_native_failure_is_reported(self) -> None:
        self.checkpoint(2, 0.3)
        engine = self.engine()
        engine.native.runner = lambda *_a, **_k: SimpleNamespace(returncode=1, stdout="", stderr="alphaarena: boom")
        with self.assertRaises(NativeError) as raised:
            engine.tick()
        self.assertIn("boom", str(raised.exception))
        self.assertEqual(engine.history().evaluated(), {})


class TestDashboard(Sandbox):
    def test_summary_and_pages(self) -> None:
        self.checkpoint(2, 0.3)
        engine = self.engine()
        engine.tick()
        self.checkpoint(4, 0.6)
        engine.tick()
        summary = dashboard.build(engine.manifest, engine.store, pending=0)
        self.assertEqual((summary["game"], summary["champion"]), ("fake_game", "a@v4"))
        by_id = {p["id"]: p for p in summary["players"]}
        self.assertEqual(by_id["a@v4"]["cost"]["train_seconds"], 40.0)
        self.assertTrue(by_id["a@v4"]["champion"])
        self.assertEqual(by_id["a@v4"]["latency_ms"], 1.5)
        self.assertEqual(by_id["roster:reference"]["elo"], 0.0)
        self.assertEqual(by_id["a@v4"]["evals"]["reference"]["eval_ms_per_game"], 500.0 / 60)
        self.assertIn("seat 0 of 3", by_id["a@v4"]["league_by_seat"])
        page = (engine.store.dir / "dashboard.html").read_text()
        for needle in ("<svg", "Strength by environment steps", "Strength by training time", "Strength by inference cost",
                       "Mean score by seat", "Champion promotions", "Regression checks", "a@v4", "promoted"):  # fmt: skip
            self.assertIn(needle, page)
        self.assertNotIn("http://", page)
        self.assertNotIn("https://", page)  # self-contained
        self.assertIn("| 1 |", (engine.store.dir / "summary.md").read_text())
        json.loads((engine.store.dir / "summary.json").read_text())

    def test_chart_handles_empty_and_single_points(self) -> None:
        self.assertIn("No data yet", dashboard.chart("t", [], "x", "y"))
        one = dashboard.chart("t", [{"name": "a", "color": 0, "points": [{"x": 5, "y": 1.0, "lo": None, "hi": None}]}], "x", "y")
        self.assertIn("<circle", one)
        self.assertNotIn("nan", one.lower())
        self.assertEqual(dashboard.ticks(0, 0)[0], 0)
        self.assertEqual(dashboard.compact(25000), "25K")
        self.assertEqual(dashboard.compact(1500), "1,500")

    def test_cli_end_to_end(self) -> None:
        self.checkpoint(2, 0.3)
        self.checkpoint(4, 0.6)
        self.engine()  # writes league.toml and the fake binary
        original = subprocess.run
        subprocess.run = self.fake  # the CLI builds its own Native
        self.addCleanup(setattr, subprocess, "run", original)
        base = ["--root", str(self.tmp), "--quiet"]
        manifest = str(self.tmp / "league.toml")
        self.assertEqual(cli.main(["tick", manifest, *base]), 0)
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(cli.main(["status", manifest, "--json", *base]), 0)
        status = json.loads(out.getvalue())
        self.assertEqual((status["champion"], status["pending"]), ("a@v4", []))
        combined = self.tmp / "all.html"
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(cli.main(["dashboard", manifest, "--out", str(combined), *base]), 0)
            self.assertEqual(cli.main(["check", manifest, *base]), 0)
        self.assertIn("fake_game", combined.read_text())
        with contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertEqual(cli.main(["tick", str(self.tmp / "missing.toml"), *base]), 2)
        self.assertIn("cannot read manifest", err.getvalue())


@unittest.skipUnless((REPO_ROOT / "target/release/alphaarena").is_file(), "native binary not built")
class TestNative(unittest.TestCase):
    """The real CLI on a small toy_market run trained here: no fakes."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.tmp = Path(tempfile.mkdtemp(prefix="league-history-native-"))
        cls.addClassCleanup(shutil.rmtree, cls.tmp, True)
        cls.sets = ["model.d_model=16", "model.n_layers=1", "model.n_heads=2", "model.head_hidden=32"]
        argv = [str(REPO_ROOT / "alphaarena"), "train", "configs/toy_mp.toml", "--run-dir", str(cls.tmp / "run"),
                "--set", "train.total_updates=4", "--set", "train.checkpoint_every=2", "--set", "train.steps_per_update=256",
                "--set", "train.n_actors=1", "--set", "train.envs_per_actor=4", "--set", "train.device=cpu",
                "--set", "eval.background=false"]  # fmt: skip
        for item in cls.sets:
            argv += ["--set", item]
        done = subprocess.run(argv, cwd=REPO_ROOT, capture_output=True, text=True, timeout=600)
        if done.returncode != 0:
            raise unittest.SkipTest(f"could not train a toy run: {done.stderr[-300:]}")
        cls.manifest = cls.tmp / "league.toml"
        cls.manifest.write_text(f"""schema_version = 1
league_id = "toy-mp-native"
config = "configs/toy_mp.toml"
set = {json.dumps(cls.sets)}

[schedule]
every_updates = 2

[evaluation]
games = 12
opponents = ["reference"]

[league]
games = 6
bootstrap = 10
anchor = "reference"
max_players = 5

[promotion]
max_games = 24
batch = 12

[[roster]]
label = "reference"
spec = "reference"

[[roster]]
label = "random"
spec = "random"

[[run]]
label = "toy"
path = "{cls.tmp / "run"}"
""")

    def test_real_tick_and_dashboard(self) -> None:
        store_root = str(self.tmp / "store")
        code = cli.main(["tick", str(self.manifest), "--store", store_root, "--quiet", "--timeout", "600"])
        self.assertEqual(code, 0)
        manifest = load_manifest(self.manifest)
        store = Store.for_manifest(manifest, store_root)
        history = History(store.events())
        evaluated = history.evaluated()
        self.assertGreaterEqual(len(evaluated), 2)
        self.assertIn("toy@v4", evaluated)
        event = evaluated["toy@v4"]
        data = event["evals"]["reference"]
        self.assertEqual(data["games"], 12)
        self.assertEqual(len(data["by_seat"]), 3)
        self.assertGreater(data["latency_ms"], 0.0)
        self.assertGreater(data["parameters"], 0)
        self.assertGreater(event["cost"]["env_steps"], 0)
        self.assertGreater(event["cost"]["train_seconds"], 0.0)
        ratings = history.ratings()
        self.assertEqual(ratings["roster:reference"]["elo"], 0.0)
        self.assertEqual(set(ratings), {"roster:reference", "roster:random", *evaluated})
        self.assertEqual(len(ratings["toy@v4"]["by_seat"]), 3)
        self.assertEqual(len(ratings["toy@v4"]["ci95"]), 2)
        self.assertIn(history.champion_id(), evaluated)
        # Promote the other checkpoint explicitly: a real sequential test on held-back seeds.
        other = next(p for p in sorted(evaluated) if p != history.champion_id())
        with contextlib.redirect_stdout(io.StringIO()):
            code = cli.main(["promote", str(self.manifest), "--store", store_root, "--candidate", other, "--force",
                             "--quiet", "--timeout", "600"])  # fmt: skip
        self.assertEqual(code, 0)
        promotion = History(store.events()).of("promotion")[-1]
        self.assertIn(promotion["decision"], ("promoted", "rejected", "undecided", "blocked"))
        self.assertEqual(promotion["seeds"]["first"], 12)
        self.assertEqual(promotion["seeds"]["split"], "custom")
        self.assertGreaterEqual(promotion["paired"]["n"], 12)
        page = (store.dir / "dashboard.html").read_text()
        self.assertIn("toy_market", page)
        self.assertIn("toy@v4", page)
        # Nothing new: the next pass plays no games.
        before = len(store.events())
        self.assertEqual(cli.main(["tick", str(self.manifest), "--store", store_root, "--quiet"]), 0)
        self.assertEqual(len(store.events()), before)


if __name__ == "__main__":
    unittest.main()
