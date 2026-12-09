"""The mistake report (loop/report.py, PRD L2, L3): each source on constructed cases (a scripted model on the toy
with a planted blunder the reference bot beats), the lookahead continuation, schema-driven rendering (with and
without the simulator's `describe`), JSON and text agreeing, and briefly trained checkpoints on toy and toy_mp."""
import json
from pathlib import Path

import numpy as np
import pytest

from alphaarena import cli
from alphaarena.config import load
from alphaarena.frames import frame_to_json
from alphaarena.loop.render import action_text, named_frame, state_text
from alphaarena.loop.report import (SOURCES, Continuation, NetModel, ReportModel, build_report, default_out,
                                    make_continuation, report_markdown, write_report)
from alphaarena.sim import load_schema, make_sim

ROOT = Path(__file__).resolve().parents[1]
TOY = str(ROOT / "configs" / "toy.toml")
TOY_MP = str(ROOT / "configs" / "toy_mp.toml")
QUIET = lambda s: None       # noqa: E731
NO_DESCRIBE = {"simulator.options": {"capabilities": ["deterministic_seed", "snapshot_restore", "reference_bot",
                                                      "json_frames"]}}
TINY = {"train.n_actors": 1, "train.envs_per_actor": 16, "train.steps_per_update": 256, "train.minibatch": 128,
        "eval.background": False}


# ---- a scripted model: the reference bot's play with one planted blunder --------------------------

def first_decision(bufs, r) -> bool:
    """The toy's first decision of a game: turn 1, full energy, a full hand (unique to it)."""
    p = bufs["player.fields"][r, 0]
    return p[3] == 1 and p[2] == 3 and bufs["card.count"][r] == 4


class Scripted(ReportModel):
    """Chooses what the reference bot would, except `end_turn` at a game's first decision (a planted blunder:
    the toy lists end_turn last). Its value is `value(bufs, rows)`."""

    def __init__(self, value):
        self.value = value

    def evaluate(self, sim, env_ids, bufs, rows):
        ref = sim.reference_actions(env_ids)
        choice, probs = [], []
        for r, a in zip(np.asarray(rows).tolist(), ref.tolist()):
            n = int(bufs["actions.count"][r])
            c = n - 1 if first_decision(bufs, r) else int(a)
            p = np.full(n, 0.1 / max(n - 1, 1))
            p[c] = 0.9 if n > 1 else 1.0
            choice.append(c)
            probs.append(p)
        return np.array(choice, np.int32), probs, self.value(bufs, np.asarray(rows))

    def values(self, bufs, rows):
        return self.value(bufs, np.asarray(rows))

    def describe(self):
        return {"player": "scripted"}


def const(v):
    return lambda bufs, rows: np.full(len(rows), v)


def enemy_hp_value(bufs, rows):
    """0.5 - (enemy HP left) / 30: hitting an enemy is worth 1/30 per point."""
    hp = bufs["enemy.fields"][rows, :, 0]
    alive = np.arange(hp.shape[1]) < bufs["enemy.count"][rows][:, None]
    return 0.5 - np.where(alive, hp, 0).sum(1) / 30.0


def play_line(cfg, seed: int, blunder: bool) -> tuple[float, int]:
    """The toy from `seed` with the reference bot, after end_turn as the first action when `blunder`: (score,
    the bot's first choice)."""
    sim = make_sim(cfg, 1)
    sim.reset([0], [seed], cfg.settings["eval"])
    bufs = sim.observe([0])
    first = int(sim.reference_actions([0])[0])
    a = int(bufs["actions.count"][0]) - 1 if blunder else first
    while True:
        res, bufs = sim.step_observe([0], [a])
        if res.done[0]:
            sim.close()
            return float(res.scores[0, 0]), first
        a = int(sim.reference_actions([0])[0])


@pytest.fixture(scope="module")
def scripted_report():
    cfg = load(TOY)
    doc, lines = build_report(cfg, Scripted(const(0.9)), games=40, top=200, log=QUIET)
    return cfg, doc, lines


def by_id(lines):
    return {x["id"]: x for x in lines}


def test_reference_bot_source_finds_the_planted_blunders(scripted_report):
    cfg, doc, lines = scripted_report
    dec = by_id(lines)
    flagged = doc["by_source"]["reference_bot"]
    expected = set()
    for seed in range(40):
        bot_score, bot_first = play_line(cfg, seed, False)
        blunder_score, _ = play_line(cfg, seed, True)
        if bot_score > blunder_score:
            expected.add(seed)
    assert expected, "the blunder should cost some games"
    assert {f["seed"] for f in flagged} == expected
    assert all(f["step"] == 0 and dec[f["decision"]]["turn"] == 0 for f in flagged)    # the first decisions
    assert all(f["score"] == 1.0 for f in flagged)              # a win against a loss, in result units
    info = doc["sources"]["reference_bot"]
    assert info["available"] and info["rollouts"] == 1 and not info["random_play"]
    assert info["compared"] == sum(1 for x in lines if x["bot"] is not None and x["bot"] != x["action"])
    # the bot only disagrees with the blunders, and each item shows the evidence
    assert all(x["step"] == 0 for x in lines if x["bot"] is not None and x["bot"] != x["action"])
    it = next(i for i in doc["items"] if any(s["source"] == "reference_bot" for s in i["sources"]))
    src = next(s for s in it["sources"] if s["source"] == "reference_bot")
    assert src["wins_bot"] == 1 and src["wins_model"] == 0 and src["taken"] == it["taken"] and src["bot"] == it["bot"]
    assert it["actions"][it["taken"]]["text"] == "end_turn" and it["actions"][it["bot"]]["bot"]


def test_value_drop_and_confident_win_on_a_constant_value(scripted_report):
    """With a value of 0.9 everywhere, the value only falls at the last decision of a lost game (0.9 -> 0), and
    every lost game was rated a likely win and turned there."""
    cfg, doc, lines = scripted_report
    lost = set()
    last: dict[int, int] = {}
    for x in lines:
        last[x["seed"]] = max(last.get(x["seed"], -1), x["step"])
    for seed in range(40):
        score, _ = play_line(cfg, seed, True)                   # the report's games are the blunder lines
        if score == 0:
            lost.add(seed)
    vd = doc["by_source"]["value_drop"]
    assert {(f["seed"], f["step"]) for f in vd} == {(s, last[s]) for s in lost}
    assert all(f["score"] == pytest.approx(0.9) for f in vd)
    cw = doc["by_source"]["confident_win"]
    assert {(f["seed"], f["step"]) for f in cw} == {(s, last[s]) for s in lost}
    for f in cw:      # the peak implied win chance: 0.9 / gamma^(T-1), clipped to 1
        assert f["score"] == pytest.approx(min(1.0, 0.9 / cfg.train.gamma ** last[f["seed"]]), abs=1e-4)
    # won games: no drop; mid-game decisions: drop of only 0.9 (1 - gamma)
    won_drops = [x["drop"] for x in lines if x["seed"] not in lost or x["step"] != last[x["seed"]]]
    assert max(won_drops) < 0.11
    assert doc["games"]["count"] == 40 and doc["games"]["wins"] == 40 - len(lost)


def test_items_merge_sources_and_rank_by_combined_score(scripted_report):
    _, doc, _ = scripted_report
    items = doc["items"]
    assert [i["rank"] for i in items] == list(range(1, len(items) + 1))
    assert [i["score"] for i in items] == sorted((i["score"] for i in items), reverse=True)
    assert len({i["decision"] for i in items}) == len(items)                 # one item per decision
    for i in items:
        assert i["score"] == pytest.approx(sum(s["score"] for s in i["sources"]), abs=2e-4)
        assert [s["score"] for s in i["sources"]] == sorted((s["score"] for s in i["sources"]), reverse=True)
    flagged = {f["decision"] for s in SOURCES for f in doc["by_source"][s]}
    assert {i["decision"] for i in items} == flagged                         # top 200 >= everything flagged
    for s in SOURCES:
        sc = [f["score"] for f in doc["by_source"][s]]
        assert sc == sorted(sc, reverse=True)
        assert all(f["item"] == next(i["rank"] for i in items if i["decision"] == f["decision"])
                   for f in doc["by_source"][s])
    # lost games are flagged by three sources at their last decision: those come first
    assert len(items[0]["sources"]) >= 2


def test_top_keeps_each_sources_best():
    cfg = load(TOY)
    doc, _ = build_report(cfg, Scripted(const(0.9)), games=40, top=4, log=QUIET)
    items = doc["items"]
    assert len(items) <= 4
    for s in SOURCES:          # ceil(4 / 4) = 1: each source's own best is listed
        if doc["by_source"][s]:
            assert doc["by_source"][s][0]["item"] is not None


def test_lookahead_source_values_each_action_by_the_continuation():
    """With a value of 0.5 - enemy HP / 30, ending the first turn without attacking (the planted blunder) is
    worth the best attack's damage / 30 less after the configured continuation (play, end the turn)."""
    cfg = load(TOY)
    doc, lines = build_report(cfg, Scripted(enemy_hp_value), games=20, top=200, log=QUIET)
    info = doc["sources"]["lookahead"]
    assert info["available"] and not info["fallback"]
    assert info["continuation"]["action_types"] == ["end_turn"] and info["continuation"]["max_steps"] == 1
    la = {f["decision"]: f for f in doc["by_source"]["lookahead"]}
    items = {i["decision"]: i for i in doc["items"]}
    firsts = [x for x in lines if x["step"] == 0]
    assert len(firsts) == 20
    n_checked = 0
    for x in firsts:
        it = items.get(x["id"])
        frame = it["state"]["frame"] if it else None
        q = np.array(x["q"], dtype=float)
        assert x["action"] == len(q) - 1                        # end_turn, the blunder
        best = float(np.nanmax(q))
        if best - q[-1] > cfg.loop.lookahead_margin:
            assert x["id"] in la and la[x["id"]]["score"] == pytest.approx(best - q[-1], abs=1e-3)
            src = next(s for s in it["sources"] if s["source"] == "lookahead")
            assert src["best"] == it["lookahead_best"] != x["action"] and src["taken"] == x["action"]
            assert it["actions"][src["best"]]["lookahead_best"] and it["actions"][src["best"]]["value"] == src["q_best"]
            # the gap is the damage the best attack does (or the HP it takes off), / 30
            assert frame is not None
            dmg = max(min(a["fields"]["damage"], next(e["fields"]["hp"] for e in frame["entities"]["enemy"]
                                                      if e["label"] == a["slots"]["target"]))
                      for a in frame["actions"] if a["type"] == "play" and a["slots"]["target"])
            assert best - q[-1] == pytest.approx(dmg / 30.0, abs=1e-3)
            n_checked += 1
    assert n_checked >= 15
    for f in doc["by_source"]["lookahead"]:
        x = by_id(lines)[f["decision"]]
        assert f["score"] > cfg.loop.lookahead_margin and np.nanargmax(np.array(x["q"], float)) != x["action"]


def test_continuation_ends_where_the_config_says():
    """max_steps 0: each action's end frame is the frame right after it, as if stepped directly."""
    cfg = load(TOY, {"hints.lookahead.max_steps": 0, "hints.lookahead.stop_after": []})
    schema = load_schema(cfg)
    cont, info = make_continuation(cfg, schema)
    assert isinstance(cont, Continuation) and not info["fallback"] and info["continuation"]["max_steps"] == 0
    sim = make_sim(cfg, 2, scratch=8)
    sim.reset(sim.all_ids, [3, 4], {"difficulty": 1})
    bufs = sim.observe(sim.all_ids)
    r = cont.run(sim, sim.all_ids, bufs, sim.all_ids)
    n = bufs["actions.count"][:2]
    assert len(r["action"]) == int(n.sum()) and not r["error"].any()
    for k in range(len(r["action"])):
        e, a = int(r["frame"][k]), int(r["action"][k])
        other = make_sim(cfg, 1)
        other.reset([0], [3 + e], {"difficulty": 1})
        other.observe([0])
        res, ob = other.step_observe([0], [a])
        assert not res.done[0] and not r["ended"][k]
        end = {key: v[r["end"][k]:r["end"][k] + 1] for key, v in r["frames"].items()}
        assert frame_to_json(schema, end, 0) == frame_to_json(schema, ob, 0)
        other.close()
    # the game envs were only snapshotted: their frames are unchanged
    assert frame_to_json(schema, sim.observe(sim.all_ids), 0) == frame_to_json(schema, bufs, 0)
    sim.close()
    # a config that does not fit falls back to "take the action, read the next decision"
    bad = load(TOY, {"hints.lookahead.action_types": [], "hints.lookahead.max_steps": 2})
    cont, info = make_continuation(bad, schema)
    assert info["fallback"] and info["continuation"]["max_steps"] == 0 and "action_types" in info["why"]
    nosnap = load(TOY, {"simulator.options": {"capabilities": ["deterministic_seed", "reference_bot"]}})
    assert make_continuation(nosnap, load_schema(nosnap)) == (None, {"available": False, "why":
                                                              "needs the simulator capability snapshot_restore"})


# ---- rendering ---------------------------------------------------------------------------------

def test_generic_rendering_from_the_schema():
    cfg = load(TOY)
    schema = load_schema(cfg)
    sim = make_sim(cfg, 1)
    for seed in range(50):               # a game where the second enemy protects the first
        sim.reset([0], [seed], {"difficulty": 1})
        bufs = sim.observe([0])
        if bufs["enemy.fields"][0, 1, 2] == 0:
            break
    frame = frame_to_json(schema, bufs, 0)
    nf = named_frame(schema, frame)
    monsters = schema.name_lists["monster"]
    e0 = nf["entities"]["enemy"][0]
    assert e0["label"] == f"enemy[0] {monsters[int(bufs['enemy.ids'][0, 0])]}" and e0["name"] in monsters
    e1 = nf["entities"]["enemy"][1]
    assert e1["fields"]["protects"] == e0["label"] and e0["fields"]["protects"] is None
    assert nf["entities"]["player"][0]["label"] == "player"                    # capacity 1: no index
    assert nf["entities"]["player"][0]["fields"]["difficulty"] == 1 and "enemy.next_intent" in nf["privileged"]
    text = state_text(schema, frame)
    assert f"enemy[1] {e1['name']}: hp " in text and f"protects {e0['label']}" in text and "next_intent* " in text
    assert "(* privileged" in text and text.splitlines()[0].startswith("player: hp 30, block 0, energy 3")
    acts = nf["actions"]
    assert acts[-1]["text"] == "end_turn" and acts[-1]["type"] == "end_turn"
    play = next(a for a in acts if a["type"] == "play" and a["slots"]["target"])
    card = play["slots"]["card"]
    assert card.startswith("card[") and card.split(" ")[1] in schema.name_lists["card"]
    assert play["text"] == (f"play: card={card}, target={play['slots']['target']} "
                            f"(damage {int(play['fields']['damage'])})")
    assert action_text(schema, frame, len(acts) - 1) == "end_turn"
    guard = [a for a in acts if a["type"] == "play" and a["slots"]["target"] is None]
    for g in guard:
        assert g["text"].endswith("target=-") and "damage" not in g["text"]
    sim.close()
    # multiplayer: perspective note, names of actions with a name list
    mcfg = load(TOY_MP)
    ms = load_schema(mcfg)
    sim = make_sim(mcfg, 1)
    sim.reset([0], [5], {"players": 3})
    bufs = sim.observe([0])
    frame = frame_to_json(ms, bufs, 0)
    text = state_text(ms, frame)
    assert text.startswith("seat 0 to play") and "seat[2]: rel 2" in text and "amber* " in text
    offers = [a for a in named_frame(ms, frame)["actions"] if a["type"] == "offer"]
    assert offers and all(a["name"] in ms.name_lists["gem"] and a["text"].startswith(f"offer {a['name']}: give=hold[")
                          for a in offers)
    sim.close()


# ---- briefly trained checkpoints --------------------------------------------------------------------

@pytest.fixture(scope="module")
def toy_run(tmp_path_factory):
    from alphaarena.train.run import train
    run = tmp_path_factory.mktemp("report") / "toy"
    train(load(TOY, {**TINY, "train.total_updates": 3}), run, log=QUIET)
    return run


@pytest.fixture(scope="module")
def toy_mp_run(tmp_path_factory):
    from alphaarena.train.run import train
    run = tmp_path_factory.mktemp("report") / "toy_mp"
    train(load(TOY_MP, {**TINY, "train.total_updates": 2}), run, log=QUIET)
    return run


def check_text_matches_json(out: Path):
    doc = json.loads((out / "report.json").read_text())
    md = (out / "report.md").read_text()
    assert md == report_markdown(doc)
    for it in doc["items"]:
        assert f"### {it['rank']}. seed {it['game']['seed']}" in md
        for a in it["actions"]:
            assert f"| {a['index']} | {a['text']} | {a['prob']:.3f} |" in md
        for s in it["sources"]:
            assert s["text"] in md
        st = it["state"]
        assert (st["describe"] or st["text"]) in md
    return doc, md


def test_report_command_on_a_trained_toy_checkpoint(toy_run, tmp_path, capsys):
    out = tmp_path / "rep"
    rc = cli.main(["report", TOY, "--checkpoint", str(toy_run), "--games", "16", "--top", "6", "--out", str(out),
                   "--quiet"])
    assert rc == 0
    assert "decisions in 16 games" in capsys.readouterr().out
    doc, md = check_text_matches_json(out)
    lines = [json.loads(x) for x in (out / "decisions.jsonl").read_text().splitlines()]
    assert len(lines) == doc["games"]["decisions"] and doc["games"]["count"] == 16
    assert doc["model"]["version"] == 3 and doc["model"]["ema"] and doc["games"]["mode"] == "single-player"
    assert all(doc["sources"][s]["available"] for s in SOURCES)
    assert sum(doc["sources"][s]["flagged"] for s in SOURCES) > 0 and 0 < len(doc["items"]) <= 6
    for x in lines:
        assert abs(sum(x["probs"]) - 1) < 1e-3 and len(x["q"]) == len(x["probs"]) and 0 <= x["action"] < len(x["probs"])
    for it in doc["items"]:            # the simulator's describe text, the schema rendering in JSON too
        assert it["state"]["describe"].startswith("turn ") and it["state"]["text"].startswith("player: hp")
        assert sum(a["taken"] for a in it["actions"]) == 1 and it["actions"][it["taken"]]["taken"]
        assert it["followed"] or it["end"]
        assert "State (the simulator's description)" in md
    # the default output directory sits in the run directory, named by version
    assert default_out(toy_run, 3) == toy_run / "report-v000003"
    assert default_out(toy_run / "checkpoints" / "v000003.pt", 3) == toy_run / "report-v000003"
    assert default_out(tmp_path / "x.pt", None) == tmp_path / "report-x"


def test_report_without_describe_uses_the_schema(toy_run, tmp_path):
    cfg = load(TOY, NO_DESCRIBE)
    from alphaarena.eval.play import load_model_player
    doc, lines = build_report(cfg, NetModel(load_model_player(cfg, toy_run)), games=8, top=5, follow=2, log=QUIET)
    out = tmp_path / "rep"
    write_report(out, doc, lines)
    doc, md = check_text_matches_json(out)
    assert doc["items"]
    for it in doc["items"]:
        assert it["state"]["describe"] is None and len(it["followed"]) <= 2
    assert "State (from the schema)" in md and "State (the simulator's description)" not in md
    assert "player: hp " in md and "(* privileged: seen by the value head" in md


def test_report_on_toy_mp_rotating_seats_and_self_play(toy_mp_run, tmp_path):
    out = tmp_path / "mp"
    assert cli.main(["report", TOY_MP, "--checkpoint", str(toy_mp_run), "--games", "6", "--top", "5",
                     "--out", str(out), "--quiet"]) == 0
    doc, md = check_text_matches_json(out)
    lines = [json.loads(x) for x in (out / "decisions.jsonl").read_text().splitlines()]
    assert doc["games"]["opponent"] == "reference" and "against reference" in doc["games"]["mode"]
    assert {(x["seed"], x["seat"]) for x in lines} == {(s, s % 3) for s in range(6)}     # one seat, rotating
    assert doc["games"]["fair_share"] == pytest.approx(1 / 3)
    for it in doc["items"]:
        assert it["game"]["players"] == 3 and it["game"]["seat"] == it["game"]["seed"] % 3
        assert any(x["by"] == "reference" for x in it["followed"]) or it["end"]
    out = tmp_path / "self"
    cfg = load(TOY_MP, NO_DESCRIBE)
    from alphaarena.eval.play import load_model_player
    doc, lines = build_report(cfg, NetModel(load_model_player(cfg, toy_mp_run)), games=3, opponent="self", top=4,
                              log=QUIET)
    assert doc["games"]["opponent"] == "self" and doc["games"]["mode"].startswith("self-play")
    assert {(x["seed"], x["seat"]) for x in lines} == {(s, k) for s in range(3) for k in range(3)}
    write_report(out, doc, lines)
    doc, md = check_text_matches_json(out)
    assert not doc["items"] or "to play (frame from its perspective)" in md


def test_report_command_errors(tmp_path, capsys):
    assert cli.main(["report", TOY, "--checkpoint", str(tmp_path / "missing.pt"), "--out", str(tmp_path / "o")]) == 1
    assert "no checkpoint" in capsys.readouterr().err
