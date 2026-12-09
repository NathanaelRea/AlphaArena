"""The background evaluator (eval/background.py) during short CPU trainings: eval.jsonl lines for versions at the
`every` cadence with env steps from the metrics, per-seed CSVs, the best checkpoints kept (and replaying to the
recorded score), low priority and few threads, stopped with the run; multiplayer against each fixed opponent;
a broken evaluator never stops training."""
import csv
import json
import os
import time
from pathlib import Path

import pytest

from alphaarena.config import load
from alphaarena.eval.background import read_eval_log, start_background
from alphaarena.eval.play import heldout_seeds, load_model_player, play, summarize
from alphaarena.model.checkpoint import read_checkpoint
from alphaarena.train.run import train

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
TOY_MP = str(ROOT / "configs" / "toy_mp.toml")
QUIET = lambda s: None       # noqa: E731


def metrics(run: Path) -> dict[int, dict]:
    return {m["version"]: m for m in map(json.loads, (run / "metrics.jsonl").read_text().splitlines())}


def gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


@pytest.fixture(scope="module")
def toy_run(tmp_path_factory):
    """30 updates of the toy with an evaluation every 3 (nice 5 here, so a loaded test machine does not
    starve it; the default is 19)."""
    cfg = load(TOY, {"train.total_updates": 30, "train.checkpoint_every": 10, "eval.every": 3, "eval.games": 120,
                     "eval.background_nice": 5, "eval.best_keep": 2})
    run = tmp_path_factory.mktemp("bg") / "run"
    lines: list[str] = []
    t0 = time.time()
    s = train(cfg, run, log=lines.append)
    return cfg, run, s, lines, time.time() - t0


def test_evaluations_follow_training(toy_run):
    cfg, run, s, lines, _ = toy_run
    assert s["stop_reason"] == "total_updates"
    assert any(x.startswith("background evaluator (pid") for x in lines)
    ev = read_eval_log(run)
    assert len(ev) >= 2, ev
    vs = [e["version"] for e in ev]
    assert all(3 <= v <= 30 for v in vs)
    for a, b in zip(vs, vs[1:]):                  # each one at or past the next multiple of `every`
        assert b >= (a // 3 + 1) * 3
    m = metrics(run)
    for e in ev:
        assert e["games"] == 120 and e["weights"] == "ema" and e["greedy"] and e["seeds"] == [0, 119]
        assert e["env_steps"] == m[e["version"]]["env_steps"]
        assert 0 <= e["win_rate"] <= 1 and e["ci95"][0] <= e["win_rate"] <= e["ci95"][1]
        assert e["score"] == pytest.approx(e["win_rate"]) and e["fair_share"] == 1.0 and e["errors"] == 0
        assert set(e["scalars"]) == {"turns", "hp_left"} and "by_opponent" not in e
        rows = list(csv.DictReader(open(run / e["csv"][0])))
        assert [int(r["seed"]) for r in rows] == list(range(120))
        assert sum(r["win"] == "1" for r in rows) == e["wins"]
    # plateau detection (L1) as it happens: each line has the status with itself included, and the training
    # metrics carry the status of the newest evaluation seen so far
    from alphaarena.loop.plateau import detect
    for i, e in enumerate(ev):
        assert e["plateau"] == detect(ev[:i + 1], cfg.loop.plateau_margin, cfg.loop.plateau_window)["status"]
    assert {x.get("plateau") for x in m.values()} <= {None, "plateau", "improving", "unclear", "insufficient"}


def test_best_checkpoints_are_kept(toy_run):
    cfg, run, _, _, _ = toy_run
    ev = {e["version"]: e for e in read_eval_log(run)}
    idx = json.loads((run / "best" / "index.json").read_text())["best"]
    assert 1 <= len(idx) <= 2
    ranked = sorted(ev.values(), key=lambda e: (e["score"], e["win_rate"], e["version"]), reverse=True)
    assert [x["version"] for x in idx] == [e["version"] for e in ranked[:2]]
    assert sorted(p.name for p in (run / "best").iterdir()) == sorted(["best.pt", "index.json", *[x["file"] for x in idx]])
    top = idx[0]
    ck = read_checkpoint(run / "best" / "best.pt")
    assert ck["extra"]["version"] == top["version"] and ck["extra"]["ema"] is not None
    # the kept checkpoint plays exactly what was evaluated: greedy, EMA weights, same seeds
    again = summarize(play(cfg, load_model_player(cfg, run / "best" / "best.pt"), heldout_seeds(cfg, 120)))
    assert again["wins"] == ev[top["version"]]["wins"]
    assert sorted(p.name for p in (run / "checkpoints").iterdir()) == ["latest.pt", "v000010.pt", "v000020.pt",
                                                                       "v000030.pt"]


def test_low_priority_and_stopped_with_the_run(toy_run):
    cfg, run, s, _, wall = toy_run
    st = json.loads((run / "eval_status.json").read_text())
    assert st["state"] == "stopped" and st["threads"] == 2 and st["device"] == "cpu"
    assert st["nice"] >= os.getpriority(os.PRIO_PROCESS, 0) + 5
    assert st["evaluations"] == len(read_eval_log(run))
    assert gone(st["pid"])
    assert not (run / "eval_errors.txt").exists()
    assert wall < s["session_seconds"] + 30


def test_multiplayer_against_each_fixed_opponent(tmp_path):
    over = {"train.n_actors": 1, "train.envs_per_actor": 16, "train.steps_per_update": 512, "train.minibatch": 256,
            "train.total_updates": 14, "eval.every": 2, "eval.games": 60, "eval.background_nice": 5}
    run = tmp_path / "run"
    train(load(TOY_MP, over), run, log=QUIET)
    ev = read_eval_log(run)
    assert ev, "no evaluation"
    e = ev[-1]
    assert e["opponent"] == "reference" and set(e["by_opponent"]) == {"reference", "random"}
    assert e["score"] == e["by_opponent"]["reference"]["score"]
    assert e["fair_share"] == pytest.approx(1 / 3) and set(e["by_seat"]) == {"seat 0 of 3", "seat 1 of 3", "seat 2 of 3"}
    v = e["version"]
    assert e["csv"] == [f"eval/v{v:06d}-reference.csv", f"eval/v{v:06d}-random.csv"]
    rows = list(csv.DictReader(open(run / e["csv"][1])))
    assert {r["opponent"] for r in rows} == {"random"} and [int(r["seat"]) for r in rows] == [x % 3 for x in range(60)]
    idx = json.loads((run / "best" / "index.json").read_text())["best"]
    assert all(x["opponent"] == "reference" for x in idx)


def test_a_broken_evaluator_does_not_stop_training(tmp_path):
    bad = {"train.n_actors": 1, "train.envs_per_actor": 16, "train.steps_per_update": 512, "train.minibatch": 256,
           "train.total_updates": 3, "eval.every": 1, "eval.background_device": "no_such_device"}
    run = tmp_path / "run"
    s = train(load(TOY, bad), run, log=QUIET)
    assert s["stop_reason"] == "total_updates" and s["version"] == 3 and read_eval_log(run) == []
    # on its own (no run stopping it first) the evaluator writes why it failed and exits
    ev = start_background(load(TOY, bad), run, log=QUIET)
    ev.process.join(60)
    assert not ev.is_alive() and "no_such_device" in (run / "eval_errors.txt").read_text()
    ev.stop()
    assert start_background(load(TOY, {"eval.background": False}), run) is None
    assert start_background(load(TOY, {"eval.games": 0}), run) is None
