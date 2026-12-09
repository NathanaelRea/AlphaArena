"""Hint trials (loop/trial.py, PRD L4, L5): the decision rule, the config patch, and the trial end to end on the toy
(a few updates per branch): log entry and decision written, resumable, configs/ never touched; a proposal that
adds or removes inputs resets the optimizer in both branches; --config-with; refusals."""
import hashlib
import json
from pathlib import Path

import pytest

from alphaarena import cli
from alphaarena.config import load
from alphaarena.eval.sweep import dump_toml
from alphaarena.loop.trial import changed, decide, entry_markdown

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
QUIET = lambda s: None       # noqa: E731
TINY = {"train.n_actors": 1, "train.envs_per_actor": 16, "train.steps_per_update": 256, "train.minibatch": 128,
        "eval.background": False}
SMALL = ["train.n_actors=1", "train.envs_per_actor=16", "train.steps_per_update=256", "train.minibatch=128",
         "sprt.batch=40", "sprt.max_games=80"]


def configs_digest() -> str:
    h = hashlib.sha256()
    for p in sorted((ROOT / "configs").iterdir()):
        h.update(p.name.encode() + p.read_bytes())
    return h.hexdigest()


def summary(verdict: str, stopped: str | None = None, a=0.6, b=0.5) -> dict:
    return {"verdict": verdict, "stopped": stopped or verdict, "sprt": {"delta": 0.05, "max_games": 200},
            "result": {"n": 200, "score_a": a, "score_b": b, "diff": a - b, "ci95": [a - b - 0.04, a - b + 0.04],
                       "llr": 3.1, "bounds": [-2.94, 2.94]}}


def test_decision_rule():
    d, why = decide(summary("H1"))
    assert d == "keep" and "better by at least delta = 0.05" in why and "proposal 0.600 against baseline 0.500" in why
    d, why = decide(summary("H0", a=0.4))
    assert d == "reject" and "not better by delta = 0.05" in why and "difference -0.100" in why
    d, why = decide(summary("undecided", "max_games"))
    assert d == "undecided" and "max_games = 200" in why and "[sprt] delta" in why
    d, why = decide(summary("undecided", "seeds"))
    assert d == "undecided" and "seeds ran out" in why


def test_patch_is_the_changed_keys():
    base = load(TOY).to_dict()
    prop = load(TOY, {"hints.lookahead.enabled": True, "hints.disable_groups": ["previews"],
                      "reward.shaping": []}).to_dict()
    assert changed(base, prop) == {"hints": {"disable_groups": ["previews"], "lookahead": {"enabled": True}}}
    assert changed(base, base) == {}
    assert "[hints.lookahead]\nenabled = true" in dump_toml(changed(base, prop))


@pytest.fixture(scope="module")
def toy_ckpt(tmp_path_factory):
    """A briefly trained toy checkpoint (with optimizer state)."""
    from alphaarena.train.run import train
    run = tmp_path_factory.mktemp("trial") / "base"
    train(load(TOY, {**TINY, "train.total_updates": 2}), run, log=QUIET)
    return run / "checkpoints" / "latest.pt"


def trial_args(ckpt, out, log, *extra):
    args = ["trial", TOY, "--checkpoint", str(ckpt), "--out", str(out), "--updates", "2", "--quiet"]
    for s in SMALL + [f"loop.log={log}"]:
        args += ["--set-both", s]
    return args + list(extra)


def test_lookahead_trial_end_to_end_and_resume(toy_ckpt, tmp_path, capsys):
    before = configs_digest()
    out, log = tmp_path / "trial", tmp_path / "hints" / "decisions.jsonl"
    args = trial_args(toy_ckpt, out, log, "--name", "la", "--set", "hints.lookahead.enabled=true")
    assert cli.main(args) == 0
    printed = capsys.readouterr().out
    st = json.loads((out / "trial.json").read_text())
    assert st["decision"] in ("keep", "reject", "undecided") and printed.startswith(st["decision"] + ": ")
    assert st["status"] == "decided" and st["version_start"] == 2 and st["version_target"] == 4
    assert st["proposal"]["config_diff"] == {"hints.lookahead.enabled": {"baseline": False, "proposal": True}}
    # new inputs (the la_* fields) cannot reuse the optimizer state: both branches start without it
    assert st["loads"]["proposal"]["optimizer_reset"] and not st["loads"]["baseline"]["optimizer_reset"]
    assert st["start"] == str(out / "start.pt") and "reset in both" in st["optimizer"]
    for br in ("proposal", "baseline"):
        b = st["branches"][br]
        assert Path(b["checkpoint"]) == out / br / "checkpoints" / "v000004.pt" and Path(b["checkpoint"]).exists()
        m = [json.loads(x) for x in (out / br / "metrics.jsonl").read_text().splitlines()]
        assert [x["version"] for x in m] == [3, 4] and b["last_metrics"]["version"] == 4
        assert ("hints" in m[-1]) == (br == "proposal")
        run = json.loads((out / br / "run.json").read_text())
        assert run["sessions"][0]["resumed_from"] == str(out / "start.pt")
        assert run["config"]["train"]["total_updates"] == 4 and not run["config"]["eval"]["background"]
    # same training seeds in both branches
    seeds = [json.loads((out / br / "metrics.jsonl").read_text().splitlines()[0])["seed_range"][0]
             for br in ("proposal", "baseline")]
    assert seeds[0] == seeds[1]
    c = st["comparison"]
    cs = json.loads((out / "compare" / "summary.json").read_text())
    assert c["verdict"] == cs["verdict"] and c["pairs"] == cs["result"]["n"] <= 80
    assert cs["a"]["checkpoint"] == st["branches"]["proposal"]["checkpoint"]
    assert cs["config_diff"] == {"hints.lookahead.enabled": {"a": True, "b": False}}
    # the log: one JSON line and a readable entry; a patch and an approval note only for a kept proposal
    recs = [json.loads(x) for x in log.read_text().splitlines()]
    assert len(recs) == 1 and recs[0]["decision"] == st["decision"] and recs[0]["reason"] == st["reason"]
    assert recs[0]["comparison"]["verdict"] == c["verdict"] and recs[0]["out"] == str(out)
    md = log.with_suffix(".md").read_text()
    assert md.startswith(f"## {st['id']}: {st['decision']}") and md.strip() == entry_markdown(st).strip()
    assert (out / "decision.md").read_text() == entry_markdown(st)
    if st["decision"] == "keep":
        assert st["approval"]["needed"] and st["approval"]["status"] == "pending"
        text = (out / "patch.toml").read_text()
        assert "[hints.lookahead]\nenabled = true" in text and "pending approval" in text
    else:
        assert not st["approval"]["needed"] and not (out / "patch.toml").exists()
    assert configs_digest() == before                          # configs/ never touched

    # running it again: already decided, nothing retrained, nothing logged twice
    n_log = (out / "proposal" / "train.log").read_text().count("$ ")
    assert cli.main(args) == 0
    assert len(log.read_text().splitlines()) == 1
    # an interrupted comparison: the branches are kept, the comparison runs again and the decision is logged
    st.pop("decision")
    st["status"] = "comparing"
    (out / "trial.json").write_text(json.dumps(st))
    for f in (out / "compare").iterdir():
        f.unlink()
    capsys.readouterr()
    assert cli.main(args) == 0
    st2 = json.loads((out / "trial.json").read_text())
    assert st2["decision"] == recs[0]["decision"] and (out / "compare" / "summary.json").exists()
    assert (out / "proposal" / "train.log").read_text().count("$ ") == n_log
    assert len(log.read_text().splitlines()) == 1             # already logged by the first run (logged = True)
    # a different trial in the same directory is refused
    assert cli.main(trial_args(toy_ckpt, out, log, "--name", "la", "--set", "train.lr=0.002")) == 1
    assert "holds a different trial" in capsys.readouterr().err
    assert configs_digest() == before


def test_config_with_and_refusals(toy_ckpt, tmp_path, capsys):
    import tomllib
    data = tomllib.loads(Path(TOY).read_text())
    data.setdefault("hints", {})["disable_groups"] = ["previews"]       # the proposal: the previews group off
    other = tmp_path / "other.toml"
    other.write_text(dump_toml(data))
    out, log = tmp_path / "t2", tmp_path / "d.jsonl"
    rc = cli.main(trial_args(toy_ckpt, out, log, "--name", "no-previews", "--config-with", str(other)))
    assert rc == 0
    st = json.loads((out / "trial.json").read_text())
    assert st["config_with"] == str(other.resolve()) and st["proposal"]["config_with"] == str(other.resolve())
    assert st["proposal"]["config_diff"] == {"hints.disable_groups": {"baseline": [], "proposal": ["previews"]}}
    assert st["loads"]["proposal"]["optimizer_reset"]                 # inputs removed: the layout changed
    assert st["decision"] in ("keep", "reject", "undecided") and len(log.read_text().splitlines()) == 1
    # refusals: nothing proposed, a proposal that changes nothing, a bad name, a missing checkpoint
    capsys.readouterr()
    assert cli.main(["trial", TOY, "--checkpoint", str(toy_ckpt), "--name", "x", "--out", str(tmp_path / "a")]) == 1
    assert "nothing proposed" in capsys.readouterr().err
    assert cli.main(["trial", TOY, "--checkpoint", str(toy_ckpt), "--name", "x", "--out", str(tmp_path / "b"),
                     "--set", "train.lr=0.001"]) == 1                 # toy.toml's own value
    assert "changes nothing" in capsys.readouterr().err
    assert cli.main(["trial", TOY, "--checkpoint", str(toy_ckpt), "--name", "a b", "--set", "train.lr=0.01"]) == 1
    assert cli.main(["trial", TOY, "--checkpoint", str(tmp_path / "none.pt"), "--name", "x",
                     "--set", "train.lr=0.01", "--out", str(tmp_path / "c")]) == 1
    assert "no checkpoint" in capsys.readouterr().err
