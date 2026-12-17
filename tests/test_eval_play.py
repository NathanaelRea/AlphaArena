"""Evaluation on fixed seeds (eval/play.py): players, seed lists, settings, errors, CSV, `alphaarena eval`;
multiplayer: the evaluated player in one seat (rotating), fixed opponents in the others, per-seat scores."""
import csv
import json
from pathlib import Path

import numpy as np
import pytest
import torch

from alphaarena import cli
from alphaarena.config import load
from alphaarena.eval.play import (GameResult, Player, RandomPlayer, ReferencePlayer, csv_columns, heldout_seeds,
                                  load_model_player, load_player, load_seed_file, play, read_csv, seeds_arg, summarize, wilson,
                                  write_csv)
from alphaarena.model.checkpoint import save_checkpoint
from alphaarena.model.inputs import InputSpec
from alphaarena.model.net import PolicyValueNet
from alphaarena.sim import load_schema

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
TOY_MP = str(ROOT / "configs" / "toy_mp.toml")


@pytest.fixture(scope="module")
def cfg():
    return load(TOY)


@pytest.fixture(scope="module")
def ckpt(cfg, tmp_path_factory):
    """A checkpoint of an untrained network, with EMA weights that differ from the raw ones."""
    schema = load_schema(cfg)
    spec = InputSpec.build(schema, cfg)
    torch.manual_seed(1)
    net = PolicyValueNet(spec, cfg.model)
    ema = {k: v + 0.01 if v.is_floating_point() else v for k, v in net.state_dict().items()}
    p = tmp_path_factory.mktemp("ck") / "latest.pt"
    save_checkpoint(p, net, spec, {"ema": ema, "version": 3})
    return p


def test_results_follow_the_seed_list_and_do_not_depend_on_batching(cfg, ckpt):
    seeds = [5, 3, 17, 4, 11, 8, 2]
    for make in (RandomPlayer, ReferencePlayer, lambda: load_model_player(cfg, ckpt),
                 lambda: load_model_player(cfg, ckpt, greedy=False)):
        a = play(cfg, make(), seeds, envs=3)
        b = play(cfg, make(), seeds, envs=16)
        assert [r.seed for r in a] == seeds
        assert [r.to_dict() for r in a] == [r.to_dict() for r in b]
        assert all(r.settings == {"difficulty": 1} for r in a)
        assert all(r.result in (0, 1) and r.win == (r.result == 1) and r.error is None for r in a)
        assert all(r.seat == 0 and r.players == 1 and r.opponent == "" and r.scores == [r.score] for r in a)
        assert set(a[0].scalars) == {"turns", "hp_left"}


def test_baselines_on_heldout_seeds(cfg):
    seeds = heldout_seeds(cfg)
    assert seeds == list(range(0, 200))
    ref = summarize(play(cfg, ReferencePlayer(), seeds))
    rnd = summarize(play(cfg, RandomPlayer(), seeds))
    assert ref["games"] == rnd["games"] == 200 and ref["errors"] == 0
    assert ref["win_rate"] > 0.6 and rnd["win_rate"] < 0.25          # difficulty 1: about 76% and 13%
    lo, hi = ref["ci95"]
    assert lo < ref["win_rate"] < hi


def test_settings_lists_are_sampled_per_seed_identically_for_every_player(cfg):
    seeds = list(range(40))
    a = play(cfg, RandomPlayer(), seeds, {"difficulty": [0, 1, 2]}, envs=7)
    b = play(cfg, ReferencePlayer(), seeds, {"difficulty": [0, 1, 2]}, envs=13)
    assert [r.settings for r in a] == [r.settings for r in b]
    assert {r.settings["difficulty"] for r in a} == {0, 1, 2}
    s = summarize(b)
    assert set(s["by_settings"]) == {"difficulty=0", "difficulty=1", "difficulty=2"}


class Faulty(Player):
    """Reference play, but an invalid action on seed 3's second decision."""

    def bind(self, sim, cfg):
        super().bind(sim, cfg)
        self.ref = ReferencePlayer()
        self.ref.bind(sim, cfg)
        self.seed_of, self.n = {}, {}

    def start(self, env_ids, seeds):
        for e, s in zip(env_ids.tolist(), seeds.tolist()):
            self.seed_of[e], self.n[e] = s, 0

    def act(self, env_ids, bufs, rows):
        a = self.ref.act(env_ids, bufs, rows)
        for i, e in enumerate(env_ids.tolist()):
            self.n[e] += 1
            if self.seed_of[e] == 3 and self.n[e] == 2:
                a[i] = 99
        return a


def test_errors_and_cut_off_games_are_reported(cfg):
    res = play(cfg, Faulty(), [1, 2, 3, 4], envs=2)
    bad = res[2]
    assert bad.seed == 3 and bad.result == -1 and not bad.win and "invalid action" in bad.error and bad.steps == 2
    assert all(r.error is None for r in res if r.seed != 3)
    assert summarize(res)["errors"] == 1
    cut = play(cfg, ReferencePlayer(), [1, 2, 3], max_steps=2)
    assert all(r.result == -1 and r.error == "cut off after 2 steps" and r.steps == 2 for r in cut)


def test_heldout_seeds_and_seed_files(cfg, tmp_path):
    assert heldout_seeds(cfg, 5) == [0, 1, 2, 3, 4]
    with pytest.raises(ValueError, match="training range"):
        heldout_seeds(load(TOY, {"seeds.eval_start": 99990, "seeds.eval_count": 20}))
    (tmp_path / "s.json").write_text("[7, 9, 11]")
    (tmp_path / "s.txt").write_text("7\n9\n11\n")
    assert load_seed_file(tmp_path / "s.json") == load_seed_file(tmp_path / "s.txt") == [7, 9, 11]
    c = load(TOY, {"seeds.eval_file": str(tmp_path / "s.json")})
    assert heldout_seeds(c) == [7, 9, 11] and heldout_seeds(c, 2) == [7, 9]


def test_reserved_test_seeds_are_explicit_and_disjoint(tmp_path):
    overrides = {"seeds.eval_count": 4, "seeds.test_start": 6, "seeds.test_count": 3}
    cfg = load(TOY, overrides)
    assert seeds_arg(cfg, "held-out") == [0, 1, 2, 3]
    assert seeds_arg(cfg, "6") == list(range(6))
    assert seeds_arg(cfg, "test") == [6, 7, 8]
    with pytest.raises(ValueError, match="reserved test seed range"):
        seeds_arg(cfg, "7")
    with pytest.raises(ValueError, match="disabled"):
        seeds_arg(load(TOY, {"seeds.test_count": 0}), "test")
    with pytest.raises(ValueError, match="training range"):
        seeds_arg(load(TOY, {**overrides, "seeds.train_start": 8}), "test")
    with pytest.raises(ValueError, match="validation seeds"):
        seeds_arg(load(TOY, {**overrides, "seeds.eval_count": 7}), "test")

    seed_file = tmp_path / "seeds.json"
    seed_file.write_text("[1, 9]")
    assert seeds_arg(cfg, str(seed_file)) == [1, 9]
    seed_file.write_text("[1, 6]")
    with pytest.raises(ValueError, match="reserved test seed range"):
        seeds_arg(cfg, str(seed_file))
    with pytest.raises(ValueError, match="validation seeds"):
        heldout_seeds(load(TOY, {**overrides, "seeds.eval_file": str(seed_file)}), 1)
    seed_file.write_text("[1, 100000]")
    with pytest.raises(ValueError, match="training range"):
        seeds_arg(cfg, str(seed_file))


def test_eval_and_compare_report_reserved_split(tmp_path, capsys):
    overrides = ["--set", "seeds.test_start=1000", "--set", "seeds.test_count=3"]
    eval_out = tmp_path / "eval.json"
    assert cli.main(["eval", TOY, *overrides, "--player", "random", "--seeds", "test", "--json", str(eval_out),
                     "--quiet"]) == 0
    result = json.loads(eval_out.read_text())
    assert result["seed_split"] == "test"
    assert [game["seed"] for game in result["games_detail"]] == [1000, 1001, 1002]

    compare_out = tmp_path / "compare"
    args = ["compare", TOY, *overrides, "--a", "random", "--b", "reference", "--seeds", "test",
            "--out", str(compare_out), "--quiet"]
    assert cli.main(args) == 0
    result = json.loads((compare_out / "summary.json").read_text())
    assert result["seeds"]["split"] == "test"
    assert result["seeds"]["first"] == 1000 and result["seeds"]["planned"] == 3
    assert cli.main([*args, "--set-b", "seeds.test_count=4"]) == 1
    assert "matching reserved test seed ranges" in capsys.readouterr().err


def test_checkpoint_player_uses_ema_by_default(cfg, ckpt):
    p = load_model_player(cfg, ckpt)
    assert p.greedy and p.describe()["ema"] and p.describe()["version"] == 3
    raw = load_model_player(cfg, ckpt, use_ema=False, greedy=False)
    assert not raw.describe()["ema"] and not raw.greedy
    assert torch.allclose(p.net.step_token, raw.net.step_token + 0.01)
    assert isinstance(load_player(cfg, "random"), RandomPlayer)
    with pytest.raises(ValueError):
        load_player(cfg, "no/such/checkpoint.pt")


def test_csv_round_trip(cfg, tmp_path):
    res = [GameResult(4, {"difficulty": 1}, True, 1, 9, {"turns": 5.0, "hp_left": 12.0}, score=1.0, scores=[1.0]),
           GameResult(5, {"difficulty": 2}, False, -1, 3, {"turns": 0.0, "hp_left": 0.0}, "boom")]
    write_csv(tmp_path / "r.csv", res, ["turns", "hp_left"])
    rows = list(csv.reader(open(tmp_path / "r.csv")))
    assert rows[0] == csv_columns(["turns", "hp_left"]) == ["seed", "settings", "seat", "players", "opponent", "win",
                                                             "result", "score", "steps", "score_0", "turns", "hp_left",
                                                             "error"]
    assert rows[1] == ["4", '{"difficulty":1}', "0", "1", "", "1", "1", "1", "9", "1", "5", "12", ""]
    assert [r.to_dict() for r in read_csv(tmp_path / "r.csv")] == [r.to_dict() for r in res]
    mp = [GameResult(7, {"players": 3}, False, 0, 40, {"points": 9.0}, seat=1, players=3, opponent="reference",
                      score=0.5, scores=[0.5, 0.5, 0.0]),
          GameResult(8, {"players": 2}, True, 1, 30, {"points": 25.0}, seat=0, players=2, opponent="reference",
                     score=1.0, scores=[1.0, 0.0])]
    write_csv(tmp_path / "m.csv", mp, ["points"], max_players=4)
    rows = list(csv.reader(open(tmp_path / "m.csv")))
    assert rows[0][9:13] == ["score_0", "score_1", "score_2", "score_3"]
    assert rows[2][9:13] == ["1", "0", "", ""]
    assert [r.to_dict() for r in read_csv(tmp_path / "m.csv")] == [r.to_dict() for r in mp]
    assert wilson(0, 0) == (0.0, 1.0) and wilson(10, 10)[1] == 1.0


@pytest.mark.parametrize("player", ["random", "reference", "ckpt"])
def test_eval_command_writes_csv_and_json(player, ckpt, tmp_path, capsys):
    name = str(ckpt) if player == "ckpt" else player
    out, js = tmp_path / "out.csv", tmp_path / "out.json"
    rc = cli.main(["eval", TOY, "--player", name, "--seeds", "12", "--settings", "difficulty=[0,2]",
                   "--csv", str(out), "--json", str(js), "--quiet"])
    assert rc == 0
    rows = list(csv.DictReader(open(out)))
    assert [int(r["seed"]) for r in rows] == list(range(12))
    assert set(rows[0]) == {"seed", "settings", "seat", "players", "opponent", "win", "result", "score", "steps",
                            "score_0", "turns", "hp_left", "error"}
    assert {json.loads(r["settings"])["difficulty"] for r in rows} <= {0, 2}
    rec = json.loads(js.read_text())
    assert rec["games"] == 12 and len(rec["games_detail"]) == 12 and rec["player"] in ("random", "reference", "model")
    assert "wins =" in capsys.readouterr().out
    if player == "ckpt":
        assert rec["ema"] is True and rec["greedy"] is True


def test_eval_command_errors(tmp_path, capsys):
    assert cli.main(["eval", TOY, "--player", str(tmp_path / "missing.pt")]) == 1
    assert "not random, reference" in capsys.readouterr().err


@pytest.fixture(scope="module")
def mp_cfg():
    return load(TOY_MP)


@pytest.fixture(scope="module")
def mp_ckpt(mp_cfg, tmp_path_factory):
    schema = load_schema(mp_cfg)
    spec = InputSpec.build(schema, mp_cfg)
    torch.manual_seed(2)
    p = tmp_path_factory.mktemp("mpck") / "latest.pt"
    save_checkpoint(p, PolicyValueNet(spec, mp_cfg.model), spec, {"version": 5})
    return p


def test_multiplayer_seats_rotate_against_fixed_opponents(mp_cfg, mp_ckpt):
    seeds = list(range(12))
    for make in (RandomPlayer, lambda: load_model_player(mp_cfg, mp_ckpt)):
        a = play(mp_cfg, make(), seeds, envs=5)
        b = play(mp_cfg, make(), seeds, envs=12)
        assert [r.to_dict() for r in a] == [r.to_dict() for r in b]
        assert [r.seat for r in a] == [s % 3 for s in seeds] and all(r.players == 3 for r in a)
        assert all(r.opponent == "reference" and len(r.scores) == 3 and np.isclose(sum(r.scores), 1.0) for r in a)
        assert all(r.score == r.scores[r.seat] and r.win == (r.score == 1.0) for r in a)
        assert set(a[0].scalars) == {"points", "stolen"}
    # fixed seat, other opponents, seat counts per seed from the settings
    r = play(mp_cfg, ReferencePlayer(), seeds, {"players": [2, 3, 4]}, opponent=RandomPlayer(salt=1), seats=1)
    assert all(x.seat == 1 and x.opponent == "random" for x in r)
    assert {x.players for x in r} == {2, 3, 4} and [len(x.scores) for x in r] == [x.players for x in r]
    with pytest.raises(ValueError, match="seat 3"):
        play(mp_cfg, RandomPlayer(), seeds, seats=3)
    # a checkpoint as the opponent; the same seed gives the same game and seat whoever plays
    c = play(mp_cfg, ReferencePlayer(), seeds, opponent=load_model_player(mp_cfg, mp_ckpt))
    assert all(x.opponent == str(mp_ckpt) for x in c) and [x.seat for x in c] == [x.seat for x in a]


def test_reference_against_itself_gets_the_fair_share_and_beats_random(mp_cfg):
    seeds = list(range(240))
    fair = summarize(play(mp_cfg, ReferencePlayer(), seeds))
    assert fair["fair_share"] == pytest.approx(1 / 3) and abs(fair["score"] - 1 / 3) < 0.08
    assert set(fair["by_seat"]) == {"seat 0 of 3", "seat 1 of 3", "seat 2 of 3"}
    vs_random = summarize(play(mp_cfg, ReferencePlayer(), seeds, opponent=RandomPlayer(salt=1)))
    assert vs_random["score"] > 0.45                       # about 0.55 at three seats (configs/toy_mp.toml)
    rnd = summarize(play(mp_cfg, RandomPlayer(), seeds))
    assert rnd["score"] < 0.2 and rnd["score_ci95"][0] <= rnd["score"] <= rnd["score_ci95"][1]


@pytest.mark.parametrize("player,opponent", [("random", None), ("ckpt", "reference"), ("reference", "ckpt")])
def test_eval_command_multiplayer_csv(player, opponent, mp_ckpt, tmp_path, capsys):
    name = lambda x: str(mp_ckpt) if x == "ckpt" else x          # noqa: E731
    out, js = tmp_path / "out.csv", tmp_path / "out.json"
    argv = ["eval", TOY_MP, "--player", name(player), "--seeds", "9", "--settings", "players=[2,4]",
            "--csv", str(out), "--json", str(js), "--quiet"]
    if opponent:
        argv += ["--opponent", name(opponent)]
    assert cli.main(argv) == 0
    rows = list(csv.DictReader(open(out)))
    assert list(rows[0]) == ["seed", "settings", "seat", "players", "opponent", "win", "result", "score", "steps",
                             "score_0", "score_1", "score_2", "score_3", "points", "stolen", "error"]
    assert [int(r["seed"]) for r in rows] == list(range(9))
    for r in rows:
        p = int(r["players"])
        assert p in (2, 4) and int(r["seat"]) == int(r["seed"]) % p
        assert r["opponent"] == name(opponent or "reference")
        sc = [r[f"score_{s}"] for s in range(4)]
        assert all(x != "" for x in sc[:p]) and all(x == "" for x in sc[p:])
        assert float(r["score"]) == float(sc[int(r["seat"])])
    rec = json.loads(js.read_text())
    assert rec["games"] == 9 and "by_seat" in rec and rec["opponent"]["label"] == name(opponent or "reference")
    assert "fair share" in capsys.readouterr().out


def test_eval_command_refuses_seats_in_single_player_games(capsys):
    assert cli.main(["eval", TOY, "--player", "random", "--opponent", "reference", "--seeds", "3"]) == 1
    assert "single-player" in capsys.readouterr().err


def test_sample_temperature_and_repeat_penalty_validation(cfg, ckpt):
    with pytest.raises(ValueError, match="temperature"):
        load_model_player(cfg, ckpt, greedy=False, temperature=0)
    positive = cfg.with_overrides({"eval.repeat_penalty": 1})
    with pytest.raises(ValueError, match="public repeats"):
        play(positive, load_model_player(positive, ckpt), [1])
    with pytest.raises(ValueError, match="repeat_penalty"):
        cfg.with_overrides({"eval.repeat_penalty": -1})
