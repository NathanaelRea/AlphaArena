"""The `alphaarena` command dispatcher and the schema / serve / bench commands it runs."""
import json
import subprocess
import sys
from pathlib import Path

import pytest

from alphaarena import cli

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
TOY_MP = str(ROOT / "configs" / "toy_mp.toml")


def test_every_command_is_registered():
    want = {"schema", "check", "serve", "bench", "check-gpu", "train", "actor", "eval", "compare", "sweep", "league",
            "plateau", "report", "trial"}
    assert set(cli.COMMANDS) == want
    assert cli.COMMANDS["actor"][:2] == ("alphaarena.train.bridge", "actor_main")
    assert cli.COMMANDS["schema"][:2] == ("alphaarena.sim.check", "schema_main")


def test_usage_and_unknown_command(capsys):
    assert cli.main(["--help"]) == 0
    assert "check-gpu" in capsys.readouterr().out
    assert cli.main([]) == 2
    assert cli.main(["frobnicate"]) == 2
    assert "unknown command" in capsys.readouterr().err


def test_missing_module_is_not_implemented_yet(capsys):
    assert cli.run_command("later", "alphaarena.no_such_package.mod", "main", []) == 2
    assert "not implemented yet" in capsys.readouterr().err
    assert cli.run_command("later", "alphaarena.cli", "no_such_function", []) == 2
    assert "not implemented yet" in capsys.readouterr().err


def test_missing_dependency_inside_a_module_still_raises(tmp_path, monkeypatch):
    (tmp_path / "aa_cli_broken_mod.py").write_text("import aa_definitely_missing_dependency\n")
    monkeypatch.syspath_prepend(str(tmp_path))
    with pytest.raises(ModuleNotFoundError):
        cli.run_command("x", "aa_cli_broken_mod", "main", [])


def test_overrides_parse_json_or_string():
    assert cli.parse_overrides(["train.lr=1e-4", "simulator.frames=json", "settings.train.difficulty=[0, 1]",
                                "hints.lookahead.enabled=true"]) == {
        "train.lr": 1e-4, "simulator.frames": "json", "settings.train.difficulty": [0, 1],
        "hints.lookahead.enabled": True}
    with pytest.raises(SystemExit):
        cli.parse_overrides(["novalue"])


def test_schema_command(capsys, tmp_path):
    assert cli.main(["schema", TOY]) == 0
    out = capsys.readouterr().out
    assert "toy_duel" in out and "hash" in out and "protects (ref->enemy)" in out and "privileged" in out
    assert cli.main(["schema", TOY, "--json", "-"]) == 0
    info = json.loads(capsys.readouterr().out)
    assert info["game"] == "toy_duel" and len(info["hash"]) == 64
    raw = tmp_path / "schema.json"
    assert cli.main(["schema", TOY, "--raw", str(raw)]) == 0
    assert json.loads(raw.read_text())["game"] == "toy_duel"


def test_schema_command_multiplayer(capsys):
    assert cli.main(["schema", TOY_MP]) == 0
    out = capsys.readouterr().out
    assert "toy_market" in out and "players: 2 to 4 (setting `players`)" in out and "amber (float, privileged)" in out
    assert cli.main(["schema", TOY_MP, "--json", "-"]) == 0
    assert json.loads(capsys.readouterr().out)["players"] == {"min": 2, "max": 4}


def test_schema_command_reports_bad_simulator(capsys):
    assert cli.main(["schema", TOY, "--set", "simulator.module=alphaarena.no_such_sim"]) == 1
    assert "cannot import" in capsys.readouterr().err


@pytest.mark.parametrize("path", [TOY, TOY_MP])
def test_bench_command(capsys, path):
    assert cli.main(["bench", path, "--envs", "4", "--seconds", "0.2"]) == 0
    r = json.loads(capsys.readouterr().out)
    assert r["envs"] == 4 and r["steps_per_second"] > 0


def test_python_dash_m_and_check_alias():
    r = subprocess.run([sys.executable, "-m", "alphaarena", "check-determinism", TOY, "--games", "10"],
                       capture_output=True, text=True, timeout=120)
    assert r.returncode == 0, r.stderr
    assert json.loads(r.stdout)["ok"]
    r = subprocess.run([sys.executable, "-m", "alphaarena", "serve", TOY], capture_output=True, text=True, timeout=60)
    assert r.returncode == 2 and "--socket" in r.stderr                    # needs --socket or --stdio
