"""Generic lookahead hints (hints/lookahead.py, PRD H2) on the pure-Python toy games: exact values against a
one-lookahead-at-a-time reference and against the toy's own rules, game state and buffers untouched,
determinism, skipping, errors, the multiplayer perspective, checkpoints, and the actor -> learner path."""
from pathlib import Path

import numpy as np
import pytest
import torch

from alphaarena.config import load
from alphaarena.frames import encode_frame
from alphaarena.hints import (LookaheadError, LookaheadHints, compute_hints, cost_summary, hint_fields,
                              make_hint_provider, scratch_envs)
from alphaarena.model.batch import pack_rows
from alphaarena.model.inputs import InputSpec
from alphaarena.model.net import PolicyValueNet
from alphaarena.schema import allocate_buffers
from alphaarena.sim import make_sim, random_actions
from alphaarena.sim import toy

ROOT = Path(__file__).resolve().parents[1]
TOY = ROOT / "configs" / "toy.toml"
TOY_MP = ROOT / "configs" / "toy_mp.toml"
ON = {"hints.lookahead.enabled": True}


def toy_cfg(**over):
    return load(TOY, {**ON, **{f"hints.lookahead.{k}": v for k, v in over.items()}})


def mp_cfg(**over):
    return load(TOY_MP, {**ON, **{f"hints.lookahead.{k}": v for k, v in over.items()}})


def setup(cfg, n, seeds=None, settings=None):
    sim = make_sim(cfg, n, scratch=scratch_envs(cfg, n))
    prov = make_hint_provider(cfg, sim.schema)
    sim.reset(sim.all_ids, np.arange(n) if seeds is None else seeds, settings)
    sim.observe(sim.all_ids)
    return sim, prov


def advance(sim, rng, steps):
    """Random play in every game env (finished games restart), leaving sim.bufs at the current frames."""
    bufs = sim.bufs
    for _ in range(steps):
        res, bufs = sim.step_observe(sim.all_ids, random_actions(bufs, sim.n_envs, rng))
        if res.done.any():
            d = sim.all_ids[res.done]
            sim.reset(d, rng.integers(0, 2**31, len(d)))
            bufs = sim.observe(sim.all_ids)
    return bufs


# ---- a reference: one lookahead at a time, straight from the documented rules ----------------------

def reference_hints(sim, prov, env: int) -> np.ndarray:
    """The provider's fields for env's current frame, computed one action at a time with plain VecSim calls."""
    la, sc = prov.cfg, sim.schema
    tid = {a.name: i for i, a in enumerate(sc.action_types)}
    prio = [tid[t] for t in la.action_types]
    stop_after = {tid[t] for t in la.stop_after}
    single = not sc.multiplayer
    b = allocate_buffers(sc, 1)
    s = int(sim.scratch_ids[-1])
    sim.observe([env], b)
    seat, n = int(b["to_play"][0]), int(b["actions.count"][0])

    def values(buf):
        v = []
        for spec in la.fields:
            t, f = spec.split(".")
            idx = None
            if "[" in t:
                t, idx = t[:-1].split("[")
                idx = int(idx)
            col = sc.entity(t).field_index(f)
            c = int(buf[f"{t}.count"][0])
            vals = buf[f"{t}.fields"][0, :c, col]
            v.append(float(vals.sum()) if idx is None else (float(vals[idx]) if idx < c else 0.0))
        return np.array(v), np.array([float(buf[f"{t}.count"][0]) for t in la.entities_removed])

    def pick(buf, rule):
        types = buf["actions.type"][0, :int(buf["actions.count"][0])].tolist()
        if rule == "first":
            return 0
        if rule == "reference":
            return int(sim.reference_actions([s])[0])
        for t in prio:
            if t in types:
                return types.index(t)
        return -1

    v0, c0 = values(b)
    out = np.zeros((sc.max_actions, len(prov.fields)), np.float32)
    types0 = set(b["actions.type"][0, :n].tolist())
    if (la.only_when and not types0 & {tid[t] for t in la.only_when}) or (la.max_actions and n > la.max_actions):
        return out                                                  # skipped frame
    for a in range(n):
        h = sim.snapshot([env])
        sim.restore([s], h)
        sim.release(h)
        ended = int(b["actions.type"][0, a]) in stop_after
        res = sim.step([s], [a])
        v, c, win, loss, err = v0, c0, 0.0, 0.0, False
        own_steps = other_steps = 0
        while True:
            if res.done[0]:
                if res.error[0]:
                    err = True
                else:
                    win = float(res.scores[0, seat])
                    loss = 1.0 - win
                break
            ob = allocate_buffers(sc, 1)
            sim.observe([s], ob)
            own = int(ob["to_play"][0]) == seat
            if own:
                v, c = values(ob)
            types = set(ob["actions.type"][0, :int(ob["actions.count"][0])].tolist())
            if own and ended and (single or types & stop_after):
                break
            if own and not ended:
                if own_steps >= la.max_steps:
                    break
                x = pick(ob, la.policy)
                if x < 0:
                    break
                own_steps += 1
                ended |= int(ob["actions.type"][0, x]) in stop_after
            else:
                if la.others == "stop" or other_steps >= la.max_other_steps:
                    break
                x = pick(ob, la.policy if la.others == "policy" else la.others)
                if x < 0:
                    break
                other_steps += 1
            res = sim.step([s], [x])
        row = list(v - v0) + list(c0 - c) + ([win, loss] if la.game_over else []) + [0.0]
        out[a] = 0.0 if err else row
        out[a, -1] = float(err)
    return out


# ---- fields and config -------------------------------------------------------------------------------

def test_fields_names_and_groups():
    cfg = toy_cfg(fields=["player.hp", "enemy.hp", "enemy[1].hp"], entities_removed=["enemy", "card"])
    p = make_hint_provider(cfg, make_sim(cfg, 1).schema)
    assert isinstance(p, LookaheadHints)
    assert [f.name for f in p.fields] == ["la_delta_player_hp", "la_delta_enemy_hp", "la_delta_enemy1_hp",
                                          "la_removed_enemy", "la_removed_card", "la_win", "la_loss", "la_error"]
    assert {f.hint_group for f in p.fields} == {"lookahead"}
    assert p.fields[0].norm.kind == "scale" and p.fields[0].norm.scale == 30     # the source field's transform
    spec = InputSpec.build(make_sim(cfg, 1).schema, cfg, extra_action_fields=hint_fields(p))
    assert [f.key for f in spec.action_fields][-8:] == [f"actions.{f.name}" for f in p.fields]
    assert scratch_envs(cfg, 4) == 4 * 32 and scratch_envs(cfg, 100) == 1024
    assert scratch_envs(load(TOY, {**ON, "hints.lookahead.max_actions": 5}), 4) == 20
    assert scratch_envs(load(TOY, {**ON, "hints.lookahead.scratch_envs": 7}), 4) == 7
    off = load(TOY)
    assert make_hint_provider(off, p.schema) is None and scratch_envs(off, 8) == 0
    grp = toy_cfg().with_overrides({"hints.disable_groups": ["lookahead"]})
    assert make_hint_provider(grp, p.schema) is None and scratch_envs(grp, 8) == 0


@pytest.mark.parametrize("over, match", [
    ({"fields": ["enemy.protects"]}, "ref field"),
    ({"fields": ["enemy.next_intent"]}, "privileged"),
    ({"fields": ["enemy.nope"]}, "no field"),
    ({"fields": ["dragon.hp"]}, "dragon"),
    ({"fields": ["hp"]}, "type.field"),
    ({"fields": ["enemy[5].hp"]}, "capacity"),
    ({"entities_removed": ["dragon"]}, "dragon"),
    ({"action_types": ["fly"]}, "unknown action types"),
    ({"only_when": ["fly"]}, "unknown action types"),
    ({"stop_after": ["fly"]}, "unknown action types"),
    ({"action_types": []}, "needs action_types"),
    ({"policy": "best"}, "policy"),
    ({"others": "nobody"}, "others"),
    ({"max_steps": -1}, "max_steps"),
    ({"fields": [], "entities_removed": [], "game_over": False}, "no hint fields"),
])
def test_bad_configs_are_refused(over, match):
    base = {"action_types": ["end_turn"], "fields": ["enemy.hp"]}
    cfg = toy_cfg(**{**base, **over})
    with pytest.raises(LookaheadError, match=match):
        make_hint_provider(cfg, make_sim(cfg, 1).schema)


def test_capabilities_are_required():
    cfg = toy_cfg().with_overrides({"simulator.options": {"capabilities": ["deterministic_seed", "reference_bot"]}})
    with pytest.raises(LookaheadError, match="snapshot_restore"):
        make_hint_provider(cfg, make_sim(cfg, 1).schema)
    cfg = toy_cfg(policy="reference").with_overrides({"simulator.options": {"capabilities": ["snapshot_restore"]}})
    with pytest.raises(LookaheadError, match="reference_bot"):
        make_hint_provider(cfg, make_sim(cfg, 1).schema)
    cfg = mp_cfg().with_overrides({"simulator.options": {"capabilities": ["snapshot_restore"]}})
    with pytest.raises(LookaheadError, match="reference_bot"):                   # others = "reference"
        make_hint_provider(cfg, make_sim(cfg, 1).schema)


def test_compute_without_scratch_envs_says_how():
    cfg = toy_cfg()
    sim = make_sim(cfg, 2)
    sim.reset(sim.all_ids, [1, 2])
    with pytest.raises(ValueError, match="scratch"):
        compute_hints(make_hint_provider(cfg, sim.schema), sim, sim.all_ids, sim.observe(sim.all_ids))
    sim.close()


# ---- exact values ----------------------------------------------------------------------------------

def test_toy_attack_hint_is_the_damage_dealt_and_the_hit_taken():
    """toy: an attack's lookahead (play it, end the turn, read the next turn) shows exactly the damage it deals
    and the monsters' hit at the end of the turn; a guard shows the hit less its block."""
    cfg = toy_cfg()
    sim, prov = setup(cfg, 16, seeds=np.arange(16) + 500)
    names = [f.name for f in prov.fields]
    col = {n: i for i, n in enumerate(names)}
    checked = 0
    rng = np.random.default_rng(5)
    for _ in range(4):
        bufs = sim.bufs
        out = compute_hints(prov, sim, sim.all_ids, bufs)
        for e in range(16):
            g = sim.backend.sim.games[e]
            alive = [i for i, m in enumerate(g.enemies) if m[1] > 0]
            hit = sum(g.enemies[i][2] for i in alive)
            for a, (ty, ci, _, dmg, tgt) in enumerate(g.acts):
                h = out[e, a]
                if ty == toy.PLAY:
                    left = g.energy - toy.COST[g.hand[ci]]
                    if not any(toy.COST[c] <= left for k, c in enumerate(g.hand) if k != ci):
                        continue                                # nothing playable after it: the toy ends the turn itself
                if ty == toy.PLAY and tgt >= 0 and dmg < g.enemies[tgt][1]:       # an attack that kills nothing
                    taken = max(0, hit - g.block)
                    if taken >= g.hp:                                            # the player dies: game over
                        assert h[col["la_loss"]] == 1 and h[col["la_delta_enemy_hp"]] == -dmg
                        continue
                    assert h[col["la_delta_enemy_hp"]] == -dmg
                    assert h[col["la_delta_player_hp"]] == -taken
                    assert h[col["la_removed_enemy"]] == 0 and h[col["la_win"]] == 0 and h[col["la_error"]] == 0
                    assert dmg == bufs["actions.fields"][e, a, 0]               # the toy's own damage preview
                    checked += 1
                elif ty == toy.PLAY and tgt >= 0 and len(alive) == 1:           # kills the last monster: a win
                    assert h[col["la_win"]] == 1 and h[col["la_loss"]] == 0
                elif ty == toy.PLAY and tgt < 0 and max(0, hit - g.block - toy.POWER[toy.GUARD]) < g.hp:
                    assert h[col["la_delta_player_hp"]] == -max(0, hit - g.block - toy.POWER[toy.GUARD])
        advance(sim, rng, 2)
    assert checked > 50
    sim.close()


@pytest.mark.parametrize("over", [
    {},                                                            # end_turn, stop at the next turn
    {"stop_after": [], "max_steps": 2},                            # end the turn twice
    {"policy": "reference", "max_steps": 3, "stop_after": []},     # three reference-bot moves
    {"policy": "first", "max_steps": 2, "stop_after": [], "game_over": False},
    {"max_steps": 0, "stop_after": [], "fields": ["enemy[0].hp", "card.power"], "entities_removed": ["card"]},
])
def test_toy_matches_one_at_a_time_reference(over):
    cfg = toy_cfg(**over)
    sim, prov = setup(cfg, 12, seeds=np.arange(12) + 70)
    rng = np.random.default_rng(2)
    for _ in range(3):
        out = compute_hints(prov, sim, sim.all_ids, sim.bufs)
        for e in range(12):
            want = reference_hints(sim, prov, e)
            n = sim.bufs["actions.count"][e]
            np.testing.assert_array_equal(out[e, :n], want[:n])
            assert not out[e, n:].any()
        advance(sim, rng, 3)
    assert prov.stats()["hint_errors"] == 0
    sim.close()


@pytest.mark.parametrize("over", [
    {},                                                          # pass, others play the reference bot
    {"others": "first", "game_over": False},
    {"others": "policy", "action_types": ["pass", "refuse"]},
    {"others": "stop", "max_steps": 0, "stop_after": []},
    {"policy": "reference", "stop_after": [], "max_steps": 2, "max_other_steps": 3},
])
def test_toy_mp_matches_one_at_a_time_reference(over):
    """Multiplayer: deltas are read only from the acting seat's own frames, with the continuation through other
    seats' decisions as configured."""
    cfg = mp_cfg(**over)
    sim, prov = setup(cfg, 9, seeds=np.arange(9) + 40, settings=[{"players": p} for p in (2, 3, 4) * 3])
    rng = np.random.default_rng(4)
    answering = 0
    for _ in range(8):
        out = compute_hints(prov, sim, sim.all_ids, sim.bufs)
        for e in range(9):
            want = reference_hints(sim, prov, e)
            n = sim.bufs["actions.count"][e]
            np.testing.assert_array_equal(out[e, :n], want[:n])
            answering += int(sim.bufs["table.fields"][e, 0, 3])
        advance(sim, rng, 2)
    assert answering > 0                                          # frames of a seat answering another's offer
    assert prov.stats()["hint_errors"] == 0
    sim.close()


def test_toy_mp_own_points_from_the_acting_seats_perspective():
    """Cashing a pile: the acting seat's own points (seat entity 0 in its frames) rise by exactly the action's
    points at its next turn, whatever the other seats did meanwhile."""
    cfg = mp_cfg()
    sim, prov = setup(cfg, 12, seeds=np.arange(12) + 900, settings={"players": 3})
    rng = np.random.default_rng(8)
    checked = 0
    for _ in range(8):
        bufs = sim.bufs
        out = compute_hints(prov, sim, sim.all_ids, bufs)
        for e in range(12):
            g = sim.backend.sim.games[e]
            if g.round >= 7:                                        # the game may end before the seat's next turn
                continue
            for a in range(bufs["actions.count"][e]):
                h = out[e, a]
                assert h[0] == bufs["actions.fields"][e, a, 0]     # la_delta_seat0_points == the points preview
                assert h[1] >= h[0]                                # every seat's points: at least the acting seat's
                checked += int(h[0] > 0)
        advance(sim, rng, 3)
    assert checked > 5
    sim.close()


# ---- the game is untouched -----------------------------------------------------------------------

def test_game_envs_and_buffers_are_untouched_and_play_is_deterministic():
    seeds = np.arange(10) + 123

    def play(cfg, with_hints):
        sim, prov = setup(cfg, 10, seeds=seeds)
        rng = np.random.default_rng(11)
        frames, hints = [], []
        for _ in range(25):
            bufs = sim.bufs
            if with_hints:
                before = {k: v.copy() for k, v in bufs.items()}
                h = compute_hints(prov, sim, sim.all_ids, bufs)
                for k, v in bufs.items():
                    assert np.array_equal(v, before[k]), k                     # bufs not written
                again = sim.observe(sim.all_ids, allocate_buffers(sim.schema, 10))
                assert [encode_frame(sim.schema, again, r) for r in range(10)] == \
                       [encode_frame(sim.schema, bufs, r) for r in range(10)]  # env state unchanged
                hints.append(h)
            frames.append([encode_frame(sim.schema, bufs, r) for r in range(10)])
            advance(sim, rng, 1)
        st = dict(sim.stats)
        sim.close()
        return frames, hints, st

    cfg = toy_cfg(policy="reference", max_steps=2, stop_after=[])
    f_on, h_on, st_on = play(cfg, True)
    f_off, _, st_off = play(load(TOY), False)
    assert f_on == f_off                                             # same game with hints on and off
    for k in ("steps", "games", "wins", "losses", "errors", "resets"):
        assert st_on[k] == st_off[k], k                              # game statistics unaffected
    _, h_again, _ = play(cfg, True)
    for a, b in zip(h_on, h_again):
        assert np.array_equal(a, b)                                  # hints are deterministic
    mp = mp_cfg()
    sim, prov = setup(mp, 6, seeds=np.arange(6), settings={"players": 4})
    advance(sim, np.random.default_rng(0), 7)
    before = [encode_frame(sim.schema, sim.bufs, r) for r in range(6)]
    compute_hints(prov, sim, sim.all_ids, sim.bufs)
    after = sim.observe(sim.all_ids, allocate_buffers(sim.schema, 6))
    assert [encode_frame(sim.schema, after, r) for r in range(6)] == before
    assert sim.players.tolist() == [4] * 6
    sim.close()


def test_rows_subset_and_small_scratch_pool_give_the_same_hints():
    """Hints for any subset of buffer rows, and with fewer scratch envs than lookaheads (streamed), match."""
    cfg = toy_cfg(policy="reference", max_steps=2, stop_after=[])
    sim, prov = setup(cfg, 8, seeds=np.arange(8) + 3)
    full = compute_hints(prov, sim, sim.all_ids, sim.bufs)
    sub = compute_hints(prov, sim, np.array([6, 1], np.int32), sim.bufs, np.array([6, 1]))
    np.testing.assert_array_equal(sub, full[[6, 1]])
    small = make_sim(cfg, 8, scratch=3)
    small.reset(small.all_ids, np.arange(8) + 3)
    out = compute_hints(make_hint_provider(cfg, small.schema), small, small.all_ids, small.observe(small.all_ids))
    np.testing.assert_array_equal(out, full)
    sim.close()
    small.close()


# ---- skipping, errors, cost ----------------------------------------------------------------------

def test_max_actions_and_only_when_skip_frames():
    cfg = toy_cfg(max_actions=7)
    sim, prov = setup(cfg, 16, seeds=np.arange(16))
    out = compute_hints(prov, sim, sim.all_ids, sim.bufs)
    n = sim.bufs["actions.count"][:16]
    assert (n > 7).any() and (n <= 7).any()
    assert not out[n > 7].any() and out[n <= 7].any()
    st = prov.stats()
    assert st["hint_skipped"] == int((n > 7).sum()) and st["hint_frames"] == int((n <= 7).sum())
    assert st["hint_lookaheads"] == int(n[n <= 7].sum())
    sim.close()

    cfg = mp_cfg(only_when=["accept"])                          # only frames answering an offer
    sim, prov = setup(cfg, 12, seeds=np.arange(12), settings={"players": 2})
    rng = np.random.default_rng(1)
    seen = 0
    for _ in range(30):
        out = compute_hints(prov, sim, sim.all_ids, sim.bufs)
        ans = sim.bufs["table.fields"][:12, 0, 3] == 1
        assert not out[~ans].any()
        if ans.any():
            seen += 1
            assert (out[ans, :2, -1] == 0).all()
        advance(sim, rng, 1)
    assert seen > 0
    sim.close()


def test_simulator_errors_are_marked_and_counted_not_raised():
    cfg = toy_cfg()
    sim, prov = setup(cfg, 6, seeds=np.arange(6))
    inner = sim.backend.sim
    apply = inner.apply

    def broken(g, a):                                            # ending a turn fails (a rules bug)
        if g.acts[a][0] == toy.END_TURN:
            raise RuntimeError("end of turn broke")
        apply(g, a)

    inner.apply = broken
    out = compute_hints(prov, sim, sim.all_ids, sim.bufs)
    n = sim.bufs["actions.count"][:6]
    errs = out[:, :, -1]
    assert all(errs[e, :n[e]].all() for e in range(6))          # every lookahead ends a turn: all errored
    assert not out[:, :, :-1].any()                              # errored lookaheads carry no other values
    assert prov.stats()["hint_errors"] == int(n.sum()) and "broke" in prov.recent_errors[-1]
    assert sim.stats["errors"] == 0 and not sim.recent_errors   # game statistics do not see scratch errors
    assert sim.scratch_stats["errors"] == int(n.sum())
    inner.apply = apply

    step = sim.backend.step_encode                               # a call error (the binding raises)
    sim.backend.step_encode = lambda *a: (_ for _ in ()).throw(RuntimeError("socket closed"))
    out = compute_hints(prov, sim, sim.all_ids, sim.bufs)
    assert all(out[e, :n[e], -1].all() for e in range(6)) and "socket closed" in prov.recent_errors[-1]
    sim.backend.step_encode = step
    snap = sim.backend.snapshot_many
    sim.backend.snapshot_many = lambda *a: (_ for _ in ()).throw(RuntimeError("no memory"))
    out = compute_hints(prov, sim, sim.all_ids, sim.bufs)
    assert all(out[e, :n[e], -1].all() for e in range(6))
    sim.backend.snapshot_many = snap
    good = compute_hints(prov, sim, sim.all_ids, sim.bufs)       # and it recovers
    assert not good[:, :, -1].any() and good.any()
    sim.close()

    cfg = toy_cfg(policy="reference", stop_after=[])
    sim, prov = setup(cfg, 4, seeds=np.arange(4))
    sim.backend.reference_actions = lambda ids, out: out.fill(99)    # a bot answering out of range
    out = compute_hints(prov, sim, sim.all_ids, sim.bufs)
    n = sim.bufs["actions.count"][:4]
    for e in range(4):                                           # lookaheads that needed the bot errored
        assert out[e, :n[e], -1].sum() > 0
    sim.close()


def test_cost_summary():
    cfg = toy_cfg()
    sim, prov = setup(cfg, 8)
    s0 = prov.stats()
    compute_hints(prov, sim, sim.all_ids, sim.bufs)
    c = cost_summary(prov.stats(), s0)
    assert c["decisions"] == 8 and c["frames"] == 8 and c["errors"] == 0
    assert c["lookaheads"] == int(sim.bufs["actions.count"][:8].sum())
    assert c["sim_steps"] == sim.scratch_stats["steps"] and c["sim_steps_per_decision"] > c["lookaheads_per_decision"] > 1
    assert c["ms_per_decision"] > 0
    assert cost_summary(prov.stats(), prov.stats())["decisions"] == 0
    sim.close()


def test_bench_reports_hint_cost():
    from alphaarena.sim.bench import run_bench
    cfg = toy_cfg()
    sim, prov = setup(cfg, 8)
    out = run_bench(sim, seconds=0.3, provider=prov)
    h = out["hints"]
    assert h["decisions"] > 0 and h["ms_per_decision"] > 0 and h["fields"][-1] == "la_error"
    assert out["us_per_env_step"]["hints"] > 0
    assert out["env_steps"] == h["decisions"]
    sim.close()


# ---- checkpoints and training ----------------------------------------------------------------------

def test_checkpoint_without_hints_loads_with_hints_on_and_gives_the_same_outputs(tmp_path):
    from alphaarena.model.checkpoint import load_into, save_checkpoint
    off = load(TOY)
    sim, _ = setup(off, 1)
    spec0 = InputSpec.build(sim.schema, off)
    torch.manual_seed(0)
    net0 = PolicyValueNet(spec0, off.model).eval()
    with torch.no_grad():
        for p in net0.parameters():
            p.add_(0.05 * torch.randn_like(p))                   # not the initialization
    save_checkpoint(tmp_path / "v.pt", net0, spec0)
    sim.close()

    on = toy_cfg()
    sim, prov = setup(on, 12, seeds=np.arange(12) + 77)
    advance(sim, np.random.default_rng(3), 4)
    spec1 = InputSpec.build(sim.schema, on, extra_action_fields=hint_fields(prov))
    torch.manual_seed(9)
    net1 = PolicyValueNet(spec1, on.model).eval()
    rep = load_into(net1, spec1, tmp_path / "v.pt")
    assert rep.added["action_fields"] == [f"actions.{f.name}" for f in prov.fields]
    rows = np.arange(12)
    extra = compute_hints(prov, sim, sim.all_ids, sim.bufs, rows)
    assert np.abs(extra).sum() > 0
    with torch.no_grad():
        l0, v0 = net0(net0.make_batch(pack_rows(spec0, sim.bufs, rows), "cpu"))
        l1, v1 = net1(net1.make_batch(pack_rows(spec1, sim.bufs, rows, extra), "cpu"))
    assert torch.allclose(l0, l1, atol=1e-5) and torch.allclose(v0, v1, atol=1e-5)
    sim.close()


def test_actor_computes_hints_and_the_learner_trains_on_them():
    from alphaarena.train.actor import ActorCore, SeedSource, build_actor
    from alphaarena.train.learner import Learner
    cfg = toy_cfg().with_overrides({"train.envs_per_actor": 8})
    torch.manual_seed(0)
    sim, prov, spec, net = build_actor(cfg, "cpu", 8)
    assert isinstance(prov, LookaheadHints) and len(sim.scratch_ids) == scratch_envs(cfg, 8)
    assert sim.n_envs == 8 and sim.all_ids.tolist() == list(range(8))
    core = ActorCore(cfg, sim, net, spec, SeedSource.counter(1000, 16), provider=prov, version=0)
    for _ in range(300):
        core.step()
        if len(core.done) >= 6:
            break
    batch, info = core.take()
    G = sim.schema.n_action_fields
    af = batch.frames.act_fields
    assert af.shape[1] == G + len(prov.fields)
    la = af[:, G:]
    assert (la[:, 0] != 0).any() and (la[:, 1] != 0).any() and not la[:, -1].any()
    assert prov.stats()["hint_decisions"] >= batch.n_steps
    # the info dict carries the provider's cost since the last take(), under its own names
    s1 = prov.stats()
    for k in ("hint_seconds", "hint_calls", "hint_frames", "hint_skipped", "hint_lookaheads", "hint_sim_steps",
              "hint_errors", "hint_decisions"):
        assert info[k] == s1[k], k
    assert info["hint_lookaheads"] > info["hint_decisions"] > 0
    for _ in range(5):
        core.step()
    _, info2 = core.take()
    s2 = prov.stats()
    assert info2["hint_decisions"] == s2["hint_decisions"] - s1["hint_decisions"] == 5 * 8
    assert info2["hint_lookaheads"] == s2["hint_lookaheads"] - s1["hint_lookaheads"]
    learner = Learner(cfg, sim.schema, spec, "cpu")
    m = learner.update(batch)
    assert learner.version == 1 and m["fresh_steps"] == batch.n_steps
    sim.close()


def test_short_toy_training_with_lookahead_runs(tmp_path):
    from alphaarena.train.run import train
    over = {**ON, "train.total_updates": 2, "train.n_actors": 1, "train.envs_per_actor": 8,
            "train.steps_per_update": 256, "train.minibatch": 128, "eval.background": False}
    s = train(load(TOY, over), tmp_path / "run", log=lambda _: None)
    assert s["version"] == 2 and s["totals"]["errors"] == 0
    import json
    m = [json.loads(x) for x in (tmp_path / "run" / "metrics.jsonl").read_text().splitlines()]
    for x in m:              # the actors' hint cost per update window (hints.cost_summary)
        h = x["hints"]
        assert h["decisions"] > 0 and h["lookaheads"] > h["decisions"] and h["sim_steps"] >= h["lookaheads"]
        assert h["errors"] == 0 and h["skipped"] == 0 and h["ms_per_decision"] > 0
        assert h["sim_steps_per_decision"] == pytest.approx(h["sim_steps"] / h["decisions"], abs=1e-3)
    off = train(load(TOY, {k: v for k, v in over.items() if k not in ON}), tmp_path / "off", log=lambda _: None)
    assert off["version"] == 2
    assert all("hints" not in json.loads(x) for x in (tmp_path / "off" / "metrics.jsonl").read_text().splitlines())


def test_toy_mp_actor_with_lookahead():
    from alphaarena.train.actor import ActorCore, SeedSource, build_actor
    cfg = mp_cfg().with_overrides({"selfplay.snapshot": 0.0})
    sim, prov, spec, net = build_actor(cfg, "cpu", 6)
    core = ActorCore(cfg, sim, net, spec, SeedSource.counter(5000, 16), provider=prov, version=0)
    for _ in range(400):
        core.step()
        if len(core.done) >= 3:
            break
    batch, _ = core.take()
    G = sim.schema.n_action_fields
    assert batch.frames.act_fields.shape[1] == G + len(prov.fields)
    assert (batch.frames.act_fields[:, G] != 0).any()             # own-points deltas appear
    sim.close()


def test_eval_play_with_a_hinted_model_player():
    from alphaarena.eval.play import ModelPlayer, play
    cfg = toy_cfg()
    sim = make_sim(cfg, 1)
    prov = make_hint_provider(cfg, sim.schema)
    spec = InputSpec.build(sim.schema, cfg, extra_action_fields=hint_fields(prov))
    sim.close()
    torch.manual_seed(1)
    player = ModelPlayer(PolicyValueNet(spec, cfg.model).eval(), spec, provider=prov)
    res = play(cfg, player, list(range(6)), envs=3)
    assert len(res) == 6 and all(r.result in (0, 1) for r in res)
    assert prov.stats()["hint_decisions"] == sum(r.steps for r in res)
    h = player.describe()["hints"]           # the provider's cost, as `alphaarena eval` reports it
    assert h["decisions"] == sum(r.steps for r in res) and h["lookaheads"] > h["decisions"]


def test_eval_command_prints_the_hint_cost(tmp_path, capsys):
    import json
    from alphaarena import cli
    from alphaarena.model.checkpoint import save_checkpoint
    cfg = load(TOY)
    sim = make_sim(cfg, 1)
    spec = InputSpec.build(sim.schema, cfg)
    sim.close()
    torch.manual_seed(1)
    save_checkpoint(tmp_path / "ck.pt", PolicyValueNet(spec, cfg.model), spec, {"version": 1})
    rc = cli.main(["eval", str(TOY), "--player", str(tmp_path / "ck.pt"), "--seeds", "6", "--set",
                   "hints.lookahead.enabled=true", "--json", str(tmp_path / "e.json"), "--quiet"])
    assert rc == 0
    out = capsys.readouterr().out
    rec = json.loads((tmp_path / "e.json").read_text())
    h = rec["hints"]
    assert h["decisions"] == sum(g["steps"] for g in rec["games_detail"]) and h["errors"] == 0
    assert f"hints: {h['ms_per_decision']:.3f} ms" in out and "simulator steps per decision" in out
    rc = cli.main(["eval", str(TOY), "--player", str(tmp_path / "ck.pt"), "--seeds", "6", "--quiet"])
    assert rc == 0 and "hints:" not in capsys.readouterr().out


@pytest.mark.parametrize("game", ["deckbuilder", "solitaire", "hextrade"])
def test_example_games_shipped_lookahead_matches_the_reference(game):
    """The shipped `[hints.lookahead]` block of each example game builds and matches the one-at-a-time
    reference on frames reached by reference-bot play (hextrade: through the other seats' turns)."""
    cfg = load(ROOT / "configs" / f"{game}.toml", {**ON, "hints.lookahead.forbid_private_state": False})
    sim = make_sim(cfg, 4, scratch=scratch_envs(cfg, 4))
    prov = make_hint_provider(cfg, sim.schema)
    sim.reset(sim.all_ids, np.arange(4) + 11, {"players": 3} if sim.schema.multiplayer else None)
    bufs = sim.observe(sim.all_ids)
    compared = 0
    for t in range(40):
        if t % 5 == 4:
            out = compute_hints(prov, sim, sim.all_ids, bufs)
            for e in range(4):
                n = bufs["actions.count"][e]
                np.testing.assert_array_equal(out[e, :n], reference_hints(sim, prov, e)[:n])
                compared += int(out[e, :n].any())
        res, bufs = sim.step_observe(sim.all_ids, sim.reference_actions(sim.all_ids))
        if res.done.any():
            d = sim.all_ids[res.done]
            sim.reset(d, d + 100 + t, {"players": 3} if sim.schema.multiplayer else None)
            bufs = sim.observe(sim.all_ids)
    assert compared > 0 and prov.stats()["hint_errors"] == 0
    sim.close()


def test_solitaire_rejects_private_snapshot_hints():
    from alphaarena.sim import load_schema
    cfg = load(ROOT / "configs" / "solitaire.toml", ON)
    from alphaarena.loop.report import make_continuation
    schema = load_schema(cfg)
    with pytest.raises(ValueError, match="exact snapshots"):
        make_hint_provider(cfg, schema)
    provider, info = make_continuation(cfg, schema)
    assert provider is None and not info["available"] and "exact snapshots" in info["why"]
