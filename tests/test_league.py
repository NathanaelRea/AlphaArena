"""`alphaarena league` (eval/league.py): pairwise outcomes, the maximum-likelihood Elo fit and its bootstrap
intervals on synthetic data, tables and seat rotations, run directories as players, and leagues on toy_mp
(checkpoints with the reference bot and random play) and the single-player toy."""
import csv
import json
import math
from collections import Counter
from pathlib import Path

import numpy as np
import pytest
import torch

from alphaarena import cli
from alphaarena.config import load
from alphaarena.eval.league import (ELO, expand_players, fit_bt, league, pairwise_outcomes, ratings, tables_for,
                                    _tables)
from alphaarena.model.checkpoint import save_checkpoint
from alphaarena.model.inputs import InputSpec
from alphaarena.model.net import PolicyValueNet
from alphaarena.sim import load_schema
from alphaarena.train.run import train

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
TOY_MP = str(ROOT / "configs" / "toy_mp.toml")
QUIET = lambda s: None       # noqa: E731


def test_pairwise_outcomes_from_a_game():
    # three seats: player 2 wins, 0 and 1 lose (a draw between them); then 0 and 2 share the win (a draw) and
    # both beat 1; seats held by one player give no outcome
    i, j, s, g = pairwise_outcomes([[(0, 0.0), (1, 0.0), (2, 1.0)], [(0, 0.5), (2, 0.5), (1, 0.0)], [(1, 1.0), (1, 0.0)]])
    got = sorted(zip(i.tolist(), j.tolist(), s.tolist(), g.tolist()))
    assert got == [(0, 1, 0.5, 0), (0, 1, 1.0, 1), (0, 2, 0.0, 0), (0, 2, 0.5, 1), (1, 2, 0.0, 0), (2, 1, 1.0, 1)]


def test_fit_recovers_strengths():
    """Expected outcomes of known strengths (log-odds 0, 1, 2.5) are fitted back exactly."""
    theta = np.array([0.0, 1.0, 2.5])
    N = np.full((3, 3), 400.0) - np.diag([400.0] * 3)
    P = 1 / (1 + np.exp(-(theta[:, None] - theta[None, :])))
    W = N * P
    th = fit_bt(W, N)
    assert np.allclose(th - th[0], theta, atol=1e-6) and abs(th.mean()) < 1e-9


def test_ratings_anchor_prior_and_intervals():
    rng = np.random.default_rng(0)
    elo = np.array([0.0, 200.0, -150.0])
    groups = []
    for _ in range(3000):
        a, b = rng.choice(3, 2, replace=False)
        p = 1 / (1 + 10 ** ((elo[b] - elo[a]) / 400))
        win = rng.random() < p
        groups.append([(int(a), float(win)), (int(b), float(not win))])
    i, j, s, g = pairwise_outcomes(groups)
    r = ratings(3, i, j, s, g, len(groups), anchor=0, bootstrap=100)
    assert r["elo"][0] == 0 and r["se"][0] == 0
    assert np.allclose(r["elo"], elo, atol=40), r["elo"]
    assert all(r["lo"][k] < r["elo"][k] < r["hi"][k] for k in (1, 2)) and 10 < r["se"][1] < 40
    # a player who wins every game still gets a finite rating (one virtual draw per pair that met)
    i, j, s, g = pairwise_outcomes([[(0, 1.0), (1, 0.0)]] * 50)
    r = ratings(2, i, j, s, g, 50, anchor=1, bootstrap=0)
    assert math.isfinite(r["elo"][0]) and r["elo"][0] == pytest.approx(ELO * math.log(50.5 / 0.5), rel=1e-6)
    W, N = _tables(2, i, j, s, np.ones(len(i)))
    assert W[0, 1] == 50 and N[0, 1] == N[1, 0] == 50


def test_tables_and_players(tmp_path):
    assert tables_for(4, 3) == [(0, 1, 2), (0, 1, 3), (0, 2, 3), (1, 2, 3)]
    assert tables_for(2, 3) == [(0, 0, 1), (0, 1, 1)] and tables_for(3, 2) == [(0, 1), (0, 2), (1, 2)]
    with pytest.raises(ValueError):
        tables_for(1, 2)
    run = tmp_path / "myrun"
    (run / "checkpoints").mkdir(parents=True)
    for v in (5, 10, 15, 20, 25):
        (run / "checkpoints" / f"v{v:06d}.pt").write_bytes(b"")
    (run / "checkpoints" / "latest.pt").write_bytes(b"")
    assert [x for x, _ in expand_players([str(run), "reference", "random"])] == [
        "myrun/v5", "myrun/v10", "myrun/v15", "myrun/v20", "myrun/v25", "reference", "random"]
    assert [x for x, _ in expand_players([str(run)], per_run=3)] == ["myrun/v5", "myrun/v15", "myrun/v25"]
    assert [x for x, _ in expand_players([str(run)], per_run=1)] == ["myrun/v25"]
    assert [x for x, _ in expand_players([str(run / "checkpoints" / "v000010.pt"), str(run), "random", "random"],
                                         per_run=2)] == ["myrun/v10", "myrun/v5", "myrun/v25", "random"]
    with pytest.raises(ValueError):
        expand_players(["no/such/run"])


@pytest.fixture(scope="module")
def mp_players(tmp_path_factory):
    """toy_mp: an untrained network (version 0) and a run of 32 updates (about 20 s on the CPU)."""
    d = tmp_path_factory.mktemp("league")
    cfg = load(TOY_MP)
    spec = InputSpec.build(load_schema(cfg), cfg)
    torch.manual_seed(3)
    save_checkpoint(d / "untrained" / "checkpoints" / "v000000.pt", PolicyValueNet(spec, cfg.model), spec, {"version": 0})
    train(load(TOY_MP, {"train.total_updates": 32, "train.checkpoint_every": 16, "eval.background": False}),
          d / "trained", log=QUIET)
    return d


def test_league_on_toy_mp(mp_players, tmp_path):
    d = mp_players
    cfg = load(TOY_MP)
    out = tmp_path / "league"
    res = league(cfg, [str(d / "untrained" / "checkpoints" / "v000000.pt"), str(d / "trained"), "reference", "random"],
                 games=60, per_run=1, out=out, log=QUIET)
    labels = ["untrained/v0", "trained/v32", "reference", "random"]
    assert sorted(x["label"] for x in res["players"]) == sorted(labels)
    assert res["seats"] == 3 and res["tables"] == 4 and res["games_per_table"] == 60 and res["games"] == 240
    assert res["errors"] == 0 and res["anchor"] == "reference"
    elo = {r["player"]: r["elo"] for r in res["ratings"]}
    assert elo["reference"] == 0
    # in five runs the trained network was 50 to 180 Elo above the untrained one and random play, the reference
    # bot about 130 above random play
    assert elo["trained/v32"] > elo["untrained/v0"] and elo["trained/v32"] > elo["random"] + 30, elo
    assert elo["reference"] > elo["random"] + 50, elo
    assert [r["rank"] for r in res["ratings"]] == [1, 2, 3, 4]
    assert all(r["games"] == 180 for r in res["ratings"])           # 3 tables x 60 games each
    # every player sits in every seat equally often, on the same seeds
    rows = list(csv.DictReader(open(out / "games.csv")))
    assert len(rows) == 240
    seats = Counter((r[f"player_{s}"], s) for r in rows for s in range(3))
    assert set(seats.values()) == {60}
    assert Counter(int(r["seed"]) for r in rows) == {s: 12 for s in range(20)}
    for r in rows:
        assert sum(float(r[f"score_{s}"]) for s in range(3)) == pytest.approx(1.0, abs=1e-4)
    rt = list(csv.DictReader(open(out / "ratings.csv")))
    assert [r["player"] for r in rt] == [r["player"] for r in res["ratings"]]
    pw = {(p["a"], p["b"]): p for p in json.loads((out / "league.json").read_text())["pairwise"]}
    assert pw[("trained/v32", "random")]["games"] == 120 and pw[("random", "trained/v32")]["score"] == pytest.approx(
        1 - pw[("trained/v32", "random")]["score"])


def test_league_command_on_a_run_directory(mp_players, tmp_path, capsys):
    out = tmp_path / "l"
    rc = cli.main(["league", TOY_MP, "--players", str(mp_players / "trained"), "reference", "--games", "6",
                   "--bootstrap", "20", "--out", str(out)])
    assert rc == 0
    res = json.loads((out / "league.json").read_text())
    assert [p["label"] for p in res["players"]] == ["trained/v16", "trained/v32", "reference"]
    assert res["tables"] == 1 and res["games"] == 6
    assert "ratings (Elo, reference = 0" in capsys.readouterr().out
    assert cli.main(["league", TOY_MP, "--players", "reference", "random", "--settings", "players=[3, 4]",
                     "--out", str(tmp_path / "x")]) == 1
    assert "one seat count" in capsys.readouterr().err


def test_single_player_league_ranks_by_score_on_common_seeds(tmp_path):
    res = league(load(TOY), ["random", "reference"], games=100, out=tmp_path, log=QUIET)
    elo = {r["player"]: r for r in res["ratings"]}
    assert res["seats"] == 1 and res["games"] == 200 and res["anchor"] == "reference"
    assert elo["reference"]["elo"] == 0 and elo["random"]["elo"] < -150
    assert elo["reference"]["score"] > 0.6 > 0.25 > elo["random"]["score"]
    assert elo["random"]["ci95"][1] < 0
