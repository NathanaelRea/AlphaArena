"""Actors (train/actor.py) in-process on the toy game: frames gathered from step chunks match a replay,
behaviour log-probs match the network, trajectories sent in segments reassemble into the whole games,
errored and cut-off games are discarded and counted, seeds and settings, weights pick-up, and the
hint-provider hook."""
import os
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
    cfg = load(TOY, {"train.envs_per_actor": n, "train.segment_steps": 0, **over})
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


_DYING_LEARNER = """
import multiprocessing as mp, os, sys, time
from alphaarena.config import load
from alphaarena.train.actor import build_actor, publish_weights, run_actor

if __name__ == "__main__":
    toy, tmp = sys.argv[1], sys.argv[2]
    cfg = load(toy, {"train.envs_per_actor": 8, "train.steps_per_update": 64, "train.n_actors": 1})
    sim, _, spec, net = build_actor(cfg, "cpu", 1)
    sim.close()
    weights = os.path.join(tmp, "weights.pt")
    publish_weights(weights, 0, net.state_dict())
    ctx = mp.get_context("spawn")
    out_q, seed_q, stop = ctx.Queue(maxsize=1), ctx.Queue(), ctx.Event()
    for k in range(64):
        seed_q.put((1000 + 64 * k, 64))
    p = ctx.Process(target=run_actor, args=(0, cfg, weights, out_q, seed_q, stop, os.getpid()), daemon=True)
    p.start()
    with open(os.path.join(tmp, "actor.pid"), "w") as f:
        f.write(str(p.pid))
    time.sleep(float(sys.argv[3]))      # the actor fills the queue nobody reads, then waits to put more
    os._exit(0)                         # killed: no stop event, no cleanup (as a SIGKILL or an OOM kill)
"""


def _alive(pid: int) -> bool:
    try:
        return Path(f"/proc/{pid}/stat").read_text().split(")")[-1].split()[0] != "Z"
    except OSError:
        return False


def test_actors_exit_when_the_learner_dies_without_stopping_them(tmp_path):
    """A learner killed while an actor waits to put into its full queue: the actor notices and exits (before,
    it kept waiting forever, holding its simulator, model and GPU memory)."""
    import subprocess
    import sys
    import time
    script = tmp_path / "dying_learner.py"
    script.write_text(_DYING_LEARNER)
    subprocess.run([sys.executable, str(script), str(TOY), str(tmp_path), "8"], check=True, timeout=120)
    pid = int((tmp_path / "actor.pid").read_text())
    try:
        t_end = time.time() + 20
        while _alive(pid) and time.time() < t_end:
            time.sleep(0.2)
        assert not _alive(pid), "the actor outlived its learner"
    finally:
        if _alive(pid):
            os.kill(pid, 9)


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
    assert hint_fields(make_hint_provider(load(TOY, {"hints.lookahead.enabled": True}), sim.schema))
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


def play_and_take(core, steps: int, take_every: int) -> list:
    """Step `core` `steps` times, taking what is ready every `take_every` steps; the batches taken."""
    out = []
    for i in range(1, steps + 1):
        core.step()
        if i % take_every == 0 or i == steps:
            b, _ = core.take()
            if b is not None:
                b.check()
                out.append(b)
    return out


def pieces(batches) -> dict:
    """(game, seat) -> that seat's trajectory pieces from all batches, in order of t0."""
    out: dict = {}
    for b in batches:
        for i in range(b.n_traj):
            out.setdefault((int(b.game[i]), int(b.seat[i])), []).append(b.subset([i]))
    return {k: sorted(v, key=lambda x: int(x.t0[0])) for k, v in out.items()}


def check_segments_match_whole_games(whole_batches, seg_batches, segment_steps: int) -> dict:
    """Every trajectory that ended in the whole-game run is, in the segmented run, the same steps cut into
    pieces of at most `segment_steps` (exactly that many but for the first, of random length, and the last):
    consecutive (t0 adds up, no step lost or repeated), each cut piece bootstrapped from the value and frame
    of the next piece's first step, the result only on the last. Returns stats."""
    whole = {k: v[0] for k, v in pieces(whole_batches).items()}
    seg = pieces(seg_batches)
    assert all(len(v) == 1 for v in pieces(whole_batches).values())
    n_cut = n_checked = 0
    for k, w in whole.items():
        ps = seg[k]
        assert ps[-1].ended[0] and not any(p.ended[0] for p in ps[:-1]), k
        assert [int(p.t0[0]) for p in ps] == np.cumsum([0] + [p.n_steps for p in ps[:-1]]).tolist(), k
        assert sum(p.n_steps for p in ps) == w.n_steps and all(p.n_steps <= segment_steps for p in ps), k
        assert all(p.n_steps == segment_steps for p in ps[1:-1]), k
        off = 0
        for j, p in enumerate(ps):
            idx = np.arange(off, off + p.n_steps)
            assert p.frames.equals(select(w.frames, idx)), (k, j)
            for f in ("action", "logp", "value", "version"):
                assert np.array_equal(getattr(p, f), getattr(w, f)[idx]), (k, j, f)
            off += p.n_steps
            if j < len(ps) - 1:
                assert p.next_frames.equals(select(w.frames, [off])) and p.boot[0] == w.value[off], (k, j)
                assert p.score[0] == 0 and not p.scalars.any()
                n_cut += 1
            else:
                assert p.score[0] == w.score[0] and np.array_equal(p.scalars, w.scalars) and p.boot[0] == 0
            for f in ("seed", "players", "opp", "rank"):
                assert getattr(p, f)[0] == getattr(w, f)[0], (k, f)
            assert p.settings == w.settings
        n_checked += 1
    # pieces of games still running when the run stopped start at t0 = 0 and follow each other too
    for k, ps in seg.items():
        assert [int(p.t0[0]) for p in ps] == np.cumsum([0] + [p.n_steps for p in ps[:-1]]).tolist(), k
    return {"cut": n_cut, "trajectories": n_checked}


def test_segments_reassemble_into_the_whole_games():
    """The same games (same seeds, weights and sampling) played once sending whole games and once in segments
    of 3 steps, taken at a different rhythm: the segments put back together are the whole trajectories."""
    *_, whole_core = make_core(n=6)
    *_, seg_core = make_core(n=6, **{"train.segment_steps": 3})
    whole = play_and_take(whole_core, 60, 60)
    seg = play_and_take(seg_core, 60, 7)
    st = check_segments_match_whole_games(whole, seg, 3)
    assert st["trajectories"] >= 20 and st["cut"] >= 20
    # the learner's view: per step the same rewards; returns differ only by the bootstrap at the cuts
    from alphaarena.train.rollout import RewardFn, concat_batches
    b = concat_batches(seg)
    assert b.n_cut > 0 and set(b.ended.tolist()) == {True, False} and b.n_games >= st["trajectories"]
    rf = RewardFn(seg_core.cfg.reward, seg_core.sim.schema)
    assert np.isclose(rf.rewards(b, 0.99)[b.offsets()[1:][b.ended] - 1], rf.result_reward(b.score[b.ended])).all()
    # chunks are released once their steps are sent: the actor keeps at most a few segments' worth
    assert len(seg_core.chunks) <= len(whole_core.chunks)
    whole_core.sim.close()
    seg_core.sim.close()
