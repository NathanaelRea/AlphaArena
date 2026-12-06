"""Checkpoints matched by name (M3) and the schema check (M4)."""
import copy

import numpy as np
import pytest
import torch

from alphaarena.config import Config, ModelConfig
from alphaarena.model.batch import pack_rows, to_batch
from alphaarena.model.checkpoint import (CheckpointError, SchemaMismatch, load_into, read_checkpoint,
                                         save_checkpoint)
from alphaarena.model.inputs import InputSpec
from alphaarena.model.net import PolicyValueNet
from alphaarena.schema import Field, Schema
from synth import convert_buffers, random_buffers, rich_schema

SMALL = ModelConfig(d_model=32, n_layers=2, n_heads=4, head_hidden=64, cat_dim=8)


def make(obj, extra=(), cfg=None, seed=0):
    s = Schema.from_json(obj)
    spec = InputSpec.build(s, cfg, extra)
    torch.manual_seed(seed)
    return s, spec, PolicyValueNet(spec, SMALL).eval()


def train_a_little(net, spec, s, steps=5):
    """Move the weights off their init so zero rows/columns and copies are actually tested."""
    b = random_buffers(s, 32, seed=99)
    bt = to_batch(spec, pack_rows(spec, b, range(32), _extra(spec, 32)))
    opt = torch.optim.Adam(net.parameters(), lr=1e-2)
    for _ in range(steps):
        logits, value = net(bt)
        loss = logits.pow(2).mean() + (value - 1).pow(2).mean() + sum(p.pow(2).sum() for p in net.parameters()) * 1e-4
        opt.zero_grad()
        loss.backward()
        opt.step()
    return opt


def _extra(spec, n, seed=0):
    L = spec.n_extra_action_fields
    if not L:
        return None
    return np.random.default_rng(seed).normal(2, 1, (n, spec.max_actions, L)).astype(np.float32)


def outputs(net, spec, bufs, n):
    with torch.no_grad():
        return net(to_batch(spec, pack_rows(spec, bufs, range(n), _extra(spec, n, seed=5))))


def v2_schema() -> dict:
    o = rich_schema()
    o["name_lists"]["card"].insert(2, "whirlwind")                        # a new card, in the middle of the list
    o["name_lists"]["monster"].append("gremlin")
    card = o["entity_types"][1]["fields"]
    card.insert(1, {"name": "rarity", "kind": "float"})                    # new float field, in the middle
    card.append({"name": "color", "kind": "cat", "size": 4})               # new categorical field
    card.append({"name": "bound_to", "kind": "ref", "target": "enemy"})    # new ref field
    o["entity_types"][2]["fields"].append({"name": "is_elite", "kind": "bool"})
    o["entity_types"][2]["fields"].append({"name": "secret_hp", "kind": "float", "privileged": True})
    o["entity_types"][4]["fields"].append({"name": "hidden_gold", "kind": "float", "privileged": True})  # first priv field of option
    o["action_fields"].insert(0, {"name": "block_gained", "kind": "float"})  # new action field, first
    o["action_fields"].append({"name": "tier", "kind": "cat", "size": 3})
    return o


def test_same_spec_roundtrip(tmp_path):
    s, spec, net = make(rich_schema())
    opt = train_a_little(net, spec, s)
    ema = {k: v.clone() * 0.5 for k, v in net.state_dict().items()}
    save_checkpoint(tmp_path / "a.pt", net, spec, {"optimizer": opt.state_dict(), "ema": ema, "version": 7, "counters": {"steps": 123}})
    _, _, net2 = make(rich_schema(), seed=1)
    rep = load_into(net2, spec, tmp_path / "a.pt")
    b = random_buffers(s, 50, seed=3)
    assert all(torch.equal(x, y) for x, y in zip(outputs(net, spec, b, 50), outputs(net2, spec, b, 50)))
    assert rep.layout_unchanged and not rep.schema_changed and not rep.optimizer_reset
    assert rep.extra == {"version": 7, "counters": {"steps": 123}}
    opt2 = torch.optim.Adam(net2.parameters(), lr=1e-2)
    opt2.load_state_dict(rep.optimizer)
    assert all(torch.equal(rep.ema[k], ema[k]) for k in ema)
    assert not any(rep.added.values()) and not any(rep.removed.values())


def test_m3_new_names_fields_and_action_fields_keep_outputs(tmp_path):
    s1, spec1, net1 = make(rich_schema())
    opt = train_a_little(net1, spec1, s1)
    ema = copy.deepcopy(net1.state_dict())
    save_checkpoint(tmp_path / "v1.pt", net1, spec1, {"optimizer": opt.state_dict(), "ema": ema})
    s2, spec2, net2 = make(v2_schema(), seed=5)
    rep = load_into(net2, spec2, tmp_path / "v1.pt")
    assert rep.added["names"] == ["name:card:whirlwind", "name:monster:gremlin"]
    assert set(rep.added["fields"]) == {"card.rarity", "card.color", "card.bound_to", "enemy.is_elite", "enemy.secret_hp",
                                        "option.hidden_gold"}
    assert set(rep.added["action_fields"]) == {"actions.block_gained", "actions.tier"}
    assert not any(rep.removed.values())
    assert rep.optimizer is None and rep.optimizer_reset and not rep.layout_unchanged
    assert "ent.t_option.priv_bias" in rep.new_params
    # frames from v1 (no new names), seen through v2 with the new fields holding nonzero values
    b1 = random_buffers(s1, 120, seed=21)
    b2 = convert_buffers(s1, b1, s2, range(120), np.random.default_rng(1))
    l1, v1 = outputs(net1, spec1, b1, 120)
    l2, v2 = outputs(net2, spec2, b2, 120)
    assert torch.allclose(l1, l2, atol=1e-5) and torch.allclose(v1, v2, atol=1e-5)
    assert np.abs(b2["card.fields"][:, :, 1]).max() > 0              # the new field really was nonzero
    # the remapped EMA gives the same outputs too
    net3 = PolicyValueNet(spec2, SMALL).eval()
    net3.load_state_dict(rep.ema)
    l3, _ = outputs(net3, spec2, b2, 120)
    assert torch.allclose(l1, l3, atol=1e-5)
    # a frame that uses the new card differs, and the new inputs get gradients
    net2.train()
    bt = to_batch(spec2, pack_rows(spec2, b2, range(120)))
    logits, value = net2(bt)
    (logits.pow(2).sum() + value.pow(2).sum()).backward()
    assert net2.ent["t_card"].num.weight.grad[:, 1].abs().sum() > 0          # card.rarity column
    assert net2.act.num.weight.grad[:, 0].abs().sum() > 0                    # actions.block_gained column
    assert net2.ent["t_card"].ref_fwd["f_bound_to"].weight.grad.abs().sum() > 0
    assert net2.ent["t_card"].cats.cat_proj.weight.grad[:, -8:].abs().sum() > 0   # card.color projection


def test_m3_new_action_type_entity_type_and_slot(tmp_path):
    s1, spec1, net1 = make(rich_schema())
    train_a_little(net1, spec1, s1)
    save_checkpoint(tmp_path / "v1.pt", net1, spec1)
    o = rich_schema()
    o["action_types"].insert(1, {"name": "retreat", "slots": [{"name": "to", "target": "option"}]})
    o["action_types"][3]["slots"].append({"name": "extra", "target": "enemy", "optional": True})   # swap gains a slot
    o["name_lists"]["orb"] = ["lightning", "frost"]
    o["entity_types"].insert(2, {"name": "orb", "capacity": 3, "names": "orb",
                                 "fields": [{"name": "charge", "kind": "float"}, {"name": "kind", "kind": "cat", "size": 2}]})
    o["action_types"].append({"name": "evoke", "slots": [{"name": "orb", "target": "orb"}]})
    s2, spec2, net2 = make(o, seed=3)
    rep = load_into(net2, spec2, tmp_path / "v1.pt")
    assert set(rep.added["action_types"]) == {"retreat", "evoke"}
    assert rep.added["entity_types"] == ["orb"]
    assert set(rep.added["slots"]) == {"slot:retreat.to", "slot:evoke.orb", "slot:swap.extra"}
    b1 = random_buffers(s1, 100, seed=22)
    b2 = convert_buffers(s1, b1, s2, range(100), np.random.default_rng(2))
    l1, v1 = outputs(net1, spec1, b1, 100)
    l2, v2 = outputs(net2, spec2, b2, 100)
    assert torch.allclose(l1, l2, atol=1e-5) and torch.allclose(v1, v2, atol=1e-5)


def test_m3_extra_action_fields_and_removed_fields(tmp_path):
    s1, spec1, net1 = make(rich_schema())
    train_a_little(net1, spec1, s1)
    save_checkpoint(tmp_path / "v1.pt", net1, spec1)
    la = [Field("la_delta_player_hp", "float", hint_group="lookahead"), Field("la_win", "bool", hint_group="lookahead")]
    s2, spec2, net2 = make(rich_schema(), extra=la, seed=4)
    rep = load_into(net2, spec2, tmp_path / "v1.pt")
    assert rep.added["action_fields"] == ["actions.la_delta_player_hp", "actions.la_win"]
    b = random_buffers(s1, 80, seed=23)
    l1, v1 = outputs(net1, spec1, b, 80)
    l2, v2 = outputs(net2, spec2, b, 80)                                   # extra fields hold N(2, 1) values
    assert torch.allclose(l1, l2, atol=1e-5) and torch.allclose(v1, v2, atol=1e-5)
    # removing a field and dropping a hint group: reported
    o = rich_schema()
    del o["entity_types"][2]["fields"][2]                                  # enemy.intent_damage
    o["name_lists"]["card"].remove("zap")
    cfg = Config()
    cfg.hints.disable_groups = ["previews"]
    s3, spec3, net3 = make(o, cfg=cfg)
    rep = load_into(net3, spec3, tmp_path / "v1.pt")
    assert "enemy.intent_damage" in rep.removed["fields"]
    assert "card.damage_preview (dropped by config)" in rep.removed["fields"]
    assert set(rep.removed["action_fields"]) == {"actions.damage_dealt (dropped by config)", "actions.kills (dropped by config)"}
    assert rep.removed["names"] == ["name:card:zap"]
    assert "removed (dropped) fields: " in rep.summary()


def test_norm_change_is_reported_not_fatal(tmp_path):
    s1, spec1, net1 = make(rich_schema())
    save_checkpoint(tmp_path / "v1.pt", net1, spec1)
    o = rich_schema()
    o["entity_types"][0]["fields"][0]["norm"] = {"kind": "scale", "scale": 100}
    _, spec2, net2 = make(o)
    rep = load_into(net2, spec2, tmp_path / "v1.pt")
    assert rep.norm_changed == ["player.hp: scale(80) -> scale(100)"]
    assert rep.layout_unchanged                       # same parameters: the optimizer could be reused


def test_m4_conflicts_raise(tmp_path):
    s1, spec1, net1 = make(rich_schema())
    save_checkpoint(tmp_path / "v1.pt", net1, spec1)
    o = rich_schema()
    o["entity_types"][1]["fields"][0] = {"name": "cost", "kind": "cat", "size": 5}       # card.cost: float -> cat
    _, spec2, net2 = make(o)
    with pytest.raises(SchemaMismatch, match=r"field card\.cost: kind changed from 'float' to 'cat'"):
        load_into(net2, spec2, tmp_path / "v1.pt")
    o["entity_types"][2]["fields"][1]["size"] = 6                                          # enemy.intent size 5 -> 6
    o["entity_types"][3]["fields"][1]["target"] = "card"                                   # status.owner ref target
    o["action_types"][1]["slots"][1]["target"] = "status"                                  # play_card.target slot target
    o["entity_types"][4]["fields"][0]["privileged"] = True                                 # option.gold privileged
    _, spec3, net3 = make(o)
    with pytest.raises(SchemaMismatch) as ei:
        load_into(net3, spec3, tmp_path / "v1.pt")
    msg = str(ei.value)
    assert len(ei.value.conflicts) == 5
    for part in ("card.cost: kind", "enemy.intent: categorical size changed from 5 to 6", "status.owner: ref target",
                 "slot:play_card.target: slot target", "option.gold: privileged flag"):
        assert part in msg, part
    # a categorical tied to a name list may grow with the list
    o = rich_schema()
    o["name_lists"]["card"].append("new_card")
    _, spec4, net4 = make(o)
    load_into(net4, spec4, tmp_path / "v1.pt")


def test_model_shape_and_format_errors(tmp_path):
    s1, spec1, net1 = make(rich_schema())
    save_checkpoint(tmp_path / "v1.pt", net1, spec1)
    torch.manual_seed(0)
    wide = PolicyValueNet(spec1, ModelConfig(d_model=64, n_layers=2, n_heads=4, head_hidden=64, cat_dim=8))
    with pytest.raises(CheckpointError, match="d_model"):
        load_into(wide, spec1, tmp_path / "v1.pt")
    torch.save({"hello": 1}, tmp_path / "x.pt")
    with pytest.raises(CheckpointError, match="not an AlphaArena checkpoint"):
        read_checkpoint(tmp_path / "x.pt")
    ck = read_checkpoint(tmp_path / "v1.pt")
    assert ck["schema_hash"] == s1.hash and "card.cost" in ck["input_names"]
