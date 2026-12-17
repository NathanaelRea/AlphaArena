"""Independent CPU references for packed policy operations and the learner's PPO objective."""

from types import SimpleNamespace

import numpy as np
import pytest
import torch
from torch.distributions import Categorical

from alphaarena.model.net import entropy, log_prob, log_softmax, sample
from alphaarena.train import learner as training


def packed(counts):
    sizes = torch.tensor(counts)
    return SimpleNamespace(n_steps=len(counts),
                           act_off=torch.cat((torch.zeros(1, dtype=torch.long), sizes.cumsum(0))),
                           act_step=torch.repeat_interleave(torch.arange(len(counts)), sizes))


@pytest.mark.parametrize("dtype", [torch.float32, torch.bfloat16])
def test_packed_policy_matches_categorical_values_and_gradients(dtype):
    counts = [0, 1, 4, 0, 3, 0]
    b = packed(counts)
    x = torch.tensor([3000, 1800, 1792, 1776, -3000, -500, -500, -502], dtype=dtype, requires_grad=True)
    y = x.detach().float().requires_grad_(True)
    chosen = torch.tensor([-1, 0, 3, -1, 1, -1])
    lp = log_softmax(x, b)
    selected = log_prob(lp, b, chosen)
    ent = entropy(x, b)
    ref_lp, ref_selected, ref_ent = [], [], []
    for group, action in zip(y.split(counts), chosen):
        if group.numel():
            dist = Categorical(logits=group - group.max())
            ref_lp.append(dist.logits)
            ref_selected.append(dist.log_prob(action))
            ref_ent.append(dist.entropy())
        else:
            ref_selected.append(y.new_zeros(()))
            ref_ent.append(y.new_zeros(()))
    expected_lp, expected_selected, expected_ent = (
        torch.cat(ref_lp), torch.stack(ref_selected), torch.stack(ref_ent))
    assert lp.dtype == ent.dtype == torch.float32
    torch.testing.assert_close(lp, expected_lp)
    torch.testing.assert_close(selected, expected_selected)
    torch.testing.assert_close(ent, expected_ent)
    actual_grad, = torch.autograd.grad(selected.sum() + ent.sum(), x)
    expected_grad, = torch.autograd.grad(expected_selected.sum() + expected_ent.sum(), y)
    # The two helper calls accumulate separate, rounded gradients at a BF16 leaf.
    rtol = torch.finfo(dtype).eps if dtype == torch.bfloat16 else 1e-5
    torch.testing.assert_close(actual_grad, expected_grad.to(dtype), atol=2e-6, rtol=rtol)


def test_packed_sampling_uses_tempered_policy():
    n = 12_000
    b = packed([0, 1] + [3] * n + [0])
    row = torch.tensor([-1.0, 0.5, 2.0])
    logits = torch.cat((torch.tensor([10.0]), row.repeat(n))).requires_grad_()
    chosen, lp = sample(logits, b, 1.4, generator=torch.Generator().manual_seed(79))
    dist = Categorical(logits=row / 1.4)
    assert chosen[:2].tolist() == [-1, 0] and chosen[-1].item() == -1
    assert lp[[0, 1, -1]].tolist() == [0.0, 0.0, 0.0] and not lp.requires_grad
    torch.testing.assert_close(lp[2:-1], dist.log_prob(chosen[2:-1]))
    torch.testing.assert_close(chosen[2:-1].bincount(minlength=3) / n, dist.probs, atol=0.015, rtol=0)
    greedy, greedy_lp = sample(logits[:4], packed([0, 1, 3]), 1.4, greedy=True)
    assert greedy.tolist() == [-1, 0, 2]
    torch.testing.assert_close(greedy_lp[-1], Categorical(logits=row).log_prob(torch.tensor(2)))


class FixedPolicy(torch.nn.Module):
    def __init__(self):
        super().__init__()
        self.logits = torch.nn.Parameter(torch.tensor([0.3, -0.2, -0.1, 0.5, -0.3, 0.0, 0.6, 0.7, -0.7, 0.2]))
        self.value = torch.nn.Parameter(torch.tensor([-0.2, 0.1, 0.5, -0.4, -1.0]))

    def attention_layout(self, device):
        return "pad"

    def forward(self, batch):
        return self.logits, self.value


@pytest.mark.parametrize("clipped_log_ratio, adverse_overflow, scheduled", [
    (None, False, False), (100.0, False, False), (None, True, False), (None, False, True),
])
def test_learner_ppo_loss_and_sgd_delta_match_distribution_reference(
    monkeypatch, clipped_log_ratio, adverse_overflow, scheduled,
):
    sizes = [2, 3, 2, 2, 1]
    b = packed(sizes)
    actions = torch.tensor([0, 1, 0, 0, 0])
    adv = torch.tensor([1.0, -1.0, 1.5, -1.5, 0.0])
    target = torch.tensor([0.0, 0.5, -0.5, 0.1, -0.1])
    learner = training.Learner.__new__(training.Learner)
    learner.device = torch.device("cpu")
    learner.cfg = SimpleNamespace(train=SimpleNamespace(epochs=1, minibatch=5, clip=0.2, value_coef=0.7,
                                                        entropy_coef=0.08, max_grad_norm=0.1))
    learner.net = FixedPolicy()
    learner.opt = torch.optim.SGD(learner.net.parameters(), lr=0.1)
    learner.version = learner.skipped_total = 0
    entropy_coef = 0.08
    if scheduled:
        from alphaarena.config import from_dict

        learner.cfg = from_dict({"train": {
            "epochs": 1, "minibatch": 5, "clip": 0.2, "value_coef": 0.7, "max_grad_norm": 0.1,
            "entropy_coef": 0.08, "entropy_coef_final": 0.02, "entropy_decay_start": 5, "entropy_decay_end": 9,
        }})
        learner.version = 6
        entropy_coef = 0.05
    learner.rng = np.random.default_rng(2)
    learner.spec = learner.reward_fn = learner.ema = None
    net = learner.net
    x = net.logits.detach().clone().requires_grad_()
    v = net.value.detach().clone().requires_grad_()
    dists = [Categorical(logits=group) for group in x.split(sizes)]
    logp = torch.stack([d.log_prob(a) for d, a in zip(dists, actions)])
    ratios = torch.tensor([1.5, 0.5, 0.5, 1.5, 1.0])
    log_ratios = ratios.log()
    if clipped_log_ratio is not None:
        log_ratios[0] = log_ratios[4] = clipped_log_ratio
    if adverse_overflow:
        log_ratios[1] = 100.0
    old_lp = logp.detach() - log_ratios
    # Positive advantages at high ratios and negative advantages at low ratios use constants.
    r = (logp[2:4] - old_lp[2:4]).exp()
    expected_pi = -torch.stack((r.new_tensor(1.2), r.new_tensor(-0.8), r[0] * 1.5, r[1] * -1.5, r.new_zeros(()))).mean()
    expected_ent = torch.stack([d.entropy() for d in dists]).mean()
    expected_v = (v - target).square().mean()
    expected_loss = expected_pi + 0.7 * expected_v - entropy_coef * expected_ent
    dx, dv = torch.autograd.grad(expected_loss, (x, v))
    norm = torch.cat((dx, dv)).norm()
    assert norm > 0.1
    scale = 0.1 / (norm + 1e-6)

    batch = SimpleNamespace(value=v.detach().numpy(), ended=np.array([True]), ep_len=np.array([5]),
                            version=np.zeros(5), n_cut=0, n_steps=5)
    result = SimpleNamespace(use=np.arange(5), ret=target.numpy(), adv=adv.numpy(), dropped_games=0, rewards=np.zeros(5))
    tensors = dict(a=actions, olp=old_lp, adv=adv, ret=target)

    class SingleMinibatch:
        wait = 0.0

        def __init__(self, *args, **kwargs):
            pass

        def __iter__(self):
            yield 0, b, tensors

        def close(self):
            pass

    monkeypatch.setattr(training, "prepare", lambda *args: result)
    monkeypatch.setattr(training, "_Minibatches", SingleMinibatch)
    metrics = learner.update(batch)
    if adverse_overflow:
        assert metrics["skipped"] == 1 and metrics["minibatches"] == 0
        torch.testing.assert_close(net.logits, x)
        torch.testing.assert_close(net.value, v)
        return
    assert metrics["skipped"] == 0 and metrics["minibatches"] == 1
    assert metrics["entropy_coef"] == pytest.approx(entropy_coef)
    assert metrics["loss_pi"] == pytest.approx(expected_pi.item(), abs=1e-6)
    assert metrics["loss_v"] == pytest.approx(expected_v.item())
    assert metrics["entropy"] == pytest.approx(expected_ent.item())
    assert metrics["grad_norm"] == pytest.approx(norm.item())
    assert metrics["clip_frac"] == pytest.approx(0.8 if clipped_log_ratio is None else 1.0)
    torch.testing.assert_close(net.logits, x - 0.1 * scale * dx)
    torch.testing.assert_close(net.value, v - 0.1 * scale * dv)
    ref_kl = (log_ratios.double().exp() - 1 - log_ratios.double()).mean()
    assert metrics["approx_kl"] == pytest.approx(ref_kl.item())


def test_prepare_normalizes_only_fresh_advantages():
    rewards = np.array([10, 1, 2, 3, -10], dtype=np.float32)
    values = np.array([1, 0, 4, 1, 2], dtype=np.float32)
    batch = SimpleNamespace(value=values, boot=np.zeros(5, dtype=np.float32), ep_len=np.ones(5, dtype=np.int64),
                            version=np.array([0, 2, 1, 2, 3]), n_traj=5)
    cfg = SimpleNamespace(train=SimpleNamespace(max_staleness=1, gamma=0.9, gae_lambda=0.95))
    p = training.prepare(batch, 2, cfg, SimpleNamespace(rewards=lambda *args: rewards))
    expected = torch.tensor(rewards - values)
    fresh = expected[1:4]
    expected_normalized = torch.zeros_like(expected)
    expected_normalized[1:4] = (fresh - fresh.mean()) / (fresh.std(correction=0) + 1e-8)
    assert p.use.tolist() == [1, 2, 3]
    torch.testing.assert_close(torch.from_numpy(p.adv_norm), expected_normalized)
    torch.testing.assert_close(torch.from_numpy(p.ret), torch.from_numpy(rewards))


def test_sampling_preserves_equal_action_probabilities_at_large_offset():
    n = 10_000
    b = packed([2] * n)
    chosen, lp = sample(torch.full((2 * n,), 1e8), b, generator=torch.Generator().manual_seed(1))
    torch.testing.assert_close(lp, torch.full((n,), -np.log(2)))
    torch.testing.assert_close(chosen.bincount(minlength=2) / n, torch.full((2,), 0.5), atol=0.02, rtol=0)


def test_finite_logits_below_segment_floor_still_normalize():
    b = packed([2, 1])
    actual = log_softmax(torch.full((3,), -1e31), b)
    torch.testing.assert_close(actual, torch.tensor([-np.log(2), -np.log(2), 0.0], dtype=actual.dtype))


@torch.no_grad()
def test_actor_and_learner_agree_before_a_weight_update():
    from alphaarena.config import ModelConfig
    from alphaarena.model.batch import pack_rows
    from alphaarena.model.inputs import InputSpec
    from alphaarena.model.net import PolicyValueNet
    from alphaarena.schema import Schema
    from synth import random_buffers, rich_schema

    schema = Schema.from_json(rich_schema())
    spec = InputSpec.build(schema)
    cfg = ModelConfig(d_model=32, n_layers=2, n_heads=4, head_hidden=64, cat_dim=8)
    with torch.random.fork_rng(devices=[]):
        torch.manual_seed(5)
        net = PolicyValueNet(spec, cfg).eval()
        frames = pack_rows(spec, random_buffers(schema, 32, seed=6), range(32))
        b = net.make_batch(frames, torch.device("cpu"))
        actor_logits, _ = net(b)
        actions, old_lp = sample(actor_logits, b, generator=torch.Generator().manual_seed(7))
        net.train()
        learner_logits, _ = net(b)
        new_lp = log_prob(log_softmax(learner_logits, b), b, actions)
    torch.testing.assert_close((new_lp - old_lp).exp(), torch.ones_like(new_lp))


def test_ppo_training_rejects_nonzero_dropout():
    from alphaarena.config import ConfigError, from_dict
    from alphaarena.model.inputs import InputSpec
    from alphaarena.schema import Schema
    from synth import rich_schema

    cfg = from_dict({"model": {"dropout": 0.5}})
    schema = Schema.from_json(rich_schema())
    with pytest.raises(ConfigError, match=r"model\.dropout must be 0 for PPO training"):
        training.Learner(cfg, schema, InputSpec.build(schema))


@pytest.mark.parametrize("section, name, invalid", [
    ("train", "clip", 1.0),
    ("train", "gamma", float("nan")),
    ("train", "gae_lambda", -0.01),
    ("train", "lr", float("inf")),
    ("train", "target_kl", True),
    ("model", "dropout", -0.01),
    ("reward", "win", float("-inf")),
    ("selfplay", "current", float("nan")),
])
def test_config_rejects_invalid_numeric_settings(section, name, invalid):
    from alphaarena.config import ConfigError, from_dict

    with pytest.raises(ConfigError, match=rf"{section}\.{name}"):
        from_dict({section: {name: invalid}})


def test_entropy_schedule_holds_its_endpoints():
    from alphaarena.config import Config, from_dict

    assert training.entropy_coef_at(Config().train, 200) == 0.01
    cfg = from_dict({"train": {"entropy_coef": 0.08, "entropy_coef_final": 0, "entropy_decay_start": 5,
                               "entropy_decay_end": 9}})
    updates = [1, 5, 6, 7, 8, 9, 12]
    assert [training.entropy_coef_at(cfg.train, update) for update in updates] == pytest.approx(
        [0.08, 0.08, 0.06, 0.04, 0.02, 0, 0]
    )


@pytest.mark.parametrize("options, field", [
    ({"entropy_coef_final": 0, "entropy_decay_end": 1}, "entropy_decay_end"),
    ({"entropy_coef_final": 0}, "entropy_decay_end"),
    ({"entropy_decay_end": 3}, "entropy_coef_final"),
    ({"entropy_decay_start": False}, "entropy_decay_start"),
    ({"entropy_coef_final": 0.02, "entropy_decay_end": 3}, "entropy_coef_final"),
    ({"entropy_coef_final": float("nan"), "entropy_decay_end": 3}, "entropy_coef_final"),
])
def test_invalid_entropy_schedule_is_rejected(options, field):
    from alphaarena.config import ConfigError, from_dict

    with pytest.raises(ConfigError, match=rf"train\.{field}"):
        from_dict({"train": options})
