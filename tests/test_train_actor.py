"""Actors (train/actor.py) in-process on the toy game: frames gathered from step chunks match a replay,
behaviour log-probs match the network, errored and cut-off games are discarded and counted, seeds and
settings, weights pick-up, and the hint-provider hook."""
from pathlib import Path

import numpy as np
import pytest
import torch

from alphaarena.config import load
from alphaarena.hints import compute_hints, hint_fields, make_hint_provider
from alphaarena.model.batch import pack_rows, select, to_batch
from alphaarena.model.inputs import InputSpec
from alphaarena.model.net import PolicyValueNet, log_prob, log_softmax
from alphaarena.schema import Field
from alphaarena.sim import make_sim
from alphaarena.train.actor import (ActorCore, SeedSource, WeightsWatcher, build_actor, game_settings,
                                    publish_weights)

ROOT = Path(__file__).resolve().parents[1]
TOY = ROOT / "configs" / "toy.toml"


def make_core(n=8, provider=None, **over):
    cfg = load(TOY, {"train.envs_per_actor": n, **over})
    torch.manual_seed(0)
    sim, _, spec, net = build_actor(cfg, "cpu", n)
    if provider is not None:
        spec = InputSpec.build(sim.schema, cfg, extra_action_fields=hint_fields(provider))
        net = PolicyValueNet(spec, cfg.model).eval()
    core = ActorCore(cfg, sim, net, spec, SeedSource.counter(1000, 16), rank=3, provider=provider, version=7)
    return cfg, sim, spec, net, core


def run_until_games(core, games=12, max_steps=400):
    for _ in range(max_steps):
        core.step()
        if len(core.done) >= games:
            break
    return core.take()


def test_finished_games_match_a_replay_and_the_network():
    cfg, sim, spec, net, core = make_core()
    batch, info = run_until_games(core)
    batch.check()
    assert batch.n_games >= 12 and info["games"] == batch.n_games == batch.n_traj
    assert (batch.seat == 0).all() and (batch.players == 1).all() and (batch.opp == 0).all()
    assert info["policy_steps"] == info["steps"]
    assert info["errors"] == 0 and info["steps"] > 0
    assert (batch.version == 7).all() and (batch.rank == 3).all()
    assert len(set(batch.seed.tolist())) == batch.n_games and batch.seed.min() >= 1000
    for s, st in zip(batch.seed.tolist(), batch.settings):
        assert st == game_settings(cfg.settings["train"], cfg.train.seed, s) and st["difficulty"] in (0, 1, 2)
    # replay three games from their seeds and actions: same frames, same outcome
    off = batch.offsets()
    with make_sim(cfg, 1) as ref:
        for g in range(3):
            ref.reset([0], [batch.seed[g]], batch.settings[g])
            bufs = ref.observe([0])
            for i in range(off[g], off[g + 1]):
                assert pack_rows(spec, bufs, [0]).equals(select(batch.frames, [i])), (g, i)
                res, bufs = ref.step_observe([0], [batch.action[i]])
                assert bool(res.done[0]) == (i == off[g + 1] - 1)
            assert res.scores[0, 0] == batch.score[g] and np.allclose(res.scalars[0, 0], batch.scalars[g])
    # the stored behaviour log-probs and values are the network's
    with torch.no_grad():
        b = to_batch(spec, batch.frames)
        logits, value = net(b)
        lp = log_prob(log_softmax(logits, b), b, torch.as_tensor(batch.action, dtype=torch.long))
    assert np.allclose(lp.numpy(), batch.logp, atol=1e-4)
    assert np.allclose(value.numpy(), batch.value, atol=1e-4)
    # chunks no game needs any more are released
    assert core.first_step >= int(core.start.min()) - 1 and len(core.chunks) <= core.steps - core.first_step
    sim.close()


def test_errored_games_are_discarded_and_counted():
    cfg, sim, spec, net, core = make_core()
    orig = sim.step_observe
    calls, bad_seed = [0], []

    def faulty(ids, acts, bufs=None):
        calls[0] += 1
        if calls[0] == 3:                    # an invalid action index for env 0: the simulator ends it (P7)
            acts = np.array(acts, np.int32)
            acts[0] = 99
            bad_seed.append(int(core.ep_seed[0]))
        return orig(ids, acts, bufs)
    sim.step_observe = faulty
    batch, info = run_until_games(core, games=20)
    assert info["errors"] == 1 and sim.stats["errors"] == 1
    assert info["discarded_steps"] == 3
    msg = info["error_messages"][0]
    assert msg["seed"] == bad_seed[0] and "invalid action" in msg["message"] and msg["rank"] == 3
    assert bad_seed[0] not in batch.seed.tolist()
    batch.check()
    assert set(batch.score.tolist()) <= {0, 1}
    sim.close()


def test_games_past_max_game_steps_are_cut_off_and_discarded():
    cfg, sim, spec, net, core = make_core(**{"train.max_game_steps": 3})
    for _ in range(30):
        core.step()
    batch, info = core.take()
    assert info["truncated"] > 0 and info["discarded_steps"] == 3 * info["truncated"]
    assert batch is None or (batch.ep_len <= 3).all()
    sim.close()


def test_seed_source_blocks_are_disjoint():
    blocks = iter([(10, 3), (100, 2), (200, 5)])
    src = SeedSource(lambda: next(blocks))
    assert src.take(4).tolist() == [10, 11, 12, 100]
    assert src.take(2).tolist() == [101, 200]


def test_weights_watcher_loads_new_versions(tmp_path):
    cfg = load(TOY)
    sim, _, spec, net = build_actor(cfg, "cpu", 2)
    sim.close()
    other = PolicyValueNet(spec, cfg.model)
    path = tmp_path / "weights.pt"
    w = WeightsWatcher(path, net)
    assert not w.poll() and w.version == -1
    publish_weights(path, 5, other.state_dict())
    assert w.poll() and w.version == 5
    assert torch.equal(net.step_token, other.step_token)
    assert not w.poll()
    with torch.no_grad():
        other.step_token.add_(1.0)
    ema = {k: v + 0 for k, v in other.state_dict().items()}
    publish_weights(path, 6, other.state_dict(), ema)
    assert w.poll() and w.version == 6 and torch.equal(net.step_token, other.step_token)


class FakeHints:
    """A hint provider with one extra action field: the action's index within its frame."""

    def __init__(self):
        self.fields = [Field(name="la_index", kind="float", hint_group="lookahead")]
        self.calls = 0

    def compute(self, sim, env_ids, bufs, rows):
        self.calls += 1
        assert len(rows) == len(env_ids)
        out = np.zeros((len(env_ids), sim.schema.max_actions, 1), np.float32)
        out[:, :, 0] = np.arange(sim.schema.max_actions)
        return out

    def stats(self):
        return {"hint_frames": self.calls}


def test_hint_provider_hook_reaches_frames_and_the_learner():
    cfg = load(TOY)
    sim = make_sim(cfg, 2)
    assert make_hint_provider(cfg, sim.schema) is None and hint_fields(None) == []
    assert compute_hints(None, sim, sim.all_ids, sim.bufs) is None
    with pytest.raises(ValueError, match="rows"):
        compute_hints(FakeHints(), sim, sim.all_ids, sim.bufs, np.arange(1))
    with pytest.raises(NotImplementedError):
        make_hint_provider(load(TOY, {"hints.lookahead.enabled": True}), sim.schema)
    sim.close()

    hints = FakeHints()
    cfg, sim, spec, net, core = make_core(provider=hints)
    assert [f.key for f in spec.action_fields][-1] == "actions.la_index" and spec.n_extra_action_fields == 1
    batch, _ = run_until_games(core, games=4)
    assert hints.calls == core.steps
    af = batch.frames.act_fields
    assert af.shape[1] == sim.schema.n_action_fields + 1
    within = np.arange(len(af)) - np.repeat(batch.frames.act_off[:-1], batch.frames.action_counts())
    assert np.array_equal(af[:, -1], within)
    from alphaarena.train.learner import Learner
    learner = Learner(cfg, sim.schema, spec, "cpu")
    learner.version = 7
    m = learner.update(batch)
    assert learner.version == 8 and m["fresh_steps"] == batch.n_steps
    sim.close()
