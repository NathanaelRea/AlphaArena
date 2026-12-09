"""Self-play (train/selfplay.py, PRD S1, S2): seat assignment, the snapshot pool, and actors on toy_mp that keep
one trajectory per seat of the current policy and nothing from the other seats, whole or cut into segments
per seat; training in segments end to end, with resume."""
from pathlib import Path

import numpy as np
import pytest
import torch

from alphaarena.config import ConfigError, SelfplayConfig, load
from alphaarena.model.batch import pack_rows, select
from alphaarena.model.net import PolicyValueNet
from alphaarena.sim import load_schema
from alphaarena.train.actor import ActorCore, SeedSource, build_actor, read_weights
from alphaarena.train.rollout import OPP_CURRENT, OPP_REFERENCE, OPP_SNAPSHOT, RewardFn
from alphaarena.train.selfplay import (CURRENT, REFERENCE, PoolNets, SnapshotPool, assign_seats,
                                       check_selfplay, pool_enabled, pool_path)

ROOT = Path(__file__).resolve().parents[1]
TOY = ROOT / "configs" / "toy.toml"
TOY_MP = ROOT / "configs" / "toy_mp.toml"


def test_assignment_proportions_and_one_current_seat_per_game():
    cfg = SelfplayConfig(current=0.5, snapshot=0.3, reference=0.2)
    rng = np.random.default_rng(0)
    others = np.zeros(3)
    n_games = 6000
    for i in range(n_games):
        p = 2 + i % 3
        k = assign_seats(p, cfg, rng)
        assert k.shape == (p,) and (k == CURRENT).any()
        # the other seats follow the weights; take out one current seat (the one that is always current)
        c = np.bincount(k, minlength=3).astype(float)
        c[CURRENT] -= 1
        others += c
    frac = others / others.sum()
    assert np.allclose(frac, [0.5, 0.3, 0.2], atol=0.02), frac
    # only the current policy: every seat current; reference only: exactly one current seat per game
    assert (assign_seats(4, SelfplayConfig(current=1, snapshot=0, reference=0), rng) == CURRENT).all()
    for _ in range(50):
        k = assign_seats(3, SelfplayConfig(current=0, snapshot=0, reference=1), rng)
        assert (k == CURRENT).sum() == 1 and (k == REFERENCE).sum() == 2
    # without snapshots in the pool, snapshot draws are the current policy; single-player is always current
    assert (assign_seats(4, SelfplayConfig(current=0, snapshot=1, reference=0), rng, have_snapshots=False) == CURRENT).all()
    assert assign_seats(1, SelfplayConfig(current=0, snapshot=0, reference=1), rng).tolist() == [CURRENT]
    # the lead seat is uniform
    leads = [int(np.flatnonzero(assign_seats(4, SelfplayConfig(current=0, snapshot=0, reference=1), rng) == CURRENT)[0])
             for _ in range(2000)]
    assert np.allclose(np.bincount(leads, minlength=4) / 2000, 0.25, atol=0.04)


def test_selfplay_config_checks():
    with pytest.raises(ConfigError, match="weights"):
        load(TOY_MP, {"selfplay.current": -1})
    with pytest.raises(ConfigError, match="weights"):
        load(TOY_MP, {"selfplay.current": 0, "selfplay.snapshot": 0, "selfplay.reference": 0})
    with pytest.raises(ConfigError, match="snapshot_every"):
        load(TOY_MP, {"selfplay.snapshot_every": 0})
    mp = load_schema(load(TOY_MP))
    no_bot = load_schema(load(TOY_MP, {"simulator.options": {"capabilities": ["deterministic_seed"]}}))
    check_selfplay(SelfplayConfig(reference=0.5), mp)
    with pytest.raises(ValueError, match="no reference bot"):
        check_selfplay(SelfplayConfig(reference=0.5), no_bot)
    assert pool_enabled(SelfplayConfig(snapshot=0.1), mp) and not pool_enabled(SelfplayConfig(snapshot=0), mp)
    assert not pool_enabled(SelfplayConfig(snapshot=0.5), load_schema(load(TOY)))


def test_snapshot_pool_keeps_the_newest_and_mirrors_files(tmp_path):
    pool = SnapshotPool(tmp_path / "pool", size=2, every=5)
    st = lambda x: {"w": torch.full((2,), float(x))}       # noqa: E731
    assert pool.due(0) and pool.due(5) and not pool.due(3)
    for v in (0, 5, 10):
        pool.add(v, st(v))
    assert pool.versions == [5, 10] and not pool.due(10)
    assert sorted(p.name for p in (tmp_path / "pool").iterdir()) == ["v000005.pt", "v000010.pt"]
    blob = read_weights(pool_path(tmp_path / "pool", 10))
    assert blob["version"] == 10 and torch.equal(blob["state"]["w"], st(10)["w"])
    again = SnapshotPool(tmp_path / "other", size=2, every=5)
    again.load(pool.state_dict(), remap=lambda s: {"w": s["w"] + 1})
    assert again.versions == [5, 10] and torch.equal(again.states[5]["w"], st(6)["w"])

    # actors: load what the pool lists, keep a dropped snapshot while a running game uses it
    made = []
    nets = PoolNets(lambda: made.append(torch.nn.Linear(2, 1, bias=False)) or made[-1], tmp_path / "pool")
    pool2 = SnapshotPool(tmp_path / "pool", size=2, every=5)
    for v in (5, 10):
        pool2.add(v, {"weight": torch.full((1, 2), float(v))})
    nets.sync([5, 10, 15])                                   # 15 is not written yet: tried again later
    assert nets.pool == [5, 10] and float(nets.nets[10].weight.detach()[0, 0]) == 10.0
    assert nets.pick() == 10                                 # the newest until the first draw
    rng = np.random.default_rng(0)
    drawn = {nets.rotate(rng) for _ in range(40)}
    assert drawn == {5, 10} and nets.pick() == nets.active
    pool2.add(15, {"weight": torch.full((1, 2), 15.0)})     # drops 5
    nets.sync(pool2.versions, in_use=[5])
    assert nets.pool == [10, 15] and set(nets.nets) == {5, 10, 15}
    nets.collect(in_use=[])
    assert set(nets.nets) == {10, 15}
    empty = PoolNets(lambda: None, tmp_path / "none")
    assert empty.pick() == -1 and empty.rotate(rng) == -1


def mp_core(n=12, pool_versions=(), **over):
    cfg = load(TOY_MP, {"train.envs_per_actor": n, "train.segment_steps": 0, **over})
    torch.manual_seed(0)
    sim, _, spec, net = build_actor(cfg, "cpu", n)
    pool = None
    if pool_versions:
        pool = PoolNets(lambda: PolicyValueNet(spec, cfg.model).eval(), "/nonexistent")
        for v in pool_versions:
            torch.manual_seed(100 + v)
            pool.nets[v] = PolicyValueNet(spec, cfg.model).eval()
        pool.pool, pool.active = list(pool_versions), pool_versions[0]
    core = ActorCore(cfg, sim, net, spec, SeedSource.counter(2000, 64), rank=1, pool=pool, version=4)
    return cfg, sim, spec, core


class Recorder:
    """Wraps an actor's simulator: per step the frames of every env (row i = env i), each env's game id and the
    actions applied; per finished game its scores."""

    def __init__(self, core, spec):
        self.core, self.spec, self.log, self.scores = core, spec, [], {}
        sim = core.sim
        orig = sim.step_observe

        def step_observe(ids, acts, bufs=None):
            self.log.append((pack_rows(spec, sim.bufs, ids), core.gid.copy(), np.array(acts, np.int32)))
            res, b = orig(ids, acts, bufs)
            for i in np.flatnonzero(res.done):
                self.scores[int(core.gid[i])] = res.scores[i, :int(sim.players[i])].copy()
            return res, b
        sim.step_observe = step_observe

    def seat_steps(self, gid: int, seat: int):
        """(frames, actions) of one seat in one game, in order."""
        out = []
        for packed, gids, acts in self.log:
            for e in np.flatnonzero(gids == gid):
                if packed.to_play[e] == seat:
                    out.append((select(packed, [e]), int(acts[e])))
        return out


def run(core, games):
    while len(core.done) < games:
        core.step()
    return core.take()


def test_self_play_splits_games_into_one_trajectory_per_seat():
    cfg, sim, spec, core = mp_core(**{"selfplay.current": 1.0, "selfplay.snapshot": 0.0, "selfplay.reference": 0.0})
    rec = Recorder(core, spec)
    batch, info = run(core, 15)
    batch.check()
    assert info["errors"] == 0 and info["policy_steps"] == info["steps"]          # every seat is the current policy
    assert batch.n_games == info["games"] >= 15 and (batch.opp == OPP_CURRENT).all() and (batch.version == 4).all()
    assert batch.n_traj == int(sum(p for p in batch.players[np.unique(batch.game, return_index=True)[1]]))
    assert set(batch.players.tolist()) <= {2, 3, 4} and (batch.seat < batch.players).all()
    assert np.array_equal(batch.frames.to_play, np.repeat(batch.seat, batch.ep_len))
    off = batch.offsets()
    rf = RewardFn(cfg.reward, sim.schema)
    r = rf.rewards(batch, cfg.train.gamma)
    for t in range(batch.n_traj):
        g, s = int(batch.game[t]), int(batch.seat[t])
        want = rec.seat_steps(g, s)
        assert len(want) == batch.ep_len[t] > 0
        for j, (frame, a) in enumerate(want):
            assert frame.equals(select(batch.frames, [off[t] + j])) and batch.action[off[t] + j] == a, (t, j)
        # the seat's own score, rewarded at its own last decision (which, except for the last seat to move,
        # comes before the end of the game)
        assert np.isclose(batch.score[t], rec.scores[g][s])
        assert np.isclose(r[off[t + 1] - 1], rf.result_reward(batch.score[t:t + 1])[0])
        assert np.allclose(r[off[t]:off[t + 1] - 1], 0.0)
    # scores of a game sum to 1 (one winner, or winners sharing)
    for g in np.unique(batch.game):
        assert np.isclose(batch.score[batch.game == g].sum(), 1.0)
    sim.close()


def test_only_current_seats_produce_training_data():
    cfg, sim, spec, core = mp_core(**{"selfplay.current": 0.0, "selfplay.snapshot": 0.0, "selfplay.reference": 1.0})
    rec = Recorder(core, spec)
    batch, info = run(core, 15)
    batch.check()
    assert batch.n_traj == batch.n_games and (batch.opp == OPP_REFERENCE).all()
    assert int(batch.ep_len.sum()) == batch.n_steps and info["policy_steps"] < info["steps"]
    assert np.array_equal(batch.frames.to_play, np.repeat(batch.seat, batch.ep_len))
    for t in range(batch.n_traj):
        g = int(batch.game[t])
        played = {s for s in range(int(batch.players[t])) if rec.seat_steps(g, s)}
        assert int(batch.seat[t]) in played and len(played) == int(batch.players[t])   # every seat moved
        assert len(rec.seat_steps(g, int(batch.seat[t]))) == batch.ep_len[t]
    sim.close()


def test_snapshot_seats_play_their_own_network():
    """Each network runs once per step on the games whose acting seat it plays; new weights draw the active
    snapshot again, and games in progress keep theirs."""
    cfg, sim, spec, core = mp_core(pool_versions=(3, 7), **{"selfplay.current": 0.0, "selfplay.snapshot": 1.0,
                                                            "selfplay.reference": 0.0})
    calls = {}
    for v, net in core.pool.nets.items():
        orig = net.forward

        def fwd(b, v=v, orig=orig):
            calls[v] = calls.get(v, 0) + b.n_steps
            return orig(b)
        net.forward = fwd
    batch, info = run(core, 12)
    assert (batch.opp == OPP_SNAPSHOT).all() and batch.n_traj == batch.n_games
    assert set(calls) == {3} and sum(calls.values()) == info["steps"] - info["policy_steps"]
    core.pool.sync = lambda versions, in_use=(): None        # no files here: keep the networks we made
    core.pool.rotate = lambda rng: setattr(core.pool, "active", 7) or 7
    core.new_weights(5, [3, 7])
    assert core.version == 5 and core.pool.active == 7
    while not (core.snap == 7).all():
        core.step()
    assert set(calls) == {3, 7} and set(core.snap.tolist()) == {7}
    sim.close()


def test_errored_multiplayer_games_are_discarded_whole():
    cfg, sim, spec, core = mp_core(**{"selfplay.current": 1.0, "selfplay.snapshot": 0.0})
    orig = sim.step_observe
    calls, bad = [0], []

    def faulty(ids, acts, bufs=None):
        calls[0] += 1
        if calls[0] == 5:
            acts = np.array(acts, np.int32)
            acts[2] = 999
            bad.append(int(core.gid[2]))
        return orig(ids, acts, bufs)
    sim.step_observe = faulty
    batch, info = run(core, 20)
    assert info["errors"] == 1 and info["discarded_steps"] == 5 and info["error_messages"][0]["step"] == 5
    assert bad[0] not in batch.game.tolist()
    batch.check()
    sim.close()


def test_segments_are_cut_per_seat():
    """The same multiplayer games (current policy, a snapshot and the reference bot in the seats) sent whole and
    in segments of 2 steps per seat: each seat's pieces reassemble into its whole trajectory, every seat is cut
    on its own decisions, and seats the current policy did not play send nothing."""
    from test_train_actor import check_segments_match_whole_games, pieces, play_and_take
    w = {"selfplay.current": 0.4, "selfplay.snapshot": 0.3, "selfplay.reference": 0.3}
    *_, whole_core = mp_core(pool_versions=(3,), **w)
    *_, seg_core = mp_core(pool_versions=(3,), **w, **{"train.segment_steps": 2})
    whole = play_and_take(whole_core, 80, 80)
    seg = play_and_take(seg_core, 80, 9)
    st = check_segments_match_whole_games(whole, seg, 2)
    assert st["trajectories"] >= 20 and st["cut"] >= 40
    ps = pieces(seg)
    by_game: dict = {}
    for (g, s), v in ps.items():
        by_game.setdefault(g, {})[s] = v
    # games where the current policy played several seats: those seats were cut at different points
    multi = [g for g, seats in by_game.items() if len(seats) > 1 and all(v[-1].ended[0] for v in seats.values())]
    assert multi
    assert any(len({len(v) for v in by_game[g].values()}) > 1 or
               len({tuple(p.n_steps for p in v) for v in by_game[g].values()}) > 1 for g in multi)
    b = seg[0]
    for x in seg[1:]:
        from alphaarena.train.rollout import concat_batches
        b = concat_batches([b, x])
    assert np.array_equal(b.frames.to_play, np.repeat(b.seat, b.ep_len))
    assert np.array_equal(b.next_frames.to_play, b.seat[~b.ended])          # a cut's next frame is its own seat's
    assert set(OPP_SNAPSHOT & b.opp) == {0, OPP_SNAPSHOT} and (OPP_REFERENCE & b.opp).any()
    whole_core.sim.close()
    seg_core.sim.close()


def test_training_in_segments_end_to_end_with_resume(tmp_path):
    """toy_mp trained with segments of 3 steps per seat: every update trains on steps_per_update steps plus
    less than one segment, or the last pieces of one game (the rest waits for the next update), games are
    counted once, and a resumed run carries on."""
    import json
    from alphaarena.train.run import train
    over = {"train.n_actors": 2, "train.envs_per_actor": 16, "train.steps_per_update": 600, "train.minibatch": 300,
            "train.checkpoint_every": 10, "train.total_updates": 3, "train.segment_steps": 3,
            "selfplay.snapshot_every": 1}
    run = tmp_path / "run"
    train(load(TOY_MP, over), run, log=lambda s: None)
    train(load(TOY_MP, {**over, "train.total_updates": 5}), resume=str(run), log=lambda s: None)
    m = [json.loads(x) for x in (run / "metrics.jsonl").read_text().splitlines()]
    assert [x["version"] for x in m] == [1, 2, 3, 4, 5]
    for x in m:
        assert 600 <= x["fresh_steps"] < 600 + 4 * 3 and x["steps"] == x["fresh_steps"] + x["stale_steps"], x
        assert x["segments"] > 0 and x["games"] > 0 and x["carried_steps"] >= 0
        assert x["stale_steps"] <= 0.05 * x["steps"], x
        assert 5 < x["ep_len"] < 60                   # whole seat trajectories (about 19 decisions), not segments
    s = json.loads((run / "summary.json").read_text())
    assert s["version"] == 5 and s["totals"]["games"] == sum(x["games"] for x in m)
