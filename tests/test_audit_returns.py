"""Numerical audit of the return pipeline using direct discounted sums."""

import numpy as np
import pytest

from alphaarena.config import RewardConfig, ShapingTerm
from alphaarena.train.learner import UpdateBuffer, prepare
from alphaarena.train.rollout import RewardFn, gae
from test_train_actor import make_core, pieces
from test_train_rollout import SCHEMA, toy_batch
from test_train_selfplay import mp_core


def lambda_targets(rewards, values, bootstrap, gamma, lam):
    """Explicit mixture of all n-step returns, including the full tail."""
    result = []
    for start in range(len(values)):
        horizon = len(values) - start
        estimate = 0.0
        for n in range(1, horizon + 1):
            target = sum(gamma**k * float(rewards[start + k]) for k in range(n))
            next_value = values[start + n] if n < horizon else bootstrap
            target += gamma**n * float(next_value)
            weight = lam**(n - 1) * (1 - lam if n < horizon else 1)
            estimate += weight * target
        result.append(estimate)
    return np.asarray(result)


@pytest.mark.parametrize("gamma, lam", [(0, 1), (1, 0), (1, 1), (0.83, 0.61)])
def test_gae_matches_explicit_lambda_mixture_with_empty_and_cut_trajectories(gamma, lam):
    lengths = [0, 3, 1, 0, 4, 0]
    bootstrap = [0, -0.47, 0, 0, 1.2, 0]
    rng = np.random.default_rng(78)
    values, rewards = rng.normal(size=(2, sum(lengths)))
    expected = []
    start = 0
    for length, boot in zip(lengths, bootstrap):
        end = start + length
        expected.extend(lambda_targets(rewards[start:end], values[start:end], boot, gamma, lam))
        start = end
    advantages, targets = gae(values, rewards, lengths, gamma, lam, bootstrap)
    np.testing.assert_allclose(targets, expected, atol=2e-7)
    np.testing.assert_allclose(advantages, expected - values, atol=2e-7)


def frame_totals(frames, schema, field):
    name, key = field.split(".")
    index = schema.entity_index(name)
    col = schema.entity_types[index].field_index(key)
    offsets = frames.ent_off[index]
    return [
        sum(float(x) for x in frames.ent_fields[index][start:end, col])
        for start, end in zip(offsets[:-1], offsets[1:])
    ]


def test_actor_seat_segments_match_reference_through_learner_with_staleness():
    cfg, sim, _, core = mp_core(
        n=4,
        **{"train.segment_steps": 2, "train.gamma": 0.83, "train.gae_lambda": 0.61,
           "train.max_staleness": 1, "selfplay.current": 1.0,
           "selfplay.snapshot": 0.0, "selfplay.reference": 0.0},
    )
    schema = sim.schema
    fn = RewardFn(RewardConfig(win=2, loss=-1, shaping=[
        ShapingTerm(field="seat.points", weight=0.07),
        ShapingTerm(field="hold.value", kind="value", weight=-0.015),
        ShapingTerm(scalar="points", weight=0.03),
    ]), schema)
    parts = []
    try:
        for step in range(100):
            core.version = 4 + step // 8
            core.step()
            if (step + 1) % 4 == 0:
                batch, _ = core.take()
                if batch is not None:
                    parts.append(batch)
    finally:
        sim.close()

    gamma, lam = cfg.train.gamma, cfg.train.gae_lambda
    finished = [ps for ps in pieces(parts).values() if ps[-1].ended[0] and len(ps) > 1]
    assert finished and len({int(ps[-1].seat[0]) for ps in finished}) > 1
    for ps in finished:
        assert ps[0].t0[0] == 0
        for cut, following in zip(ps, ps[1:]):
            assert cut.length[0] == following.t0[0]
            assert cut.boot[0] == following.value[0]
            assert cut.next_frames.to_play[0] == following.seat[0]
            for field in ("seat.points", "hold.value"):
                assert frame_totals(cut.next_frames, schema, field)[0] == frame_totals(
                    following.frames, schema, field
                )[0]

    buffer = UpdateBuffer(cfg.train.max_staleness)
    for part in parts:
        buffer.add(part)
    version = 12
    batch = buffer.take(version, buffer.fresh(version))
    batch.check()
    prepared = prepare(batch, version, cfg, fn)
    expected_rewards, expected_targets = [], []
    for i in range(batch.n_traj):
        segment = batch.subset([i])
        points = frame_totals(segment.frames, schema, "seat.points")
        held = frame_totals(segment.frames, schema, "hold.value")
        if segment.ended[0]:
            next_points, next_held = 0, 0
        else:
            next_points = frame_totals(segment.next_frames, schema, "seat.points")[0]
            next_held = frame_totals(segment.next_frames, schema, "hold.value")[0]
        rewards = [
            0.07 * (gamma * nxt - cur) - 0.015 * hold
            for cur, nxt, hold in zip(points, points[1:] + [next_points], held[1:] + [next_held])
        ]
        if rewards and segment.ended[0]:
            rewards[-1] += -1 + 3 * float(segment.score[0]) + 0.03 * float(segment.scalars[0, 0])
        expected_rewards.extend(rewards)
        expected_targets.extend(lambda_targets(rewards, segment.value, segment.boot[0], gamma, lam))

    fresh = np.isin(batch.version, [version - 1, version])
    assert fresh.any() and (~fresh).any()
    np.testing.assert_allclose(prepared.rewards, expected_rewards, atol=3e-6)
    np.testing.assert_allclose(prepared.ret, expected_targets, atol=3e-6)
    np.testing.assert_array_equal(prepared.use, np.flatnonzero(fresh))
    expected_advantages = np.asarray(expected_targets) - batch.value
    np.testing.assert_allclose(prepared.adv, expected_advantages, atol=3e-6)
    active = expected_advantages[fresh]
    np.testing.assert_allclose(prepared.adv_norm[fresh], (active - active.mean()) / (active.std() + 1e-8),
                               atol=3e-6)
    np.testing.assert_array_equal(prepared.adv_norm[~fresh], 0)


def test_actor_time_limit_keeps_valid_prefix_bootstrap_without_terminal_reward():
    cfg, sim, _, _, core = make_core(n=1, **{"train.segment_steps": 1, "train.max_game_steps": 2})
    try:
        core.step()
        assert core.take()[0] is None
        core.step()
        batch, info = core.take()
    finally:
        sim.close()
    assert info["truncated"] == 1 and info["discarded_steps"] == 1
    assert batch.ep_len.tolist() == [1]
    assert batch.ended.tolist() == [False]
    batch.check()
    prepared = prepare(batch, core.version, cfg, RewardFn(RewardConfig(win=3, loss=-4), SCHEMA))
    np.testing.assert_array_equal(prepared.rewards, [0.0])
    np.testing.assert_allclose(prepared.ret, cfg.train.gamma * batch.boot, atol=1e-7)


def test_duplicate_reward_components_account_for_all_applied_shaping():
    batch = toy_batch([[10]], [[[1]]], [1], [[3, 0]])
    fn = RewardFn(RewardConfig(shaping=[
        ShapingTerm(scalar="turns", weight=0.25),
        ShapingTerm(scalar="turns", weight=0.5),
        ShapingTerm(field="player.hp", weight=0.125),
        ShapingTerm(field="player.hp", weight=0.25),
    ]), SCHEMA)
    assert sum(fn.parts(batch, 0.9).values()) == pytest.approx(float(fn.rewards(batch, 0.9)[0]))


def test_shaping_is_invariant_to_an_unrelated_large_trajectory():
    batch = toy_batch([[1e20], [1]], [[[1]], [[1]]], [0, 0], [[0, 0], [0, 0]])
    fn = RewardFn(RewardConfig(win=0, loss=0, shaping=[ShapingTerm(field="player.hp", weight=1)]), SCHEMA)
    assert fn.rewards(batch, 0.9)[1] == fn.rewards(batch.subset([1]), 0.9)[0] == -1
