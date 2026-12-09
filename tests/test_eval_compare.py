"""`alphaarena compare` (eval/compare.py): two players or two configs on the same seeds, batch by batch until the
SPRT decides; per-seed CSVs and the summary; multiplayer pairs in the same seat against the same opponents."""
import json
from pathlib import Path

import pytest

from alphaarena import cli
from alphaarena.config import load
from alphaarena.eval.compare import compare, config_diff
from alphaarena.eval.play import RandomPlayer, heldout_seeds, play, read_csv, write_csv
from alphaarena.train.run import train

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
TOY_MP = str(ROOT / "configs" / "toy_mp.toml")
QUIET = lambda s: None       # noqa: E731


@pytest.fixture(scope="module")
def trained(tmp_path_factory):
    """A toy run of 8 updates (a few seconds on the CPU): about 0.7 greedy wins at difficulty 1, random play 0.13."""
    run = tmp_path_factory.mktemp("cmp") / "toy"
    train(load(TOY, {"train.total_updates": 8, "train.checkpoint_every": 4, "eval.background": False}), run, log=QUIET)
    return run


def test_trained_checkpoint_beats_random_play(trained, tmp_path):
    cfg = load(TOY, {"sprt.batch": 100})
    out = tmp_path / "c"
    s = compare(cfg, str(trained), None, "random", out=out, log=QUIET)
    assert s["verdict"] == "H1" and s["stopped"] == "H1"
    r = s["result"]
    assert r["n"] == 100 and len(s["rounds"]) == 1                 # decided after the first batch
    assert r["score_a"] > r["score_b"] + 0.3 and r["ci95"][0] > 0 and r["llr"] >= r["bounds"][1]
    assert s["a"]["player"] == "model" and s["a"]["ema"] and s["b"]["player"] == "random"
    assert s["summary_a"]["games"] == s["summary_b"]["games"] == 100 and s["config_diff"] == {}
    a, b = read_csv(out / "a.csv"), read_csv(out / "b.csv")
    assert [x.seed for x in a] == [x.seed for x in b] == heldout_seeds(cfg, 100)
    assert sum(x.win for x in a) == r["wins_a"] and sum(x.win for x in b) == r["wins_b"]
    assert json.loads((out / "summary.json").read_text())["verdict"] == "H1"


def test_reference_against_itself_stays_undecided(tmp_path):
    cfg = load(TOY, {"sprt.batch": 50, "sprt.max_games": 2000})
    s = compare(cfg, "reference", None, "reference", out=tmp_path, log=QUIET)
    assert s["verdict"] == "undecided" and s["stopped"] == "seeds"          # the toy's 200 held-out seeds
    assert [r["n"] for r in s["rounds"]] == [50, 100, 150, 200]
    r = s["result"]
    assert r["a_better"] == r["b_better"] == 0 and r["llr"] == 0 and r["score_a"] == r["score_b"]
    s = compare(load(TOY, {"sprt.batch": 50, "sprt.max_games": 120}), "reference", None, "reference", log=QUIET)
    assert s["stopped"] == "max_games" and [r["n"] for r in s["rounds"]] == [50, 100, 120]


def test_two_configs_compare_as_two_players(trained, tmp_path):
    """The same network with and without a hint group (H1 `hint_group = "previews"`): B's player is built from
    B's config, so it plays without the preview inputs."""
    cfg_a = load(TOY)
    cfg_b = load(TOY, {"hints.disable_groups": ["previews"]})
    s = compare(cfg_a, str(trained), cfg_b, str(trained), seeds=range(60), out=tmp_path, log=QUIET)
    assert s["config_diff"] == {"hints.disable_groups": {"a": [], "b": ["previews"]}}
    assert config_diff(cfg_a, cfg_a) == {}
    a, b = read_csv(tmp_path / "a.csv"), read_csv(tmp_path / "b.csv")
    assert [x.seed for x in a] == [x.seed for x in b] == list(range(60))
    assert [x.steps for x in a] != [x.steps for x in b]                   # the inputs differ, so the play does
    assert s["verdict"] in ("H1", "H0", "undecided") and s["result"]["n"] == 60


def test_recorded_results_as_a_player(trained, tmp_path):
    """A per-seed CSV (E3) stands in for a player: the other side plays its seeds."""
    cfg = load(TOY)
    seeds = [3, 5, 8, 13, 21, 34, 55, 89, 144]
    write_csv(tmp_path / "random.csv", play(cfg, RandomPlayer(), seeds), ["turns", "hp_left"])
    s = compare(cfg, str(trained), None, str(tmp_path / "random.csv"), log=QUIET)
    assert s["result"]["n"] == len(seeds) and s["b"]["recorded"].endswith("random.csv")
    assert s["summary_b"]["wins"] == sum(r.win for r in read_csv(tmp_path / "random.csv"))
    s2 = compare(cfg, "random", None, str(tmp_path / "random.csv"), log=QUIET)
    assert s2["result"]["a_better"] == s2["result"]["b_better"] == 0       # random replays the same games


def test_multiplayer_pairs_share_seat_and_opponents(tmp_path):
    """toy_mp at 3 seats: both sides sit in seat seed % 3 against two reference bots; the reference bot beats
    random play in that seat."""
    out = tmp_path / "mp"
    rc = cli.main(["compare", TOY_MP, "--a", "reference", "--b", "random", "--seeds", "150", "--out", str(out),
                   "--set", "sprt.batch=75", "--set", "sprt.delta=0.1", "--quiet"])
    assert rc == 0
    s = json.loads((out / "summary.json").read_text())
    assert s["verdict"] == "H1" and s["opponent"] == "reference"
    a, b = read_csv(out / "a.csv"), read_csv(out / "b.csv")
    assert len(a) == len(b) == s["result"]["n"]
    assert [x.seat for x in a] == [x.seat for x in b] == [x.seed % 3 for x in a]
    assert {x.opponent for x in a} == {x.opponent for x in b} == {"reference"}
    assert all(x.players == 3 for x in a + b)
    assert s["result"]["score_a"] == pytest.approx(sum(x.score for x in a) / len(a))


def test_command_errors(tmp_path, capsys):
    assert cli.main(["compare", TOY, "--a", "no/such/ckpt.pt", "--b", "random", "--out", str(tmp_path)]) == 1
    assert "no/such/ckpt.pt" in capsys.readouterr().err
    assert cli.main(["compare", TOY, "--a", "random", "--b", "random", "--opponent", "reference",
                     "--out", str(tmp_path)]) == 1
    assert "single-player" in capsys.readouterr().err
