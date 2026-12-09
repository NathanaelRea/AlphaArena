"""PPO learner (train/learner.py): staleness filtering, guarded steps, one update, EMA."""
from pathlib import Path

import numpy as np
import pytest
import torch

from alphaarena.config import load
from alphaarena.train.actor import ActorCore, SeedSource, build_actor
from alphaarena.train.learner import Learner, ema_decay_at, fresh_mask, guarded_step, make_optimizer, prepare
from alphaarena.train.rollout import RewardFn, gae

ROOT = Path(__file__).resolve().parents[1]
TOY = ROOT / "configs" / "toy.toml"


def toy_batch(n_games=10, **over):
    cfg = load(TOY, {"train.envs_per_actor": 8, **over})
    torch.manual_seed(0)
    sim, _, spec, net = build_actor(cfg, "cpu", 8)
    core = ActorCore(cfg, sim, net, spec, SeedSource.counter(5000), version=0)
    while len(core.done) < n_games:
        core.step()
    batch, _ = core.take()
    sim.close()
    return cfg, sim.schema, spec, net, batch


def test_fresh_mask():
    v = np.array([0, 1, 2, 3, 4, 5, 6])
    assert fresh_mask(5, v, 2).tolist() == [False, False, False, True, True, True, False]   # 6 is newer: not fresh
    assert fresh_mask(5, v, 0).tolist() == [False] * 5 + [True, False]


def test_staleness_filtering_keeps_whole_games_for_gae():
    cfg, schema, spec, net, batch = toy_batch(n_games=6, **{"train.max_staleness": 2})
    off = batch.offsets()
    lens = batch.ep_len
    assert (lens >= 2).sum() >= 2
    # game 0 entirely stale; every other game: first step stale, the rest fresh (versions rise along a game)
    ver = np.full(batch.n_steps, 10, np.int32)
    ver[off[0]:off[1]] = 3
    for g in range(1, batch.n_games):
        ver[off[g]] = 7
    batch.version = ver
    p = prepare(batch, 10, cfg, RewardFn(cfg.reward, schema))
    assert p.dropped_games == 1
    want = np.ones(batch.n_steps, bool)
    want[off[0]:off[1]] = False
    want[off[1:-1]] = False
    assert np.array_equal(p.fresh, want) and np.array_equal(p.use, np.flatnonzero(want))
    # GAE runs over whole games (stale steps included), with the stored behaviour values
    r = RewardFn(cfg.reward, schema).rewards(batch, cfg.train.gamma)
    adv, ret = gae(batch.value, r, batch.ep_len, cfg.train.gamma, cfg.train.gae_lambda)
    assert np.allclose(p.adv, adv) and np.allclose(p.ret, ret)
    # advantages are normalized over the fresh steps only
    a = p.adv_norm[p.use]
    assert abs(a.mean()) < 1e-5 and abs(a.std() - 1) < 1e-3
    assert (p.adv_norm[~p.fresh] == 0).all()


def test_update_trains_only_on_fresh_steps():
    cfg, schema, spec, net, batch = toy_batch(n_games=12, **{"train.max_staleness": 1})
    learner = Learner(cfg, schema, spec, "cpu")
    learner.net.load_state_dict(net.state_dict())
    learner.version = 1
    batch.version[: batch.ep_len[0]] = -5                    # one stale game
    m = learner.update(batch)
    assert m["stale_steps"] == batch.ep_len[0] and m["dropped_games"] == 1
    assert m["fresh_steps"] == batch.n_steps - batch.ep_len[0]
    assert learner.version == 2 and m["skipped"] == 0 and m["minibatches"] >= cfg.train.epochs
    for k in ("loss_pi", "loss_v", "entropy", "approx_kl", "clip_frac", "grad_norm", "explained_variance"):
        assert m[k] is not None and np.isfinite(m[k]), k
    assert m["approx_kl"] >= 0 and 0 <= m["clip_frac"] <= 1
    # all stale: no gradient step, nothing changes but the version
    before = {k: v.clone() for k, v in learner.net.state_dict().items()}
    learner.version = 100
    m = learner.update(batch)
    assert m["fresh_steps"] == 0 and m["minibatches"] == 0
    assert all(torch.equal(before[k], v) for k, v in learner.net.state_dict().items())


def test_ema_follows_the_weights():
    cfg, schema, spec, net, batch = toy_batch(n_games=8, **{"train.ema_decay": 0.5})
    learner = Learner(cfg, schema, spec, "cpu")
    learner.version = 20                                   # past the warm-up: the configured decay
    batch.version[:] = 20
    w0 = learner.net.step_token.detach().clone()
    learner.update(batch)
    w1 = learner.net.step_token.detach()
    assert not torch.equal(w0, w1)
    assert torch.allclose(learner.ema["step_token"], 0.5 * w0 + 0.5 * w1, atol=1e-6)
    # warm-up: the first update's decay is 2/11, so the EMA mostly follows the new weights
    assert ema_decay_at(0.99, 1) == pytest.approx(2 / 11) and ema_decay_at(0.99, 10_000) == 0.99
    fresh = Learner(load(TOY, {"train.ema_decay": 0.99}), schema, spec, "cpu")
    batch.version[:] = 0
    v0 = fresh.net.step_token.detach().clone()
    fresh.update(batch)
    v1 = fresh.net.step_token.detach()
    assert torch.allclose(fresh.ema["step_token"], 2 / 11 * v0 + 9 / 11 * v1, atol=1e-6)
    st = learner.ema_state()
    assert set(st) == set(learner.net.state_dict()) and st["step_token"].dtype == w1.dtype
    off = Learner(load(TOY, {"train.ema_decay": 0.0}), schema, spec, "cpu")
    assert off.ema is None and off.ema_state() is None


def test_guarded_step_skips_non_finite_gradients():
    lin = torch.nn.Linear(3, 2)
    opt = make_optimizer(lin, 0.1, torch.device("cpu"))
    w = lin.weight.detach().clone()
    lin(torch.ones(1, 3)).sum().backward()
    lin.weight.grad[0, 0] = float("nan")
    bad, gn = guarded_step(lin, opt, 1.0)
    assert bad.item() == 1.0 and not torch.isfinite(gn)
    assert torch.equal(lin.weight, w) and not opt.state
    opt.zero_grad()
    lin(torch.ones(1, 3)).sum().backward()
    bad, gn = guarded_step(lin, opt, 1.0)
    assert bad.item() == 0.0 and torch.isfinite(gn) and not torch.equal(lin.weight, w)
