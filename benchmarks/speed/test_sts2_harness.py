"""Unit and regression tests for benchmarks/speed/sts2_harness.py."""

from __future__ import annotations

import importlib.util
import struct
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

if __package__:
    from . import sts2_resources as resources
    from .sts2_harness import (
        DEFAULT_QUIET_DIR,
        QualityThresholds,
        VariantSpec,
        analyze_metrics_rows,
        analyze_run_dir,
        build_variant_command,
        compute_deltas,
        execute_variant,
        parse_checkpoint_params,
        render_markdown_report,
        validate_quiet_logs,
    )
else:
    import sts2_resources as resources  # type: ignore[no-redef]
    from sts2_harness import (  # type: ignore[no-redef]
        DEFAULT_QUIET_DIR,
        QualityThresholds,
        VariantSpec,
        analyze_metrics_rows,
        analyze_run_dir,
        build_variant_command,
        compute_deltas,
        execute_variant,
        parse_checkpoint_params,
        render_markdown_report,
        validate_quiet_logs,
    )


def _sample_row(
    version: int,
    *,
    steps: int = 2000,
    fresh_steps: int | None = None,
    update_s: float = 4.0,
    t_collect: float = 2.0,
    t_ppo: float = 1.9,
    t_publish: float = 0.05,
    sim: float = 1.2,
    infer: float = 0.7,
    job: float | None = None,
    ppo_grad: float = 1.5,
    ppo_opt: float = 0.35,
    discarded: int = 0,
    stale: int = 0,
    errors: int = 0,
    loss_v: float = 0.1,
    entropy: float = 1.25,
    approx_kl: float = 0.001,
    lag_mean: float = 0.0,
    extra: dict | None = None,
) -> dict:
    fresh = steps if fresh_steps is None else fresh_steps
    row = {
        "version": version,
        "steps": steps,
        "fresh_steps": fresh,
        "policy_steps": steps,
        "env_steps": version * steps,
        "elapsed_s": version * update_s,
        "update_s": update_s,
        "t_collect": t_collect,
        "t_ppo": t_ppo,
        "t_publish": t_publish,
        "actor_timing": {
            "sim": sim,
            "infer": infer,
            "load": 0.05,
            "hints": 0.0,
            "job": (sim + infer + 0.05) if job is None else job,
            "slowest_job": (sim + infer + 0.05) if job is None else job,
        },
        "ppo_timing": {
            "device": True,
            "prepare": 0.0001,
            "gradient": ppo_grad,
            "optimizer": ppo_opt,
            "ema": 0.015,
            "merge": 0.0,
            "imitation": 0.0,
            "forward_thread_s": 0.6,
            "backward_thread_s": 0.85,
            "device_backward_s": 0.6,
            "head_backward_s": 0.07,
            "embed_backward_s": 0.11,
            "loss_s": 0.002,
            "max_device_backward_s": 0.03,
            "device_batches": 20,
            "threads": 4,
        },
        "discarded_steps": discarded,
        "stale_steps": stale,
        "dropped_games": 0,
        "truncated": 0,
        "skipped": 0,
        "bootstrapped": 0,
        "errors": errors,
        "early_stop": False,
        "lag_mean": lag_mean,
        "games": 40,
        "games_total": version * 40,
        "ep_len": 50.0,
        "loss_pi": -0.01,
        "loss_v": loss_v,
        "explained_variance": 0.01 * version,
        "entropy": entropy,
        "approx_kl": approx_kl,
        "clip_frac": 0.002,
        "grad_norm": 1.0 / version,
        "reward_per_traj": -0.9,
        "value_mean": -0.3,
        "return_mean": -0.4,
        "scalars": {"floor": 4.0},
        "minibatches": 4,
        "epochs": 2,
        "lr": 0.00015,
    }
    if extra:
        row.update(extra)
    return row


class Sts2HarnessTests(unittest.TestCase):
    def test_native_trial_uses_fresh_training_defaults(self):
        folder = Path(__file__).parent
        spec = tomllib.loads((folder / "sts2_rust_sustained.toml").read_text())
        (trial,) = spec["variants"]
        config = tomllib.loads((folder.parents[1] / trial["config"]).read_text())
        self.assertEqual(config["simulator"]["kind"], "capi")
        train = config["train"]
        self.assertEqual((train["n_actors"], train["envs_per_actor"]), (4, 8))
        self.assertTrue(train["overlap"])
        self.assertEqual(train["reset_overlap"], 0)
        self.assertEqual(
            {item.split("=")[0] for item in trial["overrides"]},
            {"train.total_updates", "train.time_limit_minutes"},
        )
        self.assertEqual(
            QualityThresholds(**trial.get("thresholds", {})).max_rejected_fraction, 0
        )

    def test_original_sweep_keeps_dotnet_adapter(self):
        folder = Path(__file__).parent
        spec = tomllib.loads((folder / "sts2_sweep.toml").read_text())
        for trial in spec["variants"]:
            config = tomllib.loads((folder.parents[1] / trial["config"]).read_text())
            self.assertEqual(config["simulator"]["kind"], "pipe")
            self.assertIn(
                "{config_dir}/sts2_adapter.py", config["simulator"]["command"]
            )

    def test_resource_meter(self):
        fields = ["S", "82", "90", *(str(n) for n in range(6, 23))]
        line = "123 (unusual) name) " + " ".join(fields)
        self.assertEqual(resources.process_stat(line), ("unusual) name", 90, 22, 29))
        with tempfile.TemporaryDirectory() as tmp:
            pid = Path(tmp)
            (pid / "smaps_rollup").write_text("Rss: 4096 kB\nPss: 2048 kB\n")
            initial = {pid: ("games", 1000, 42)}
            final = {pid: ("games", 1000, 142)}
            start = ([10, 0, 10, 10, 0], {"cpu_some": 0}, {"pswpout": 5})
            end = ([60, 0, 30, 35, 5], {"cpu_some": 500000}, {"pswpout": 5})
            with (
                patch.object(resources, "_find_drm_card", return_value=None),
                patch.object(resources, "workers", side_effect=[initial, final]),
                patch.object(resources, "snapshot", side_effect=[start, end]),
                patch.object(resources, "sensors", return_value=[("gpu_busy_pct", 90)]),
                patch.object(resources.os, "sysconf", return_value=100),
                patch.object(resources.time, "monotonic", side_effect=[0.0, 2.0]),
                patch.object(resources.time, "sleep"),
            ):
                report = resources.measure(123, 2)
            self.assertEqual(report["cpu_busy_pct"], 70)
            self.assertEqual(report["logical_cpus"], {"games": 0.5})
            self.assertEqual(report["pss_mib"], {"games": 2.0})
            self.assertEqual(report["pressure_pct"]["cpu_some"], 25)
            self.assertEqual(report["vm_delta"]["pswpout"], 0)
            self.assertEqual(report["sensors"]["gpu_busy_pct"]["mean"], 90)

    def test_elapsed_rates_and_sequence_length(self):
        rows = [_sample_row(v) for v in range(1, 5)]
        for row in rows:
            row["ppo_timing"]["input_tokens"] = 200_000
            row["ppo_timing"]["trunk_rows"] = 60_000
        rows[-1]["elapsed_s"] = 13
        result = analyze_metrics_rows("timing", rows, warmup_updates=1)
        timing = result["throughput"]
        self.assertAlmostEqual(
            timing["warm_elapsed_decisions_per_s"], 6000 / 9, places=3
        )
        self.assertEqual(timing["middle_decisions_per_s"], 500)
        self.assertEqual(timing["middle_decisions"], 4000)
        self.assertEqual(timing["input_tokens_per_frame"], 50)
        self.assertEqual(timing["trunk_rows_per_frame"], 15)
        short = analyze_metrics_rows("short", rows[:2], warmup_updates=1)
        self.assertIsNone(short["throughput"]["middle_decisions_per_s"])

    def test_incomplete_training(self):
        rows = [_sample_row(1), _sample_row(2)]
        rows[1]["skipped"] = 1
        result = analyze_metrics_rows("skipped", rows)
        self.assertIn("no_skipped_updates", result["quality"]["hard_failures"])
        del rows[1]["update_s"]
        self.assertEqual(analyze_metrics_rows("bad", rows)["status"], "failed")

    @unittest.skipUnless(
        importlib.util.find_spec("numpy"), "requires the research extra"
    )
    def test_checkpoint_moments(self):
        def block(raw):
            return struct.pack("<Q", len(raw)) + raw

        prefix = (
            block(b"AlphaArena Mojo 1")
            + block(b"{}") * 3
            + struct.pack("<QQQ", 7, 1, 1)
            + block(b"param")
            + struct.pack("<Q", 1)
        )
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "test.aa"
            valid = prefix + struct.pack("<4f", 1, 1, 0, 0)
            path.write_bytes(valid)
            self.assertTrue(parse_checkpoint_params(path)["ok"])
            path.write_bytes(valid[:-1])
            self.assertFalse(parse_checkpoint_params(path)["ok"])
            path.write_bytes(valid[:-4] + struct.pack("<f", float("nan")))
            self.assertFalse(parse_checkpoint_params(path)["ok"])

    @unittest.skipUnless(
        importlib.util.find_spec("numpy"), "requires the research extra"
    )
    def test_adapter_privacy_and_counter(self):
        import numpy as np

        from benchmarks.speed.sts2_adapter import pack

        obs = SimpleNamespace(
            done=False,
            header=np.zeros(34, dtype="<i4"),
            tok_ints=np.zeros((2, 5), dtype="<i4"),
            tok_feats=np.zeros((2, 22), dtype="<f4"),
            tok_priv=np.zeros((2, 2), dtype="<f4"),
            cand_ints=np.zeros((1, 5), dtype="<i4"),
            cand_feats=np.zeros((1, 14), dtype="<f4"),
        )
        obs.header[0] = 28
        obs.header[12] = 3
        fresh = pack(obs, 0)
        obs.header[12] += 45
        self.assertEqual(fresh, pack(obs, 45))
        self.assertEqual(obs.header[12], 48)
        self.assertNotEqual(fresh, pack(obs, 44))
        for future_kind in (17, 20):
            obs.tok_ints[1, 0] = future_kind
            with self.assertRaisesRegex(ValueError, "future-content"):
                pack(obs, 45)

    def test_sync_metrics_and_deltas(self):
        rows_base = [
            _sample_row(1, update_s=10.0, loss_v=0.35),
            _sample_row(2, update_s=4.0, loss_v=0.15),
            _sample_row(3, update_s=4.0, loss_v=0.05),
        ]
        rows_fast = [
            _sample_row(1, update_s=8.0, loss_v=0.35),
            _sample_row(
                2,
                update_s=2.0,
                t_collect=1.0,
                t_ppo=0.95,
                sim=0.6,
                infer=0.35,
                ppo_grad=0.75,
                ppo_opt=0.15,
                loss_v=0.14,
            ),
            _sample_row(
                3,
                update_s=2.0,
                t_collect=1.0,
                t_ppo=0.95,
                sim=0.6,
                infer=0.35,
                ppo_grad=0.75,
                ppo_opt=0.15,
                loss_v=0.04,
            ),
        ]
        base = analyze_metrics_rows(
            "base", rows_base, warmup_updates=1, expected_updates=3
        )
        fast = analyze_metrics_rows(
            "fast", rows_fast, warmup_updates=1, expected_updates=3
        )
        self.assertEqual(base["status"], "ok")
        self.assertEqual(fast["status"], "ok")
        self.assertAlmostEqual(
            base["throughput"]["warm_decisions_per_s"], 500.0, places=3
        )
        self.assertAlmostEqual(
            fast["throughput"]["warm_decisions_per_s"], 1000.0, places=3
        )
        self.assertFalse(base["phases"]["overlap"]["detected"])

        cmp = compute_deltas([base, fast], baseline_name="base")
        self.assertEqual(cmp["baseline"], "base")
        self.assertAlmostEqual(
            cmp["deltas"]["fast"]["speedup_vs_baseline"], 2.0, places=3
        )
        md = render_markdown_report([base, fast], cmp)
        self.assertIn("2.00x", md)

    def test_overlapped_async_timing_and_staleness(self):
        # Learner blocks only 0.2s waiting for actor (t_collect=0.2), while actor job took 1.8s
        # in the background during the previous PPO step (t_ppo=1.9s), total update_s=2.15s.
        rows = [
            _sample_row(1, update_s=6.0, loss_v=0.35),
            _sample_row(
                2,
                steps=2000,
                fresh_steps=1900,
                stale=100,
                update_s=2.15,
                t_collect=0.20,
                t_ppo=1.90,
                t_publish=0.05,
                sim=1.1,
                infer=0.65,
                job=1.80,
                lag_mean=1.0,
                loss_v=0.12,
                extra={"t_wait": 0.20, "queue_depth": 1},
            ),
            _sample_row(
                3,
                steps=2000,
                fresh_steps=1950,
                stale=50,
                update_s=2.15,
                t_collect=0.20,
                t_ppo=1.90,
                t_publish=0.05,
                sim=1.1,
                infer=0.65,
                job=1.80,
                lag_mean=1.0,
                loss_v=0.04,
                extra={"t_wait": 0.20, "queue_depth": 2},
            ),
        ]
        # With default zero rejection threshold, stale steps trigger quality_failed.
        strict = analyze_metrics_rows("async_strict", rows)
        self.assertEqual(strict["status"], "quality_failed")
        self.assertIn("rejected_steps_bounded", strict["quality"]["hard_failures"])

        # With async-aware threshold, passes and accurately quantifies hidden overlap time.
        relaxed = analyze_metrics_rows(
            "async_ok",
            rows,
            thresholds=QualityThresholds(max_rejected_fraction=0.05, max_lag_mean=1.5),
        )
        self.assertEqual(relaxed["status"], "ok")
        self.assertEqual(relaxed["throughput"]["warm_trained_decisions"], 3850)
        self.assertEqual(relaxed["rejected"]["stale_steps_warm"], 150)
        self.assertTrue(relaxed["phases"]["overlap"]["detected"])
        self.assertAlmostEqual(
            relaxed["phases"]["overlap"]["actor_hidden_s"], 3.2, places=3
        )
        self.assertAlmostEqual(
            relaxed["phases"]["overlap"]["overlap_total_s"], 3.2, places=3
        )
        self.assertIn("t_wait", relaxed["phases"]["overlap"]["extra_fields"])
        self.assertIn("queue_depth", relaxed["phases"]["overlap"]["extra_fields"])
        report = render_markdown_report([relaxed], {})
        self.assertIn("Slowest actor µs | Collect µs", report)
        # Subtracting overlapping actor and PPO times would produce a negative duration.
        self.assertNotIn("Other µs", report)
        phase_rows = report.split("## 2. Phase Costs")[1].split("## 3.")[0].splitlines()
        columns = [row.count("|") for row in phase_rows if row.startswith("|")]
        self.assertEqual(columns, [16, 16, 16])

    def test_nan_and_corrupt_metrics_handling(self):
        bad_rows = [
            _sample_row(1, loss_v=float("nan")),
            _sample_row(2, loss_v=0.1),
        ]
        rep = analyze_metrics_rows("nan_run", bad_rows)
        self.assertEqual(rep["status"], "quality_failed")
        self.assertIn("all_metrics_finite", rep["quality"]["hard_failures"])

        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "corrupt"
            p.mkdir()
            (p / "metrics.jsonl").write_text("{not json\n")
            rep2 = analyze_run_dir(p)
            self.assertEqual(rep2["status"], "failed")
            self.assertIn("corrupt metrics.jsonl", rep2["failure_reason"])

    def test_execute_variant_failures_and_timeout(self):
        with tempfile.TemporaryDirectory() as td:
            out = Path(td)
            # Non-zero exit
            spec_fail = VariantSpec(
                name="fail_exit",
                command=[
                    sys.executable,
                    "-c",
                    "import sys; print('boom'); sys.exit(2)",
                ],
                nice=None,
                timeout_s=5.0,
            )
            res_fail = execute_variant(
                spec_fail, out, lock_path="", skip_headroom_check=True
            )
            self.assertEqual(res_fail["status"], "failed")
            self.assertEqual(res_fail["returncode"], 2)
            self.assertIn("boom", res_fail["failure_reason"])

            # Timeout with process-group cleanup
            spec_timeout = VariantSpec(
                name="hang_timeout",
                command=[sys.executable, "-c", "import time; time.sleep(10)"],
                nice=None,
                timeout_s=0.5,
            )
            res_to = execute_variant(
                spec_timeout, out, lock_path="", skip_headroom_check=True
            )
            self.assertEqual(res_to["status"], "timeout")
            self.assertEqual(res_to["returncode"], 124)

            # Command formatting check
            spec_bin = VariantSpec(
                name="cfg_var",
                binary="{repo_root}/target/release/alphaarena",
                config="runs/sts2-pilot/timing_plus.toml",
                overrides=["train.envs_per_actor=24", "train.actor_threads=4"],
                nice=10,
            )
            argv = build_variant_command(
                spec_bin, out / "cfg_var", repo_root=Path("/repo")
            )
            self.assertEqual(
                argv[:5],
                ["nice", "-n", "10", "/repo/target/release/alphaarena", "train"],
            )
            self.assertIn("train.actor_threads=4", argv)

    def test_validate_quiet_logs(self):
        if not (DEFAULT_QUIET_DIR / "stats.json").is_file():
            self.skipTest("quiet baseline logs not present")
        payload = validate_quiet_logs(DEFAULT_QUIET_DIR)
        self.assertTrue(payload["stats_json_matched"], payload["mismatches"])
        self.assertGreaterEqual(payload["validated_runs"], 6)
        by_name = {r["name"]: r for r in payload["results"]}
        self.assertIn("combined24", by_name)
        self.assertEqual(by_name["combined24"]["status"], "ok")
        self.assertTrue(by_name["combined24"]["quality"]["passed"])


if __name__ == "__main__":
    unittest.main()
