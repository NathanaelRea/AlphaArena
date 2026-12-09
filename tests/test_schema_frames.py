import json
from pathlib import Path

import numpy as np
import pytest

from alphaarena.frames import (decode_frames_into, empty_frame, encode_frame, encode_frames, frame_to_json, frame_views,
                               json_into, validate_row)
from alphaarena.schema import Schema, SchemaError, allocate_buffers

EXAMPLE_HEX = (
    "41414631 90000000 03000000 03000000 00000000 01000000 02000000 01000000"
    " 00000000 00002842 00004040 00000000 00000000 02000000 0000803f 00000000"
    " 00000040 00000000 01000000 00009041 0000c040 01000000 01000000 00000000"
    " 00000000 00000000 00000000 00000000 00000000 01000000 00000000 ffffffff"
    " ffffffff 0000c040 00000041 00000000")


def example_schema() -> dict:
    text = Path(__file__).resolve().parents[1].joinpath("docs/protocol.md").read_text()
    start = text.index('{"protocol_version": 1, "game": "tiny_duel"')
    end = text.index("```", start)
    return json.loads(text[start:end])


def example_frame() -> dict:
    return {"to_play": 0,
            "entities": {"player": {"ids": [0], "fields": [[42.0, 3.0, 0.0]]},
                         "card": {"ids": [0, 2], "fields": [[1.0, 0.0], [2.0, 0.0]]},
                         "enemy": {"ids": [1], "fields": [[18.0, 6.0]]}},
            "actions": [{"type": "play_card", "id": 0, "slots": [0, 0], "fields": [6.0]},
                        {"type": "play_card", "id": 0, "slots": [1, 0], "fields": [8.0]},
                        {"type": "end_turn", "id": 0, "slots": [-1, -1], "fields": [0.0]}]}


def test_worked_example_matches_doc():
    s = Schema.from_json(example_schema())
    assert s.hash == "db10604124f04a0de9d0837a2c4d3774b84be67be916ace8b75dfb04fd78ddaf"
    assert (s.max_slots, s.n_action_fields) == (2, 1)
    b = allocate_buffers(s, 2)
    json_into(s, example_frame(), b, 1)
    assert validate_row(s, b, 1) == []
    raw = encode_frame(s, b, 1)
    assert raw == bytes.fromhex(EXAMPLE_HEX.replace(" ", ""))
    assert frame_to_json(s, b, 1) == example_frame()
    v, end = frame_views(s, raw)
    assert end == len(raw) and v["actions.slots"].tolist() == [[0, 0], [1, 0], [-1, -1]]
    assert not v["card.fields"].flags.owndata  # zero-copy view


def test_frame_batch_roundtrip_and_empty():
    s = Schema.from_json(example_schema())
    b = allocate_buffers(s, 2)
    json_into(s, example_frame(), b, 0)
    raw = encode_frames(s, b, [0, 1])          # row 1 is all zeros: an empty frame
    assert raw[4 + len(encode_frame(s, b, 0)):] == empty_frame(s)
    c = allocate_buffers(s, 2)
    assert decode_frames_into(s, raw, c) == len(raw)
    for k in b:
        for r in range(2):
            assert np.array_equal(b[k][r], c[k][r]), k
    assert validate_row(s, c, 1, done=True) == []


def test_validation_catches_errors():
    s = Schema.from_json(example_schema())
    b = allocate_buffers(s, 1)
    f = example_frame()
    f["actions"][0]["slots"] = [5, 0]
    f["entities"]["player"]["fields"][0][2] = 7.0
    json_into(s, f, b, 0)
    errs = validate_row(s, b, 0)
    assert any("slot card" in e for e in errs) and any("difficulty" in e for e in errs)


@pytest.mark.parametrize("mutate,msg", [
    (lambda o: o.update(protocol_version=2), "protocol_version"),
    (lambda o: o["entity_types"][1].update(names="nope"), "unknown name list"),
    (lambda o: o["action_types"][1]["slots"][0].update(target="ghost"), "not an entity type"),
    (lambda o: o["name_lists"]["card"].append("strike"), "duplicates"),
    (lambda o: o["entity_types"].append({"name": "actions", "capacity": 1}), "reserved"),
])
def test_schema_rejects(mutate, msg):
    o = example_schema()
    mutate(o)
    with pytest.raises(SchemaError, match=msg):
        Schema.from_json(o)


def multiplayer_schema(pmin=3, pmax=4, setting=True) -> dict:
    o = example_schema()
    o["players"] = {"min": pmin, "max": pmax}
    if setting:
        o["settings"].append({"name": "players", "kind": "int", "min": pmin, "max": pmax, "default": pmax})
    return o


def test_multiplayer_schema_and_to_play():
    s = Schema.from_json(multiplayer_schema())
    assert (s.min_players, s.max_players, s.multiplayer) == (3, 4, True)
    b = allocate_buffers(s, 1)
    f = example_frame()
    f["to_play"] = 3
    json_into(s, f, b, 0)
    assert validate_row(s, b, 0) == []
    c = allocate_buffers(s, 1)
    v, _ = frame_views(s, encode_frame(s, b, 0))
    assert v["to_play"] == 3
    f["to_play"] = 4
    json_into(s, f, b, 0)
    assert any("to_play" in e for e in validate_row(s, b, 0))
    single = Schema.from_json(example_schema())
    assert single.max_players == 1 and not single.multiplayer
    f["to_play"] = 1
    b1 = allocate_buffers(single, 1)
    json_into(single, f, b1, 0)
    assert any("to_play" in e for e in validate_row(single, b1, 0))


@pytest.mark.parametrize("obj,msg", [
    (multiplayer_schema(setting=False), "needs an int setting"),
    (multiplayer_schema(3, 3, setting=False), None),
    (multiplayer_schema(0, 2), "1 <= min <= max"),
])
def test_multiplayer_schema_rules(obj, msg):
    if msg is None:
        assert Schema.from_json(obj).max_players == 3
    else:
        with pytest.raises(SchemaError, match=msg):
            Schema.from_json(obj)


def test_players_setting_reserved_for_multiplayer():
    o = example_schema()
    o["settings"].append({"name": "players", "kind": "int", "min": 1, "max": 1, "default": 1})
    with pytest.raises(SchemaError, match="reserved"):
        Schema.from_json(o)
