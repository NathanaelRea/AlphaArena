"""The multiplayer toy (alphaarena.sim.toy_mp) through VecSim: seats, perspective, offers answered by another
seat, per-seat scores, the `players` setting, and a reference bot that is good but beatable."""
import numpy as np
import pytest

from alphaarena.config import Config, SimulatorConfig
from alphaarena.frames import validate_row
from alphaarena.schema import Schema
from alphaarena.sim import SettingsError, load_schema, make_sim, players_of, random_actions, validate_settings
from alphaarena.sim import toy, toy_mp


def mp_cfg(**options) -> Config:
    return Config(simulator=SimulatorConfig(kind="pyo3", module="alphaarena.sim.toy_mp", options=options))


@pytest.fixture
def sim():
    s = make_sim(mp_cfg(), 12)
    yield s
    s.close()


def col(schema: Schema, path: str) -> int:
    return schema.resolve_field(path)[1]


def test_schema_uses_every_multiplayer_feature():
    s = Schema.from_json(toy_mp.schema())
    assert s.multiplayer and (s.min_players, s.max_players) == (2, 4)
    assert set(s.capabilities) == set(toy_mp.ALL_CAPABILITIES)
    seat = s.entity("seat")
    assert seat.capacity == s.max_players and seat.fields[0].name == "rel"
    assert {f.name for f in seat.fields if f.privileged} == set(toy_mp.GEMS)       # other seats' hidden hands
    assert any(f.kind == "ref" and f.target == "seat" for f in s.entity("offer").fields)
    assert [x.name for x in s.settings] == ["players"]
    assert load_schema(mp_cfg()).hash == s.hash


def test_players_setting():
    s = Schema.from_json(toy_mp.schema())
    assert validate_settings(s, {"players": np.int64(4)}) == {"players": 4}
    assert players_of(s, {}) == 3 and players_of(s, {"players": 2}) == 2
    for bad in (1, 5, 2.5, "3"):
        with pytest.raises(SettingsError):
            validate_settings(s, {"players": bad})
    single = Schema.from_json(toy.schema())
    assert validate_settings(single, {"players": 1}) == {}                         # a fixed seat count may be named
    assert players_of(single, {}) == 1
    with pytest.raises(SettingsError, match="1 player"):
        validate_settings(single, {"players": 2})


def test_reset_records_seats_per_env(sim):
    assert sim.max_players == 4
    sim.reset(sim.all_ids, range(12), [{"players": 2 + i % 3} for i in range(12)])
    assert sim.players.tolist() == [2 + i % 3 for i in range(12)]
    b = sim.observe(sim.all_ids)
    assert b["seat.count"][:12].tolist() == sim.players.tolist()
    for r in range(12):
        assert validate_row(sim.schema, b, r) == []
    sim.reset([0], [5])                                                            # default: 3 seats
    assert sim.players[0] == 3


def test_frames_are_from_the_acting_seats_perspective(sim):
    """rel 0 is the actor; its own hand comes as `hold` entities; other seats' hands only in privileged fields."""
    s = sim.schema
    rng = np.random.default_rng(0)
    sim.reset(sim.all_ids, range(12), {"players": 4})
    games = sim.backend.sim.games
    answered = 0
    for _ in range(60):
        b = sim.observe(sim.all_ids)
        for r in range(12):
            g = games[r]
            if g.done:
                continue
            a, n = int(b["to_play"][r]), g.n
            assert a == g.to_play
            seat = b["seat.fields"][r, :n]
            assert seat[:, col(s, "seat.rel")].tolist() == list(range(n))
            for rel in range(n):
                q = (a + rel) % n
                hand = [seat[rel, col(s, f"seat.{c}")] for c in toy_mp.GEMS]
                assert hand == g.hands[q] and seat[rel, col(s, "seat.points")] == g.points[q]
                assert seat[rel, col(s, "seat.gems")] == sum(g.hands[q])
                assert seat[rel, col(s, "seat.to_move")] == (q == g.seat)
            k = int(b["hold.count"][r])
            own = dict(zip(b["hold.ids"][r, :k].tolist(), b["hold.fields"][r, :k, col(s, "hold.count")].tolist()))
            assert own == {c: h for c, h in enumerate(g.hands[a]) if h}
            answering = bool(b["table.fields"][r, 0, col(s, "table.answering")])
            assert answering == (int(b["offer.count"][r]) == 1)
            if answering:                                     # asked of a seat whose turn it is not
                answered += 1
                frm = int(b["offer.fields"][r, 0, col(s, "offer.from")])
                assert a != g.seat and seat[frm, col(s, "seat.to_move")] == 1
                names = {s.action_types[t].name for t in b["actions.type"][r, :int(b["actions.count"][r])]}
                assert names <= {"accept", "refuse"} and "refuse" in names
        res = sim.step(sim.all_ids, random_actions(b, 12, rng))
        if res.done.any():
            d = np.flatnonzero(res.done)
            sim.reset(d, d + 100, {"players": 4})
    assert answered > 10


@pytest.mark.parametrize("players", [2, 3, 4])
def test_scores_and_scalars_per_seat(players):
    sim = make_sim(mp_cfg(), 40)
    try:
        rng = np.random.default_rng(players)
        sim.reset(sim.all_ids, range(40), {"players": players})
        live, ended = sim.all_ids, 0
        while live.size:
            b = sim.observe(live)
            assert (b["to_play"][:live.size] < players).all()
            res = sim.step(live, random_actions(b, live.size, rng))
            assert (res.status == 0).all() and not res.scores[~res.done].any() and not res.scalars[~res.done].any()
            for j in np.flatnonzero(res.done):
                sc = res.scores[j]
                assert abs(sc.sum() - 1) < 1e-6 and not sc[players:].any() and not res.scalars[j, players:].any()
                pts = res.scalars[j, :players, 0]
                assert np.array_equal(sc[:players] > 0, pts == pts.max())                # the most points win
                ended += 1
            live = live[~res.done]
        assert ended == 40
        assert sim.stats["games"] == 40 and sim.stats["wins"] == sim.stats["losses"] == 0    # single-player stats only
        assert sim.observe(sim.all_ids)["to_play"][:40].tolist() == [0] * 40                # finished: seat 0
    finally:
        sim.close()


def frame_policy(schema: Schema, b: dict, n: int) -> np.ndarray:
    """A better scripted player that reads only what the policy network sees (no privileged fields): waits
    for 5 gems, and from the endgame on cashes a pile every turn so none is left over."""
    T = {a.name: i for i, a in enumerate(schema.action_types)}
    c_count, c_left = col(schema, "hold.count"), col(schema, "table.rounds_left")
    c_ans, c_rec, c_pay = col(schema, "table.answering"), col(schema, "offer.receive"), col(schema, "offer.pay")
    out = np.zeros(n, np.int32)
    for r in range(n):
        na = int(b["actions.count"][r])
        types, ids, slots = b["actions.type"][r, :na], b["actions.id"][r, :na], b["actions.slots"][r, :na]
        k = int(b["hold.count"][r])
        colors, counts = b["hold.ids"][r, :k], b["hold.fields"][r, :k, c_count]
        own = dict(zip(colors.tolist(), counts.tolist()))
        if b["table.fields"][r, 0, c_ans]:
            rec, pay = int(b["offer.fields"][r, 0, c_rec]), int(b["offer.fields"][r, 0, c_pay])
            accept = np.flatnonzero(types == T["accept"])
            good = accept.size and own.get(rec, 0) + 1 > own.get(pay, 0)
            out[r] = accept[0] if good else np.flatnonzero(types == T["refuse"])[0]
            continue
        out[r] = np.flatnonzero(types == T["pass"])[0]
        if not k:
            continue
        big = int(np.argmax(counts))
        if counts[big] >= 5 or k >= b["table.fields"][r, 0, c_left] + 1:
            out[r] = np.flatnonzero((types == T["cash"]) & (slots[:, 0] == big))[0]
            continue
        single = [i for i in np.flatnonzero(counts == 1) if i != big]
        if counts[big] >= 2 and single:
            m = np.flatnonzero((types == T["offer"]) & (slots[:, 0] == single[0]) & (ids == colors[big]) & (slots[:, 1] == 1))
            if m.size:
                out[r] = m[0]
    return out


def seat_score(players: int, hero: str, others: str, games: int = 300) -> float:
    """Mean score of `hero` playing one seat (rotating over games) against `others` in the other seats."""
    sim = make_sim(mp_cfg(), games)
    try:
        rng = np.random.default_rng(1)
        sim.reset(sim.all_ids, 5000 + np.arange(games), {"players": players})
        seat = np.arange(games) % players
        live, total = sim.all_ids, 0.0
        while live.size:
            b = sim.observe(live)
            n = live.size
            choice = {"random": lambda: random_actions(b, n, rng), "reference": lambda: sim.reference_actions(live),
                      "frame_policy": lambda: frame_policy(sim.schema, b, n)}
            acts = np.where(b["to_play"][:n] == seat[live], choice[hero](), choice[others]())
            res = sim.step(live, acts)
            total += res.scores[np.flatnonzero(res.done), seat[live[res.done]]].sum()
            live = live[~res.done]
        return total / games
    finally:
        sim.close()


@pytest.mark.parametrize("players", [2, 3, 4])
def test_reference_bot_beats_random_and_leaves_headroom(players):
    """The reference bot clearly beats random play, and a better policy (one that sees only the policy's
    inputs) clearly beats the reference bot: the toy is a self-play learning target."""
    fair = 1 / players
    assert seat_score(players, "reference", "random") > fair + 0.1
    assert seat_score(players, "frame_policy", "reference") > fair + 0.1


def test_restore_carries_the_seat_count(sim):
    sim.reset([0, 1], [1, 2], [{"players": 2}, {"players": 4}])
    h = sim.snapshot([0])
    sim.restore([1], h)
    assert sim.players[:2].tolist() == [2, 2]
    assert sim.observe([1])["seat.count"][0] == 2
    sim.release(h)
    assert not sim._snap_players
