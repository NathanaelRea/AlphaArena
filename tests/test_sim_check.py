"""`alphaarena check` passes on the toys (single-player and multiplayer) and catches deliberately broken variants;
`alphaarena bench` runs on both."""
import json
from pathlib import Path

import pytest

from alphaarena import config
from alphaarena.sim import make_sim
from alphaarena.sim.bench import run_bench
from alphaarena.sim.check import format_failure, run_check
from alphaarena.sim.check import main as check_main

TOY = Path(__file__).resolve().parents[1] / "configs" / "toy.toml"
TOY_MP = Path(__file__).resolve().parents[1] / "configs" / "toy_mp.toml"


def check_toy(fault=None, envs=8, games=60, path=TOY, settings=None, **over):
    if fault:
        over["simulator.options"] = {"fault": fault}
    cfg = config.load(path, over)
    sim = make_sim(cfg, envs)
    try:
        return run_check(sim, cfg.settings["train"] if settings is None else settings, games=games, seed=3)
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


@pytest.mark.parametrize("players", [2, 3, 4, [2, 3, 4]])
def test_check_passes_on_toy_mp(players):
    s = check_toy(path=TOY_MP, settings={"players": players})
    assert s["ok"], s["failures"]
    rp, ref = s["random_play"], s["reference_bot"]
    seats = players if isinstance(players, list) else [players]
    assert rp["finished"] == 60 and rp["errors"] == 0 and rp["frames_validated"] == rp["steps"]
    assert rp["binary_parity_frames"] == rp["json_parity_frames"] == rp["steps"]
    assert sorted(int(p) for p in rp["mean_scores"]) == seats
    assert s["determinism"]["steps"] == rp["steps"] and s["snapshot"]["tests"] > 0 and s["error_path"] == "ok"
    assert ref["self_play"]["games"] == ref["vs_random"]["games"] == 60
    for p, v in ref["self_play"]["mean_scores"].items():                   # every seat played to the end
        assert len(v) == int(p) and abs(sum(v) - 1) < 1e-3
    for p, v in ref["vs_random"]["score"].items():
        assert v["mean"] > v["fair_share"], ref
    assert s["players"] == {"min": 2, "max": 4}


@pytest.mark.parametrize("fault,phrase,players", [
    ("nondeterministic", "determinism:", [2, 3, 4]),
    ("invalid_frame", "invalid frame:", [2, 3, 4]),
    ("json_mismatch", "JSON frames differ", [2, 3, 4]),
    ("snapshot", "snapshot restored", [2, 3, 4]),
    ("to_play", "is not a seat of this 2-seat game", 2),             # below max_players: only the seat count catches it
    ("to_play", "to_play 4 outside", 4),
    ("final_to_play", "finished game's frame has to_play", [2, 3, 4]),
    ("scores", "not well formed", [2, 3, 4]),
])
def test_check_catches_broken_multiplayer_simulators(fault, phrase, players):
    s = check_toy(fault, path=TOY_MP, settings={"players": players}, games=30)
    assert not s["ok"]
    assert any(phrase in f for f in s["failures"]), s["failures"][:5]
    assert phrase in format_failure(s)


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


def test_bench_runs_on_multiplayer_games():
    sim = make_sim(config.load(TOY_MP), 16)
    try:
        r = run_bench(sim, seconds=0.3, settings_spec={"players": [2, 3, 4]})
    finally:
        sim.close()
    assert r["game"] == "toy_market" and r["env_steps"] > 0 and r["games_finished"] > 0 and r["errors"] == 0


def test_check_cli_on_toy_mp(tmp_path):
    out = tmp_path / "summary.json"
    assert check_main([str(TOY_MP), "--games", "20", "--json", str(out)]) == 0
    summary = json.loads(out.read_text())
    assert summary["ok"] and summary["players"] == {"min": 2, "max": 4}
    assert check_main([str(TOY_MP), "--games", "20", "--set", "simulator.options.fault=scores"]) == 1
