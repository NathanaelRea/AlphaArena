"""CPU checks of the default Solitaire observation-to-policy path on simulator frames."""

from copy import deepcopy
from pathlib import Path

import numpy as np
import pytest
import torch

from alphaarena.config import load
from alphaarena.model.batch import concat, pack_rows, select
from alphaarena.model.inputs import InputSpec
from alphaarena.model.net import PolicyValueNet, log_softmax
from alphaarena.schema import Schema, allocate_buffers


@pytest.fixture(scope="module")
def position_batch():
    aa = pytest.importorskip("aa_solitaire")
    schema = Schema.from_json(aa.schema())
    cfg = load(Path(__file__).resolve().parents[1] / "configs" / "solitaire.toml")
    spec = InputSpec.build(schema, cfg)
    sim = aa.Simulator(8)
    ids = np.arange(8, dtype=np.int32)
    sim.reset_many(ids[::2].copy(), np.arange(4, dtype=np.uint64), '{"draw": 1}')
    sim.reset_many(ids[1::2].copy(), np.arange(4, dtype=np.uint64), '{"draw": 3}')
    bufs = allocate_buffers(schema, len(ids))
    sim.encode_into(ids, bufs)
    with torch.random.fork_rng(devices=[]):
        torch.manual_seed(81)
        model = PolicyValueNet(spec, cfg.model).eval()
    return schema, spec, bufs, model


def test_solitaire_dense_rows_agree_with_model_batch_and_singletons(position_batch):
    schema, spec, bufs, model = position_batch
    rows = [7, 2, 0, 5, 2]
    packed = pack_rows(spec, bufs, rows)
    batch = model.make_batch(packed)
    assert packed.equals(concat([pack_rows(spec, bufs, [r]) for r in rows]))
    assert packed.equals(select(pack_rows(spec, bufs, np.arange(8)), rows))

    # Resolve action slots independently from the dense simulator row. Every link
    # must hit the token for the exact local index shown in the simulator output.
    for i, slot in enumerate(spec.slots):
        target_type = spec.entity_index(slot.target)
        expected_actions, expected_targets = [], []
        for s, r in enumerate(rows):
            for a in range(bufs["actions.count"][r]):
                if schema.action_types[bufs["actions.type"][r, a]].name != slot.action_type:
                    continue
                j = bufs["actions.slots"][r, a, slot.index]
                expected_actions.append(packed.act_off[s] + a)
                expected_targets.append(batch.ent_base[target_type] + packed.ent_off[target_type][s] + j)
        assert batch.slot_act[i].tolist() == expected_actions
        assert batch.slot_tgt[i].tolist() == expected_targets

    with torch.no_grad():
        logits, values = model(batch)
        lp = log_softmax(logits, batch)
        model.train()
        try:
            train_logits, train_values = model(batch)
        finally:
            model.eval()
        torch.testing.assert_close(train_logits, logits, rtol=0, atol=0)
        torch.testing.assert_close(train_values, values, rtol=0, atol=0)
        for s, r in enumerate(rows):
            singleton = model.make_batch(pack_rows(spec, bufs, [r]), attention="padded")
            ref_logits, ref_value = model(singleton)
            segment = slice(packed.act_off[s], packed.act_off[s + 1])
            torch.testing.assert_close(logits[segment], ref_logits, rtol=1e-5, atol=1e-7)
            torch.testing.assert_close(values[s:s + 1], ref_value, rtol=1e-5, atol=1e-7)
            torch.testing.assert_close(lp[segment], ref_logits.log_softmax(0), rtol=1e-5, atol=1e-7)


def test_solitaire_permuting_unseen_identities_changes_value_only(position_batch):
    schema, spec, bufs, model = position_batch
    columns = {f.name: i for i, f in enumerate(schema.entity("card").fields)}
    altered = deepcopy(bufs)
    privileged = [columns["true_suit"], columns["true_rank"]]
    rows = [0, 1]
    for r in rows:
        unseen = np.flatnonzero(bufs["card.fields"][r, :, columns["known"]] == 0)
        grid = np.ix_(unseen, privileged)
        true_ids = bufs["card.fields"][r][grid]
        # Reverse the assignment of the same 45 unseen cards to their slots.
        assert len(unseen) == 45
        altered["card.fields"][r][grid] = true_ids[::-1]
        assert not np.array_equal(altered["card.fields"][r][grid], true_ids)

    original_batch = model.make_batch(pack_rows(spec, bufs, rows))
    altered_batch = model.make_batch(pack_rows(spec, altered, rows))
    with torch.no_grad():
        logits, values = model(original_batch)
        new_logits, new_values = model(altered_batch)
    torch.testing.assert_close(logits, new_logits, atol=0, rtol=0)
    assert torch.all((new_values - values).abs() > 1e-7)


def test_solitaire_row_order_is_irrelevant_when_references_follow(position_batch):
    schema, spec, bufs, model = position_batch
    reordered = deepcopy(bufs)
    r = 3
    count = bufs["actions.count"][r]
    action_order = np.arange(count)[::-1]
    assert count > 1
    n_cards = bufs["card.count"][r]
    card_order = np.arange(n_cards)[::-1]
    reordered["card.ids"][r, :n_cards] = bufs["card.ids"][r, card_order]
    reordered["card.fields"][r, :n_cards] = bufs["card.fields"][r, card_order]
    for key in ("type", "id", "slots", "fields"):
        reordered[f"actions.{key}"][r, :count] = bufs[f"actions.{key}"][r, action_order]
    move = schema.action_type_index("move")
    moved = reordered["actions.type"][r, :count] == move
    assert moved.any()
    slots = reordered["actions.slots"][r, :count]
    slots[moved, 0] = np.argsort(card_order)[slots[moved, 0]]
    with torch.no_grad():
        original_logits, original_value = model(model.make_batch(pack_rows(spec, bufs, [r])))
        logits, value = model(model.make_batch(pack_rows(spec, reordered, [r])))
    torch.testing.assert_close(logits.flip(0), original_logits, rtol=1e-5, atol=1e-7)
    torch.testing.assert_close(value, original_value, rtol=1e-5, atol=1e-7)


def test_solitaire_exposes_playable_for_known_king_on_draw():
    aa = pytest.importorskip("aa_solitaire")
    schema = Schema.from_json(aa.schema())
    ids = np.array([0], dtype=np.int32)
    sim = aa.Simulator(1)
    sim.reset_many(ids, np.array([100073], dtype=np.uint64), '{"draw": 3}')
    bufs = allocate_buffers(schema, 1)
    done, status = np.zeros(1, np.uint8), np.zeros(1, np.int8)
    score = np.zeros((1, schema.max_players), np.float32)
    scalars = np.zeros((1, schema.max_players, len(schema.outcome_scalars)), np.float32)

    def advance(action):
        sim.step_many(ids, np.array([action], np.int32), done, status, score, scalars)
        assert not done[0]

    for action in [2, 3, 2, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]:
        advance(action)

    sim.encode_into(ids, bufs)
    assert bufs["actions.type"][0, 0] == schema.action_type_index("draw")
    raw = {f.name: bufs["actions.fields"][0, 0, j] for j, f in enumerate(schema.action_fields)}
    card = {f.name: j for j, f in enumerate(schema.entity("card").fields)}
    c = bufs["card.fields"][0]
    exposed = (c[:, card["location"]] == 0) & (c[:, card["depth"]] == raw["cards_moved"] - 1)
    assert c[exposed, card["known"]].tolist() == [1.0]
    assert c[exposed, card["rank"]].tolist() == [13.0]
    advance(0)
    sim.encode_into(ids, bufs)
    n_actions = bufs["actions.count"][0]
    moves = bufs["actions.type"][0, :n_actions] == schema.action_type_index("move")
    assert any(
        c[card_row, card["location"]] == 1 and c[card_row, card["depth"]] == 0
        and bufs["pile.fields"][0, pile_row, 1] == 0
        for card_row, pile_row in bufs["actions.slots"][0, :n_actions][moves]
    )
    assert raw["exposes_playable"] == 1.0
