"""Exercise user-facing config overrides, examples, and protocol identity."""
from std.testing import assert_equal, assert_true
from alphaarena.data import Json, read_text
from alphaarena.config import load_config, override_config
from alphaarena.schema import schema_hash, validate_schema
from alphaarena.frames import (
    encode_frame,
    frame_from_json,
    frame_to_json,
    validate_frame,
)


def check_examples() raises:
    var doc = read_text("docs/config.md")
    var sections = doc.split("```toml\n")
    assert_true(len(sections) >= 4)
    var found = False
    for i in range(1, len(sections)):
        var snippet = String(sections[i].split("```")[0])
        var cfg = override_config(Json.parse(snippet, toml=True), [])
        if cfg.path("model.fields").has("player.hp"):
            assert_equal(cfg.path("model.fields")["player.hp"]["scale"].i(), 80)
            assert_equal(cfg.path("reward.shaping")[1]["scalar"].s(), "floors")
            assert_equal(
                len(cfg.path("sweep.space")["train.lr"]["log_uniform"]), 2
            )
            found = True
    assert_true(found)
    for name in "toy toy_mp deckbuilder solitaire hextrade".split(" "):
        var cfg = load_config(String("configs/", name, ".toml"), [])
        assert_true(
            Bool(cfg.path("simulator.module").s())
            or Bool(cfg.path("simulator.library").s())
        )


def check_overrides() raises:
    var cfg = load_config("configs/deckbuilder.toml", [])
    var pristine = cfg.dump()
    var changed = override_config(
        cfg,
        [
            "train.lr=1e-4",
            "settings.train.new_field=[2,3]",
            "reward.shaping.1.weight=0.04",
            "model.fields.player.hp.scale=80",
            "model.fields.player.hp.norm=scale",
            "sweep.space.train.lr=[0.1,0.2]",
            "train.entropy_coef_final=0",
            "train.entropy_decay_end=6",
        ],
    )
    assert_equal(cfg.dump(), pristine)
    assert_equal(changed.path("reward.shaping")[1]["weight"].f(), Float64(0.04))
    assert_equal(changed.path("settings.train.new_field")[1].i(), 3)
    assert_equal(changed.path("model.fields")["player.hp"]["scale"].i(), 80)
    assert_equal(changed.path("model.fields")["player.hp"]["norm"].s(), "scale")
    assert_equal(changed.path("sweep.space")["train.lr"][0].f(), Float64(0.1))
    var invalid: List[String] = [
        "missing",
        "train.gama=1",
        "train.gamma=true",
        "train.epochs=-1",
        "train.clip=1",
        "train.entropy_decay_end=3",
        "train.lr=NaN",
        "train.bridge.wait_seconds=-1",
        "train.bridge.token_file=5",
        "model.d_model=7",
        "model.n_heads=0",
        "model.fields.player.hp.scale=0",
        "model.fields.player.hp.drop=1",
        "model.fields.player.hp.norm=nope",
        "settings.eval=1",
        "reward.shaping.8.weight=3",
        "reward.shaping.0.field=bad",
        "simulator.kind=missing",
        "simulator.command=[1]",
        "seeds.eval_file=1",
        "hints.lookahead.fields=[null]",
        "selfplay.current=-1",
    ]
    for edit in invalid:
        try:
            _ = override_config(cfg, [edit.copy()])
        except:
            continue
        raise Error("invalid override accepted: " + edit)


def check_protocol() raises:
    var doc = read_text("docs/protocol.md")
    var sections = doc.split("```json\n")
    var schema = Json()
    var example = Json()
    for i in range(1, len(sections)):
        if sections[i].startswith(
            '{"protocol_version": 1, "game": "tiny_duel"'
        ):
            schema = Json.parse(String(sections[i].split("```")[0]))
            example = Json.parse(String(sections[i + 1].split("```")[0]))
            break
    validate_schema(schema)
    var expected = (
        "db10604124f04a0de9d0837a2c4d3774b84be67be916ace8b75dfb04fd78ddaf"
    )
    assert_equal(schema_hash(schema), expected)
    schema.set("hash", Json("ignore me"))
    assert_equal(schema_hash(schema), expected)
    var frame = frame_from_json(schema, example)
    validate_frame(schema, frame, False, 1)
    assert_equal(frame_to_json(schema, frame).dump(), example.dump())
    var data = List[UInt8]()
    encode_frame(schema, frame, data)
    assert_equal(len(data), 144)
    var expected_hex = String(
        "4141463190000000030000000300000000000000010000000200000001000000",
        "0000000000002842000040400000000000000000020000000000803f00000000",
        "000000400000000001000000000090410000c040010000000100000000000000",
        "00000000000000000000000000000000000000000100000000000000ffffffff",
        "ffffffff0000c0400000004100000000",
    )
    var digits = String("0123456789abcdef")
    for i in range(len(data)):
        assert_equal(
            digits.as_bytes()[Int(data[i]) // 16],
            expected_hex.as_bytes()[2 * i],
        )
        assert_equal(
            digits.as_bytes()[Int(data[i]) % 16],
            expected_hex.as_bytes()[2 * i + 1],
        )
    var changes: List[String] = [
        '{"protocol_version":2}',
        '{"players":{"min":2,"max":3}}',
        '{"name_lists":{"card":["strike","strike"]}}',
        '{"entity_types":[{"name":"actions","capacity":1}]}',
        '{"action_types":[{"name":"bad","slots":[{"name":"x","target":"ghost"}]}]}',
        '{"action_fields":[{"name":"x","kind":"float","privileged":true}]}',
        '{"action_fields":[{"name":"x","kind":"bool","norm":"unknown"}]}',
        '{"action_fields":[{"name":"x","kind":"cat","size":0}]}',
        '{"settings":[{"name":"players","kind":"int","min":1,"max":1,"default":1}]}',
    ]
    for change in changes:
        var bad = schema.copy()
        var patch = Json.parse(change)
        for key in patch.keys():
            bad.set(key, patch[key])
        try:
            validate_schema(bad)
        except:
            continue
        raise Error("invalid schema accepted: " + change)
    validate_schema(schema)


def main() raises:
    check_examples()
    check_overrides()
    check_protocol()
    print("Config examples, overrides and protocol checks passed")
