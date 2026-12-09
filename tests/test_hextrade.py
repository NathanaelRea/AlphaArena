"""Hextrade (games/hextrade, on crates/aa-sim): the multiplayer example game against protocol version 2.
PyO3 module, C interface and native server; rules seen through frames; perspective and hidden cards.

After changing the Rust code: `uv sync --reinstall-package aa-hextrade`.
"""
from __future__ import annotations

import ctypes
import json
import os
import shutil
import socket
import struct
import subprocess
import tempfile
import time
from pathlib import Path

import numpy as np
import pytest

aa = pytest.importorskip("aa_hextrade")

from alphaarena.frames import decode_frames_into, json_into, validate_row  # noqa: E402
from alphaarena.schema import Schema, allocate_buffers  # noqa: E402

GAME_DIR = Path(__file__).resolve().parents[1] / "games" / "hextrade"
SCHEMA = Schema.from_json(aa.schema())
K = len(SCHEMA.outcome_scalars)
P = SCHEMA.max_players
ACT = {a.name: i for i, a in enumerate(SCHEMA.action_types)}
RES = ("reed", "salt", "copper", "silk")
TARGET = 10
POST_COST, TRAIL_COST, WORKSHOP_COST = (1, 1, 0, 1), (1, 0, 1, 0), (0, 2, 2, 1)
SCALAR = {name: i for i, name in enumerate(SCHEMA.outcome_scalars)}


def i32(x) -> np.ndarray:
    return np.ascontiguousarray(x, dtype=np.int32)


def u64(x) -> np.ndarray:
    return np.ascontiguousarray(x, dtype=np.uint64)


def col(path: str) -> int:
    return SCHEMA.resolve_field(path)[1]


def players(n: int) -> str:
    return json.dumps({"players": n})


def step(sim, ids, actions):
    """step_many with fresh outputs: (done uint8[n], status int8[n], scores float32[n, P], scalars float32[n, P, K])."""
    n = len(ids)
    d, st = np.zeros(n, np.uint8), np.zeros(n, np.int8)
    sc, sl = np.zeros((n, P), np.float32), np.zeros((n, P, K), np.float32)
    sim.step_many(i32(ids), i32(actions), d, st, sc, sl)
    return d, st, sc, sl


def rows_equal(a: dict, b: dict, n: int) -> list[str]:
    """Keys whose first `n` rows differ within the counts."""
    bad = [] if np.array_equal(a["to_play"][:n], b["to_play"][:n]) else ["to_play"]
    for t in SCHEMA.entity_types:
        c = a[f"{t.name}.count"][:n]
        if not np.array_equal(c, b[f"{t.name}.count"][:n]):
            bad.append(f"{t.name}.count")
            continue
        mask = np.arange(t.capacity)[None, :] < c[:, None]
        for k in ("ids", "fields"):
            if not np.array_equal(a[f"{t.name}.{k}"][:n][mask], b[f"{t.name}.{k}"][:n][mask]):
                bad.append(f"{t.name}.{k}")
    c = a["actions.count"][:n]
    if not np.array_equal(c, b["actions.count"][:n]):
        return bad + ["actions.count"]
    mask = np.arange(SCHEMA.max_actions)[None, :] < c[:, None]
    for k in ("type", "id", "slots", "fields"):
        if not np.array_equal(a[f"actions.{k}"][:n][mask], b[f"actions.{k}"][:n][mask]):
            bad.append(f"actions.{k}")
    return bad


def observe(sim, env: int) -> dict:
    """One env's frame as a dict of plain arrays (row 0 of fresh buffers)."""
    b = allocate_buffers(SCHEMA, 1)
    sim.encode_into(i32([env]), b)
    return {k: v[0].copy() for k, v in b.items()}


def actions_of(f: dict) -> list[tuple[str, int, tuple]]:
    n = int(f["actions.count"])
    return [(SCHEMA.action_types[f["actions.type"][a]].name, int(f["actions.id"][a]), tuple(f["actions.slots"][a].tolist()))
            for a in range(n)]


def entity(f: dict, name: str) -> np.ndarray:
    return f[f"{name}.fields"][: int(f[f"{name}.count"])]


def held(f: dict) -> list[int]:
    return entity(f, "resource")[:, col("resource.held")].astype(int).tolist()


def phase(f: dict) -> str:
    """The decision's phase, or "over" for a finished game's empty frame."""
    if not int(f["game.count"]):
        return "over"
    return SCHEMA.name_lists["phase"][int(entity(f, "game")[0, col("game.phase")])]


def game_field(f: dict, name: str) -> float:
    return float(entity(f, "game")[0, col(f"game.{name}")])


# ---- schema -----------------------------------------------------------------------------------

def test_schema_uses_every_multiplayer_feature():
    s = SCHEMA
    assert s.protocol_version == aa.PROTOCOL_VERSION == 2
    assert (s.min_players, s.max_players, s.multiplayer) == (3, 4, True)
    assert [(x.name, x.kind, x.min, x.max, x.default) for x in s.settings] == [("players", "int", 3, 4, 4)]
    assert s.capabilities == {"deterministic_seed", "snapshot_restore", "reference_bot", "json_frames", "describe"}
    assert [t.name for t in s.entity_types] == ["game", "seat", "resource", "hex", "site", "edge", "contract", "proposal"]
    assert {t.name: t.capacity for t in s.entity_types} == {
        "game": 1, "seat": 4, "resource": 4, "hex": 20, "site": 58, "edge": 77, "contract": 3, "proposal": 1}
    seat = s.entity("seat")
    assert seat.fields[0].name == "rel" and seat.fields[0].kind == "cat"
    # Other seats' cards: privileged, and nowhere else.
    assert [f.name for t in s.entity_types for f in t.fields if f.privileged] == list(RES)
    assert all(f.name in RES for f in seat.fields if f.privileged)
    # The board graph as refs.
    refs = {(t.name, f.name): f.target for t in s.entity_types for f in t.fields if f.kind == "ref"}
    assert refs == {("hex", "workshop_seat"): "seat", ("site", "hex_a"): "hex", ("site", "hex_b"): "hex",
                    ("site", "hex_c"): "hex", ("site", "owner_seat"): "seat", ("edge", "site_a"): "site",
                    ("edge", "site_b"): "site", ("edge", "owner_seat"): "seat", ("proposal", "proposer"): "seat"}
    hints = {f.hint_group for t in s.entity_types for f in t.fields} | {f.hint_group for f in s.action_fields}
    assert hints >= {"production", "race", "plans", "previews"}
    slots = {a.name: [(x.name, x.target) for x in a.slots] for a in s.action_types}
    assert slots["post"] == [("site", "site")] and slots["trail"] == [("edge", "edge")]
    assert slots["workshop"] == [("hex", "hex")] and slots["trade_with"] == [("seat", "seat")]
    assert slots["market"] == [("buy", "resource"), ("pay", "resource")]
    names = {a.name: a.names for a in s.action_types}
    assert names["propose"] == "offer" and names["provisions"] == "provisions"
    assert len(s.name_lists["offer"]) == 36 and s.name_lists["offer"][0] == "give_1_reed_for_1_salt"
    assert len(s.name_lists["contract"]) == 24 and len(s.name_lists["provisions"]) == 10
    assert s.max_actions == 58 + 77 + 20 + 3 + 12 + 36 + 1
    assert s.outcome_scalars == ("points", "posts", "workshops", "trails", "contracts", "trades", "market_buys",
                                 "produced", "decisions", "rounds")
    assert aa.Simulator(1).schema() == aa.schema()


# ---- M2 done criterion: JSON mode matches binary mode ----------------------------------------

def check_frames_to_the_end(sim, ids: np.ndarray, seats: np.ndarray, rng, p_reference: float = 0.0,
                            validate_every: int = 1) -> dict:
    """Plays every env to the end; on every frame checks that to_play is a seat of that game and that
    encode_into, the binary codec and the JSON codec give exactly equal arrays, and on every
    `validate_every`-th step validate_row. Checks every step's scores. Returns how often each action
    type was legal."""
    n = len(ids)
    A, B, C = (allocate_buffers(SCHEMA, n) for _ in range(3))
    seen = np.zeros(len(SCHEMA.action_types), np.int64)
    live = ids.copy()
    frames = 0
    ref = np.zeros(n, np.int32)
    k = 0
    while len(live):
        m = len(live)
        sim.encode_into(live, A)
        assert decode_frames_into(SCHEMA, sim.encode_frames(live), B) > 0
        for row, frame in enumerate(json.loads(sim.encode_json(live))):
            json_into(SCHEMA, frame, C, row)
        if k % validate_every == 0:
            for row in range(m):
                errs = validate_row(SCHEMA, A, row)
                assert not errs, (int(live[row]), errs)
        k += 1
        assert (A["to_play"][:m] < seats[live]).all()
        assert (A["seat.count"][:m] == seats[live]).all()
        assert rows_equal(A, B, m) == []
        assert rows_equal(A, C, m) == []
        counts = A["actions.count"][:m]
        mask = np.arange(SCHEMA.max_actions)[None, :] < counts[:, None]
        seen += np.bincount(A["actions.type"][:m][mask], minlength=len(seen))
        frames += m
        actions = (rng.random(m) * counts).astype(np.int32)
        if p_reference:
            sim.reference_actions(live, ref[:m])
            actions = np.where(rng.random(m) < p_reference, ref[:m], actions).astype(np.int32)
        d, st, sc, sl = step(sim, live, actions)
        assert (st == 0).all(), [sim.last_error(int(e)) for e in live[st < 0]]
        assert not sc[d == 0].any() and not sl[d == 0].any()
        for j in np.flatnonzero(d):
            p = seats[live[j]]
            won = sc[j, :p][sc[j, :p] > 0]
            assert abs(won.sum() - 1) < 1e-6 and np.ptp(won) < 1e-6, sc[j]   # the winners share 1
            assert not sc[j, p:].any() and not sl[j, p:].any()
        live = live[d == 0]
    assert frames > 50 * n
    # Finished games have empty frames.
    sim.encode_into(ids, A)
    for row in range(n):
        assert validate_row(SCHEMA, A, row, done=True) == []
    assert all(A[f"{t.name}.count"][:n].sum() == 0 for t in SCHEMA.entity_types)
    assert not A["to_play"][:n].any() and not A["actions.count"][:n].any()
    return dict(zip((a.name for a in SCHEMA.action_types), seen.tolist()))


def test_json_binary_and_buffers_match_on_1000_seeds():
    """M2 done criterion: 1,000 seeds, mixed 3- and 4-seat games, played to the end, every frame compared
    in all three formats. Actions are mostly the reference bot's (so games end at the points target in
    about 150 decisions) and 20% random legal ones (so every kind of action comes up). The simulator
    validates every frame itself (option validate); validate_row checks every eighth step here."""
    n = 1000
    sim = aa.Simulator(n, '{"validate": true, "threads": 4}')  # the simulator also checks every frame itself
    ids = i32(np.arange(n))
    seats = np.where(ids % 2 == 0, 3, 4)
    for p in (3, 4):
        sel = ids[seats == p]
        sim.reset_many(sel, u64(sel + 10_000), players(p))
    seen = check_frames_to_the_end(sim, ids, seats, np.random.default_rng(1234), p_reference=0.8, validate_every=8)
    assert all(v > 0 for v in seen.values()), seen
    assert json.loads(sim.encode_json(ids[:1])) == [{"to_play": 0,
                                                     "entities": {t.name: {"ids": [], "fields": []} for t in SCHEMA.entity_types},
                                                     "actions": []}]


# ---- rules, seen through frames ------------------------------------------------------------------

def play_logged(seed: int, n: int, p_reference: float = 0.8, rng_seed: int = 0):
    """Plays one game; yields (frame before, action index, frame after) for every decision."""
    sim = aa.Simulator(1)
    sim.reset_many(i32([0]), u64([seed]), players(n))
    rng = np.random.default_rng(rng_seed)
    ref = np.zeros(1, np.int32)
    f = observe(sim, 0)
    while int(f["actions.count"]):
        sim.reference_actions(i32([0]), ref)
        a = int(ref[0]) if rng.random() < p_reference else int(rng.integers(int(f["actions.count"])))
        d, st, sc, sl = step(sim, [0], [a])
        assert st[0] == 0, sim.last_error(0)
        g = observe(sim, 0)
        yield f, a, g, (d[0], sc[0], sl[0])
        f = g


def test_setup_runs_in_a_snake_from_the_last_seat_then_secret_provisions():
    for n in (3, 4):
        log = list(play_logged(5, n))
        setup = [(phase(f), int(f["to_play"])) for f, _, _, _ in log if phase(f).startswith("setup")]
        order = [s for p, s in setup if p == "setup_post"]
        assert order == list(range(n - 1, -1, -1)) + list(range(n))
        assert [p for p, _ in setup] == ["setup_post", "setup_trail"] * (2 * n)
        prov = [int(f["to_play"]) for f, _, _, _ in log if phase(f) == "provisions"]
        assert prov == list(range(n))
        f = next(f for f, _, _, _ in log if phase(f) == "provisions")
        assert {t for t, _, _ in actions_of(f)} == {"provisions"} and len(actions_of(f)) == 10
        # In setup every open site may take a post; the trail goes at the post just placed.
        for f, a, g, _ in log[: 4 * n]:
            acts = actions_of(f)
            if phase(f) == "setup_post":
                site = entity(f, "site")
                assert sorted(s[0] for _, _, s in acts) == np.flatnonzero(site[:, col("site.open")]).tolist()
            else:
                placed = entity(f, "site")[:, col("site.owner")] == 1
                edge = entity(f, "edge")
                for _, _, (e, _) in acts:
                    ends = edge[e, [col("edge.site_a"), col("edge.site_b")]].astype(int)
                    assert placed[ends].any()


def test_building_costs_points_and_market_prices():
    seen = set()
    for seed in range(12):
        for f, a, g, _ in play_logged(seed, 3 + seed % 2, rng_seed=seed):
            kind, _, slots = actions_of(f)[a]
            same_turn = (phase(g) == "main" and int(g["to_play"]) == int(f["to_play"])
                         and game_field(g, "round") == game_field(f, "round"))
            if phase(f) != "main" or not same_turn:
                continue                     # the turn ended or the game is over: no same-seat frame after
            before, after = np.array(held(f)), np.array(held(g))
            pts = lambda x: entity(x, "seat")[0, col("seat.points")]  # noqa: E731
            if kind in ("post", "trail", "workshop"):
                cost = {"post": POST_COST, "trail": TRAIL_COST, "workshop": WORKSHOP_COST}[kind]
                assert (before - after).tolist() == list(cost), kind
                assert pts(g) - pts(f) == (kind != "trail")
                seen.add(kind)
            elif kind == "fulfil":
                c = entity(f, "contract")[slots[0]]
                need = c[[col(f"contract.{r}") for r in RES]].astype(int)
                assert (before - after).tolist() == need.tolist()
                assert pts(g) - pts(f) == c[col("contract.points")]
                seen.add(kind)
            elif kind == "market":
                buy, pay = slots
                price = entity(f, "resource")[buy, col("resource.price")]
                want = np.zeros(4, int)
                want[buy], want[pay] = 1, -price
                assert (after - before).tolist() == want.tolist()
                new_price = entity(g, "resource")[buy, col("resource.price")]
                assert new_price == min(price + 1, 5)
                seen.add(kind)
    assert seen == {"post", "trail", "workshop", "fulfil", "market"}


def test_trades_are_answered_by_the_other_seats_in_turn_order_and_capped():
    proposals = answered = completed = 0
    for seed in range(20):
        n = 3 + seed % 2
        log = list(play_logged(seed, n, p_reference=0.5, rng_seed=seed))
        for i, (f, a, g, _) in enumerate(log):
            kind, oid, _ = actions_of(f)[a]
            if kind == "propose":
                proposals += 1
                me = int(f["to_play"])
                left = entity(f, "game")[0, col("game.proposals_left")]
                assert left >= 1
                # Every following decision until the proposal is settled is an answer by another seat,
                # asked in turn order, then (if anyone accepted) the proposer's choice.
                asked = []
                for f2, a2, g2, _ in log[i + 1:]:
                    if phase(f2) == "answer":
                        assert int(f2["to_play"]) != me
                        asked.append((int(f2["to_play"]) - me) % n)
                        prop = entity(f2, "proposal")[0]
                        assert int(f2["proposal.ids"][0]) == oid
                        assert prop[col("proposal.proposer")] == (me - int(f2["to_play"])) % n
                        assert prop[col("proposal.mine")] == 0
                        assert {t for t, _, _ in actions_of(f2)} == {"accept", "refuse"}
                        answered += 1
                    elif phase(f2) == "choose":
                        assert int(f2["to_play"]) == me
                        assert entity(f2, "proposal")[0, col("proposal.mine")] == 1
                        partners = [s[0] for t, _, s in actions_of(f2) if t == "trade_with"]
                        answers = entity(f2, "seat")[:, col("seat.answer")]
                        assert partners and all(answers[r] == 2 for r in partners)      # 2 = accepted
                        completed += actions_of(f2)[a2][0] == "trade_with"
                        break
                    else:                             # nobody could or would: the proposer's turn goes on
                        if phase(f2) == "main" and int(f2["to_play"]) == me:
                            assert game_field(f2, "proposals_left") == left - 1
                        break
                assert asked == sorted(asked) and len(set(asked)) == len(asked)
            if phase(f) == "main":
                left = entity(f, "game")[0, col("game.proposals_left")]
                has_offer = any(t == "propose" for t, _, _ in actions_of(f))
                if left == 0:
                    assert not has_offer, "at most 2 proposals a turn"
    assert proposals > 50 and answered > 30 and completed > 5, (proposals, answered, completed)


def test_storms_flood_and_production_is_by_the_higher_die():
    storms = rolls = 0
    for seed in range(30):
        for f, _, g, _ in play_logged(seed, 4, rng_seed=seed):
            if phase(g) != "main":
                continue
            game = entity(g, "game")[0]
            hi, lo = int(game[col("game.high_die")]), int(game[col("game.low_die")])
            if hi == 0:
                continue
            rolls += 1
            assert 1 <= lo <= hi <= 6
            assert game[col("game.storm")] == (hi == lo)
            flood = int(game[col("game.flood")])
            if hi == lo:
                storms += 1
                assert flood == (hi if hi >= 2 else 0)
            hexes = entity(g, "hex")
            flooded = hexes[:, col("hex.flooded")] == 1
            assert (flooded == (hexes[:, col("hex.number")] == flood)).all()
            assert (hexes[flooded, col("hex.chance")] == 0).all()
            n = hexes[~flooded, col("hex.number")]
            assert np.allclose(hexes[~flooded, col("hex.chance")], 2 * (n - 1) / 36)
    assert rolls > 300 and 0.08 < storms / rolls < 0.3


def test_scores_and_the_end_rules():
    """The first seat to 10 points wins alone; at the round cap the most points share the win."""
    reached = capped = 0
    for p in (3, 4):
        sim = aa.Simulator(200)
        ids = i32(np.arange(200))
        sim.reset_many(ids, u64(ids + 300), players(p))
        rng = np.random.default_rng(p)
        ref = np.zeros(200, np.int32)
        bufs = allocate_buffers(SCHEMA, 200)
        live = ids.copy()
        while len(live):
            m = len(live)
            sim.encode_into(live, bufs)
            assert (bufs["to_play"][:m] < p).all()
            sim.reference_actions(live, ref[:m])
            rand = (rng.random(m) * bufs["actions.count"][:m]).astype(np.int32)
            # Half the games mostly bot (reach the target), half random (often hit the round cap).
            acts = np.where((live % 2 == 0) & (rng.random(m) < 0.9), ref[:m], rand).astype(np.int32)
            d, st, sc, sl = step(sim, live, acts)
            assert (st == 0).all()
            for j in np.flatnonzero(d):
                pts = sl[j, :p, SCALAR["points"]]
                assert (sl[j, :p, SCALAR["rounds"]] == sl[j, 0, SCALAR["rounds"]]).all()
                assert not sc[j, p:].any() and not sl[j, p:].any()
                if pts.max() >= TARGET:
                    reached += 1
                    assert (pts >= TARGET).sum() == 1
                    assert sc[j, int(pts.argmax())] == 1 and sc[j, :p].sum() == 1
                else:
                    capped += 1
                    assert sl[j, 0, SCALAR["rounds"]] == 25
                    best = pts == pts.max()
                    assert np.allclose(sc[j, :p][best], 1 / best.sum()) and not sc[j, :p][~best].any()
                # Points: 1 per post and workshop, 1 or 2 per contract.
                built = sl[j, :p, SCALAR["posts"]] + sl[j, :p, SCALAR["workshops"]]
                c = sl[j, :p, SCALAR["contracts"]]
                assert ((built + c <= pts) & (pts <= built + 2 * c)).all()
                assert (sl[j, :p, SCALAR["posts"]] >= 2).all() and (sl[j, :p, SCALAR["trails"]] >= 2).all()
            live = live[d == 0]
    assert reached > 150 and capped > 20, (reached, capped)


# ---- perspective --------------------------------------------------------------------------------

def public_view(f: dict) -> list:
    """Everything in a frame except privileged fields: what the policy sees."""
    out = [int(f["to_play"])]
    for t in SCHEMA.entity_types:
        c = int(f[f"{t.name}.count"])
        keep = [k for k, fl in enumerate(t.fields) if not fl.privileged]
        out.append((c, f[f"{t.name}.ids"][:c].tolist(), f[f"{t.name}.fields"][:c][:, keep].tolist()))
    n = int(f["actions.count"])
    out.append([f[f"actions.{k}"][:n].tolist() for k in ("type", "id", "slots", "fields")])
    return out


def test_hidden_cards_never_reach_another_seats_policy():
    """Seat 1 secretly picks different provisions in two copies of the same game (same seed, same moves
    otherwise), so its cards differ in kind but not in number. It then only ever ends its turn or
    refuses. Every frame of every other seat must look the same to the policy in both games; only the
    privileged seat fields may differ (and do)."""
    for n in (3, 4):
        sim = aa.Simulator(2)
        sim.reset_many(i32([0, 1]), u64([77, 77]), players(n))
        rng = np.random.default_rng(n)
        compared = privileged_differs = 0
        picks = {0: "reed_reed", 1: "silk_silk"}
        prov = SCHEMA.name_lists["provisions"]
        for _ in range(3000):
            fa, fb = observe(sim, 0), observe(sim, 1)
            if not int(fa["actions.count"]) or not int(fb["actions.count"]):
                break
            moves = {}
            for env, f in ((0, fa), (1, fb)):
                if int(f["to_play"]) == 1:                    # the seat with the secret
                    acts = actions_of(f)
                    if phase(f) == "provisions":
                        moves[env] = acts.index(("provisions", prov.index(picks[env]), (-1, -1)))
                    elif phase(f).startswith("setup"):
                        moves[env] = 0                        # before provisions both games are the same
                    else:
                        moves[env] = next(k for k, (t, _, _) in enumerate(acts) if t in ("end_turn", "refuse", "cancel"))
            if moves:                                         # step only the env(s) where seat 1 acts
                for env, a in moves.items():
                    d, st, _, _ = step(sim, [env], [a])
                    assert st[0] == 0
                continue
            assert public_view(fa) == public_view(fb), f"{n} seats: seat 1's cards leak to seat {int(fa['to_play'])}"
            compared += 1
            privileged_differs += not np.array_equal(fa["seat.fields"], fb["seat.fields"])
            a = int(rng.integers(int(fa["actions.count"])))
            d, st, _, _ = step(sim, [0, 1], [a, a])
            assert (st == 0).all() and d[0] == d[1]
        assert compared > 100 and privileged_differs > 50, (compared, privileged_differs)


def test_frames_are_from_the_acting_seats_perspective():
    sim = aa.Simulator(8)
    ids = i32(np.arange(8))
    sim.reset_many(ids, u64(ids), players(4))
    rng = np.random.default_rng(0)
    ref = np.zeros(8, np.int32)
    checked = 0
    for _ in range(400):
        for e in range(8):
            f = observe(sim, e)
            if not int(f["actions.count"]):
                continue
            me = int(f["to_play"])
            seat = entity(f, "seat")
            assert seat[:, col("seat.rel")].tolist() == [0, 1, 2, 3]
            # The acting seat's own cards are its `resource.held`, equal to its (privileged) seat row.
            mine = seat[0, [col(f"seat.{r}") for r in RES]].astype(int).tolist()
            assert held(f) == mine and sum(mine) == seat[0, col("seat.cards")]
            # Ownership is relative: owner category 1 + rel, owner ref = rel.
            for t, o, r in (("site", "site.owner", "site.owner_seat"), ("edge", "edge.owner", "edge.owner_seat"),
                            ("hex", "hex.workshop", "hex.workshop_seat")):
                x = entity(f, t)
                assert (x[:, col(o)] == x[:, col(r)] + 1).all()
            # Pieces on the board add up to each seat's public counts.
            owners = entity(f, "site")[:, col("site.owner_seat")]
            assert [int((owners == r).sum()) for r in range(4)] == seat[:, col("seat.posts")].astype(int).tolist()
            # The seat whose turn it is.
            moving = int(np.flatnonzero(seat[:, col("seat.to_move")])[0])
            if phase(f) in ("answer",):
                assert moving != 0
            if phase(f) in ("main", "choose"):
                assert moving == 0
            checked += 1
            _ = me
        bufs = allocate_buffers(SCHEMA, 8)
        sim.encode_into(ids, bufs)
        sim.reference_actions(ids, ref)
        rand = (rng.random(8) * np.maximum(bufs["actions.count"][:8], 1)).astype(np.int32)
        live = bufs["actions.count"][:8] > 0
        acts = np.where(rng.random(8) < 0.7, ref, rand).astype(np.int32)
        if live.any():
            d, st, _, _ = step(sim, ids[live], acts[live])
            assert (st == 0).all()
    assert checked > 1000


# ---- determinism, snapshots, errors --------------------------------------------------------------

def play_recording(sim, ids, seeds, settings, rng_seed: int, max_steps: int = 20_000):
    """Plays to the end with random legal actions; returns (per-step frame batches, actions, outcomes)."""
    for p in (3, 4):
        sel = [k for k, s in enumerate(settings) if s == p]
        sim.reset_many(i32(np.asarray(ids)[sel]), u64(np.asarray(seeds)[sel]), players(p))
    bufs = allocate_buffers(SCHEMA, len(ids))
    rng = np.random.default_rng(rng_seed)
    frames, acts = [], []
    live = i32(ids)
    outcome = {}
    for _ in range(max_steps):
        if not len(live):
            break
        frames.append(sim.encode_frames(live))
        sim.encode_into(live, bufs)
        a = (rng.random(len(live)) * bufs["actions.count"][: len(live)]).astype(np.int32)
        acts.append(a)
        d, st, sc, sl = step(sim, live, a)
        for k in np.flatnonzero(d):
            outcome[int(live[k])] = (int(st[k]), sc[k].tolist(), sl[k].tolist())
        live = live[d == 0]
    return frames, acts, outcome


def test_determinism_across_instances_and_threads():
    ids, seeds = np.arange(64), np.arange(64) * 31 + 7
    settings = [3 + k % 2 for k in range(64)]
    a = play_recording(aa.Simulator(64), ids, seeds, settings, 5)
    b = play_recording(aa.Simulator(64, '{"threads": 4}'), ids, seeds, settings, 5)
    assert a[0] == b[0] and a[2] == b[2]
    assert all(np.array_equal(x, y) for x, y in zip(a[1], b[1]))
    assert len(a[2]) == 64


def test_snapshot_restore_reproduces_the_continuation_in_any_env():
    sim = aa.Simulator(3)
    sim.reset_many(i32([0]), u64([42]), players(4))
    bufs = allocate_buffers(SCHEMA, 1)
    rng = np.random.default_rng(0)

    def random_steps(env: int, k: int, actions=None):
        frames, taken, out = [], [], None
        for j in range(k):
            sim.encode_into(i32([env]), bufs)
            if bufs["actions.count"][0] == 0:
                break
            a = actions[j] if actions is not None else int(rng.integers(bufs["actions.count"][0]))
            taken.append(a)
            out = step(sim, [env], [a])
            frames.append(sim.encode_frames(i32([env])))
        return frames, taken, out

    random_steps(0, 60)                    # past the setup, into play
    h = np.zeros(1, np.uint64)
    sim.snapshot_many(i32([0]), h)
    assert h[0] != 0
    at_snapshot = sim.encode_frames(i32([0]))
    want_frames, actions, want_out = random_steps(0, 3000)
    assert want_out[0][0] == 1, "the continuation should reach the end"
    for env in (1, 2, 0, 1):  # into other envs, and many times
        sim.restore_many(i32([env]), h)
        assert sim.encode_frames(i32([env])) == at_snapshot
        got_frames, _, got_out = random_steps(env, len(actions), actions)
        assert got_frames == want_frames
        assert [x.tolist() for x in got_out] == [x.tolist() for x in want_out]
    sim.release_many(h)
    with pytest.raises(ValueError, match="unknown snapshot handle"):
        sim.restore_many(i32([0]), h)


def test_game_errors_end_only_that_game():
    sim = aa.Simulator(4)
    ids = i32([0, 1, 2])
    sim.reset_many(ids, u64([1, 2, 3]), players(3))
    bufs = allocate_buffers(SCHEMA, 3)
    sim.encode_into(ids, bufs)
    bad = int(bufs["actions.count"][0])  # one past the last legal index
    d, r, sc, sl = step(sim, [0, 1, 2], [bad, 0, -1])
    assert (d[0], r[0]) == (1, -1) and (d[2], r[2]) == (1, -1)
    assert (d[1], r[1]) == (0, 0)
    assert not sc.any() and not sl.any()  # failed games report no outcome
    assert "invalid action index" in sim.last_error(0) and "invalid action index -1" in sim.last_error(2)
    assert sim.last_error(1) is None
    sim.encode_into(ids, bufs)
    assert bufs["actions.count"][0] == 0 and bufs["site.count"][0] == 0 and bufs["actions.count"][1] > 0
    assert bufs["to_play"][0] == 0
    d, r, _, _ = step(sim, [0], [0])  # stepping a finished game
    assert (d[0], r[0]) == (1, -1)
    d, r, _, _ = step(sim, [3], [0])  # never reset
    assert (d[0], r[0]) == (1, -1) and "never reset" in sim.last_error(3)
    sim.reset_many(i32([0]), u64([1]))
    assert sim.last_error(0) is None


def test_call_errors_raise():
    sim = aa.Simulator(2)
    with pytest.raises(ValueError, match="unknown setting"):
        sim.reset_many(i32([0]), u64([1]), '{"difficulty": 1}')
    for bad in (2, 5):
        with pytest.raises(ValueError, match="outside"):
            sim.reset_many(i32([0]), u64([1]), players(bad))
    with pytest.raises(ValueError, match="env id"):
        sim.reset_many(i32([5]), u64([1]))
    with pytest.raises((TypeError, ValueError)):
        sim.reset_many(np.array([0], np.int64), u64([1]))
    with pytest.raises(ValueError, match="twice"):
        step(sim, [0, 0], [0, 0])
    with pytest.raises(ValueError, match="scores"):  # scores must be [n, P]
        sim.step_many(i32([0]), i32([0]), np.zeros(1, np.uint8), np.zeros(1, np.int8), np.zeros(1, np.float32),
                      np.zeros((1, P, K), np.float32))
    with pytest.raises(ValueError, match="scalars"):  # scalars must be [n, P, K]
        sim.step_many(i32([0]), i32([0]), np.zeros(1, np.uint8), np.zeros(1, np.int8), np.zeros((1, P), np.float32),
                      np.zeros((1, K), np.float32))
    with pytest.raises(ValueError):
        aa.Simulator(2, '{"nope": 1}')
    b = allocate_buffers(SCHEMA, 1)
    del b["actions.slots"]
    with pytest.raises(KeyError):
        sim.encode_into(i32([0]), b)


# ---- the reference bot and describe ---------------------------------------------------------------

@pytest.mark.parametrize("p", [3, 4])
def test_reference_bot_is_legal_for_every_seat_and_beats_random_play(p):
    n = 120
    sim = aa.Simulator(n)
    ids = i32(np.arange(n))
    sim.reset_many(ids, u64(np.arange(n) + 900), players(p))
    bufs = allocate_buffers(SCHEMA, n)
    rng = np.random.default_rng(p)
    bot_seat = ids % p                    # the bot plays this seat of each game, random play the others
    live, out = ids.copy(), np.zeros(n, np.int32)
    by_seat = np.zeros((P, 2), int)       # (bot decisions, legal) per seat
    score = 0.0
    while len(live):
        m = len(live)
        sim.encode_into(live, bufs)
        sim.reference_actions(live, out[:m])
        assert ((out[:m] >= 0) & (out[:m] < bufs["actions.count"][:m])).all()
        seat = bufs["to_play"][:m]
        np.add.at(by_seat[:, 0], seat, 1)
        rand = (rng.random(m) * bufs["actions.count"][:m]).astype(np.int32)
        acts = np.where(seat == bot_seat[live], out[:m], rand).astype(np.int32)
        d, st, sc, sl = step(sim, live, acts)
        assert (st == 0).all()
        score += float(sc[np.arange(m), bot_seat[live]][d == 1].sum())
        live = live[d == 0]
    assert (by_seat[:p, 0] > 100).all()   # asked for every seat
    sim.reference_actions(ids[:2], out[:2])
    assert out[:2].tolist() == [-1, -1]   # finished games
    assert score / n > 0.8, score / n     # far above the fair share 1/p


def test_describe_shows_the_board_seats_and_actions():
    sim = aa.Simulator(1)
    sim.reset_many(i32([0]), u64([3]), players(4))
    text = sim.describe(0)
    assert "Hextrade, 4 seats" in text and "setup: place a post" in text
    assert "Board (terrain + number" in text and "Market prices: reed 3, salt 3, copper 3, silk 3" in text
    assert "Contracts:" in text and "Actions:" in text and "[0] post at site" in text
    assert text.count("seat ") >= 4 and "Hidden cards" in text
    ref = np.zeros(1, np.int32)
    for _ in range(40):
        sim.reference_actions(i32([0]), ref)
        step(sim, [0], ref)
    text = sim.describe(0)
    assert "Your cards (seat" in text and "Last roll" in text
    while True:
        sim.reference_actions(i32([0]), ref)
        if ref[0] < 0:
            break
        step(sim, [0], ref)
    assert "Game over" in sim.describe(0)


# ---- C interface (protocol 5.3) through ctypes -----------------------------------------------------

class EntityBuffers(ctypes.Structure):
    _fields_ = [("count", ctypes.POINTER(ctypes.c_int32)), ("ids", ctypes.POINTER(ctypes.c_int32)),
                ("fields", ctypes.POINTER(ctypes.c_float))]


class Buffers(ctypes.Structure):
    _fields_ = [("to_play", ctypes.POINTER(ctypes.c_int32)), ("entities", ctypes.POINTER(EntityBuffers)),
                ("action_count", ctypes.POINTER(ctypes.c_int32)), ("action_type", ctypes.POINTER(ctypes.c_int32)),
                ("action_id", ctypes.POINTER(ctypes.c_int32)), ("action_slots", ctypes.POINTER(ctypes.c_int32)),
                ("action_fields", ctypes.POINTER(ctypes.c_float))]


def load_capi():
    lib = ctypes.CDLL(aa._native.__file__)
    V, I32, I64, U64 = ctypes.c_void_p, ctypes.c_int32, ctypes.c_int64, ctypes.POINTER(ctypes.c_uint64)
    pi = ctypes.POINTER(ctypes.c_int32)
    sig = {
        "aa_schema": (I64, [ctypes.c_char_p, I64]),
        "aa_new": (V, [I32, ctypes.c_char_p]),
        "aa_free": (None, [V]),
        "aa_reset_many": (I32, [V, I32, pi, U64, ctypes.c_char_p]),
        "aa_step_many": (I32, [V, I32, pi, pi, ctypes.POINTER(ctypes.c_uint8), ctypes.POINTER(ctypes.c_int8),
                               ctypes.POINTER(ctypes.c_float), ctypes.POINTER(ctypes.c_float)]),
        "aa_encode_into": (I32, [V, I32, pi, ctypes.POINTER(Buffers)]),
        "aa_encode_frames": (I64, [V, I32, pi, ctypes.c_char_p, I64]),
        "aa_encode_json": (I64, [V, I32, pi, ctypes.c_char_p, I64]),
        "aa_last_error": (I64, [V, I32, ctypes.c_char_p, I64]),
        "aa_snapshot_many": (I32, [V, I32, pi, U64]),
        "aa_restore_many": (I32, [V, I32, pi, U64]),
        "aa_release_many": (I32, [V, I32, U64]),
        "aa_reference_actions": (I32, [V, I32, pi, pi]),
        "aa_describe": (I64, [V, I32, ctypes.c_char_p, I64]),
    }
    for name, (res, args) in sig.items():
        f = getattr(lib, name)
        f.restype, f.argtypes = res, args
    return lib


def ptr(a: np.ndarray, ct):
    return a.ctypes.data_as(ctypes.POINTER(ct))


def c_text(fn, *args) -> bytes | None:
    """Calls a text/bytes-returning C function with the retry-on-short-buffer convention."""
    need = fn(*args, None, 0)
    assert need >= 0
    if need == 0:
        return None
    buf = ctypes.create_string_buffer(need)
    assert fn(*args, buf, need) == need
    return buf.raw[:need]


def test_c_interface_matches_the_python_module():
    lib = load_capi()
    assert c_text(lib.aa_schema) == aa.schema().encode()
    assert lib.aa_new(0, b"{}") is None
    assert b"n_envs" in c_text(lib.aa_last_error, None, -1)

    n = 16
    sim, py = lib.aa_new(n, b"{}"), aa.Simulator(n)
    assert sim
    try:
        ids, seeds = i32(np.arange(n)), u64(np.arange(n) + 500)
        assert lib.aa_reset_many(sim, n, ptr(ids, ctypes.c_int32), ptr(seeds, ctypes.c_uint64), b'{"players": 3}') == 0
        py.reset_many(ids, seeds, players(3))
        assert lib.aa_reset_many(sim, n, ptr(ids, ctypes.c_int32), ptr(seeds, ctypes.c_uint64), b'{"x": 1}') != 0
        assert b"unknown setting" in c_text(lib.aa_last_error, sim, -1)

        cb, pb = allocate_buffers(SCHEMA, n), allocate_buffers(SCHEMA, n)
        ents = (EntityBuffers * len(SCHEMA.entity_types))(*[
            EntityBuffers(ptr(cb[f"{t.name}.count"], ctypes.c_int32), ptr(cb[f"{t.name}.ids"], ctypes.c_int32),
                          ptr(cb[f"{t.name}.fields"], ctypes.c_float)) for t in SCHEMA.entity_types])
        bufs = Buffers(ptr(cb["to_play"], ctypes.c_int32), ents, ptr(cb["actions.count"], ctypes.c_int32),
                       ptr(cb["actions.type"], ctypes.c_int32), ptr(cb["actions.id"], ctypes.c_int32),
                       ptr(cb["actions.slots"], ctypes.c_int32), ptr(cb["actions.fields"], ctypes.c_float))
        rng = np.random.default_rng(3)
        live = ids.copy()
        while len(live):
            m = len(live)
            assert lib.aa_encode_into(sim, m, ptr(live, ctypes.c_int32), ctypes.byref(bufs)) == 0
            py.encode_into(live, pb)
            assert rows_equal(cb, pb, m) == []
            assert c_text(lib.aa_encode_frames, sim, m, ptr(live, ctypes.c_int32)) == py.encode_frames(live)
            assert c_text(lib.aa_encode_json, sim, m, ptr(live, ctypes.c_int32)).decode() == py.encode_json(live)
            ref = np.zeros(m, np.int32)
            assert lib.aa_reference_actions(sim, m, ptr(live, ctypes.c_int32), ptr(ref, ctypes.c_int32)) == 0
            pref = np.zeros(m, np.int32)
            py.reference_actions(live, pref)
            assert np.array_equal(ref, pref)
            acts = i32(np.where(rng.random(m) < 0.5, ref, (rng.random(m) * pb["actions.count"][:m]).astype(np.int32)))
            d, r = np.zeros(m, np.uint8), np.zeros(m, np.int8)
            sc, sl = np.zeros((m, P), np.float32), np.zeros((m, P, K), np.float32)
            assert lib.aa_step_many(sim, m, ptr(live, ctypes.c_int32), ptr(acts, ctypes.c_int32), ptr(d, ctypes.c_uint8),
                                    ptr(r, ctypes.c_int8), ptr(sc, ctypes.c_float), ptr(sl, ctypes.c_float)) == 0
            pd, pr, psc, psl = step(py, live, acts)
            assert np.array_equal(d, pd) and np.array_equal(r, pr)
            assert np.array_equal(sc, psc) and np.array_equal(sl, psl)
            live = live[d == 0]

        # errors, snapshots, describe
        sim_ids = i32([0, 1])
        assert lib.aa_reset_many(sim, 2, ptr(sim_ids, ctypes.c_int32), ptr(u64([7, 8]), ctypes.c_uint64), None) == 0
        bad = i32([999, 0])
        d, r = np.zeros(2, np.uint8), np.zeros(2, np.int8)
        sc, sl = np.zeros((2, P), np.float32), np.zeros((2, P, K), np.float32)
        assert lib.aa_step_many(sim, 2, ptr(sim_ids, ctypes.c_int32), ptr(bad, ctypes.c_int32), ptr(d, ctypes.c_uint8),
                                ptr(r, ctypes.c_int8), ptr(sc, ctypes.c_float), ptr(sl, ctypes.c_float)) == 0
        assert (d[0], r[0], d[1], r[1]) == (1, -1, 0, 0)
        assert b"invalid action index 999" in c_text(lib.aa_last_error, sim, 0)
        assert c_text(lib.aa_last_error, sim, 1) is None
        h = np.zeros(1, np.uint64)
        assert lib.aa_snapshot_many(sim, 1, ptr(i32([1]), ctypes.c_int32), ptr(h, ctypes.c_uint64)) == 0
        assert lib.aa_restore_many(sim, 1, ptr(i32([5]), ctypes.c_int32), ptr(h, ctypes.c_uint64)) == 0
        assert c_text(lib.aa_encode_frames, sim, 1, ptr(i32([5]), ctypes.c_int32)) == \
            c_text(lib.aa_encode_frames, sim, 1, ptr(i32([1]), ctypes.c_int32))
        assert lib.aa_release_many(sim, 1, ptr(h, ctypes.c_uint64)) == 0
        assert lib.aa_release_many(sim, 1, ptr(h, ctypes.c_uint64)) != 0
        assert b"unknown snapshot handle" in c_text(lib.aa_last_error, sim, -1)
        assert b"Actions:" in c_text(lib.aa_describe, sim, 1)
        assert lib.aa_describe(sim, 99, None, 0) < 0
    finally:
        lib.aa_free(sim)


# ---- native server (protocol 6) -----------------------------------------------------------------------

@pytest.fixture(scope="module")
def server_exe() -> str:
    cargo = shutil.which("cargo")
    if cargo is None:
        pytest.skip("cargo is not installed")
    out = subprocess.run([cargo, "build", "--release", "-p", "aa-hextrade", "--bin", "hextrade-server",
                          "--message-format=json-render-diagnostics"],
                         cwd=GAME_DIR, capture_output=True, text=True)
    assert out.returncode == 0, out.stderr[-3000:]
    for line in out.stdout.splitlines():
        msg = json.loads(line)
        if msg.get("reason") == "compiler-artifact" and msg.get("executable") and msg["target"]["name"] == "hextrade-server":
            return msg["executable"]
    raise AssertionError("cargo did not report the server executable")


class ServerError(RuntimeError):
    pass


class Client:
    """A minimal protocol section 6 client."""

    def __init__(self, rfile, wfile):
        self.r, self.w = rfile, wfile

    def call(self, op: int, payload: bytes = b"") -> bytes:
        self.w.write(struct.pack("<II", 4 + len(payload), op) + payload)
        self.w.flush()
        (length,) = struct.unpack("<I", self.read(4))
        body = self.read(length)
        (status,) = struct.unpack_from("<I", body)
        if status:
            raise ServerError(body[4:].decode())
        return body[4:]

    def read(self, n: int) -> bytes:
        data = b""
        while len(data) < n:
            chunk = self.r.read(n - len(data))
            if not chunk:
                raise EOFError
            data += chunk
        return data


def exercise_server(c: Client) -> None:
    assert c.call(1).decode() == aa.schema()
    with pytest.raises(ServerError, match="NEW"):
        c.call(5, struct.pack("<I", 0))
    n = 6
    c.call(2, struct.pack("<I", n) + b"{}")
    py = aa.Simulator(n)
    ids, seeds = i32(np.arange(n)), u64(np.arange(n) + 77)
    c.call(3, struct.pack("<I", n) + seeds.tobytes() + ids.tobytes() + b'{"players": 3}')
    py.reset_many(ids, seeds, players(3))
    with pytest.raises(ServerError, match="unknown setting"):
        c.call(3, struct.pack("<I", 1) + u64([1]).tobytes() + i32([0]).tobytes() + b'{"zzz": 0}')
    bufs = allocate_buffers(SCHEMA, n)
    rng = np.random.default_rng(9)
    live = ids.copy()
    k = 0
    while len(live):
        m = len(live)
        req = struct.pack("<I", m) + live.tobytes()
        assert c.call(5, req) == py.encode_frames(live)
        assert c.call(13, req).decode() == py.encode_json(live)
        ref = np.frombuffer(c.call(10, req), np.int32)
        pref = np.zeros(m, np.int32)
        py.reference_actions(live, pref)
        assert np.array_equal(ref, pref)
        py.encode_into(live, bufs)
        acts = i32(np.where(rng.random(m) < 0.7, pref, (rng.random(m) * bufs["actions.count"][:m]).astype(np.int32)))
        d, r, sc, sl = step(py, live, acts)
        want = i32(d).tobytes() + i32(r).tobytes() + sc.tobytes() + sl.tobytes()  # i32 done, i32 status, f32 scores, f32 scalars
        if k % 2:
            assert c.call(4, req + acts.tobytes()) == want
        else:
            assert c.call(6, req + acts.tobytes()) == want + py.encode_frames(live)
        live = live[d == 0]
        k += 1
    # snapshots, errors, describe
    c.call(3, struct.pack("<I", 2) + u64([5, 6]).tobytes() + i32([0, 1]).tobytes() + b"{}")
    resp = c.call(7, struct.pack("<I", 1) + i32([0]).tobytes())
    (cnt,) = struct.unpack_from("<I", resp)
    handles = np.frombuffer(resp, np.uint64, cnt, 4)
    assert cnt == 1 and handles[0] != 0
    c.call(8, struct.pack("<I", 1) + handles.tobytes() + i32([3]).tobytes())
    one = lambda e: struct.pack("<I", 1) + i32([e]).tobytes()  # noqa: E731
    assert c.call(5, one(3)) == c.call(5, one(0))
    c.call(9, struct.pack("<I", 1) + handles.tobytes())
    with pytest.raises(ServerError, match="unknown snapshot handle"):
        c.call(9, struct.pack("<I", 1) + handles.tobytes())
    out = c.call(4, struct.pack("<I", 1) + i32([1]).tobytes() + i32([500]).tobytes())
    assert np.frombuffer(out, np.int32, 2).tolist() == [1, -1]
    assert "invalid action index 500" in c.call(11, i32([1]).tobytes()).decode()
    assert c.call(11, i32([0]).tobytes()) == b""
    assert "Actions:" in c.call(12, i32([0]).tobytes()).decode()
    with pytest.raises(ServerError, match="unknown opcode"):
        c.call(99)
    assert c.call(14) == b""


def test_server_over_stdio(server_exe):
    p = subprocess.Popen([server_exe, "--stdio"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        exercise_server(Client(p.stdout, p.stdin))
        assert p.wait(timeout=10) == 0
    finally:
        p.kill()


def test_server_over_socket(server_exe):
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "sim.sock")
        p = subprocess.Popen([server_exe, "--socket", path, "--once"])
        try:
            for _ in range(200):
                if os.path.exists(path):
                    break
                time.sleep(0.01)
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
                s.connect(path)
                f = s.makefile("rwb")
                exercise_server(Client(f, f))
                assert f.read(1) == b""  # the server closes the connection after CLOSE
            assert p.wait(timeout=10) == 0
        finally:
            p.kill()
