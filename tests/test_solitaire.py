"""Klondike solitaire (games/solitaire, on crates/aa-sim) against the protocol: the rules seen from
outside, hidden cards, the PyO3 module, the C interface and the native server. The rules' own unit tests
are in Rust (`cargo test -p aa-solitaire`).

After changing the Rust code: `uv sync --reinstall-package aa-solitaire`.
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

aa = pytest.importorskip("aa_solitaire")

from alphaarena.frames import decode_frames_into, json_into, validate_row  # noqa: E402
from alphaarena.schema import Schema, allocate_buffers  # noqa: E402

GAME_DIR = Path(__file__).resolve().parents[1] / "games" / "solitaire"
SCHEMA = Schema.from_json(aa.schema())
K = len(SCHEMA.outcome_scalars)
P = SCHEMA.max_players
CARD, PILE, TABLE = SCHEMA.entity("card"), SCHEMA.entity("pile"), SCHEMA.entity("table")
CF = {f.name: i for i, f in enumerate(CARD.fields)}
PF = {f.name: i for i, f in enumerate(PILE.fields)}
TF = {f.name: i for i, f in enumerate(TABLE.fields)}
HIDDEN = SCHEMA.name_lists["card"].index("hidden")
UNKNOWN_SUIT = SCHEMA.name_lists["suit"].index("unknown")
UNKNOWN_COLOUR = SCHEMA.name_lists["colour"].index("unknown")
STOCK, WASTE, FOUNDATION, TABLEAU = range(4)  # pile kinds and card locations
DRAW, RECYCLE, MOVE = (SCHEMA.action_type_index(a) for a in ("draw", "recycle", "move"))
SCALAR = {name: k for k, name in enumerate(SCHEMA.outcome_scalars)}
MAX_DECISIONS = 300


def i32(x) -> np.ndarray:
    return np.ascontiguousarray(x, dtype=np.int32)


def u64(x) -> np.ndarray:
    return np.ascontiguousarray(x, dtype=np.uint64)


def step(sim, ids, actions):
    """step_many with fresh outputs: (done uint8[n], status int8[n], scores float32[n, P], scalars float32[n, P, K])."""
    n = len(ids)
    d, st = np.zeros(n, np.uint8), np.zeros(n, np.int8)
    sc, sl = np.zeros((n, P), np.float32), np.zeros((n, P, K), np.float32)
    sim.step_many(i32(ids), i32(actions), d, st, sc, sl)
    return d, st, sc, sl


def reset(sim, ids, seeds, draw):
    """Resets `ids` with draw 1 / 3 (a scalar or one value per env)."""
    ids, seeds = i32(ids), u64(seeds)
    draws = np.broadcast_to(np.asarray(draw), ids.shape)
    for d in np.unique(draws):
        sel = draws == d
        sim.reset_many(ids[sel], seeds[sel], json.dumps({"draw": int(d)}))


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


def frame_view(bufs: dict, row: int) -> dict:
    """One row of the buffers as plain arrays: card ids/fields, pile fields, table fields, actions."""
    nc, na = int(bufs["card.count"][row]), int(bufs["actions.count"][row])
    return {
        "ids": bufs["card.ids"][row, :nc], "card": bufs["card.fields"][row, :nc],
        "pile": bufs["pile.fields"][row, : int(bufs["pile.count"][row])], "table": bufs["table.fields"][row, 0],
        "type": bufs["actions.type"][row, :na], "slots": bufs["actions.slots"][row, :na],
        "afields": bufs["actions.fields"][row, :na],
    }


# ---- schema -----------------------------------------------------------------------------------

def test_schema_validates_and_uses_the_protocol_features():
    s = SCHEMA
    assert s.protocol_version == aa.PROTOCOL_VERSION == 1
    assert s.game == "klondike"
    assert (s.min_players, s.max_players, s.multiplayer) == (1, 1, False)
    assert s.capabilities == {"deterministic_seed", "snapshot_restore", "reference_bot", "json_frames", "describe"}
    assert [t.name for t in s.entity_types] == ["table", "pile", "card"]
    assert (TABLE.capacity, PILE.capacity, CARD.capacity) == (1, 13, 52)
    assert len(s.name_lists["card"]) == 53 and s.name_lists["card"][0] == "ace_clubs" and HIDDEN == 52
    assert list(s.name_lists["pile"][:3]) == ["stock", "waste", "foundation_clubs"]
    assert s.name_lists["pile"][-1] == "tableau_7"
    assert [f.name for f in CARD.fields if f.privileged] == ["true_suit", "true_rank"]
    assert CARD.fields[CF["pile"]].kind == "ref" and CARD.fields[CF["pile"]].target == "pile"
    groups = {f.hint_group for t in s.entity_types for f in t.fields} | {f.hint_group for f in s.action_fields}
    assert groups - {None} == {"playable", "stock", "reveal", "foundation", "progress", "stock_access", "history"}
    assert [(a.name, [sl.target for sl in a.slots]) for a in s.action_types] == \
        [("draw", []), ("recycle", []), ("move", ["card", "pile"])]
    assert s.max_slots == 2 and s.max_actions == 32
    assert s.outcome_scalars == ("foundation_cards", "revealed", "moves", "passes", "end_reason")
    assert [(x.name, x.kind, x.min, x.max, x.default) for x in s.settings] == [
        ("draw", "int", 1, 3, 1), ("dead_position_detection", "int", 0, 1, 0), ("memory", "int", 0, 1, 0)]
    assert aa.Simulator(1).schema() == aa.schema()


# ---- M2 done criterion: JSON mode matches binary mode ----------------------------------------

def check_frames_to_the_end(sim, ids: np.ndarray, rng, p_reference: float = 0.0, validate_rows: int = 100) -> dict:
    """Plays every env to the end; on every frame checks that encode_into, the binary codec and the JSON
    codec give exactly equal arrays (and `validate_row` on the first `validate_rows` envs; the simulator
    validates every frame itself with {"validate": true}). Returns how often each action type was legal."""
    n = len(ids)
    A, B, C = (allocate_buffers(SCHEMA, n) for _ in range(3))
    seen = np.zeros(len(SCHEMA.action_types), np.int64)
    live = ids.copy()
    frames = 0
    ref = np.zeros(n, np.int32)
    while len(live):
        m = len(live)
        sim.encode_into(live, A)
        assert decode_frames_into(SCHEMA, sim.encode_frames(live), B) > 0
        for row, frame in enumerate(json.loads(sim.encode_json(live))):
            json_into(SCHEMA, frame, C, row)
        for row in np.flatnonzero(live < validate_rows):
            errs = validate_row(SCHEMA, A, row)
            assert not errs, (int(live[row]), errs)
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
        assert set(np.unique(sc[d == 1])) <= {0.0, 1.0} and not sc[d == 0].any() and not sl[d == 0].any()
        live = live[d == 0]
    assert frames > 50 * n
    # Finished games have empty frames.
    sim.encode_into(ids, A)
    for row in range(min(n, validate_rows)):
        assert validate_row(SCHEMA, A, row, done=True) == []
    assert all(A[f"{t.name}.count"][:n].sum() == 0 for t in SCHEMA.entity_types)
    assert not A["to_play"][:n].any() and not A["actions.count"][:n].any()
    return dict(zip((a.name for a in SCHEMA.action_types), seen.tolist()))


def test_json_binary_and_buffers_match_on_1000_seeds():
    """M2 done criterion: 1,000 seeds played to the end, draw 1 and draw 3, with seeded random legal actions
    mixed with the reference bot's (so games also reach wins, recycles and foundation back-moves)."""
    n = 1000
    sim = aa.Simulator(n, '{"validate": true}')  # the simulator also checks every frame itself
    ids = i32(np.arange(n))
    reset(sim, ids, ids + 10_000, np.where(ids % 2 == 0, 1, 3))
    seen = check_frames_to_the_end(sim, ids, np.random.default_rng(1234), p_reference=0.5)
    assert all(v > 0 for v in seen.values()), seen
    assert json.loads(sim.encode_json(ids[:1])) == [{"to_play": 0,
                                                     "entities": {t.name: {"ids": [], "fields": []} for t in SCHEMA.entity_types},
                                                     "actions": []}]


def test_frames_match_with_draw_2():
    n = 60
    sim = aa.Simulator(n, '{"validate": true}')
    ids = i32(np.arange(n))
    reset(sim, ids, ids, 2)
    check_frames_to_the_end(sim, ids, np.random.default_rng(5), p_reference=0.7)


# ---- the rules, seen from outside ----------------------------------------------------------------

def test_the_deal():
    n = 50
    sim = aa.Simulator(n)
    ids = i32(np.arange(n))
    reset(sim, ids, ids, 1)
    bufs = allocate_buffers(SCHEMA, n)
    sim.encode_into(ids, bufs)
    tops = []
    for r in range(n):
        v = frame_view(bufs, r)
        piles = v["pile"]
        assert piles[:, PF["count"]].tolist() == [24, 0, 0, 0, 0, 0] + list(range(1, 8))
        assert piles[6:, PF["face_down"]].tolist() == list(range(7)) and piles[0, PF["unknown"]] == 24
        card = v["card"]
        assert (card[:, CF["known"]] == 1).sum() == 7 and (v["ids"] != HIDDEN).sum() == 7
        assert sorted(card[:, CF["true_suit"]] * 13 + card[:, CF["true_rank"]] - 1) == list(range(52))
        assert v["table"][TF["unseen"]] == 45 and v["table"][TF["draw"]] == 0
        assert v["type"][0] == DRAW
        tops.append(tuple(v["ids"][v["ids"] != HIDDEN]))
    assert len(set(tops)) == n  # different deals


def test_every_legal_move_follows_the_rules():
    """Over random and bot play: every move action is one Klondike allows (the destination's top, kings
    only on the first empty pile, foundations by suit and rank, only face-up cards move, draw and recycle
    only when the stock has cards or is empty), and the hint fields agree with what can be seen."""
    n = 120
    sim = aa.Simulator(n)
    ids = i32(np.arange(n))
    reset(sim, ids, ids + 500, np.where(ids % 2 == 0, 1, 3))
    bufs = allocate_buffers(SCHEMA, n)
    rng = np.random.default_rng(3)
    ref = np.zeros(n, np.int32)
    live = ids.copy()
    moves = {"tableau": 0, "empty": 0, "foundation": 0, "back": 0, "sequence": 0}
    while len(live):
        m = len(live)
        sim.encode_into(live, bufs)
        for r in range(m):
            v = frame_view(bufs, r)
            card, piles, cid = v["card"], v["pile"], v["ids"]
            stock_n, waste_n = piles[0, PF["count"]], piles[1, PF["count"]]
            assert (v["type"] == DRAW).sum() == (stock_n > 0)
            assert (v["type"] == RECYCLE).sum() <= (stock_n == 0 and waste_n > 0)
            empty = [p for p in range(6, 13) if piles[p, PF["count"]] == 0]
            for a in np.flatnonzero(v["type"] == MOVE):
                c, to = v["slots"][a]
                row = card[c]
                assert row[CF["known"]] == 1 and row[CF["face_up"]] == 1 and cid[c] != HIDDEN
                assert row[CF["movable"]] == 1
                rank, suit, red = row[CF["rank"]], row[CF["suit"]], row[CF["colour"]]
                if row[CF["location"]] in (WASTE, FOUNDATION):
                    assert row[CF["depth"]] == 0
                if row[CF["depth"]] > 0:
                    moves["sequence"] += 1
                kind = piles[to, PF["kind"]]
                if kind == FOUNDATION:
                    assert to == 2 + suit and rank == piles[to, PF["top_rank"]] + 1 and row[CF["depth"]] == 0
                    assert row[CF["location"]] != FOUNDATION
                    moves["foundation"] += 1
                else:
                    assert kind == TABLEAU and card[c, CF["pile"]] != to
                    if piles[to, PF["count"]] == 0:
                        assert rank == 13 and to == empty[0]
                        moves["empty"] += 1
                    else:
                        top = np.flatnonzero((card[:, CF["pile"]] == to) & (card[:, CF["depth"]] == 0))[0]
                        assert card[top, CF["rank"]] == rank + 1 and card[top, CF["colour"]] != red
                        moves["tableau"] += 1
                    if row[CF["location"]] == FOUNDATION:
                        moves["back"] += 1
            movable = set(v["slots"][v["type"] == MOVE, 0].tolist())
            assert movable == set(np.flatnonzero(card[:, CF["movable"]] == 1).tolist())
        sim.reference_actions(live, ref[:m])
        acts = np.where(rng.random(m) < 0.6, ref[:m], (rng.random(m) * bufs["actions.count"][:m]).astype(np.int32))
        d, st, _, _ = step(sim, live, acts)
        assert (st == 0).all()
        live = live[d == 0]
    assert all(v > 20 for v in moves.values()), moves


def test_unseen_cards_never_leak():
    """Cards the player has not seen go out as `hidden` with fixed fields: what the policy sees of them
    depends only on where they lie. Their true suit and rank are only in the privileged fields."""
    n = 100
    sim = aa.Simulator(n)
    ids = i32(np.arange(n))
    reset(sim, ids, ids + 900, np.where(ids % 2 == 0, 1, 3))
    bufs = allocate_buffers(SCHEMA, n)
    rng = np.random.default_rng(8)
    public = [k for k, f in enumerate(CARD.fields) if not f.privileged]
    place = [CF[k] for k in ("location", "pile", "depth", "draws_to_top")]
    by_place: dict[tuple, tuple] = {}
    truths: dict[tuple, set] = {}
    live, hidden_rows = ids.copy(), 0
    while len(live):
        m = len(live)
        sim.encode_into(live, bufs)
        for r in range(m):
            v = frame_view(bufs, r)
            unseen = v["card"][:, CF["known"]] == 0
            assert (v["ids"][unseen] == HIDDEN).all() and (v["ids"][~unseen] != HIDDEN).all()
            for row in v["card"][unseen]:
                key = tuple(row[place].tolist())
                if row[CF["location"]] == STOCK:
                    # Unseen stock only occurs before the first turnover. Both flags are determined
                    # by the draw count and the lengths of the two piles, independent of identity.
                    key += (v["table"][TF["draw"]], *v["pile"][:2, PF["count"]])
                seen_as = tuple(row[public].tolist())
                assert by_place.setdefault(key, seen_as) == seen_as, (key, seen_as)
                truths.setdefault(key[:len(place)], set()).add((row[CF["true_suit"]], row[CF["true_rank"]]))
                hidden_rows += 1
            h = v["card"][unseen]
            assert (h[:, CF["suit"]] == UNKNOWN_SUIT).all() and (h[:, CF["colour"]] == UNKNOWN_COLOUR).all()
            assert not h[:, [CF["rank"], CF["face_up"], CF["movable"], CF["foundation_next"]]].any()
            # A seen card shows its true identity.
            k = ~unseen
            assert (v["card"][k, CF["suit"]] == v["card"][k, CF["true_suit"]]).all()
            assert (v["card"][k, CF["rank"]] == v["card"][k, CF["true_rank"]]).all()
        acts = (rng.random(m) * bufs["actions.count"][:m]).astype(np.int32)
        d, _, _, _ = step(sim, live, acts)
        live = live[d == 0]
    assert hidden_rows > 100_000
    # The same place holds many different cards across games.
    assert np.mean([len(t) for t in truths.values()]) > 10


def test_win_and_outcome_scalars():
    n = 200
    sim = aa.Simulator(n)
    ids = i32(np.arange(n))
    reset(sim, ids, ids, 1)
    out = np.zeros(n, np.int32)
    live, wins, ends = ids.copy(), 0, np.zeros(4, int)
    while len(live):
        m = len(live)
        sim.reference_actions(live, out[:m])
        d, st, sc, sl = step(sim, live, out[:m])
        assert (st == 0).all()
        fin = d == 1
        s = sl[fin, 0]
        won = sc[fin, 0] == 1
        assert (s[won, SCALAR["foundation_cards"]] == 52).all() and (s[won, SCALAR["end_reason"]] == 0).all()
        assert (s[~won, SCALAR["foundation_cards"]] < 52).all() and (s[~won, SCALAR["end_reason"]] > 0).all()
        assert (s[:, SCALAR["moves"]] <= MAX_DECISIONS).all() and (s[:, SCALAR["revealed"]] <= 21).all()
        assert (s[won, SCALAR["revealed"]] == 21).all()
        ends += np.bincount(s[:, SCALAR["end_reason"]].astype(int), minlength=4)
        wins += int(won.sum())
        live = live[~fin]
    assert 60 < wins < 140, wins  # the bot wins about half its draw-1 games
    assert ends[0] == wins and ends[1:].sum() == n - wins


# ---- determinism, snapshots, errors --------------------------------------------------------------

def play_recording(sim, ids, seeds, draw: int, rng_seed: int, max_steps: int = 1000):
    """Plays to the end with random legal actions; returns (per-step frame batches, actions, outcomes)."""
    reset(sim, ids, seeds, draw)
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
    a = play_recording(aa.Simulator(64), ids, seeds, 3, 5)
    b = play_recording(aa.Simulator(64, '{"threads": 4}'), ids, seeds, 3, 5)
    assert a[0] == b[0] and a[2] == b[2] and len(a[2]) == 64
    assert all(np.array_equal(x, y) for x, y in zip(a[1], b[1]))
    c = play_recording(aa.Simulator(64), ids, seeds, 1, 5)
    assert c[0][0] != a[0][0]  # the draw setting shows in the first frame


def test_snapshot_restore_reproduces_the_continuation_in_any_env():
    sim = aa.Simulator(3)
    reset(sim, [0], [42], 3)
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

    random_steps(0, 40)
    h = np.zeros(1, np.uint64)
    sim.snapshot_many(i32([0]), h)
    assert h[0] != 0
    at_snapshot = sim.encode_frames(i32([0]))
    want_frames, actions, want_out = random_steps(0, 400)
    assert want_out[0][0] == 1  # played to the end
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
    reset(sim, ids, [1, 2, 3], 1)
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
    assert bufs["actions.count"][0] == 0 and bufs["card.count"][0] == 0 and bufs["actions.count"][1] > 0
    d, r, _, _ = step(sim, [0], [0])  # stepping a finished game
    assert (d[0], r[0]) == (1, -1)
    d, r, _, _ = step(sim, [3], [0])  # never reset
    assert (d[0], r[0]) == (1, -1) and "never reset" in sim.last_error(3)
    reset(sim, [0], [1], 1)
    assert sim.last_error(0) is None


def test_call_errors_raise():
    sim = aa.Simulator(2)
    with pytest.raises(ValueError, match="unknown setting"):
        sim.reset_many(i32([0]), u64([1]), '{"ascension": 1}')
    with pytest.raises(ValueError, match="outside"):
        sim.reset_many(i32([0]), u64([1]), '{"draw": 4}')
    with pytest.raises(ValueError, match="outside"):
        sim.reset_many(i32([0]), u64([1]), '{"draw": 0}')
    with pytest.raises(ValueError, match="integer"):
        sim.reset_many(i32([0]), u64([1]), '{"draw": "three"}')
    with pytest.raises(ValueError, match="env id"):
        sim.reset_many(i32([5]), u64([1]))
    with pytest.raises((TypeError, ValueError)):
        sim.reset_many(np.array([0], np.int64), u64([1]))
    with pytest.raises(ValueError, match="twice"):
        step(sim, [0, 0], [0, 0])
    with pytest.raises(ValueError, match="scalars"):
        sim.step_many(i32([0]), i32([0]), np.zeros(1, np.uint8), np.zeros(1, np.int8), np.zeros((1, P), np.float32),
                      np.zeros((1, K), np.float32))
    with pytest.raises(ValueError):
        aa.Simulator(2, '{"nope": 1}')
    b = allocate_buffers(SCHEMA, 1)
    del b["actions.slots"]
    with pytest.raises(KeyError):
        sim.encode_into(i32([0]), b)


def test_reference_bot_and_describe():
    n = 60
    sim = aa.Simulator(n)
    ids = i32(np.arange(n))
    reset(sim, ids, ids, 3)
    text = sim.describe(0)
    assert text.startswith("Klondike, draw 3") and "Actions:" in text and "0: draw 3 [draw]" in text
    assert "Stock (24, next draw first): ## ##" in text and "7: ## ## ## ## ## ##" in text
    bufs = allocate_buffers(SCHEMA, n)
    live, out = ids.copy(), np.zeros(n, np.int32)
    wins = 0
    while len(live):
        m = len(live)
        sim.encode_into(live, bufs)
        sim.reference_actions(live, out[:m])
        assert ((out[:m] >= 0) & (out[:m] < bufs["actions.count"][:m])).all()
        d, st, sc, _ = step(sim, live, out[:m])
        assert (st == 0).all()
        wins += int(sc[:, 0].sum())
        live = live[d == 0]
    sim.reference_actions(ids[:2], out[:2])
    assert out[:2].tolist() == [-1, -1]  # finished games
    assert 0 < wins < n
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
        assert lib.aa_reset_many(sim, n, ptr(ids, ctypes.c_int32), ptr(seeds, ctypes.c_uint64), b'{"draw": 3}') == 0
        py.reset_many(ids, seeds, '{"draw": 3}')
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
    out = subprocess.run([cargo, "build", "--release", "-p", "aa-solitaire", "--bin", "solitaire-server",
                          "--message-format=json-render-diagnostics"],
                         cwd=GAME_DIR, capture_output=True, text=True)
    assert out.returncode == 0, out.stderr[-3000:]
    for line in out.stdout.splitlines():
        msg = json.loads(line)
        if msg.get("reason") == "compiler-artifact" and msg.get("executable") and msg["target"]["name"] == "solitaire-server":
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
    c.call(3, struct.pack("<I", n) + seeds.tobytes() + ids.tobytes() + b'{"draw": 3}')
    py.reset_many(ids, seeds, '{"draw": 3}')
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
        acts = i32(np.where(rng.random(m) < 0.5, pref, (rng.random(m) * bufs["actions.count"][:m]).astype(np.int32)))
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
    assert "Klondike, draw 1" in c.call(12, i32([0]).tobytes()).decode()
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
