"""`alphaarena sweep` (eval/sweep.py): the space (lists, ranges, integer keys, shaping weights by index), grid and
random points, the TOML writer, and a tiny sweep on the toy (trials trained and scored in child processes,
ranked, the winning config written and loadable)."""
import csv
import json
import tomllib
from pathlib import Path

import pytest

from alphaarena import cli
from alphaarena.config import ConfigError, load
from alphaarena.eval.sweep import dump_toml, parse_space, points, winning_toml

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
DECK = str(ROOT / "configs" / "deckbuilder.toml")


def test_space_and_points():
    space = {"train.lr": {"log_uniform": [1e-4, 1e-2]}, "train.gamma": {"uniform": [0.9, 0.99]},
             "train.steps_per_update": {"uniform": [1000, 3000]}, "train.entropy_coef": [0.0, 0.01]}
    cfg = load(TOY, {"sweep.space": space})
    sp = parse_space(cfg)
    assert sp["train.lr"] == ("log_uniform", 1e-4, 1e-2) and sp["train.entropy_coef"] == ("list", [0.0, 0.01])
    pts = points(cfg, sp, "random", 20)
    assert pts == points(cfg, sp, "random", 20)                      # seeded by train.seed
    assert pts != points(load(TOY, {"sweep.space": space, "train.seed": 1}), sp, "random", 20)
    for p in pts:
        assert 1e-4 <= p["train.lr"] <= 1e-2 and 0.9 <= p["train.gamma"] <= 0.99
        assert isinstance(p["train.steps_per_update"], int) and 1000 <= p["train.steps_per_update"] <= 3000
        assert p["train.entropy_coef"] in (0.0, 0.01)
        assert p["train.lr"] == float(f"{p['train.lr']:.3g}")      # 3 significant digits
    lrs = sorted(p["train.lr"] for p in pts)
    assert lrs[0] < 1e-3 < lrs[-1]                                   # log-uniform covers the decades
    with pytest.raises(ConfigError, match="grid"):
        points(cfg, sp, "grid", 0)
    grid = load(TOY, {"sweep.space": {"train.gamma": [0.9, 0.99], "train.entropy_coef": [0.0, 0.01, 0.1]}})
    g = points(grid, parse_space(grid), "grid", 0)
    assert len(g) == 6 and {(p["train.gamma"], p["train.entropy_coef"]) for p in g} == {
        (a, b) for a in (0.9, 0.99) for b in (0.0, 0.01, 0.1)}


def test_space_errors_and_shaping_weights():
    for bad in ({"train.no_such_key": [1]}, {"train.lr": []}, {"train.lr": {"log_uniform": [0, 1]}},
                {"train.lr": {"uniform": [2, 1]}}, {"train.lr": 3e-4}, {"reward.shaping.0.weight": [0.1]}):
        with pytest.raises(ConfigError):
            parse_space(load(TOY, {"sweep.space": bad}))
    with pytest.raises(ConfigError, match="empty"):
        parse_space(load(TOY, {"sweep.space": {}}))
    # the deckbuilder sweeps its two shaping weights by index (`--set reward.shaping.1.weight=...` works too)
    deck = load(DECK)
    assert "reward.shaping.1.weight" in parse_space(deck)
    c = deck.with_overrides({"reward.shaping.1.weight": 0.01, "reward.shaping.0.weight": 0.1})
    assert [s.weight for s in c.reward.shaping] == [0.1, 0.01] and c.reward.shaping[1].field == "player.hp"
    with pytest.raises(ConfigError):
        deck.with_overrides({"reward.shaping.2.weight": 0.1})
    with pytest.raises(ConfigError):
        deck.with_overrides({"reward.shaping.0.nope": 0.1})


def test_toml_writer_round_trips_the_shipped_configs(tmp_path):
    for p in (ROOT / "configs").glob("*.toml"):
        data = tomllib.loads(p.read_text())
        assert tomllib.loads(dump_toml(data)) == data, p.name
    # the winning config: the file's own keys, the overrides and the point, comments dropped
    cfg = load(DECK)
    text = winning_toml(cfg, {"train.n_actors": 2, "sweep.trials": 3}, {"train.lr": 5e-4, "reward.shaping.0.weight": 0.1},
                        "header line")
    assert text.startswith("# header line\n")
    (tmp_path / "w.toml").write_text(text)
    w = load(tmp_path / "w.toml")
    assert w.train.lr == 5e-4 and w.train.n_actors == 2 and w.reward.shaping[0].weight == 0.1
    assert w.sweep.trials == cfg.sweep.trials                       # the sweep's own settings are not the winner's
    assert w.to_dict() | {"train": None, "reward": None} == cfg.to_dict() | {"train": None, "reward": None}


def test_tiny_sweep_on_the_toy(tmp_path):
    """Two grid points of the entropy bonus, two small updates each, scored on 60 held-out seeds."""
    out = tmp_path / "sweep"
    sets = ["train.n_actors=1", "train.envs_per_actor=16", "train.steps_per_update=512", "train.minibatch=256",
            "sweep.updates=2", "sweep.eval_games=60", 'sweep.space={"train.entropy_coef": [0.0, 0.05]}']
    rc = cli.main(["sweep", TOY, "--mode", "grid", "--out", str(out), *[x for s in sets for x in ("--set", s)]])
    assert rc == 0
    res = json.loads((out / "sweep.json").read_text())
    assert res["mode"] == "grid" and res["complete"] and len(res["trials"]) == 2
    assert [t["params"] for t in res["trials"]] == [{"train.entropy_coef": 0.0}, {"train.entropy_coef": 0.05}]
    for t in res["trials"]:
        assert t["status"] == "ok" and t["version"] == 2 and t["games"] == 60 and t["stop_reason"] == "total_updates"
        d = Path(t["run_dir"])
        assert (d / "checkpoints" / "latest.pt").exists() and not (d / "eval.jsonl").exists()   # no background eval
        assert len(list(csv.DictReader(open(d / "eval.csv")))) == 60
        assert json.loads((d / "eval.json").read_text())["score"] == t["score"]
        run = json.loads((d / "run.json").read_text())
        assert run["config"]["train"]["total_updates"] == 2 and run["config"]["train"]["n_actors"] == 1
        assert run["config"]["train"]["entropy_coef"] == t["params"]["train.entropy_coef"]
    rows = list(csv.DictReader(open(out / "results.csv")))
    assert [r["rank"] for r in rows] == ["1", "2"]
    assert float(rows[0]["score"]) >= float(rows[1]["score"]) and "train.entropy_coef" in rows[0]
    best = res["trials"][res["ranking"][0]]
    assert res["best"]["trial"] == best["trial"] == int(rows[0]["trial"])
    w = load(out / "best.toml")
    assert w.train.entropy_coef == best["params"]["train.entropy_coef"] and w.train.n_actors == 1
    assert w.train.total_updates == 0 and w.eval.background                # the trial length is not kept
    assert w.sweep.space == load(TOY).sweep.space


def test_sweep_needs_a_trial_length(tmp_path, capsys):
    rc = cli.main(["sweep", TOY, "--out", str(tmp_path), "--set", "sweep.updates=0"])
    assert rc == 1 and "updates or time_limit_minutes" in capsys.readouterr().err
