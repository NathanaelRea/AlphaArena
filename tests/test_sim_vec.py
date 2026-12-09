"""VecSim over the module backend, with the pure-Python toy simulators (alphaarena.sim.toy, alphaarena.sim.toy_mp)."""
import json

import numpy as np
import pytest

from alphaarena.config import Config, SimulatorConfig
from alphaarena.frames import encode_frame, validate_row
from alphaarena.schema import Schema, allocate_buffers
from alphaarena.sim import (CapabilityError, SettingsError, SimulatorError, StepResult, VecSim, load_schema, make_sim,
                            players_of, random_actions, sample_settings, sample_settings_batch, validate_settings)
from alphaarena.sim import toy, toy_mp
from alphaarena.sim.backend import ModuleBackend


def toy_cfg(**options) -> Config:
    return Config(simulator=SimulatorConfig(kind="pyo3", module="alphaarena.sim.toy", options=options))


def mp_cfg(**options) -> Config:
    return Config(simulator=SimulatorConfig(kind="pyo3", module="alphaarena.sim.toy_mp", options=options))


@pytest.fixture
def sim():
    s = make_sim(toy_cfg(), 8)
    yield s
    s.close()


def test_toy_schema_uses_every_feature():
    s = Schema.from_json(toy.schema())
    assert set(s.capabilities) == set(toy.ALL_CAPABILITIES)
    fields = [f for t in s.entity_types for f in t.fields] + list(s.action_fields)
    assert any(f.kind == "ref" for f in fields)
    assert any(f.privileged for f in fields)
    assert any(f.hint_group for f in fields)
    assert any(f.kind == "cat" for f in fields)
    assert [x.name for x in s.settings] == ["difficulty"]
    assert load_schema(toy_cfg()).hash == s.hash


def test_reset_observe_step_shapes_and_dtypes(sim):
    sim.reset(sim.all_ids, np.arange(8))
    bufs = sim.observe(sim.all_ids)
    assert bufs is sim.bufs
    for r in range(8):
        assert validate_row(sim.schema, bufs, r) == []
    assert bufs["to_play"][:8].tolist() == [0] * 8                   # single-player: always seat 0
    assert sim.max_players == 1 and sim.players.tolist() == [1] * 8
    res = sim.step(sim.all_ids, np.zeros(8, np.int64))       # dtypes are coerced
    assert isinstance(res, StepResult)
    assert res.done.dtype == bool and res.done.shape == (8,)
    assert res.status.dtype == np.int8 and res.scores.dtype == np.float32 and res.scalars.dtype == np.float32
    assert res.scores.shape == (8, 1) and res.scalars.shape == (8, 1, len(sim.schema.outcome_scalars))
    assert res.errors == []
    assert sim.stats["steps"] == 8 and sim.stats["resets"] == 8


def test_random_games_finish_and_count(sim):
    rng = np.random.default_rng(0)
    sim.reset(sim.all_ids, range(8))
    live = sim.all_ids
    for _ in range(500):
        if not live.size:
            break
        bufs = sim.observe(live)
        res = sim.step(live, random_actions(bufs, live.size, rng))
        assert (res.status == 0).all()
        assert set(res.scores[res.done, 0].tolist()) <= {0.0, 1.0}
        assert not res.scores[~res.done].any() and not res.scalars[~res.done].any()      # 0 while running
        assert np.array_equal(res.win, res.done & (res.scores[:, 0] == 1))
        live = live[~res.done]
    assert not live.size
    st = sim.stats
    assert st["games"] == 8 and st["wins"] + st["losses"] == 8 and st["errors"] == 0


def test_step_observe_matches_step_then_observe():
    a, b = make_sim(toy_cfg(), 4), make_sim(toy_cfg(), 4)
    rng = np.random.default_rng(1)
    for s in (a, b):
        s.reset(s.all_ids, [5, 6, 7, 8])
    ba = a.observe(a.all_ids)
    for _ in range(6):
        acts = random_actions(ba, 4, rng)
        ra, ba = a.step_observe(a.all_ids, acts)
        rb = b.step(b.all_ids, acts)
        bb = b.observe(b.all_ids)
        assert np.array_equal(ra.done, rb.done) and np.array_equal(ra.status, rb.status)
        assert np.array_equal(ra.scores, rb.scores) and np.array_equal(ra.scalars, rb.scalars)
        for r in range(4):
            assert encode_frame(a.schema, ba, r) == encode_frame(b.schema, bb, r)
        live = ~ra.done
        if not live.all():
            break
    a.close()
    b.close()


def test_observe_rows_follow_env_ids_and_custom_buffers(sim):
    sim.reset(sim.all_ids, np.arange(8) * 11)
    full = sim.observe(sim.all_ids)
    want = [encode_frame(sim.schema, full, r) for r in (6, 2)]
    mine = allocate_buffers(sim.schema, 5)
    out = sim.observe([6, 2], mine)
    assert out is mine
    assert [encode_frame(sim.schema, mine, r) for r in (0, 1)] == want
    with pytest.raises(ValueError, match="buffer"):
        sim.observe(sim.all_ids, allocate_buffers(sim.schema, 3))       # too few rows
    bad = allocate_buffers(sim.schema, 8)
    bad["actions.type"] = bad["actions.type"].astype(np.int64)
    with pytest.raises(ValueError, match="actions.type"):
        sim.observe(sim.all_ids, bad)


def test_input_checks(sim):
    sim.reset(sim.all_ids, range(8))
    with pytest.raises(ValueError, match="range|\\[0, 8\\)"):
        sim.step([8], [0])
    with pytest.raises(ValueError):
        sim.step([-1], [0])
    with pytest.raises(ValueError, match="repeat"):
        sim.step([1, 1], [0, 0])
    with pytest.raises(ValueError, match="shape"):
        sim.step([0, 1], [0])
    with pytest.raises(ValueError, match="seeds"):
        sim.reset([0, 1], [1, 2, 3])
    # empty calls are fine
    assert sim.step([], []).done.shape == (0,)
    sim.reset([], [])


def test_p7_invalid_action_ends_only_that_game(sim):
    sim.reset(sim.all_ids, range(8))
    bufs = sim.observe(sim.all_ids)
    acts = np.zeros(8, np.int32)
    acts[3] = bufs["actions.count"][3] + 4
    res = sim.step(sim.all_ids, acts)
    assert res.done[3] and res.status[3] == -1 and res.error[3] and not res.finished[3] and not res.win[3]
    assert res.errors == [(3, f"invalid action {acts[3]} ({bufs['actions.count'][3]} legal)")]
    assert (res.status[np.arange(8) != 3] == 0).all()
    assert sim.stats["errors"] == 1 and list(sim.recent_errors) == res.errors
    assert sim.last_error(3) and sim.last_error(0) is None
    b = sim.observe([3])
    assert b["actions.count"][0] == 0 and b["enemy.count"][0] == 0      # empty frame
    again = sim.step([3], [0])                                           # stepping a finished game
    assert again.status[0] == -1 and sim.stats["errors"] == 2
    # the other envs keep going
    res = sim.step([0, 1], [0, 0])
    assert (res.status == 0).all()
    sim.reset([3], [99])
    assert sim.last_error(3) is None


def test_snapshot_restore_into_other_env(sim):
    rng = np.random.default_rng(3)
    sim.reset([0], [42])
    for _ in range(3):
        b = sim.observe([0])
        res = sim.step([0], random_actions(b, 1, rng))
        if res.done[0]:
            sim.reset([0], [43])
    h = sim.snapshot([0])
    assert h.dtype == np.uint64 and h[0] != 0
    sim.restore([5, 6], [h[0], h[0]])                 # one handle, restored twice
    for _ in range(20):
        b = sim.observe([0, 5, 6])
        frames = {encode_frame(sim.schema, b, r) for r in range(3)}
        assert len(frames) == 1
        a = random_actions(b, 1, rng)[0]
        res = sim.step([0, 5, 6], [a, a, a])
        assert len(set(res.status.tolist())) == 1 and len(set(res.done.tolist())) == 1
        if res.done[0]:
            assert np.array_equal(res.scores[0], res.scores[1]) and np.array_equal(res.scalars[0], res.scalars[1])
            break
    sim.release(h)
    with pytest.raises(Exception):
        sim.restore([1], h)


def test_reference_bot_and_describe(sim):
    sim.reset(sim.all_ids, range(8))
    bufs = sim.observe(sim.all_ids)
    ra = sim.reference_actions(sim.all_ids)
    assert ra.dtype == np.int32 and ((ra >= 0) & (ra < bufs["actions.count"][:8])).all()
    text = sim.describe(0)
    assert "hp" in text and "end turn" in text


def test_reference_bot_clearly_beats_random():
    """The toy is a learning target: a sensible policy must do much better than random."""
    n = 300
    rates = {}
    for policy in ("random", "reference"):
        s = make_sim(toy_cfg(), n)
        rng = np.random.default_rng(0)
        s.reset(s.all_ids, range(n), {"difficulty": 1})
        live, wins = s.all_ids, 0
        while live.size:
            b = s.observe(live)
            acts = random_actions(b, live.size, rng) if policy == "random" else s.reference_actions(live)
            res = s.step(live, acts)
            wins += int(res.win.sum())
            live = live[~res.done]
        rates[policy] = wins / n
        s.close()
    assert rates["reference"] - rates["random"] > 0.4, rates


def test_capabilities_missing_raise():
    s = make_sim(toy_cfg(capabilities=["deterministic_seed"]), 2)
    s.reset(s.all_ids, [1, 2])
    for call in (lambda: s.snapshot([0]), lambda: s.restore([0], [1]), lambda: s.release([1]),
                 lambda: s.reference_actions([0]), lambda: s.describe(0), lambda: s.encode_json([0])):
        with pytest.raises(CapabilityError):
            call()
    with pytest.raises(CapabilityError, match="json_frames"):
        make_sim(toy_cfg(capabilities=["deterministic_seed"]).with_overrides({"simulator.frames": "json"}), 2)
    s.close()


def test_settings_validation_sampling_and_grouping():
    s = make_sim(toy_cfg(), 6)
    assert validate_settings(s.schema, {"difficulty": np.int64(2)}) == {"difficulty": 2}
    for bad, msg in [({"nope": 1}, "unknown setting"), ({"difficulty": 3}, "outside"),
                     ({"difficulty": "hard"}, "int"), ({"difficulty": 1.5}, "int")]:
        with pytest.raises(SettingsError, match=msg):
            validate_settings(s.schema, bad)
    with pytest.raises(SettingsError):
        s.reset([0], [1], {"difficulty": 9})

    rng = np.random.default_rng(0)
    spec = {"difficulty": [0, 1, 2]}
    drawn = {sample_settings(spec, rng)["difficulty"] for _ in range(100)}
    assert drawn == {0, 1, 2}
    assert sample_settings({"difficulty": 1}, rng) == {"difficulty": 1}
    assert sample_settings(None, rng) == {}
    batch = sample_settings_batch(spec, rng, 6)
    assert len(batch) == 6

    calls = []
    inner = s.backend.reset_many
    s.backend.reset_many = lambda ids, seeds, text: (calls.append((ids.tolist(), json.loads(text))), inner(ids, seeds, text))
    per_env = [{"difficulty": d} for d in (0, 2, 0, 1, 2, 0)]
    s.reset(s.all_ids, range(6), per_env)
    assert sorted(calls, key=lambda c: c[1]["difficulty"]) == [([0, 2, 5], {"difficulty": 0}), ([3], {"difficulty": 1}),
                                                               ([1, 4], {"difficulty": 2})]
    b = s.observe(s.all_ids)
    col = s.schema.entity("player").field_index("difficulty")
    assert b["player.fields"][:6, 0, col].tolist() == [0, 2, 0, 1, 2, 0]
    with pytest.raises(ValueError):
        s.reset(s.all_ids, range(6), per_env[:3])
    s.close()


def test_close_is_idempotent():
    s = make_sim(toy_cfg(), 2)
    s.close()
    s.close()
    with pytest.raises(SimulatorError, match="closed"):
        s.observe([0])


def test_module_backend_reports_bad_modules():
    with pytest.raises(SimulatorError, match="cannot import"):
        make_sim(Config(simulator=SimulatorConfig(kind="pyo3", module="alphaarena.no_such_simulator")), 1)
    with pytest.raises(SimulatorError, match="Simulator"):
        ModuleBackend("json", 1)
    with pytest.raises(SimulatorError, match="unknown fault"):
        make_sim(toy_cfg(fault="bogus"), 1)


def test_vecsim_wraps_any_backend():
    b = ModuleBackend(toy, 3, {})
    with VecSim(b) as s:
        assert s.n_envs == 3 and s.kind == "pyo3"
        s.reset(s.all_ids, [1, 2, 3])
        assert s.observe(s.all_ids)["player.count"][:3].tolist() == [1, 1, 1]


def test_scratch_envs_are_spare_and_uncounted():
    """make_sim(..., scratch=k): k spare envs after the game envs; n_envs, all_ids, players and bufs describe only
    the game envs, and calls on scratch envs only are counted in scratch_stats, not stats."""
    s = make_sim(toy_cfg(), 4, scratch=3)
    assert s.n_envs == 4 and s.all_ids.tolist() == [0, 1, 2, 3] and s.scratch_ids.tolist() == [4, 5, 6]
    assert s.n_total == 7 and s.backend.n_envs == 7 and s.n_scratch == 3
    assert s.players.shape == (4,) and s.bufs["to_play"].shape == (4,) and "scratch=3" in repr(s)
    s.reset(s.all_ids, [1, 2, 3, 4])
    game = s.observe(s.all_ids)
    want = [encode_frame(s.schema, game, r) for r in (0, 2)]
    st0 = dict(s.stats)
    h = s.snapshot([0, 2])
    s.restore(s.scratch_ids[:2], h)
    s.release(h)
    b = allocate_buffers(s.schema, 3)
    s.observe(s.scratch_ids[:2], b)
    assert [encode_frame(s.schema, b, r) for r in (0, 1)] == want
    rng = np.random.default_rng(0)
    live = s.scratch_ids[:2]
    while live.size:
        res, b = s.step_observe(live, random_actions(b, live.size, rng), b)
        live = live[~res.done]
    res = s.step([4], [0])                                     # stepping a finished game: a game-level error
    assert res.error[0] and res.errors and not s.recent_errors
    for k in ("steps", "step_calls", "games", "wins", "losses", "errors", "observe_calls"):
        assert s.stats[k] == st0[k], k
    sc = s.scratch_stats
    assert sc["games"] == 3 and sc["errors"] == 1 and sc["wins"] + sc["losses"] == 2 and sc["steps"] > 2
    with pytest.raises(ValueError, match="sim.bufs"):
        s.observe(np.arange(5))                                  # more rows than sim.bufs holds
    with pytest.raises(ValueError, match="range|\\[0, 7\\)"):
        s.step([7], [0])
    s.close()
    with pytest.raises(ValueError):
        make_sim(toy_cfg(), 2, scratch=-1)
    with pytest.raises(ValueError, match="no game envs"):
        VecSim(ModuleBackend(toy, 3, {}), scratch=3)


def test_scratch_envs_in_multiplayer_keep_game_seat_counts():
    s = make_sim(mp_cfg(), 2, scratch=2)
    s.reset(s.all_ids, [5, 6], [{"players": 2}, {"players": 4}])
    h = s.snapshot([1, 0])
    s.restore(s.scratch_ids, h)
    assert s.players.tolist() == [2, 4] and s._players[2:].tolist() == [4, 2]
    s.reset(s.scratch_ids, [1, 1], {"players": 3})              # any call works on scratch envs
    assert s.players.tolist() == [2, 4] and s.stats["resets"] == 2 and s.scratch_stats["resets"] == 2
    s.release(h)
    s.close()
