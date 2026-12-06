"""`alphaarena check` passes on the toy and catches deliberately broken variants; `alphaarena bench` runs."""
import json
from pathlib import Path

import pytest

from alphaarena import config
from alphaarena.sim import make_sim
from alphaarena.sim.bench import run_bench
from alphaarena.sim.check import format_failure, run_check
from alphaarena.sim.check import main as check_main

TOY = Path(__file__).resolve().parents[1] / "configs" / "toy.toml"


def check_toy(fault=None, envs=8, games=60, **over):
    if fault:
        over["simulator.options"] = {"fault": fault}
    cfg = config.load(TOY, over)
    sim = make_sim(cfg, envs)
    try:
        return run_check(sim, cfg.settings["train"], games=games, seed=3)
    finally:
        sim.close()


@pytest.mark.parametrize("envs", [1, 8])
def test_check_passes_on_toy(envs):
    s = check_toy(envs=envs)
    assert s["ok"], s["failures"]
    rp = s["random_play"]
    assert rp["finished"] == 60 and rp["errors"] == 0 and rp["frames_validated"] == rp["steps"]
    assert rp["binary_parity_frames"] == rp["json_parity_frames"] == rp["steps"]
    assert s["determinism"]["games"] == 60 and s["determinism"]["steps"] == rp["steps"]
    assert s["snapshot"]["tests"] > 0 and s["snapshot"]["steps"] > 0
    assert s["error_path"] == "ok"
    assert s["reference_bot"]["win_rate"] > rp["win_rate"]


def test_check_json_mode_passes():
    s = check_toy(**{"simulator.frames": "json"})
    assert s["ok"], s["failures"]
    assert s["backend"] == "pyo3+json"


@pytest.mark.parametrize("fault,phrase", [
    ("nondeterministic", "determinism:"),
    ("invalid_frame", "invalid frame:"),
    ("json_mismatch", "JSON frames differ"),
    ("snapshot", "snapshot restored"),
])
def test_check_catches_broken_simulators(fault, phrase):
    s = check_toy(fault)
    assert not s["ok"]
    assert s["n_failures"] >= 1
    assert any(phrase in f for f in s["failures"]), s["failures"][:5]
    text = format_failure(s)
    assert "FAILED" in text and phrase in text


def test_check_skips_missing_capabilities():
    s = check_toy(**{"simulator.options": {"capabilities": ["json_frames"]}})
    assert s["ok"], s["failures"]
    assert s["determinism"].startswith("skipped") and s["snapshot"].startswith("skipped")
    assert "reference_bot" not in s


def test_check_cli_exit_codes(tmp_path, capsys):
    out = tmp_path / "summary.json"
    assert check_main([str(TOY), "--games", "20", "--json", str(out)]) == 0
    summary = json.loads(out.read_text())
    assert summary["ok"] and summary["games"] == 20
    assert json.loads(capsys.readouterr().out)["schema_hash"] == summary["schema_hash"]

    assert check_main([str(TOY), "--games", "20", "--set", "simulator.options.fault=nondeterministic",
                       "--json", str(out)]) == 1
    text = capsys.readouterr().out
    assert "FAILED" in text and "determinism" in text
    assert not json.loads(out.read_text())["ok"]


def test_check_cli_bad_settings(capsys):
    assert check_main([str(TOY), "--games", "5", "--set", "settings.train.difficulty=[5]"]) == 1
    assert "settings.train" in capsys.readouterr().err


def test_bench_reports_throughput_and_overhead():
    sim = make_sim(config.load(TOY), 16)
    try:
        r = run_bench(sim, seconds=0.3, settings_spec={"difficulty": [0, 1, 2]})
    finally:
        sim.close()
    assert r["env_steps"] > 0 and r["steps_per_second"] > 0 and r["games_finished"] > 0
    us = r["us_per_env_step"]
    assert us["simulator"] > 0 and us["framework"] >= 0
    assert us["total"] >= us["simulator"]
    assert r["errors"] == 0
