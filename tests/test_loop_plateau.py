"""Plateau detection (loop/plateau.py, PRD L1) on synthetic eval.jsonl histories (flat, rising, noisy; a lucky or
unlucky evaluation), the `alphaarena plateau` command, and training marking (and optionally stopping on) it."""
import json
import math
from pathlib import Path

import numpy as np
import pytest

from alphaarena import cli
from alphaarena.config import load
from alphaarena.loop.plateau import PlateauWatch, analyze, comparable, detect

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")


def ev(version: int, score: float, games: int = 400, **kw) -> dict:
    """An eval.jsonl line with a normal-approximation 95% interval for a mean of `games` 0/1 scores."""
    h = 1.96 * math.sqrt(max(score * (1 - score), 1e-9) / games)
    return {"version": version, "score": score, "score_ci95": [max(0.0, score - h), min(1.0, score + h)],
            "win_rate": score, "games": games, "seeds": [0, games - 1], **kw}


def history(scores, every=10, games=400):
    return [ev(every * (i + 1), float(s), games) for i, s in enumerate(scores)]


def test_flat_is_a_plateau_and_rising_is_improving():
    rng = np.random.default_rng(0)
    flat = history(0.6 + rng.normal(0, 0.01, 20))                # 20 evaluations, every 10 updates
    r = detect(flat, margin=0.05, window=50)
    assert r["status"] == "plateau" and r["plateau"]
    assert r["recent"]["versions"] == [160, 200] and r["previous"]["versions"] == [110, 150]
    lo, hi = r["improvement_ci95"]
    assert lo < r["improvement"] < hi < 0.05
    rising = history(np.linspace(0.2, 0.8, 20))
    r = detect(rising, margin=0.05, window=50)
    assert r["status"] == "improving" and r["improvement_ci95"][0] > 0.05 and not r["plateau"]
    assert r["best"]["version"] == 200


def test_noise_neither_triggers_nor_hides_a_plateau():
    rng = np.random.default_rng(1)
    # very noisy evaluations (10 games each) of a flat run: too noisy to call, so no plateau is signalled
    noisy = history(np.clip(0.5 + rng.normal(0, 0.15, 20), 0.05, 0.95), games=10)
    assert detect(noisy, 0.05, 50)["status"] == "unclear"
    # one lucky evaluation at the end of a flat run does not make it look like it is improving
    flat = history(0.6 + rng.normal(0, 0.01, 20))
    flat[-1] = ev(200, 0.72)
    r = detect(flat, 0.05, 50)
    assert r["status"] != "improving" and r["improvement"] < 0.05
    # one unlucky evaluation at the end of a rising run does not signal a plateau
    rising = history(np.linspace(0.2, 0.8, 20))
    rising[-1] = ev(200, 0.55)
    assert detect(rising, 0.05, 50)["status"] == "improving"


def test_declining_insufficient_and_comparable_evaluations():
    falling = history(np.linspace(0.8, 0.4, 20))
    r = detect(falling, 0.05, 50)
    assert r["status"] == "plateau" and r["declining"]
    short = history([0.5, 0.6, 0.7])                     # versions 10..30: no previous window yet
    r = detect(short, 0.05, 50)
    assert r["status"] == "insufficient" and r["previous"] is None and r["recent"]["evaluations"] == 3
    assert "before version 0" in r["reason"] and "..-" not in r["reason"]       # not "versions 0..-20"
    r = detect([ev(10, 0.5), ev(200, 0.6)], 0.05, 50)                           # nothing in versions 101..150
    assert r["status"] == "insufficient" and r["reason"].endswith("(versions 101..150)")
    assert detect([], 0.05, 50)["status"] == "insufficient"
    # a resumed run that changed [eval]: only evaluations like the newest one count
    mixed = [ev(10, 0.9, games=50), *history([0.6] * 12)]
    assert [x["version"] for x in comparable(mixed)] == [10 * (i + 1) for i in range(12)]
    assert comparable(mixed)[0]["games"] == 400
    # a degenerate interval (every game lost) falls back to the Wilson interval
    zero = [{"version": 10 * (i + 1), "score": 0.0, "score_ci95": [0.0, 0.0], "games": 200, "seeds": [0, 199]}
            for i in range(12)]
    r = detect(zero, 0.05, 50)
    assert r["status"] == "plateau" and r["recent"]["se"] > 0
    with pytest.raises(ValueError):
        detect(zero, 0.05, 0)


def test_history_and_since():
    rng = np.random.default_rng(2)
    recs = history(list(np.linspace(0.2, 0.6, 10)) + list(0.6 + rng.normal(0, 0.005, 15)))
    r = analyze(recs, 0.05, 50)
    assert r["status"] == "plateau" and r["since"] is not None
    assert [h["version"] for h in r["history"]] == [x["version"] for x in recs]
    tail = [h["status"] for h in r["history"] if h["version"] >= r["since"]]
    assert set(tail) == {"plateau"}
    before = [h for h in r["history"] if h["version"] < r["since"]]
    assert before[-1]["status"] != "plateau" and before[0]["status"] == "insufficient"


def test_plateau_command(tmp_path, capsys):
    run = tmp_path / "run"
    run.mkdir()
    cfg = load(TOY, {"loop.plateau_margin": 0.04, "loop.plateau_window": 40})
    (run / "run.json").write_text(json.dumps({"config": cfg.to_dict()}))
    rng = np.random.default_rng(3)
    with open(run / "eval.jsonl", "w") as f:
        for r in history(0.6 + rng.normal(0, 0.01, 16)):
            f.write(json.dumps(r) + "\n")
        f.write('{"version": 170, "sco')                 # a cut-off last line is skipped
    assert cli.main(["plateau", str(run), "--json", str(tmp_path / "p.json")]) == 0
    out = capsys.readouterr().out
    res = json.loads((tmp_path / "p.json").read_text())
    assert res["status"] == "plateau" and res["margin"] == 0.04 and res["window"] == 40     # run.json's [loop]
    assert res["version"] == 160 and res["recent"]["versions"] == [130, 160] and res["run_dir"] == str(run)
    assert out.startswith("plateau: plateau at v160") and "since v" in out
    assert cli.main(["plateau", str(run), "--json", "-", "--margin", "0.001", "--window", "20"]) == 0
    res = json.loads(capsys.readouterr().out)
    assert res["margin"] == 0.001 and res["window"] == 20 and res["status"] in ("unclear", "improving")
    assert cli.main(["plateau", str(tmp_path / "nothing")]) == 1
    (tmp_path / "empty").mkdir()
    assert cli.main(["plateau", str(tmp_path / "empty")]) == 1
    assert "no evaluations" in capsys.readouterr().err


def test_watch_reports_changes(tmp_path):
    w = PlateauWatch(tmp_path, 0.05, 50)
    assert w.poll() is None and w.status is None
    rising = history(np.linspace(0.2, 0.8, 10))
    (tmp_path / "eval.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rising))
    assert w.poll()["status"] == "improving" and w.poll() is None
    flat = history([0.8] * 10)
    with open(tmp_path / "eval.jsonl", "a") as f:
        for r in flat:
            f.write(json.dumps({**r, "version": r["version"] + 100}) + "\n")
    assert w.poll()["status"] == "plateau"
    assert json.loads((tmp_path / "plateau.json").read_text())["status"] == "plateau"


TINY = {"train.n_actors": 1, "train.envs_per_actor": 16, "train.steps_per_update": 256, "train.minibatch": 128,
        "eval.background": False, "loop.plateau_margin": 0.05, "loop.plateau_window": 50}


def test_training_marks_a_plateau_and_can_stop_on_it(tmp_path):
    """A run directory whose eval.jsonl already shows a flat history (as after a resume): every metrics line
    carries the status, plateau.json is written, and with plateau_stop the run stops at its first update."""
    from alphaarena.train.run import train
    rng = np.random.default_rng(4)
    lines = "".join(json.dumps(r) + "\n" for r in history(0.6 + rng.normal(0, 0.01, 20)))
    run = tmp_path / "mark"
    run.mkdir()
    (run / "eval.jsonl").write_text(lines)
    logs: list[str] = []
    s = train(load(TOY, {**TINY, "train.total_updates": 2}), run, log=logs.append)
    assert s["stop_reason"] == "total_updates" and s["version"] == 2
    m = [json.loads(x) for x in (run / "metrics.jsonl").read_text().splitlines()]
    assert [x["plateau"] for x in m] == ["plateau", "plateau"]
    assert s["plateau"]["status"] == "plateau" and s["plateau"]["since"] is not None
    assert json.loads((run / "plateau.json").read_text())["status"] == "plateau"
    assert any(x.startswith("plateau: plateau at v200") for x in logs)
    run2 = tmp_path / "stop"
    run2.mkdir()
    (run2 / "eval.jsonl").write_text(lines)
    s = train(load(TOY, {**TINY, "train.total_updates": 5, "loop.plateau_stop": True}), run2, log=lambda _: None)
    assert s["stop_reason"] == "plateau" and s["version"] == 1
    assert (run2 / "checkpoints" / "v000001.pt").exists()
    run3 = tmp_path / "none"            # no evaluations: the status is None
    s = train(load(TOY, {**TINY, "train.total_updates": 1}), run3, log=lambda _: None)
    assert json.loads((run3 / "metrics.jsonl").read_text().splitlines()[0])["plateau"] is None
    assert s["plateau"] is None
