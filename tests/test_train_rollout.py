"""Rewards (terminal from the seat's score, potential-based shaping, per-step values, outcome scalars) and GAE
(train/rollout.py), including per-seat trajectories: shared wins and seats that never act again (or at all)."""
import numpy as np
import pytest

from alphaarena.config import RewardConfig, ShapingTerm
from alphaarena.model.batch import pack_rows
from alphaarena.schema import Schema, allocate_buffers
from alphaarena.sim import toy
from alphaarena.train.rollout import RewardFn, TrajBatch, concat_batches, field_sums, gae, opponent_label

SCHEMA = Schema.from_json(toy.schema())


def test_gae_matches_hand_computed_example():
    # two games: 3 steps then 2 steps; gamma 0.9, lambda 0.8 (game 2 ends with reward 1)
    v = np.array([0.5, 0.4, 0.2, 0.1, 0.3])
    r = np.array([0.0, 0.0, 1.0, 0.0, 1.0])
    g, lam = 0.9, 0.8
    # game 1: deltas
    d2 = 1.0 + g * 0.0 - 0.2                     # 0.8 (terminal: next value 0)
    d1 = 0.0 + g * 0.2 - 0.4                     # -0.22
    d0 = 0.0 + g * 0.4 - 0.5                     # -0.14
    a2 = d2
    a1 = d1 + g * lam * a2                       # -0.22 + 0.72 * 0.8 = 0.356
    a0 = d0 + g * lam * a1                       # -0.14 + 0.72 * 0.356 = 0.11632
    # game 2
    e1 = 1.0 - 0.3                               # 0.7
    e0 = 0.0 + g * 0.3 - 0.1                     # 0.17
    b1 = e1
    b0 = e0 + g * lam * b1                       # 0.17 + 0.504 = 0.674
    adv, ret = gae(v, r, np.array([3, 2]), g, lam)
    want = np.array([a0, a1, a2, b0, b1])
    assert np.allclose(adv, want, atol=1e-6)
    assert np.allclose(ret, want + v, atol=1e-6)
    # lambda = 1, gamma = 1: advantages are the undiscounted reward-to-go minus the value
    adv1, ret1 = gae(v, r, np.array([3, 2]), 1.0, 1.0)
    assert np.allclose(ret1, [1, 1, 1, 1, 1])
    # a bootstrap value after the last step (not used by training, which only sees ended games)
    adv_b, _ = gae(np.array([0.0]), np.array([0.0]), np.array([1]), 0.5, 1.0, boot=np.array([2.0]))
    assert np.isclose(adv_b[0], 1.0)


def test_gae_vectorized_equals_a_plain_loop():
    rng = np.random.default_rng(0)
    lens = rng.integers(1, 30, 40)
    v = rng.normal(size=lens.sum())
    r = rng.normal(size=lens.sum())
    adv, _ = gae(v, r, lens, 0.97, 0.9)
    ref, off = np.zeros_like(v), np.concatenate([[0], np.cumsum(lens)])
    for s, e in zip(off[:-1], off[1:]):
        acc = 0.0
        for i in range(e - 1, s - 1, -1):
            nv = v[i + 1] if i + 1 < e else 0.0
            acc = r[i] + 0.97 * nv - v[i] + 0.97 * 0.9 * acc
            ref[i] = acc
    assert np.allclose(adv, ref, atol=1e-5)


def toy_batch(player_hp: list[list[float]], enemy_hp: list[list[list[float]]], results, scalars, **kw) -> TrajBatch:
    """A TrajBatch of toy frames with chosen player HP and enemy HPs per step; `results` are the scores."""
    steps = [(g, t) for g, game in enumerate(player_hp) for t in range(len(game))]
    n = len(steps)
    b = allocate_buffers(SCHEMA, n)
    for i, (g, t) in enumerate(steps):
        b["player.count"][i] = 1
        b["player.fields"][i, 0, 0] = player_hp[g][t]
        hps = enemy_hp[g][t]
        b["enemy.count"][i] = len(hps)
        b["enemy.fields"][i, :len(hps), 0] = hps
        b["card.count"][i] = 0
        b["actions.count"][i] = 1
        b["actions.type"][i, 0] = 0
        b["actions.slots"][i, 0] = -1
    frames = pack_rows(SCHEMA, b, range(n))
    lens = np.array([len(x) for x in player_hp], np.int32)
    e = len(lens)
    return TrajBatch(frames=frames, ep_len=lens, action=np.zeros(n, np.int32), logp=np.zeros(n, np.float32),
                     value=np.zeros(n, np.float32), version=np.zeros(n, np.int32), score=np.array(results, np.float32),
                     scalars=np.array(scalars, np.float32).reshape(e, 2), seed=np.arange(e, dtype=np.int64),
                     settings=[{} for _ in range(e)], **kw)


def test_field_sums_over_entities():
    b = toy_batch([[30, 20]], [[[10, 5], [7]]], [1], [[3, 20]])
    assert np.allclose(field_sums(b.frames, SCHEMA.entity_index("enemy"), 0), [15, 7])
    assert np.allclose(field_sums(b.frames, SCHEMA.entity_index("player"), 0), [30, 20])


def test_reward_terminal_shaping_formula():
    gamma = 0.9
    cfg = RewardConfig(win=1.0, loss=-0.5, shaping=[
        ShapingTerm(field="player.hp", weight=0.01, kind="delta"),
        ShapingTerm(field="enemy.hp", weight=-0.02, kind="value"),
        ShapingTerm(scalar="turns", weight=0.1)])
    fn = RewardFn(cfg, SCHEMA)
    b = toy_batch([[30, 25, 10], [30, 28]], [[[10, 6], [4], [4]], [[9], [3]]], [0, 1], [[3, 0], [2, 28]])
    r = fn.rewards(b, gamma)
    phi = lambda hp: 0.01 * hp       # noqa: E731
    # game 1 (a loss): delta terms gamma*phi(s') - phi(s) with phi(end) = 0; value terms on s' (0 after the end)
    g1 = [gamma * phi(25) - phi(30) - 0.02 * 4,
          gamma * phi(10) - phi(25) - 0.02 * 4,
          gamma * 0 - phi(10) + (-0.5 + 0.1 * 3)]
    g2 = [gamma * phi(28) - phi(30) - 0.02 * 3,
          -phi(28) + (1.0 + 0.1 * 2)]
    assert np.allclose(r, g1 + g2, atol=1e-6)
    # delta terms telescope: their discounted sum is -phi(s_0) for every game
    only_delta = RewardFn(RewardConfig(win=0, loss=0, shaping=[ShapingTerm(field="player.hp", weight=0.01)]), SCHEMA)
    rd = only_delta.rewards(b, gamma)
    assert np.isclose(sum(rd[i] * gamma ** i for i in range(3)), -phi(30))
    assert np.isclose(rd[3] + gamma * rd[4], -phi(30))
    parts = fn.parts(b, gamma)
    assert set(parts) == {"result", "scalar:turns", "delta:player.hp", "value:enemy.hp"}
    assert np.isclose(sum(parts.values()) * 2, r.sum(), atol=1e-5)


def test_reward_config_errors():
    with pytest.raises(ValueError, match="outcome scalar"):
        RewardFn(RewardConfig(shaping=[ShapingTerm(scalar="gold", weight=1)]), SCHEMA)
    with pytest.raises(ValueError, match="type.field"):
        RewardFn(RewardConfig(shaping=[ShapingTerm(field="player.gold", weight=1)]), SCHEMA)
    with pytest.raises(ValueError, match="only float and bool"):
        RewardFn(RewardConfig(shaping=[ShapingTerm(field="enemy.protects", weight=1)]), SCHEMA)


def test_concat_batches_keeps_games_in_order():
    a = toy_batch([[30, 20]], [[[10], [5]]], [1], [[2, 20]])
    b = toy_batch([[30], [29, 28, 27]], [[[9]], [[8], [7], [6]]], [0, 1], [[1, 0], [3, 27]])
    c = concat_batches([a, b])
    c.check()
    assert c.n_traj == 3 and c.n_steps == 6
    assert np.allclose(field_sums(c.frames, 0, 0), [30, 20, 30, 29, 28, 27])
    assert c.score.tolist() == [1, 0, 1]


def test_seat_trajectories_shared_win_and_seats_that_stop_acting():
    """One 3-seat game seen as three trajectories (one per seat): seat 0 acts twice and never again before the
    end, seat 1 never acts at all (length 0), seat 2 acts three times; seats 0 and 2 share the win."""
    gamma = 0.9
    fn = RewardFn(RewardConfig(win=1.0, loss=-1.0, shaping=[ShapingTerm(field="player.hp", weight=0.1),
                                                           ShapingTerm(scalar="turns", weight=0.01)]), SCHEMA)
    # per-seat frames: player.hp stands for "this seat's own field" (from its perspective)
    hp = [[10, 8], [], [5, 6, 7]]
    b = toy_batch(hp, [[[1]] * len(x) for x in hp], [0.5, 0.0, 0.5], [[4, 0], [9, 0], [2, 0]],
                  seat=np.array([0, 1, 2], np.int32), players=np.full(3, 3, np.int32),
                  game=np.zeros(3, np.int64))
    b.check()
    assert b.n_traj == 3 and b.n_games == 1 and b.n_steps == 5 and b.ep_len.tolist() == [2, 0, 3]
    r = fn.rewards(b, gamma)
    shared = -1.0 + 2.0 * 0.5                    # loss + (win - loss) * score = 0: halfway between loss and win
    want = [gamma * 0.8 - 1.0,                   # seat 0, first decision: potential of its own next frame
            -0.8 + shared + 0.01 * 4,            # seat 0's last decision: terminal reward, potential back to 0
            gamma * 0.6 - 0.5, gamma * 0.7 - 0.6,
            -0.7 + shared + 0.01 * 2]
    assert np.allclose(r, want, atol=1e-6)
    adv, ret = gae(np.zeros(5), r, b.ep_len, gamma, 1.0)
    # each trajectory ends with its seat's own last decision: no bootstrapping into another seat's steps
    assert np.isclose(ret[1], r[1]) and np.isclose(ret[0], r[0] + gamma * r[1])
    assert np.isclose(ret[4], r[4]) and np.isclose(ret[2], r[2] + gamma * r[3] + gamma ** 2 * r[4])
    parts = fn.parts(b, gamma)
    assert np.isclose(parts["result"], shared) and np.isclose(parts["scalar:turns"], 0.01 * 3)
    # a shared win scales with the seat's share: 1 of 3 winners
    assert np.isclose(fn.result_reward(np.array([1 / 3]))[0], -1 + 2 / 3)


def test_opponent_labels():
    assert opponent_label(0) == "none" and opponent_label(1) == "current"
    assert opponent_label(2 | 4) == "snapshot+reference" and opponent_label(7) == "current+snapshot+reference"


def test_gae_skips_empty_trajectories():
    v = np.array([0.2, 0.4])
    r = np.array([0.0, 1.0])
    adv, ret = gae(v, r, np.array([0, 2, 0]), 0.5, 1.0)
    assert np.allclose(ret, [0.5, 1.0])


def split(b: TrajBatch, cuts: list[int], boot) -> TrajBatch:
    """One whole trajectory (b has a single one) cut before the steps in `cuts`: segments whose next frame is
    the frame at the cut and whose bootstrap value is boot(cut) (the last piece ends with the game)."""
    from alphaarena.model.batch import select
    bounds = [0, *cuts, b.n_steps]
    pieces = []
    for i, (s, e) in enumerate(zip(bounds[:-1], bounds[1:])):
        last = e == b.n_steps
        idx = np.arange(s, e)
        pieces.append(TrajBatch(
            frames=select(b.frames, idx), ep_len=np.array([e - s], np.int32), action=b.action[idx], logp=b.logp[idx],
            value=b.value[idx], version=b.version[idx], score=b.score * last, scalars=b.scalars * last, seed=b.seed,
            settings=b.settings, t0=np.array([s], np.int32), ended=np.array([last]),
            boot=np.array([0.0 if last else boot(e)], np.float32),
            next_frames=None if last else select(b.frames, [e])))
    out = concat_batches(pieces)
    out.check()
    return out


def test_segments_keep_the_whole_trajectorys_rewards_and_bootstrap_its_gae():
    """A trajectory cut into segments gets the same reward at every step (terminal, scalar, delta and value
    terms; the cut's next frame stands in for s_{t+1}), and the same advantages and returns as the whole
    trajectory when each cut bootstraps from the true value of what follows it; bootstrapping from the
    behaviour value V(s_b) truncates the advantage there: A_t - (gamma lambda)^(b-t) A_b."""
    gamma, lam = 0.9, 0.8
    fn = RewardFn(RewardConfig(win=1.0, loss=-1.0, shaping=[ShapingTerm(field="player.hp", weight=0.01, kind="delta"),
                                                           ShapingTerm(field="enemy.hp", weight=-0.02, kind="value"),
                                                           ShapingTerm(scalar="turns", weight=0.1)]), SCHEMA)
    hp = [[30, 27, 27, 21, 18, 18, 12, 9]]
    whole = toy_batch(hp, [[[12, 4], [9], [9], [6, 2], [5], [3], [3], [1]]], [1], [[4, 0]])
    whole.value = np.array([0.1, 0.3, -0.2, 0.5, 0.4, 0.0, 0.6, 0.7], np.float32)
    r = fn.rewards(whole, gamma)
    adv, ret = gae(whole.value, r, whole.ep_len, gamma, lam)
    cuts = [3, 5, 6]
    v = whole.value.astype(np.float64)
    # the true value of what follows a cut, as the whole computation sees it: V(s_b) + lambda A_b
    seg = split(whole, cuts, lambda b: v[b] + lam * adv[b])
    assert seg.n_traj == 4 and seg.n_cut == 3 and seg.ep_len.tolist() == [3, 2, 1, 2]
    assert seg.t0.tolist() == [0, 3, 5, 6]
    assert seg.length.tolist() == [3, 5, 6, 8]
    rs = fn.rewards(seg, gamma)
    assert np.allclose(rs, r, atol=1e-6)
    a2, r2 = gae(seg.value, rs, seg.ep_len, gamma, lam, boot=seg.boot)
    assert np.allclose(a2, adv, atol=1e-5) and np.allclose(r2, ret, atol=1e-5)
    # lambda = 1: the true value after a cut is the discounted return actually received from there
    a1, r1 = gae(whole.value, r, whole.ep_len, gamma, 1.0)
    G = r1.astype(np.float64)
    seg1 = split(whole, cuts, lambda b: G[b])
    a3, r3 = gae(seg1.value, fn.rewards(seg1, gamma), seg1.ep_len, gamma, 1.0, boot=seg1.boot)
    assert np.allclose(a3, a1, atol=1e-5) and np.allclose(r3, r1, atol=1e-5)
    # the behaviour value at the cut (what actors send): truncated at each cut
    segv = split(whole, cuts, lambda b: v[b])
    a4, _ = gae(segv.value, fn.rewards(segv, gamma), segv.ep_len, gamma, lam, boot=segv.boot)
    nxt = {t: min(c for c in [*cuts, 8] if c > t) for t in range(8)}
    want = [adv[t] - (gamma * lam) ** (nxt[t] - t) * (adv[nxt[t]] if nxt[t] < 8 else 0.0) for t in range(8)]
    assert np.allclose(a4, want, atol=1e-5)
    # the terminal reward and scalar terms come only with the last piece; parts() counts that piece once
    assert np.isclose(fn.parts(seg, gamma)["result"], 1.0) and np.isclose(fn.parts(seg, gamma)["scalar:turns"], 0.4)
    assert np.isclose(sum(fn.parts(seg, gamma).values()), r.sum(), atol=1e-5)


def test_subset_concat_and_finished_keep_next_frames_aligned():
    whole = toy_batch([[30, 27, 24, 21, 18], [10, 9, 8]], [[[1]] * 5, [[2]] * 3], [1, 0], [[2, 0], [3, 0]])
    a = split(whole.subset([0]), [2, 4], lambda b: float(b))          # pieces 0-1, 2-3, 4 (ends)
    b = split(whole.subset([1]), [1], lambda b: 10.0 + b)             # pieces 0, 1-2 (ends)
    both = concat_batches([a, b])
    both.check()
    assert both.n_cut == 3 and both.ended.tolist() == [False, False, True, False, True]
    hp = lambda f: field_sums(f, SCHEMA.entity_index("player"), 0).tolist()       # noqa: E731
    assert hp(both.next_frames) == [24, 18, 9] and both.boot.tolist() == [2, 4, 0, 11, 0]
    s = both.subset([1, 3, 4])
    s.check()
    assert hp(s.frames) == [24, 21, 10, 9, 8] and hp(s.next_frames) == [18, 9] and s.boot.tolist() == [4, 11, 0]
    f = both.finished()
    f.check()
    assert f.n_traj == 2 and f.n_cut == 0 and f.next_frames is None and f.length.tolist() == [5, 3]
    assert f.score.tolist() == [1, 0] and hp(f.frames) == [18, 9, 8]
    # a malformed batch: a cut without its next frame, or a bootstrap value on a trajectory that ended
    bad = both.subset([0, 1])
    bad.next_frames = None
    with pytest.raises(ValueError, match="next frames"):
        bad.check()
    bad = both.subset([2])
    bad.boot = np.array([1.0], np.float32)
    with pytest.raises(ValueError, match="boot"):
        bad.check()
