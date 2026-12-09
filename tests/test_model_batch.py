"""InputSpec (names, drops, overrides, extra fields) and the ragged data path (pack/select/concat/to_batch)."""
import numpy as np
import pytest
import torch

from alphaarena.config import Config, ConfigError, FieldOverride
from alphaarena.frames import validate_row
from alphaarena.model.batch import _bucket_steps, concat, pack_rows, select, to_batch
from alphaarena.model.inputs import InputSpec
from alphaarena.schema import Field, Norm, Schema
from synth import mp_schema, random_buffers, rich_schema, tiny_duel_schema


@pytest.fixture(scope="module")
def rich():
    return Schema.from_json(rich_schema())


@pytest.mark.parametrize("make", [tiny_duel_schema, rich_schema, mp_schema])
def test_synth_frames_are_valid(make):
    s = Schema.from_json(make())
    b = random_buffers(s, 200, seed=3)
    for r in range(200):
        assert validate_row(s, b, r) == [], r
    assert set(b["to_play"].tolist()) == set(range(s.max_players))         # every seat acts somewhere


def test_spec_names_and_drops(rich):
    spec = InputSpec.build(rich)
    names = spec.input_names()
    for n in ("card.cost", "name:card:strike", "action_type:play_card", "entity_type:status", "slot:swap.via",
              "actions.damage_dealt", "name:event:leave", "card.zone=2", "player.rng_luck"):
        assert n in names, n
    assert len(names) == len(set(names))
    cfg = Config()
    cfg.hints.disable_groups = ["previews"]
    cfg.model.fields = {"enemy.intent": FieldOverride(drop=True), "card.cost": FieldOverride(norm="scale", scale=3),
                        "enemy.hp": FieldOverride(scale=20)}
    s2 = InputSpec.build(rich, cfg)
    keys = {f.key for f in s2.all_fields()}
    assert not keys & {"player.hp_after_turn", "card.damage_preview", "actions.damage_dealt", "actions.kills", "enemy.intent"}
    assert set(s2.dropped) == {"player.hp_after_turn", "card.damage_preview", "actions.damage_dealt", "actions.kills", "enemy.intent"}
    assert s2.entity("card").fields[0].norm == Norm("scale", 3.0)
    assert s2.entity("enemy").fields[0].norm == Norm("log1p", 20.0)       # scale only: keeps the kind
    # columns still point at the raw schema columns
    assert [f.column for f in s2.entity("card").fields] == [0, 1, 2, 3, 5, 6]
    assert InputSpec.from_dict(s2.to_dict()) == s2


def test_spec_rejects_bad_overrides(rich):
    cfg = Config()
    cfg.model.fields = {"card.nope": FieldOverride(drop=True)}
    with pytest.raises(ConfigError, match="card.nope"):
        InputSpec.build(rich, cfg)
    cfg.model.fields = {"card.zone": FieldOverride(norm="log1p")}
    with pytest.raises(ConfigError, match="no norm"):
        InputSpec.build(rich, cfg)
    cfg.model.fields = {"actions.la_win": FieldOverride(norm="none")}     # lookahead may be off: ignored
    InputSpec.build(rich, cfg)


def test_extra_action_fields(rich):
    extra = [Field("la_delta_player_hp", "float", hint_group="lookahead"), Field("la_win", "bool", hint_group="lookahead")]
    spec = InputSpec.build(rich, Config(), extra)
    assert [f.key for f in spec.action_fields][-2:] == ["actions.la_delta_player_hp", "actions.la_win"]
    assert [f.column for f in spec.action_fields][-2:] == [3, 4] and spec.n_raw_action_fields == 5
    cfg = Config()
    cfg.hints.disable_groups = ["lookahead"]
    assert not any(f.extra for f in InputSpec.build(rich, cfg, extra).action_fields)
    with pytest.raises(ValueError, match="clashes"):
        InputSpec.build(rich, Config(), [Field("damage_dealt", "float")])
    b = random_buffers(rich, 10, seed=1)
    ex = np.random.default_rng(0).normal(size=(4, rich.max_actions, 2)).astype(np.float32)
    rows = [7, 2, 2, 5]
    p = pack_rows(spec, b, rows, ex)
    for i, r in enumerate(rows):
        n = int(b["actions.count"][r])
        a = p.act_fields[p.act_off[i]:p.act_off[i + 1]]
        assert np.array_equal(a[:, :3], b["actions.fields"][r, :n]) and np.array_equal(a[:, 3:], ex[i, :n])
    with pytest.raises(ValueError, match="extra_action_fields"):
        pack_rows(spec, b, rows)


def _packed_equals_rows(spec, p, b, rows):
    assert p.to_play.dtype == np.int32 and np.array_equal(p.to_play, b["to_play"][rows])
    for i, r in enumerate(rows):
        for t, e in enumerate(spec.entities):
            c = int(b[f"{e.name}.count"][r])
            sl = slice(p.ent_off[t][i], p.ent_off[t][i + 1])
            assert np.array_equal(p.ent_ids[t][sl], b[f"{e.name}.ids"][r, :c])
            assert np.array_equal(p.ent_fields[t][sl], b[f"{e.name}.fields"][r, :c])
        n = int(b["actions.count"][r])
        sl = slice(p.act_off[i], p.act_off[i + 1])
        assert np.array_equal(p.act_type[sl], b["actions.type"][r, :n])
        assert np.array_equal(p.act_slots[sl], b["actions.slots"][r, :n])
        assert np.array_equal(p.act_fields[sl], b["actions.fields"][r, :n])


def test_pack_select_concat_roundtrip(rich):
    spec = InputSpec.build(rich)
    b = random_buffers(rich, 50, seed=5)
    rows = np.array([3, 1, 4, 1, 5, 9, 2, 6, 49, 0])
    p = pack_rows(spec, b, rows)
    _packed_equals_rows(spec, p, b, rows)
    assert not any(np.isnan(f).any() for f in p.ent_fields)      # never reads past the counts
    p.ent_fields[1][:] = -7                                        # a copy: buffers untouched
    assert not (b["card.fields"] == -7).any()
    full = pack_rows(rich, b, np.arange(50))
    idx = np.array([10, 3, 3, 47, 0])
    assert select(full, idx).equals(pack_rows(rich, b, idx))
    assert concat([pack_rows(rich, b, idx[:2]), pack_rows(rich, b, idx[2:3]), pack_rows(rich, b, idx[3:])]).equals(
        pack_rows(rich, b, idx))
    assert select(full, []).n_steps == 0


def test_to_play_roundtrips_through_pack_concat_select():
    s = Schema.from_json(mp_schema())
    spec = InputSpec.build(s)
    b = random_buffers(s, 60, seed=8)
    rows = np.array([5, 0, 59, 5, 17, 33, 2])
    p = pack_rows(spec, b, rows)
    _packed_equals_rows(spec, p, b, rows)
    assert len(set(p.to_play.tolist())) > 1
    full = pack_rows(s, b, np.arange(60))
    idx = np.array([10, 3, 3, 47, 0, 59])
    sel = select(full, idx)
    assert sel.equals(pack_rows(s, b, idx)) and np.array_equal(sel.to_play, b["to_play"][idx])
    cat = concat([pack_rows(s, b, idx[:2]), pack_rows(s, b, idx[2:])])
    assert cat.equals(sel) and np.array_equal(cat.to_play, b["to_play"][idx])
    by_seat = {seat: select(full, np.flatnonzero(full.to_play == seat)) for seat in range(s.max_players)}
    assert sum(x.n_steps for x in by_seat.values()) == 60
    assert all((x.to_play == seat).all() for seat, x in by_seat.items())
    p.to_play[:] = 9                                               # a copy, not a view of the buffers
    assert not (b["to_play"] == 9).any()
    # PackedFrames built without to_play (older code paths) default to seat 0
    from alphaarena.model.batch import PackedFrames
    q = PackedFrames(p.ent_ids, p.ent_fields, p.ent_off, p.act_type, p.act_id, p.act_slots, p.act_fields, p.act_off)
    assert q.to_play.tolist() == [0] * len(rows)


def test_to_batch_roundtrip(rich):
    spec = InputSpec.build(rich)
    b = random_buffers(rich, 300, seed=6)
    p = pack_rows(spec, b, np.arange(300))
    counts = p.entity_counts()
    for att in ("grouped", "padded"):
        bt = to_batch(spec, p, attention=att)
        T = bt.n_tokens
        assert T == counts.sum() + p.n_steps
        tok_step = bt.tok_step.numpy()
        # every entity's token is in its step; step tokens last
        for t, e in enumerate(spec.entities):
            base = bt.ent_base[t]
            st = np.repeat(np.arange(p.n_steps), counts[:, t])
            assert np.array_equal(tok_step[base:base + len(st)], st)
            eb = bt.ent[t]
            assert np.array_equal(eb.x_float.numpy(), p.ent_fields[t][:, [f.column for f in e.float_fields]])
            if e.names:
                nb = spec.entity_name_base()[e.names]
                assert np.array_equal(eb.name_row.numpy() - nb, p.ent_ids[t])
            for j, f in enumerate(e.ref_fields):       # refs decode back to (step, local index)
                src, dst = eb.ref_src[j].numpy(), eb.ref_dst[j].numpy()
                u = spec.entity_index(f.target)
                assert np.array_equal(tok_step[src], tok_step[dst])
                local = dst - bt.ent_base[u] - p.ent_off[u][tok_step[dst]]
                assert np.array_equal(local, p.ent_fields[t][src - bt.ent_base[t], f.column].astype(int))
        assert np.array_equal(tok_step[-p.n_steps:], np.arange(p.n_steps))
        # slots decode back to the packed slot values; empty ones are left out
        act_step = bt.act_step.numpy()
        filled = 0
        for k, s in enumerate(spec.slots):
            a, tgt = bt.slot_act[k].numpy(), bt.slot_tgt[k].numpy()
            u = spec.entity_index(s.target)
            assert (p.act_type[a] == spec.action_types[[x.name for x in spec.action_types].index(s.action_type)].index).all()
            assert np.array_equal(tgt - bt.ent_base[u] - p.ent_off[u][act_step[a]], p.act_slots[a, s.index])
            filled += len(a)
        assert filled == (p.act_slots >= 0).sum()
        # attention layout: each step's group row holds exactly its tokens; each token is computed once
        src = bt.group_src.numpy()
        assert len(np.unique(src)) == T
        seen = np.zeros(T, int)
        for gather, mask in bt.groups:
            g = gather.numpy()
            m = np.ones(g.shape, bool) if mask is None else mask[:, 0, 0].numpy()
            for row, valid in zip(g, m):
                toks = row[valid]
                assert len(set(tok_step[toks])) == 1
                assert len(toks) == (tok_step == tok_step[toks[0]]).sum()
                seen[toks] += 1
        assert (seen == 1).all()
        if att == "grouped":
            assert 1 < bt.stats["groups"] <= 4 and bt.stats["padded_tokens"] < to_batch(spec, p, attention="padded").stats["padded_tokens"]


def test_bucketing_limits_padding():
    lens = np.concatenate([np.full(500, 10), np.full(30, 70), np.full(200, 25)])
    groups = _bucket_steps(lens, 4, 64)
    assert sorted(np.concatenate(groups).tolist()) == list(range(len(lens)))
    padded = sum(len(g) * lens[g].max() for g in groups)
    assert padded == lens.sum()                                  # three lengths, three groups, no padding
    assert len(_bucket_steps(lens[:20], 4, 64)) == 1             # small batches are one group


def test_empty_and_degenerate_steps():
    s = Schema.from_json(tiny_duel_schema())
    spec = InputSpec.build(s)
    b = random_buffers(s, 4, seed=0)
    for t in s.entity_types:                                     # row 0: no entities, one end_turn
        b[f"{t.name}.count"][0] = 0
    b["actions.count"][0] = 1
    b["actions.type"][0, 0] = 0
    b["actions.slots"][0, 0] = -1
    b["actions.count"][1] = 0                                    # row 1: a finished game
    for t in s.entity_types:
        b[f"{t.name}.count"][1] = 0
    bt = to_batch(spec, pack_rows(spec, b, range(4)))
    assert bt.n_steps == 4 and torch.equal(bt.act_off[:3], torch.tensor([0, 1, 1]))
