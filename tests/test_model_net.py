"""PolicyValueNet (M1, M2) on CPU: grouped attention vs a per-step reference, ragged helpers, privileged
inputs, hint groups, an overfit sanity check."""
import dataclasses

import numpy as np
import pytest
import torch

from alphaarena.config import Config, ModelConfig
from alphaarena.model.batch import pack_rows, select, to_batch
from alphaarena.model.inputs import InputSpec
from alphaarena.model.net import PolicyValueNet, entropy, log_prob, log_softmax, sample, segment_argmax
from alphaarena.schema import Schema
from synth import random_buffers, rich_schema, tiny_duel_schema

SMALL = ModelConfig(d_model=32, n_layers=2, n_heads=4, head_hidden=64, cat_dim=8)


def build(schema_json, cfg=None, model=SMALL, seed=0):
    s = Schema.from_json(schema_json)
    spec = InputSpec.build(s, cfg)
    torch.manual_seed(seed)
    return s, spec, PolicyValueNet(spec, model).eval()


@pytest.mark.parametrize("make", [tiny_duel_schema, rich_schema])
@pytest.mark.parametrize("attention", ["grouped", "padded", "nested"])
def test_batched_equals_per_step_reference(make, attention):
    s, spec, net = build(make())
    b = random_buffers(s, 160, seed=11)
    p = pack_rows(spec, b, np.arange(160))
    bt = to_batch(spec, p, attention=attention)            # nested -> grouped on CPU
    if attention == "grouped":
        assert bt.stats["groups"] > 1
    with torch.no_grad():
        logits, value = net(bt)
        assert logits.shape == (p.act_off[-1],) and value.shape == (160,)
        for i in range(160):
            li, vi = net(to_batch(spec, select(p, [i])))
            assert torch.allclose(logits[p.act_off[i]:p.act_off[i + 1]], li, atol=1e-5), i
            assert torch.allclose(value[i], vi[0], atol=1e-5), i


def test_name_dim_projection_and_dropout_run():
    s, spec, net = build(rich_schema(), model=dataclasses.replace(SMALL, name_dim=8, dropout=0.1))
    net.train()
    bt = to_batch(spec, pack_rows(spec, random_buffers(s, 20, seed=1), range(20)))
    logits, value = net(bt)
    (logits.sum() + value.sum()).backward()
    assert net.ent_names.weight.shape[1] == 8 and net.ent_names.weight.grad is not None


def test_ragged_helpers():
    s, spec, net = build(rich_schema())
    b = random_buffers(s, 90, seed=12)
    p = pack_rows(spec, b, range(90))
    bt = to_batch(spec, p)
    with torch.no_grad():
        logits, _ = net(bt)
    logits = logits * 50                                       # make the distributions sharp
    lp = log_softmax(logits, bt)
    sums = torch.zeros(90, dtype=torch.float64).index_add(0, bt.act_step, lp.double().exp())
    assert torch.allclose(sums, torch.ones(90, dtype=torch.float64), atol=1e-5)
    for i in range(90):                                        # matches a plain per-step log-softmax
        sl = slice(p.act_off[i], p.act_off[i + 1])
        assert torch.allclose(lp[sl], torch.log_softmax(logits[sl], 0), atol=1e-5)
    ent = entropy(logits, bt)
    assert (ent >= -1e-6).all() and (ent <= torch.log(torch.tensor(p.action_counts(), dtype=torch.float32)) + 1e-5).all()
    greedy, glp = sample(logits, bt, greedy=True)
    for i in range(90):
        assert greedy[i] == int(torch.argmax(logits[p.act_off[i]:p.act_off[i + 1]]))
    assert torch.allclose(glp, log_prob(lp, bt, greedy))
    gen = torch.Generator().manual_seed(0)
    picks = torch.stack([sample(logits, bt, generator=gen)[0] for _ in range(300)])
    assert ((picks >= 0) & (picks < torch.as_tensor(p.action_counts()))).all()
    freq = (picks == greedy).float().mean(0)                   # sampling follows the probabilities
    pmax = lp.exp().index_select(0, bt.act_off[:-1] + greedy)
    assert (freq - pmax).abs().max() < 0.15
    ch, clp = sample(logits, bt, temperature=0.5, generator=gen)
    assert torch.allclose(clp, log_prob(log_softmax(logits / 0.5, bt), bt, ch), atol=1e-6)


def test_helpers_handle_steps_without_actions():
    s, spec, net = build(tiny_duel_schema())
    b = random_buffers(s, 3, seed=0)
    b["actions.count"][1] = 0
    bt = to_batch(spec, pack_rows(spec, b, range(3)))
    with torch.no_grad():
        logits, value = net(bt)
    assert value.shape == (3,) and torch.isfinite(value).all()
    choice, lp = sample(logits, bt)
    assert choice[1] == -1 and lp[1] == 0 and entropy(logits, bt)[1] == 0
    assert segment_argmax(logits, bt)[1] == -1


def test_privileged_fields_do_not_reach_the_policy():
    s, spec, net = build(rich_schema())
    b = random_buffers(s, 60, seed=13)
    p1 = pack_rows(spec, b, range(60))
    p2 = pack_rows(spec, b, range(60))
    rng = np.random.default_rng(0)
    changed = 0
    for t, e in enumerate(spec.entities):
        for f in e.fields:
            if f.privileged:
                col = p2.ent_fields[t][:, f.column]
                if f.kind == "float":
                    p2.ent_fields[t][:, f.column] = col + rng.normal(5, 3, len(col))
                elif f.kind == "cat":
                    p2.ent_fields[t][:, f.column] = (col + 1) % f.size
                elif f.kind == "ref":
                    cnt = p2.entity_counts()[np.repeat(np.arange(60), p2.entity_counts()[:, t]), spec.entity_index(f.target)]
                    p2.ent_fields[t][:, f.column] = np.where(cnt > 0, (col + 2) % np.maximum(cnt, 1), -1)
                changed += 1
    assert changed == 5
    with torch.no_grad():
        l1, v1 = net(to_batch(spec, p1))
        l2, v2 = net(to_batch(spec, p2))
    assert torch.equal(l1, l2)
    assert (v1 - v2).abs().max() > 1e-4


def test_disabled_hint_group_removes_inputs():
    cfg = Config()
    cfg.hints.disable_groups = ["previews"]
    s, spec, net = build(rich_schema(), cfg)
    _, _, full = build(rich_schema())
    assert sum(x.numel() for x in net.parameters()) < sum(x.numel() for x in full.parameters())
    assert "ent.t_card.num.weight" in dict(net.named_parameters())
    assert net.ent["t_card"].num.weight.shape[1] == 2            # cost, upgraded (damage_preview gone)
    b = random_buffers(s, 40, seed=14)
    p1, p2 = pack_rows(spec, b, range(40)), pack_rows(spec, b, range(40))
    for t, e in enumerate(s.entity_types):
        for j, f in enumerate(e.fields):
            if f.hint_group == "previews":
                p2.ent_fields[t][:, j] += 100
    p2.act_fields[:, :2] = 1 - p2.act_fields[:, :2]
    with torch.no_grad():
        assert all(torch.equal(x, y) for x, y in zip(net(to_batch(spec, p1)), net(to_batch(spec, p2))))


def _marked_frames(s: Schema, n: int, rng) -> tuple[dict, np.ndarray]:
    """tiny_duel frames: one card has zone 2; the right action plays that card. Damage previews are noise."""
    from alphaarena.schema import allocate_buffers
    b = allocate_buffers(s, n)
    target = np.zeros(n, np.int64)
    for r in range(n):
        c = int(rng.integers(2, 7))
        b["player.count"][r] = 1
        b["player.fields"][r, 0] = rng.normal(30, 5), rng.integers(0, 4), rng.integers(0, 4)
        b["card.count"][r] = c
        b["card.ids"][r, :c] = rng.integers(0, 3, c)
        b["card.fields"][r, :c, 0] = rng.integers(0, 3, c)
        b["card.fields"][r, :c, 1] = 0
        m = int(rng.integers(0, c))
        b["card.fields"][r, m, 1] = 2
        b["enemy.count"][r] = 1
        b["enemy.ids"][r, 0] = rng.integers(0, 2)
        b["enemy.fields"][r, 0] = rng.normal(20, 5), rng.normal(6, 2)
        order = rng.permutation(c)
        for a, card in enumerate(order):
            b["actions.type"][r, a] = 1
            b["actions.slots"][r, a] = (card, 0)
            b["actions.fields"][r, a, 0] = rng.normal(6, 2)
        b["actions.type"][r, c] = 0
        b["actions.slots"][r, c] = (-1, -1)
        b["actions.count"][r] = c + 1
        target[r] = int(np.flatnonzero(order == m)[0])
    return b, target


def test_overfit_marked_action():
    s = Schema.from_json(tiny_duel_schema())
    spec = InputSpec.build(s)
    torch.manual_seed(0)
    net = PolicyValueNet(spec, ModelConfig(d_model=32, n_layers=1, n_heads=4, head_hidden=64, cat_dim=8))
    b, target = _marked_frames(s, 64, np.random.default_rng(0))
    bt = to_batch(spec, pack_rows(spec, b, range(64)))
    tgt = torch.as_tensor(target)
    opt = torch.optim.Adam(net.parameters(), lr=3e-3)
    for _ in range(300):
        logits, value = net(bt)
        loss = -log_prob(log_softmax(logits, bt), bt, tgt).mean() + 0.1 * value.pow(2).mean()
        opt.zero_grad()
        loss.backward()
        opt.step()
    with torch.no_grad():
        acc = (sample(net(bt)[0], bt, greedy=True)[0] == tgt).float().mean().item()
    assert acc > 0.95, acc
